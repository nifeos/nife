//! The GICv3 Interrupt Translation Service: how a PCI function's message becomes an interrupt.
//!
//! A device raises a message-signaled interrupt by writing an event id to the ITS's doorbell,
//! `GITS_TRANSLATER`. The ITS knows which device wrote it (QEMU's `virt` and the Arm Base System
//! Architecture carry the requester id as the device id), looks the pair up in that device's own
//! interrupt translation table, and raises the LPI the kernel put there on the collection's core.
//! A message names an event, never an interrupt, so one device cannot raise another's LPI by
//! copying its message: the copy is looked up in the copier's own table. That is what makes the
//! ITS the remapping table nifeos/record:design/roadmap/1068 asks for on aarch64.
//!
//! This driver is the tables and the commands that fill them (Arm IHI 0069, chapter 5; OpenBSD
//! `sys/arch/arm64/dev/agintc.c` 1.68, its `agintcmsi` half): the device and collection tables (`GITS_BASER<n>`),
//! the command queue (`MAPD`, `MAPC`, `MAPTI`, `INV`, `INVALL`, `SYNC`), and the LPI configuration
//! and pending tables the redistributor reads. [`allocate`] hands out one LPI per call, with the
//! message that raises it; `arch::interrupt_controller::alloc_msi_vector` comes through here from
//! nifeos/record:design/roadmap/1065, step 2.

//! # BUGS
//!
//! - Every LPI goes to the boot core: one collection, ICID 0, mapped to it. Spreading them is a
//!   `MAPC` per core and a choice of collection in [`allocate`].
//! - The device id is taken to be the requester id: the PCI host bridge's `msi-map` is not read.
//!   It is the identity on QEMU's `virt`; a board whose map is not would raise the wrong device's
//!   events, or none.
//! - A flat device table of at most [`DEVICE_TABLE_PAGES`] pages: a device id past what it covers
//!   is refused. A two-level table (`GITS_BASER.Indirect`) would cover any.
//! - At most [`DEVICES`] devices and [`EVENTS`] events each, and LPIs are never taken back,
//!   like `x86_64`'s MSI vectors.
//! - An LPI is never disabled: `arch::interrupt_controller::disable` leaves LPIs alone, so the
//!   "masked" that `exceptions::deliver_or_mask_line` prints for an unrouted one is untrue, and a
//!   routed one is not masked until its driver acknowledges it. Nothing routes one until
//!   nifeos/record:design/roadmap/1065, step 2, which must settle both.
//! - An ITS or redistributor that reads back Non-shareable is refused rather than driven with
//!   cache maintenance, so a non-coherent GIC keeps every device on its wired line.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-gicv3-its.

use core::sync::atomic::{AtomicU64, Ordering};

use page_frames::{FRAME_BYTES, PageFrame};

use crate::arch::mmu::phys_to_virt;
use crate::drivers::gicv3;
use crate::sync::{InterruptSafeMutualExclusionLock, rank};

/// `GITS_CTLR`: bit 0 `Enabled`, bit 31 `Quiescent`.
const GITS_CTLR: usize = 0x0000;
const GITS_CTLR_ENABLED: u32 = 1 << 0;
const GITS_CTLR_QUIESCENT: u32 = 1 << 31;
/// `GITS_TYPER`: bit 0 `Physical`, bits 7:4 `ITT_entry_size` (bytes, less one), bits 12:8
/// `ID_bits` (event id bits, less one), bits 17:13 `Devbits` (device id bits, less one), bit 19 `PTA` (a redistributor is named by its address).
const GITS_TYPER: usize = 0x0008;
const GITS_TYPER_EVENT_BITS_SHIFT: u32 = 8;
const GITS_TYPER_PHYSICAL: u64 = 1 << 0;
#[doc(alias = "GITS_TYPER_PTA")]
const GITS_TYPER_PHYSICAL_TARGET_ADDRESSES: u64 = 1 << 19;
/// `GITS_CBASER`: the command queue. Bit 63 `Valid`, bits 61:59 `InnerCache`, bits 51:12 the
/// queue's physical address, bits 11:10 `Shareability`, bits 7:0 its size in 4 KiB pages, less one.
#[doc(alias = "GITS_CBASER")]
const GITS_COMMAND_QUEUE_BASE: usize = 0x0080;
/// `GITS_CWRITER` and `GITS_CREADR`: byte offsets into the queue, in bits 19:5. Bit 0 of
/// `GITS_CREADR` is `Stalled`: a command failed and the ITS stopped.
#[doc(alias = "GITS_CWRITER")]
const GITS_COMMAND_WRITE: usize = 0x0088;
#[doc(alias = "GITS_CREADR")]
const GITS_COMMAND_READ: usize = 0x0090;
const GITS_COMMAND_READ_STALLED: u64 = 1 << 0;
/// `GITS_BASER<n>`, eight of them, 8 bytes apart: each describes one table the ITS wants memory
/// for. Bit 63 `Valid`, bit 62 `Indirect`, bits 61:59 `InnerCache`, bits 58:56 `Type`, bits 52:48
/// `Entry_Size` (bytes, less one; read-only), bits 47:12 the physical address, bits 11:10
/// `Shareability`, bits 9:8 `Page_Size` (0 is 4 KiB), bits 7:0 the size in pages, less one.
#[doc(alias = "GITS_BASER")]
const GITS_TABLE_BASE: usize = 0x0100;
const GITS_TABLE_BASES: usize = 8;
const GITS_TABLE_TYPE_SHIFT: u32 = 56;
const GITS_TABLE_TYPE_DEVICES: u64 = 1;
const GITS_TABLE_TYPE_COLLECTIONS: u64 = 4;
const GITS_TABLE_ENTRY_SIZE_SHIFT: u32 = 48;
const GITS_TABLE_ADDRESS: u64 = 0x0000_ffff_ffff_f000;
const GITS_TABLE_PAGE_SIZE: u64 = 0b11 << 8;
/// The doorbell's offset from the ITS's base: the second 64 KiB frame, at 0x40.
#[doc(alias = "GITS_TRANSLATER")]
const GITS_TRANSLATE: u64 = 0x1_0040;

/// `Valid`, bit 63, in `GITS_CBASER` and `GITS_BASER<n>`.
const VALID: u64 = 1 << 63;
/// `InnerCache` 0b111 (write-back, read- and write-allocate), bits 61:59 of both.
const INNER_WRITE_BACK: u64 = 0b111 << 59;
/// `Shareability`, bits 11:10 of both: 0b01 asked, 0b00 (Non-shareable) refused on read-back.
const SHAREABILITY: u64 = 0b11 << 10;
const INNER_SHAREABLE: u64 = 0b01 << 10;

/// The first LPI. INTIDs from here up are LPIs; 1024-8191 are reserved.
#[doc(alias = "LPI")]
pub(crate) const FIRST_LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPT: u32 = 8192;
/// The INTID width the redistributor is told to cover: 14 bits, so LPIs 8192-16383 and an 8 KiB
/// configuration table. OpenBSD's `agintc_attach` asks for the same 8192 LPIs, the fewest an
/// implementation with LPIs may support.
const IDENTIFIER_BITS: u32 = 14;
const LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPTS: u32 =
    (1 << IDENTIFIER_BITS) - FIRST_LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPT;
/// The configuration table: one byte per LPI.
const PROPERTIES_FRAMES: usize =
    (LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPTS as u64).div_ceil(FRAME_BYTES) as usize;
/// `GICR_PENDBASER` drops the pending table's address bits below 16: 64 KiB is 16 frames.
const PENDING_ALIGNMENT_FRAMES: usize = (0x1_0000 / FRAME_BYTES) as usize;
/// The pending table: one bit per INTID, LPI or not, so 2 KiB for 14 bits.
const _: () = assert!((1u64 << IDENTIFIER_BITS) / 8 <= FRAME_BYTES);

/// A configuration byte's bit 0 enables the LPI; bit 1 is `RES1` (Group 1 in a GICv3 with one
/// security state); bits 7:2 are the priority's top six bits.
const CONFIGURATION_ENABLED: u8 = 1 << 0;
const CONFIGURATION_RESERVED_ONE: u8 = 1 << 1;

/// The most pages the flat device table takes: 64 KiB, which covers 8192 device ids at QEMU's
/// 8-byte entry, every requester id on buses 0-31.
pub(crate) const DEVICE_TABLE_PAGES: u64 = 16;
/// How many devices [`allocate`] keeps a translation table for.
pub(crate) const DEVICES: usize = 64;
/// Events per device: an 8-bit event id, so a 256-entry translation table, which fits one frame at
/// the largest entry `GITS_TYPER.ITT_entry_size` can name (16 bytes).
pub(crate) const EVENT_BITS: u32 = 8;
pub(crate) const EVENTS: u32 = 1 << EVENT_BITS;
const _: () = assert!(EVENTS as u64 * 16 <= FRAME_BYTES);

/// The one collection every LPI goes to, mapped to the boot core.
const COLLECTION: u16 = 0;

/// The queue: one frame, 128 commands of 32 bytes. Every batch waits for the ITS to drain it, so
/// a batch is the most the queue ever holds.
const COMMAND_BYTES: usize = 32;
const QUEUE_BYTES: usize = FRAME_BYTES as usize;

/// The command numbers, byte 0 of the first doubleword (Arm IHI 0069, section 5.3).
const SYNC: u64 = 0x05;
#[doc(alias = "MAPD")]
const MAP_DEVICE: u64 = 0x08;
#[doc(alias = "MAPC")]
const MAP_COLLECTION: u64 = 0x09;
#[doc(alias = "MAPTI")]
const MAP_TRANSLATION_INTERRUPT: u64 = 0x0a;
#[doc(alias = "INV")]
const INVALIDATE: u64 = 0x0c;
#[cfg(test)]
#[doc(alias = "INVALL")]
const INVALIDATE_ALL: u64 = 0x0d;

/// **`MAPD`**: device `device` translates through the table at physical `table`, which holds
/// `2^event_bits` entries. `table` is 256-byte aligned; the command keeps its bits 51:8.
fn map_device(device: u32, event_bits: u32, table: u64) -> [u64; 4] {
    [
        MAP_DEVICE | u64::from(device) << 32,
        u64::from(event_bits - 1) & 0x1f,
        VALID | (table & 0x000f_ffff_ffff_ff00),
        0,
    ]
}

/// **`MAPC`**: collection `collection` raises its LPIs at redistributor `target`, the value
/// `gicv3::redistributor_target` gives, held in bits 51:16.
fn map_collection(collection: u16, target: u64) -> [u64; 4] {
    [
        MAP_COLLECTION,
        0,
        VALID | (target & 0xf_ffff_ffff) << 16 | u64::from(collection),
        0,
    ]
}

/// **`MAPTI`**: event `event` of device `device` raises LPI `interrupt` in collection
/// `collection`.
fn map_translation_interrupt(device: u32, event: u32, interrupt: u32, collection: u16) -> [u64; 4] {
    [
        MAP_TRANSLATION_INTERRUPT | u64::from(device) << 32,
        u64::from(event) | u64::from(interrupt) << 32,
        u64::from(collection),
        0,
    ]
}

/// **`INV`**: re-read the configuration byte of the LPI event `event` of device `device` raises.
fn invalidate(device: u32, event: u32) -> [u64; 4] {
    [INVALIDATE | u64::from(device) << 32, u64::from(event), 0, 0]
}

/// **`INVALL`**: re-read the configuration of every LPI in collection `collection`.
#[cfg(test)]
fn invalidate_all(collection: u16) -> [u64; 4] {
    [INVALIDATE_ALL, 0, u64::from(collection), 0]
}

/// **`SYNC`**: every earlier command's effect has reached redistributor `target`.
fn sync(target: u64) -> [u64; 4] {
    [SYNC, 0, (target & 0xf_ffff_ffff) << 16, 0]
}

/// **How many pages a flat table takes and how many entries they hold**, for an ITS that wants
/// `entry_bytes` per entry and `2^id_bits` ids, held to `maximum_pages` pages. Never zero pages,
/// and never more ids than exist.
fn flat_table(entry_bytes: u64, id_bits: u32, maximum_pages: u64) -> (u64, u64) {
    let ids = 1u64 << id_bits.min(32);
    let pages = (ids * entry_bytes)
        .div_ceil(FRAME_BYTES)
        .clamp(1, maximum_pages);
    (pages, (pages * FRAME_BYTES / entry_bytes).min(ids))
}

/// One device the ITS has a translation table for, and the next event to hand out of it. The
/// table's frame belongs to the ITS from `MAPD` on and is never freed.
#[derive(Clone, Copy)]
struct Device {
    id: u32,
    next_event: u32,
}

/// The ITS as brought up.
struct Its {
    /// The registers' virtual base.
    base: u64,
    /// The command queue, physical, and the offset the next command goes to.
    queue: u64,
    write: usize,
    /// The boot core's redistributor as a command's `RDbase` names it.
    target: u64,
    /// How many device ids the device table covers.
    device_ids: u64,
    /// The LPI configuration table, physical.
    properties: u64,
    devices: [Option<Device>; DEVICES],
    next_interrupt: u32,
}

impl Its {
    fn read(&self, offset: usize) -> u64 {
        // SAFETY: `initialize`'s caller promised the ITS's first 64 KiB frame is mapped device
        // memory at `base`, and every offset here is a 64-bit register inside it.
        unsafe { core::ptr::read_volatile((self.base + offset as u64) as *const u64) }
    }

    fn write_register(&self, offset: usize, value: u64) {
        // SAFETY: as `read`.
        unsafe { core::ptr::write_volatile((self.base + offset as u64) as *mut u64, value) }
    }

    /// `GITS_CTLR`, the one 32-bit register this driver touches. The architecture leaves a 64-bit
    /// access to it unsupported, and QEMU answers one with zero, so it is read and written at its
    /// own width.
    fn control(&self) -> u32 {
        // SAFETY: as `read`; `GITS_CTLR` is a 32-bit register at offset 0.
        unsafe { core::ptr::read_volatile((self.base + GITS_CTLR as u64) as *const u32) }
    }

    fn set_control(&self, value: u32) {
        // SAFETY: as `control`.
        unsafe { core::ptr::write_volatile((self.base + GITS_CTLR as u64) as *mut u32, value) }
    }

    /// Queue `commands` and wait until the ITS has consumed every one. The SMMU driver's
    /// `cmd_push` with a whole batch per wait: the words reach memory before `GITS_CWRITER` moves,
    /// and a stalled ITS is a panic rather than a silent hang.
    fn run(&mut self, commands: &[[u64; 4]]) {
        assert!(commands.len() < QUEUE_BYTES / COMMAND_BYTES);
        for command in commands {
            let slot = phys_to_virt(self.queue + self.write as u64) as *mut u64;
            for (i, word) in command.iter().enumerate() {
                // SAFETY: the queue is one kernel-owned frame and `write` stays a multiple of 32
                // below its end, so all four words are inside it.
                unsafe { core::ptr::write_volatile(slot.add(i), *word) };
            }
            self.write = (self.write + COMMAND_BYTES) % QUEUE_BYTES;
        }
        // The ITS reads the commands from memory: publish them before moving the write offset.
        crate::arch::direct_memory_access_write_barrier();
        self.write_register(GITS_COMMAND_WRITE, self.write as u64);
        for _ in 0..10_000_000u32 {
            let read = self.read(GITS_COMMAND_READ);
            assert!(
                read & GITS_COMMAND_READ_STALLED == 0,
                "its: the command queue stalled at offset {:#x}; a command was refused",
                read & 0xf_ffe0,
            );
            if read & 0xf_ffe0 == self.write as u64 {
                return;
            }
            core::hint::spin_loop();
        }
        panic!("its: the command queue was never drained; the ITS is not answering");
    }

    /// Write LPI `interrupt`'s configuration byte. The caller follows with an `INV` or `INVALL`.
    fn configure(&self, interrupt: u32, priority: u8, enabled: bool) {
        let index = interrupt - FIRST_LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPT;
        assert!(index < LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPTS);
        let byte = (priority & 0xfc)
            | CONFIGURATION_RESERVED_ONE
            | if enabled { CONFIGURATION_ENABLED } else { 0 };
        // SAFETY: the configuration table is kernel-owned frames covering every LPI, and the
        // assertion keeps `index` inside it.
        unsafe {
            core::ptr::write_volatile(
                (phys_to_virt(self.properties) + u64::from(index)) as *mut u8,
                byte,
            );
        }
        // The redistributor reads the table from memory on the `INV` that follows.
        crate::arch::direct_memory_access_write_barrier();
    }
}

/// The ITS once [`initialize`] has brought it up; `None` on a machine without one. Taken by
/// [`allocate`], never by the interrupt path, and never nested with the GIC driver's own lock: the
/// GICv2 driver takes that, and a GICv2 has no ITS.
static ITS: InterruptSafeMutualExclusionLock<Option<Its>> =
    InterruptSafeMutualExclusionLock::new(rank::INTERRUPT_CONTROLLER, None);

/// The doorbell's physical address once the ITS is up, else 0. An atomic, so the IOMMU can map it
/// into a domain without taking [`ITS`].
static DOORBELL: AtomicU64 = AtomicU64::new(0);

/// **Is `intid` an LPI**, which only an ITS raises.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-gicv3-its.
#[doc(alias = "LPI")]
#[inline(always)]
pub(crate) fn is_locality_specific_peripheral_interrupt(intid: u32) -> bool {
    intid >= FIRST_LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPT
}

/// **The 4 KiB page holding the doorbell**, physical, when the ITS is up. A device behind the
/// SMMU reaches it only if its domain maps it, so the aarch64 IOMMU reports it as a reserved
/// region of every domain, writable.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-gicv3-its.
pub(crate) fn doorbell_page() -> Option<u64> {
    match DOORBELL.load(Ordering::Acquire) {
        0 => None,
        doorbell => Some(doorbell & !(FRAME_BYTES - 1)),
    }
}

/// Allocate `count` contiguous zeroed frames on `align` frames, or say why not.
fn frames(count: usize, align: usize, what: &'static str) -> Result<u64, &'static str> {
    crate::memory::alloc_contiguous_aligned_zeroed(count, align)
        .map(|f| f.physical_address())
        .ok_or(what)
}

/// **Bring the ITS at physical `base` up**, with the boot core's redistributor taking its LPIs.
/// Run once, on the boot core, after its redistributor is initialized.
///
/// `Err` says why the ITS is not used; the kernel then runs as it would without one, every PCI
/// function on its wired line. The frames of a refused bring-up are not freed.
///
/// # Safety
/// `base` must be the physical address of a GICv3 ITS whose two 64 KiB frames the kernel's direct
/// map holds as device memory, and nothing else may drive it.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-gicv3-its.
pub(crate) unsafe fn initialize(base: u64) -> Result<(), &'static str> {
    let identifier_bits = gicv3::locality_specific_peripheral_interrupt_identifier_bits()
        .ok_or("the distributor implements no LPIs")?;
    if identifier_bits < IDENTIFIER_BITS {
        return Err("the distributor's INTIDs are too narrow for LPIs");
    }
    let mut its = Its {
        base: phys_to_virt(base),
        queue: 0,
        write: 0,
        target: 0,
        device_ids: 0,
        properties: 0,
        devices: [None; DEVICES],
        next_interrupt: FIRST_LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPT,
    };
    let control = its.control();
    if control & GITS_CTLR_ENABLED != 0 {
        return Err("firmware left the ITS enabled");
    }
    if control & GITS_CTLR_QUIESCENT == 0 {
        return Err("the ITS is not quiescent");
    }
    let typer = its.read(GITS_TYPER);
    if typer & GITS_TYPER_PHYSICAL == 0 {
        return Err("the ITS translates no physical LPIs");
    }
    if ((typer >> GITS_TYPER_EVENT_BITS_SHIFT) & 0x1f) as u32 + 1 < EVENT_BITS {
        return Err("the ITS's event ids are too narrow for a device's table");
    }
    let device_id_bits = ((typer >> 13) & 0x1f) as u32 + 1;

    // Each table the ITS asks for. Devices and collections get memory; a vPE table, which only
    // GICv4 virtualization uses, stays invalid.
    for n in 0..GITS_TABLE_BASES {
        let offset = GITS_TABLE_BASE + n * 8;
        let asked = its.read(offset);
        let kind = (asked >> GITS_TABLE_TYPE_SHIFT) & 0b111;
        let entry_bytes = ((asked >> GITS_TABLE_ENTRY_SIZE_SHIFT) & 0x1f) + 1;
        let (pages, entries) = match kind {
            GITS_TABLE_TYPE_DEVICES => flat_table(entry_bytes, device_id_bits, DEVICE_TABLE_PAGES),
            // One collection is all this driver maps; a page holds hundreds.
            GITS_TABLE_TYPE_COLLECTIONS => (1, FRAME_BYTES / entry_bytes),
            _ => continue,
        };
        let table = frames(pages as usize, 1, "no frames for an ITS table")?;
        let value = VALID
            | INNER_WRITE_BACK
            | (asked & (0b111 << GITS_TABLE_TYPE_SHIFT | 0x1f << GITS_TABLE_ENTRY_SIZE_SHIFT))
            | table
            | INNER_SHAREABLE
            | (pages - 1);
        // The ITS reads the table from memory: publish the zeroes before it learns the address.
        crate::arch::direct_memory_access_write_barrier();
        its.write_register(offset, value);
        let given = its.read(offset);
        if given & GITS_TABLE_PAGE_SIZE != 0 || given & GITS_TABLE_ADDRESS != table {
            return Err("the ITS takes no table in 4 KiB pages");
        }
        if given & SHAREABILITY == 0 {
            return Err("the ITS's tables read back Non-shareable");
        }
        if kind == GITS_TABLE_TYPE_DEVICES {
            its.device_ids = entries;
        }
    }
    if its.device_ids == 0 {
        return Err("the ITS asked for no device table");
    }

    its.queue = frames(1, 1, "no frame for the ITS command queue")?;
    // As for the tables above.
    crate::arch::direct_memory_access_write_barrier();
    its.write_register(
        GITS_COMMAND_QUEUE_BASE,
        VALID | INNER_WRITE_BACK | its.queue | INNER_SHAREABLE,
    );
    if its.read(GITS_COMMAND_QUEUE_BASE) & SHAREABILITY == 0 {
        return Err("the ITS's command queue reads back Non-shareable");
    }
    its.write_register(GITS_COMMAND_WRITE, 0);

    // The redistributor's half: the configuration table (all LPIs disabled, being zero) and the
    // pending table (all clear), then `EnableLPIs`.
    its.properties = frames(
        PROPERTIES_FRAMES,
        1,
        "no frames for the LPI configuration table",
    )?;
    let pending = frames(
        1,
        PENDING_ALIGNMENT_FRAMES,
        "no aligned frame for the LPI pending table",
    )?;
    let cpu = crate::cpu::id();
    gicv3::enable_locality_specific_peripheral_interrupts(
        cpu,
        its.properties,
        pending,
        IDENTIFIER_BITS,
    )?;

    its.set_control(control | GITS_CTLR_ENABLED);
    its.target =
        gicv3::redistributor_target(cpu, typer & GITS_TYPER_PHYSICAL_TARGET_ADDRESSES != 0);
    let target = its.target;
    its.run(&[map_collection(COLLECTION, target), sync(target)]);

    // The doorbell last: [`is_active`] reads it, and an ITS that is active is one `allocate` finds.
    *ITS.lock() = Some(its);
    DOORBELL.store(base + GITS_TRANSLATE, Ordering::Release);
    Ok(())
}

/// **Whether the ITS is up.**
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-gicv3-its.
// Its test calls it; `alloc_msi_vector` will from 1065 step 2.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn is_active() -> bool {
    DOORBELL.load(Ordering::Acquire) != 0
}

/// **Reserve an LPI for device `device`**, a PCI requester id, and answer it with the message
/// that raises it: the doorbell's address and the event id. `None` without an ITS, for a device id
/// past the device table, or once LPIs, devices or the device's events run out.
///
/// In the order OpenBSD's `agintc_intr_establish_msi` keeps: the device's table mapped (`MAPD`) on
/// its first LPI, the LPI's configuration byte written and enabled, the event mapped to it
/// (`MAPTI`), and a `SYNC` so that when this returns a message already raises the LPI. Before the
/// `SYNC` comes an `INV`, which OpenBSD leaves out and FreeBSD's `gicv3_its_enable_intr` issues
/// after it writes a configuration byte: a redistributor may have cached the byte while the LPI
/// was disabled.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-gicv3-its.
// Its test calls it; `alloc_msi_vector` will from 1065 step 2.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn allocate(device: u32) -> Option<(u32, pci_configuration_space::MsiTarget)> {
    if !is_active() {
        return None;
    }
    // A table for a device not yet seen, taken before the lock: the allocator's rank is above it.
    let spare = crate::memory::alloc_zeroed()?;
    let answer = {
        let mut guard = ITS.lock();
        guard
            .as_mut()
            .and_then(|its| allocate_locked(its, device, spare))
    };
    let Some((interrupt, event, used_spare)) = answer else {
        crate::memory::free(spare);
        return None;
    };
    if !used_spare {
        crate::memory::free(spare);
    }
    Some((
        interrupt,
        pci_configuration_space::MsiTarget {
            message_address: DOORBELL.load(Ordering::Acquire),
            data: event,
        },
    ))
}

/// [`allocate`] under the lock: `(interrupt, event, whether spare became the device's table)`.
fn allocate_locked(its: &mut Its, device: u32, spare: PageFrame) -> Option<(u32, u32, bool)> {
    if u64::from(device) >= its.device_ids {
        return None;
    }
    let interrupt = its.next_interrupt;
    if interrupt - FIRST_LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPT
        >= LOCALITY_SPECIFIC_PERIPHERAL_INTERRUPTS
    {
        return None;
    }
    let mut used_spare = false;
    let slot = match its
        .devices
        .iter()
        .position(|d| d.is_some_and(|d| d.id == device))
    {
        Some(slot) => slot,
        None => {
            let slot = its.devices.iter().position(Option::is_none)?;
            // The table is zeroed, and the barrier publishes it before `MAPD` points the ITS at it.
            crate::arch::direct_memory_access_write_barrier();
            its.run(&[map_device(device, EVENT_BITS, spare.physical_address())]);
            its.devices[slot] = Some(Device {
                id: device,
                next_event: 0,
            });
            used_spare = true;
            slot
        }
    };
    let Some(mut entry) = its.devices[slot] else {
        unreachable!("its: slot {slot} was just found or filled");
    };
    let event = entry.next_event;
    if event >= EVENTS {
        return None;
    }
    its.configure(interrupt, gicv3::ENABLED_PRIORITY, true);
    let target = its.target;
    its.run(&[
        map_translation_interrupt(device, event, interrupt, COLLECTION),
        invalidate(device, event),
        sync(target),
    ]);
    entry.next_event += 1;
    its.devices[slot] = Some(entry);
    its.next_interrupt += 1;
    Some((interrupt, event, used_spare))
}

/// **Give LPI `interrupt` priority `priority`, enabled or not.** Tests only: a test raises its LPI
/// above the timer's priority so that, with interrupts masked, the highest pending interrupt is
/// the one it is waiting for.
#[cfg(test)]
pub(crate) fn configure(interrupt: u32, priority: u8, enabled: bool) {
    let mut guard = ITS.lock();
    let its = guard.as_mut().expect("its: configure without an ITS");
    its.configure(interrupt, priority, enabled);
    let target = its.target;
    its.run(&[invalidate_all(COLLECTION), sync(target)]);
}

#[cfg(test)]
mod tests;

/// What the model checker proves of this driver: that every command carries exactly the device,
/// event, LPI, table and redistributor it was given, and that a flat table is never sized past
/// its ceiling or its ids. The register sequence of [`initialize`] and the ITS's behavior are not
/// proved; the QEMU test in `tests.rs` covers them.
#[cfg(kani)]
mod proofs {
    use super::*;

    /// **Every command names exactly what it was given, and its command number is intact.**
    ///
    /// A device id shifted into the wrong word, or an LPI's high bits spilling into the event,
    /// raises another device's interrupt or none; no QEMU test sees a device id or LPI wide
    /// enough to show it. Assumes a 256-byte-aligned table below 2^52, which a page frame is.
    ///
    /// Falsification: replayable `kernel/falsifications/drivers.interrupt_translation_service.proofs.every_command_names_exactly_what_it_was_given.patch`
    #[kani::proof]
    fn every_command_names_exactly_what_it_was_given() {
        let device: u32 = kani::any();
        let event: u32 = kani::any();
        let interrupt: u32 = kani::any();
        let collection: u16 = kani::any();
        let target: u64 = kani::any();
        let table: u64 = kani::any();
        let event_bits: u32 = kani::any();
        kani::assume(table % 256 == 0 && table < 1 << 52);
        kani::assume(target < 1 << 36);
        kani::assume((1..=32).contains(&event_bits));

        let mapd = map_device(device, event_bits, table);
        assert!(mapd[0] & 0xff == MAP_DEVICE && mapd[0] >> 32 == u64::from(device));
        assert!(mapd[1] == u64::from(event_bits - 1));
        assert!(
            mapd[2] == VALID | table,
            "MAPD carries the table entire, and V"
        );

        let mapc = map_collection(collection, target);
        assert!(mapc[0] == MAP_COLLECTION);
        assert!(mapc[2] == VALID | target << 16 | u64::from(collection));

        let mapti = map_translation_interrupt(device, event, interrupt, collection);
        assert!(mapti[0] & 0xff == MAP_TRANSLATION_INTERRUPT);
        assert!(mapti[0] >> 32 == u64::from(device));
        assert!(mapti[1] as u32 == event && (mapti[1] >> 32) as u32 == interrupt);
        assert!(mapti[2] == u64::from(collection));

        let inv = invalidate(device, event);
        assert!(inv[0] & 0xff == INVALIDATE && inv[0] >> 32 == u64::from(device));
        assert!(inv[1] == u64::from(event));

        assert!(sync(target)[2] == target << 16 && sync(target)[0] == SYNC);
    }

    /// **A flat table is at least one page, at most its ceiling, and never claims an id the ITS
    /// does not have or a byte past its pages.** A table sized past the ceiling takes memory the kernel
    /// did not mean to give; one claiming more entries than its pages hold lets the ITS write
    /// past it.
    ///
    /// Falsification: replayable `kernel/falsifications/drivers.interrupt_translation_service.proofs.a_flat_table_fits_its_pages_and_its_ceiling.patch`
    #[kani::proof]
    fn a_flat_table_fits_its_pages_and_its_ceiling() {
        let entry_bytes: u64 = kani::any();
        let id_bits: u32 = kani::any();
        let ceiling: u64 = kani::any();
        // `GITS_BASER.Entry_Size` is five bits plus one, `Devbits` five bits plus one.
        kani::assume((1..=32).contains(&entry_bytes));
        kani::assume((1..=32).contains(&id_bits));
        kani::assume((1..=DEVICE_TABLE_PAGES).contains(&ceiling));

        let (pages, entries) = flat_table(entry_bytes, id_bits, ceiling);
        assert!((1..=ceiling).contains(&pages));
        assert!(entries <= 1 << id_bits);
        assert!(entries * entry_bytes <= pages * FRAME_BYTES);
        assert!(entries >= 1);
    }
}
