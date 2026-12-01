//! **The AMD-Vi driver: AMD's IOMMU, in front of the PCIe bus.** VT-d's counterpart on an AMD
//! machine, behind the same calls the portable seam makes, which [`super::iommu`] hands over
//! whenever a unit here is up. Formats are from AMD document 48882 revision 2.62, and the interrupt
//! remapping half from revision 3.11 (April 2026); QEMU 11.1.2 is the only AMD-Vi this has run on.
//!
//! Default deny: `initialize` fills every device table entry with [`blocked_dte`] before enabling
//! the unit, and the same entry is the quarantine of §163 (where a confined device's IOMMU fault is
//! delivered). See nifeos/record:notes/amd-vi.md, which holds the design, QEMU's differences and the detail
//! of each BUGS entry.
//!
//! **Interrupt remapping** (milestone 1068 (the kernel turns interrupt remapping on where an IOMMU
//! offers it)) is on wherever the IVRS names the MADT's IO APIC in a special device entry, or the
//! MADT names none, as Linux's `check_ioapic_information` (drivers/iommu/amd/init.c, v6.18)
//! requires. Every entry's interrupt half starts as `IV` set and `IntCtl` 00b, which aborts every
//! message (Table 9). A grant gives the device a table of its own, so a message copied from another
//! device names an entry the copier's table never enabled; the IO APIC's lines go in the table of
//! its special entry's source id.

//! # BUGS
//! - QEMU confines nothing without `dma-remap=on`, writes no fault address, and drops the bus.
//! - At enable, a stale cached entry can be used until the invalidations run, as on Linux.
//! - No fault interrupt exists; only tests drain the log. QEMU logs no refused interrupt at all.
//! - Under QEMU 11.1.2 a remapped IO APIC line arrives edge-triggered (QEMU sets `trigger_mode`
//!   0), and nothing writes the IO APIC's EOI register. Silicon is unread, and a MADT override can
//!   make a legacy line level-triggered there, which would then deliver once.
//! - A quarantine keeps the device's interrupt grants; it blocks DMA only.
//! - An id inside the table that no IVRS entry lists has every interrupt aborted, and nothing says
//!   why. QEMU proves nothing for ids past the table: it reads them unbounded (`amdvi_get_dte`)
//!   from zeroed memory, so `IV` is clear and the message passes.
//! - A device keeps every interrupt entry it was granted; a regrant never frees the old one.
//! - A type 20h IVMD joins every domain but pre-attaches no device; no IVMD has ever run.
//! - Domain ids are never reused; past 65,535 attaches a boot panics.
//! - Nothing revokes a device's domain in production, and a re-attach leaks the old tables.
//! - The exclusion clear is half proved under QEMU, which ignores those registers.
//! - Two devices behind one alias cannot both work, and at most [`MAXIMUM_ALIASES`] are tracked.
//! - The root is checked against the 52-bit field, not the unit's real address width.

use machine_discovery::acpi::ivrs::{IvrsUnits, MAXIMUM_TRANSLATION_UNITS, SpecialDevice};
use pci_configuration_space::MsiTarget;

// Every message a remapping unit sees goes to the interrupt range's base with no destination,
// because the interrupt table entry holds it.
use super::interrupt_controller::LOCAL_APIC_MSI_BASE;
use crate::arch::mmu::phys_to_virt;
use crate::sync::{InterruptSafeMutualExclusionLock, rank};

// --- MMIO register offsets (section 3.3.1). ---
const DEVICE_TABLE_BASE: u64 = 0x0000;
const COMMAND_BUFFER_BASE: u64 = 0x0008;
const EVENT_LOG_BASE: u64 = 0x0010;
const CONTROL: u64 = 0x0018;
const EXCLUSION_BASE: u64 = 0x0020;
const EXCLUSION_LIMIT: u64 = 0x0028;
const EXTENDED_FEATURES: u64 = 0x0030;
const COMMAND_HEAD: u64 = 0x2000;
const COMMAND_TAIL: u64 = 0x2008;
const EVENT_HEAD: u64 = 0x2010;
const EVENT_TAIL: u64 = 0x2018;
const STATUS: u64 = 0x2020;

/// **How much of the register file this driver maps**: 16 KiB, which covers every register above
/// (the highest is `STATUS`, at `0x2020`). A unit with performance counters decodes up to 512 KiB
/// (`0x80000`); nothing here reads them. QEMU's model is exactly 16 KiB (`AMDVI_MMIO_SIZE`).
pub(crate) const REGISTER_SIZE: u64 = 0x4000;

// Control register bits this driver sets or clears (section 3.3.1, MMIO 0018h).
const CONTROL_IOMMU_EN: u64 = 1 << 0;
const CONTROL_EVENT_LOG_EN: u64 = 1 << 2;
const CONTROL_EVENT_INT_EN: u64 = 1 << 3;
const CONTROL_COM_WAIT_INT_EN: u64 = 1 << 4;
const CONTROL_CMD_BUF_EN: u64 = 1 << 12;

// Exclusion Base register bits (section 3.3.1, MMIO 0020h): `ExEn` turns the range on, for every
// device whose entry sets `EX` (Table 7, bit 103) or, with `Allow`, for every device whatever its
// entry says.
// The base and the limit (MMIO 0028h) both carry the address in bits 51:12.
const EXCLUSION_EN: u64 = 1 << 0;
const EXCLUSION_ALLOW: u64 = 1 << 1;
const EXCLUSION_ADDRESS: u64 = 0x000f_ffff_ffff_f000;

// Status register bits (section 3.3.1, MMIO 2020h).
const STATUS_EVENT_OVERFLOW: u64 = 1 << 0;
const STATUS_EVENT_LOG_RUN: u64 = 1 << 3;
const STATUS_CMD_BUF_RUN: u64 = 1 << 4;

// Extended Feature Register (MMIO 0030h): `IASup` is bit 6, `HATS` bits 11:10.
const EFR_IA_SUP: u64 = 1 << 6;
const EFR_HATS_SHIFT: u64 = 10;
/// `HATS` = 11b: QEMU writes it when host translation is off (`dma-translation=off`), and revision
/// 2.62 calls it reserved. Either way the unit cannot walk the four levels a domain here has.
const EFR_HATS_NONE: u64 = 0b11;

/// Both rings are one page: 256 entries of 16 bytes, the smallest length the hardware takes
/// (`ComLen` and `EventLen` = 1000b).
const RING_BYTES: u64 = 4096;
const RING_LEN_256: u64 = 0b1000 << 56;

// --- Device table entry, 256 bits as four qwords (section 2.2.2.1, Table 7). The DMA half this
// driver writes is built by `page_tables::AmdVi`, where Kani proves it. ---
#[cfg(test)]
const DTE_ROOT_MASK: u64 = 0x000f_ffff_ffff_f000;
const DTE_BYTES: u64 = 32;

// The interrupt half: fields of the third qword, bits 191:128 of the entry (revision 3.11, Table 7
// and Table 9). `page_tables::AmdVi` leaves the whole qword zero; this driver owns these
// fields and nothing else in it. Names: provisional (milestone 1068).
/// `IV`, bit 128: the interrupt half of the entry is valid. Clear, every message passes untouched.
const DTE_IV: u64 = 1 << 0;
/// `IntTabLen`, bits 132:129: log2 of the interrupt table's entry count. 8 is 256 entries, one per
/// vector. The constant holds the encoded field, 8 shifted into place, not the count 256.
#[doc(alias = "IntTabLen")]
const DTE_INTERRUPT_TABLE_LENGTH_256: u64 = 8 << 1;
/// `Interrupt Table Root Pointer`, bits 179:134: the table's address, 128-byte aligned.
const DTE_INTERRUPT_TABLE_ROOT: u64 = 0x000f_ffff_ffff_ffc0;
/// `IntCtl`, bits 189:188, set to 10b: fixed and arbitrated messages are remapped through the
/// table. 00b, the value with every bit clear, aborts them.
#[doc(alias = "IntCtl")]
const DTE_INTERRUPT_CONTROL_REMAP: u64 = 0b10 << 60;
const DTE_INTERRUPT_CONTROL: u64 = 0b11 << 60;
/// **Every interrupt field of the third qword**: `IV`, `IntTabLen`, `IG`, the table root (bits
/// 179:128), `InitPass`, `EIntPass`, `NMIPass` (184:186), `IntCtl`, `Lint0Pass` and `Lint1Pass`
/// (191:188). The rest of the qword (bits 181:180, reserved; 183:182, `GuestPagingMode`; 187,
/// `HPTMode`) belongs to the DMA half.
const DTE_INTERRUPT_FIELDS: u64 = 0xf70f_ffff_ffff_ffff;

/// The interrupt half of every entry nothing was granted on a unit that remaps: valid, aborting.
const DTE_INTERRUPTS_ABORTED: u64 = DTE_IV;

// The interrupt remapping table entry, 32 bits (section 2.2.5.1, Figure 15 and Table 20).
// Names: provisional (milestone 1068).
/// `RemapEn`, bit 0: the entry is in use. Clear, a message naming it is target-aborted.
#[doc(alias = "RemapEn")]
const INTERRUPT_ENTRY_REMAP_ENABLE: u32 = 1 << 0;
const INTERRUPT_ENTRY_DESTINATION_SHIFT: u32 = 8;
const INTERRUPT_ENTRY_VECTOR_SHIFT: u32 = 16;
const INTERRUPT_ENTRY_BYTES: u64 = 4;

// Command opcodes, bits 63:60 of the first qword (section 2.4).
const CMD_COMPLETION_WAIT: u64 = 0x1 << 60;
const CMD_INVALIDATE_DEVTAB_ENTRY: u64 = 0x2 << 60;
const CMD_INVALIDATE_IOMMU_PAGES: u64 = 0x3 << 60;
const CMD_INVALIDATE_IOMMU_ALL: u64 = 0x8 << 60;
/// `INVALIDATE_INTERRUPT_TABLE` (section 2.4.5): the unit forgets the interrupt table entries it
/// cached for the device id in bits 15:0. Name: provisional (milestone 1068).
const CMD_INVALIDATE_INTERRUPT_TABLE: u64 = 0x5 << 60;
/// `COMPLETION_WAIT`'s `s` bit: store the second qword at the address in the first.
const COMPLETION_WAIT_STORE: u64 = 1 << 0;
/// `INVALIDATE_IOMMU_PAGES` over a whole domain: `S` and `PDE` set, address `7_FFFF_FFFF_FFFFh`
/// (section 2.4.3's software note says exactly this invalidates everything for the domain).
const INVALIDATE_WHOLE_DOMAIN: u64 = 0x7fff_ffff_ffff_f000 | 0b011;

/// **The device table entry of a device that is confined**: valid, translating through the
/// four-level table at `root`, read and write allowed so the leaves decide, tagged `domain`
/// ([`page_tables::AmdVi::device_table_entry`], which `no_amd_vi_device_table_entry_sets_a_reserved_bit`
/// proves over every root and domain). A root the entry cannot hold is a panic, not a mask: the
/// mask that was here before provisional milestone 767 would have pointed the device at another
/// table. Every root comes from the frame allocator, so the panic is unreachable on a machine whose
/// memory ends below 2^52.
fn translating_dte(root: u64, domain: u16) -> [u64; 4] {
    page_tables::AmdVi::device_table_entry(root, domain)
        .unwrap_or_else(|| panic!("AMD-Vi domain root {root:#x} does not fit a device table entry"))
}

/// **The device table entry that denies everything**: the default for every device and §163's
/// quarantine ([`page_tables::AmdVi::blocked_device_table_entry`]). A four-level walk to `empty_root`,
/// an all-zero table, with read and write both clear; every access target-aborts and is logged.
/// This module's header says why it is not `Mode` 0. Domain 0, which no confined device is given,
/// because every blocked device shares the one root and the specification asks that devices
/// sharing a domain id share their tables.
fn blocked_dte(empty_root: u64) -> [u64; 4] {
    page_tables::AmdVi::blocked_device_table_entry(empty_root)
        .unwrap_or_else(|| panic!("AMD-Vi empty root {empty_root:#x} does not fit an entry"))
}

/// **The interrupt remapping table entry that delivers `vector` to the core whose xAPIC id is
/// `destination`**: in use, fixed delivery (`IntType` 000b), physical destination mode, no EOI
/// cycle, logged when refused. A message the device writes with this entry's index as data raises
/// exactly this vector on exactly this core, whatever else the message says. VT-d's
/// `remapped_entry` names the requester too; here the table is the requester's own, so the entry
/// does not need to. Name: provisional (milestone 1068).
const fn remapped_entry(vector: u8, destination: u8) -> u32 {
    INTERRUPT_ENTRY_REMAP_ENABLE
        | (destination as u32) << INTERRUPT_ENTRY_DESTINATION_SHIFT
        | (vector as u32) << INTERRUPT_ENTRY_VECTOR_SHIFT
}

/// **The DMA half of entry `dte`**, with its interrupt fields cleared: what [`blocked_dte`] and
/// [`translating_dte`] describe, and what decides whether a device is blocked.
const fn direct_memory_access_half(dte: [u64; 4]) -> [u64; 4] {
    [dte[0], dte[1], dte[2] & !DTE_INTERRUPT_FIELDS, dte[3]]
}

/// **The third quadword with the DMA half of `direct_memory_access` and the interrupt half of
/// `interrupts`**: what a confinement or a quarantine writes, so neither changes which
/// interrupts a device may raise. Name: provisional (milestone 1068).
const fn with_interrupt_half(direct_memory_access: u64, interrupts: u64) -> u64 {
    (direct_memory_access & !DTE_INTERRUPT_FIELDS) | (interrupts & DTE_INTERRUPT_FIELDS)
}

/// **The third quadword `old`, remapping through the 256-entry table at `table`**: `IV` set,
/// `IntCtl` 10b, no pass bit and `IG` clear, and the DMA half of `old` untouched. `table` must fit
/// the root field; [`Unit::grant_interrupt`] panics on one that does not. Name: provisional
/// (milestone 1068).
const fn remapping_through(old: u64, table: u64) -> u64 {
    (old & !DTE_INTERRUPT_FIELDS)
        | DTE_IV
        | DTE_INTERRUPT_CONTROL_REMAP
        | DTE_INTERRUPT_TABLE_LENGTH_256
        | table
}

/// Does the third quadword `q` remap through a table a grant made?
const fn has_interrupt_table(q: u64) -> bool {
    q & (DTE_IV | DTE_INTERRUPT_CONTROL) == DTE_IV | DTE_INTERRUPT_CONTROL_REMAP
        && q & DTE_INTERRUPT_TABLE_ROOT != 0
}

/// One fault, in the portable shape VT-d's driver returns.
pub use super::iommu::Fault;

/// One AMD-Vi unit this kernel brought up.
struct Unit {
    base: u64,
    /// The device table: `entries` entries of 32 bytes, physically contiguous.
    device_table: u64,
    entries: u32,
    /// The empty top-level table every blocked entry points at.
    empty_root: u64,
    /// **Does this unit remap interrupts?** `Err` says why not, for the boot line. Name:
    /// provisional (milestone 1068).
    remapping: Result<(), &'static str>,
    /// The device id the IO APIC's messages carry, when this unit is the one that sees them.
    io_apic_source: Option<u16>,
    command_ring: u64,
    /// The offset of the next command slot, as the tail register holds it.
    command_tail: u64,
    event_log: u64,
    /// One 8-byte word the unit writes on `COMPLETION_WAIT`, and the value last asked for.
    semaphore: u64,
    sequence: u64,
    /// `EFR.IASup`: the unit takes `INVALIDATE_IOMMU_ALL`.
    invalidate_all: bool,
    next_domain: u32,
    /// Set once `IommuEn` is: before that the unit reads no commands, so `attach` writes the
    /// entry alone and `initialize`'s flush covers it.
    enabled: bool,
    /// How many devices an IVMD had attached before the unit was enabled.
    reserved_devices: u32,
    /// What the firmware left in the exclusion registers, which `set_up` cleared.
    exclusion: ExclusionFound,
    /// **Which device holds each alias entry it wrote**, as (entry, device). An entry absent here
    /// that is not blocked is held by the device whose id it is. Kept because the device table
    /// cannot say who wrote an entry, and [`attach`] must refuse to hand one device's alias to
    /// another (provisional milestone 767).
    aliases: [Option<(u32, u32)>; MAXIMUM_ALIASES],
    /// **Which device was granted interrupts in each alias entry's table**, as (entry, device), the
    /// same way: an entry absent here that has a table holds the grants of the device whose id it
    /// is. Kept apart from `aliases` because a quarantine resets the DMA half and keeps the
    /// interrupt half, so it forgets the one and not the other. [`remap_message`] refuses to put
    /// one device's grant in a table another device's messages are looked up in. Name: provisional
    /// (milestone 1068).
    interrupt_aliases: [Option<(u32, u32)>; MAXIMUM_ALIASES],
}

/// How many alias entries one unit records the holder of. QEMU's machine has none in use; a client
/// AMD board has a handful of PCIe-to-PCI bridges at most. An attach that would need a slot past
/// this fails closed, like a conflict. Name: provisional.
const MAXIMUM_ALIASES: usize = 32;

// `Up` is several hundred bytes since the alias holder record (provisional milestone 767) and the
// others are a pointer at most. Boxing it would buy nothing: the slots live in one static array of
// `MAXIMUM_TRANSLATION_UNITS`, built once at boot and never moved.
#[allow(clippy::large_enum_variant)]
enum Slot {
    Absent,
    Up(Unit),
    Refused(&'static str),
}

static UNITS: InterruptSafeMutualExclusionLock<[Slot; MAXIMUM_TRANSLATION_UNITS]> =
    InterruptSafeMutualExclusionLock::new(
        rank::IOMMU,
        [const { Slot::Absent }; MAXIMUM_TRANSLATION_UNITS],
    );

/// The IVRS as [`initialize`] read it, kept so `attach` can route a device to its unit. Never held
/// at the same time as [`UNITS`].
static IVRS: InterruptSafeMutualExclusionLock<Option<IvrsUnits>> =
    InterruptSafeMutualExclusionLock::new(rank::IOMMU, None);

fn r64(base: u64, off: u64) -> u64 {
    // SAFETY: the unit's register file lies inside the direct map, mapped device-typed by
    // `mmu::map_everything` from `memory::amd_vi_regions`; these are aligned 64-bit registers.
    unsafe { core::ptr::read_volatile(phys_to_virt(base + off) as *const u64) }
}
fn w64(base: u64, off: u64, v: u64) {
    // SAFETY: as above.
    unsafe { core::ptr::write_volatile(phys_to_virt(base + off) as *mut u64, v) }
}

/// Write one device table entry, upper qwords first and the one carrying `V` last, so a unit
/// that reads it between the stores sees the old first qword with new upper halves, never a new
/// first qword with stale ones.
fn write_dte(table: u64, id: u32, dte: [u64; 4]) {
    let at = phys_to_virt(table + id as u64 * DTE_BYTES) as *mut u64;
    // SAFETY: `table` is a kernel-owned contiguous run of `entries` entries and every caller
    // checks `id < entries`; the direct map reaches it.
    unsafe {
        for i in (1..4).rev() {
            core::ptr::write_volatile(at.add(i), dte[i]);
        }
        crate::arch::direct_memory_access_write_barrier();
        core::ptr::write_volatile(at, dte[0]);
    }
}

fn read_dte(table: u64, id: u32) -> [u64; 4] {
    let at = phys_to_virt(table + id as u64 * DTE_BYTES) as *const u64;
    // SAFETY: as in `write_dte`; read only.
    unsafe { core::array::from_fn(|i| core::ptr::read_volatile(at.add(i))) }
}

fn spin_until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..10_000_000u32 {
        if done() {
            return;
        }
        core::hint::spin_loop();
    }
    panic!("AMD-Vi {what} never completed");
}

impl Unit {
    /// Queue one command. Waits for a free slot first: the ring is full when advancing the tail
    /// would make it equal the head.
    fn command(&mut self, first: u64, second: u64) {
        let next = (self.command_tail + 16) % RING_BYTES;
        let base = self.base;
        spin_until("command ring drain", || {
            r64(base, COMMAND_HEAD) & 0x7fff0 != next
        });
        let at = phys_to_virt(self.command_ring + self.command_tail) as *mut u64;
        // SAFETY: `command_ring` is a kernel-owned page and `command_tail` a 16-byte-aligned
        // offset inside it; the unit does not read a slot until the tail register passes it.
        unsafe {
            core::ptr::write_volatile(at, first);
            core::ptr::write_volatile(at.add(1), second);
        }
        // The command is in memory before the tail write that tells the unit to read it.
        crate::arch::direct_memory_access_write_barrier();
        self.command_tail = next;
        w64(self.base, COMMAND_TAIL, next);
    }

    /// **Wait until every command queued so far has finished** (section 2.4.1): a
    /// `COMPLETION_WAIT` that stores a fresh sequence number, then a bounded poll for it.
    fn sync(&mut self) {
        self.sequence += 1;
        let seq = self.sequence;
        self.command(
            CMD_COMPLETION_WAIT | (self.semaphore & 0x000f_ffff_ffff_fff8) | COMPLETION_WAIT_STORE,
            seq,
        );
        let at = phys_to_virt(self.semaphore) as *const u64;
        let base = self.base;
        spin_until("completion wait", || {
            // SAFETY: `semaphore` is a kernel-owned word the unit writes; read only.
            unsafe { core::ptr::read_volatile(at) == seq }
        });
        // A halted command processor (an ILLEGAL_COMMAND_ERROR) never stores, so a timeout above
        // panics; this checks the opposite surprise, a store with the processor stopped.
        assert_ne!(r64(base, STATUS) & STATUS_CMD_BUF_RUN, 0);
    }

    fn invalidate_entry(&mut self, id: u32) {
        self.command(CMD_INVALIDATE_DEVTAB_ENTRY | id as u64, 0);
    }

    fn invalidate_domain(&mut self, domain: u16) {
        self.command(
            CMD_INVALIDATE_IOMMU_PAGES | ((domain as u64) << 32),
            INVALIDATE_WHOLE_DOMAIN,
        );
    }

    fn domain(&mut self) -> u16 {
        assert!(
            self.next_domain <= 0xffff,
            "AMD-Vi unit {:#x} has handed out every domain id",
            self.base
        );
        let d = self.next_domain as u16;
        self.next_domain += 1;
        d
    }

    /// **Which device's DMA entry `id` translates**, or `None` when it is blocked (or past the
    /// table, where the hardware target-aborts).
    fn holder(&self, id: u32) -> Option<u32> {
        if id >= self.entries
            || direct_memory_access_half(read_dte(self.device_table, id))
                == blocked_dte(self.empty_root)
        {
            return None;
        }
        Some(
            self.aliases
                .iter()
                .flatten()
                .find(|&&(entry, _)| entry == id)
                .map_or(id, |&(_, owner)| owner),
        )
    }

    fn alias_slot_free(&self) -> bool {
        self.aliases.iter().any(Option::is_none)
    }

    /// Record that `owner` holds alias entry `entry`, replacing any earlier record of it.
    fn record_alias(&mut self, entry: u32, owner: u32) {
        self.forget_alias(entry);
        if let Some(slot) = self.aliases.iter_mut().find(|s| s.is_none()) {
            *slot = Some((entry, owner));
        }
    }

    fn forget_alias(&mut self, entry: u32) {
        for slot in self.aliases.iter_mut() {
            if matches!(slot, Some((e, _)) if *e == entry) {
                *slot = None;
            }
        }
    }

    /// **Which device's grants entry `id`'s interrupt table holds**, or `None` when it has no
    /// table yet (or is past the device table). Name: provisional (milestone 1068).
    fn interrupt_holder(&self, id: u32) -> Option<u32> {
        if id >= self.entries || !has_interrupt_table(read_dte(self.device_table, id)[2]) {
            return None;
        }
        Some(
            self.interrupt_aliases
                .iter()
                .flatten()
                .find(|&&(entry, _)| entry == id)
                .map_or(id, |&(_, owner)| owner),
        )
    }

    /// Record that `owner`'s grants are in alias entry `entry`'s table. Called only once
    /// [`remap_message`] has found a free slot or an existing record of `owner`.
    fn record_interrupt_alias(&mut self, entry: u32, owner: u32) {
        if self
            .interrupt_aliases
            .iter()
            .flatten()
            .any(|&(e, o)| e == entry && o == owner)
        {
            return;
        }
        if let Some(slot) = self.interrupt_aliases.iter_mut().find(|s| s.is_none()) {
            *slot = Some((entry, owner));
        }
    }

    /// Set entry `id` to the blocked entry and forget who held it. The caller syncs.
    fn block(&mut self, id: u32) {
        self.forget_alias(id);
        let dte = blocked_dte(self.empty_root);
        self.set_entry(id, dte);
    }

    /// Point the DMA half of device table entry `id` at `dte` and, once the unit reads commands,
    /// make it forget both the entry and every translation it cached under the entry's previous
    /// domain (section 2.4.2: `INVALIDATE_DEVTAB_ENTRY` alone leaves the translation cache). The
    /// entry's interrupt half is kept as it is, so a confinement or a quarantine never changes
    /// which interrupts the device may raise. The caller syncs. See nifeos/record:notes/amd-vi.md.
    fn set_entry(&mut self, id: u32, dte: [u64; 4]) {
        if id >= self.entries {
            return;
        }
        let old = read_dte(self.device_table, id);
        let previous = old[1] as u16;
        let mut dte = dte;
        dte[2] = with_interrupt_half(dte[2], old[2]);
        write_dte(self.device_table, id, dte);
        if self.enabled {
            self.invalidate_entry(id);
            self.invalidate_domain(previous);
        }
    }

    /// **Let device id `id` raise `vector` on the core whose xAPIC id is `destination`**, and only
    /// through entry `vector` of its own interrupt table (milestone 1068). The table is made on the
    /// first grant: a zeroed frame, every entry not in use, named in the entry's interrupt half
    /// with `IntCtl` set to remap. The entry is written first and the device table entry after, in
    /// one 64-bit store, as section 2.2.2.2 allows for the interrupt half alone; then, once the
    /// unit reads commands, it forgets the entry and the table. A grant the tables already hold
    /// writes nothing, since the IO APIC routes a line again at every acknowledgement. Returns
    /// whether it queued a command, so the caller syncs only then.
    fn grant_interrupt(&mut self, id: u32, vector: u8, destination: u8) -> bool {
        if id >= self.entries {
            return false;
        }
        let old = read_dte(self.device_table, id)[2];
        let new = if has_interrupt_table(old) {
            old
        } else {
            let table = zeroed_frames(1, "interrupt remapping table");
            assert!(
                table & !DTE_INTERRUPT_TABLE_ROOT == 0,
                "AMD-Vi interrupt table {table:#x} does not fit a device table entry"
            );
            remapping_through(old, table)
        };
        let table = new & DTE_INTERRUPT_TABLE_ROOT;
        let entry = phys_to_virt(table + u64::from(vector) * INTERRUPT_ENTRY_BYTES) as *mut u32;
        let wanted = remapped_entry(vector, destination);
        // SAFETY: `table` is a kernel-owned frame this function allocated, zeroed, for the
        // entry's table, and 256 entries of four bytes fit it; the direct map reaches it.
        if new == old && unsafe { core::ptr::read_volatile(entry) } == wanted {
            return false;
        }
        // SAFETY: as for the read above.
        unsafe { core::ptr::write_volatile(entry, wanted) };
        crate::arch::direct_memory_access_write_barrier();
        if new != old {
            let third_quadword =
                phys_to_virt(self.device_table + u64::from(id) * DTE_BYTES + 16) as *mut u64;
            // SAFETY: as in `write_dte`: `id < entries`, checked above.
            unsafe { core::ptr::write_volatile(third_quadword, new) };
            crate::arch::direct_memory_access_write_barrier();
        }
        if !self.enabled {
            return false;
        }
        if new != old {
            self.invalidate_entry(id);
        }
        self.command(CMD_INVALIDATE_INTERRUPT_TABLE | u64::from(id), 0);
        true
    }
}

fn zeroed_frames(count: usize, what: &str) -> u64 {
    crate::memory::alloc_contiguous_zeroed(count)
        .unwrap_or_else(|| panic!("no {count} frame(s) for the AMD-Vi {what}"))
        .physical_address()
}

/// **What a unit's exclusion registers held when this kernel cleared them**: the raw Exclusion Base
/// and Exclusion Range Limit (MMIO 0020h and 0028h). Only [`clear_exclusion_range`] makes one, and
/// [`Unit`] cannot be built without one, so a `set_up` that forgot to clear the range would not
/// compile. Name: provisional (provisional milestone 767 (AMD-Vi hardening before the first AMD
/// boot)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExclusionFound {
    base: u64,
    limit: u64,
}

impl ExclusionFound {
    /// Was the range in force? `ExEn` is the enable; `Allow` widens it from the devices whose entry
    /// sets `EX` (none here) to every device, and means nothing without `ExEn`.
    fn was_enabled(&self) -> bool {
        self.base & EXCLUSION_EN != 0
    }
}

impl core::fmt::Display for ExclusionFound {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.base == 0 && self.limit == 0 {
            return write!(f, "no firmware exclusion range");
        }
        write!(
            f,
            "FIRMWARE EXCLUSION RANGE {:#x}..={:#x} ({}{}) CLEARED",
            self.base & EXCLUSION_ADDRESS,
            (self.limit & EXCLUSION_ADDRESS) | 0xfff,
            if self.was_enabled() {
                "enabled"
            } else {
                "disabled"
            },
            if self.base & EXCLUSION_ALLOW != 0 {
                ", every device"
            } else {
                ""
            },
        )
    }
}

/// **Switch off the unit's exclusion range, and say what it was** (provisional milestone 767
/// (AMD-Vi hardening before the first AMD boot)).
///
/// Inside an enabled exclusion range every device's access goes to memory untranslated, whatever
/// its entry says (section 3.3.1, MMIO 0020h and 0028h), and nothing clears it at reset. Both
/// registers are zeroed, `ExEn` and `Allow` with them. A range an IVMD names is mapped into its
/// devices' domains instead, as Linux does. QEMU 11.1.1 never consults these registers, so under
/// QEMU this is proved to write them and nothing more. See nifeos/record:notes/amd-vi.md.
fn clear_exclusion_range(unit_base: u64) -> ExclusionFound {
    let found = ExclusionFound {
        base: r64(unit_base, EXCLUSION_BASE),
        limit: r64(unit_base, EXCLUSION_LIMIT),
    };
    w64(unit_base, EXCLUSION_BASE, 0);
    w64(unit_base, EXCLUSION_LIMIT, 0);
    found
}

/// **Will this driver drive unit `i`?** `Ok` holds its extended feature register; `Err` is the
/// reason the boot prints. It only reads, so [`initialize`] asks it of every unit before deciding
/// whether any remaps interrupts. Name: provisional (milestone 1068).
fn accepted(ivrs: &IvrsUnits, i: usize) -> Result<u64, &'static str> {
    let d = ivrs.units()[i];
    if d.segment != 0 {
        return Err("not on PCI segment 0, the only configuration space this kernel reads");
    }
    // The EFR is defined only when the unit says it has one (`IVinfo.EFRSup`, mirroring the
    // capability header's bit); without it, read nothing and assume the 2.62 baseline.
    let efr = if ivrs.ivinfo & 1 != 0 {
        r64(d.register_base, EXTENDED_FEATURES)
    } else {
        0
    };
    if (efr >> EFR_HATS_SHIFT) & 0b11 == EFR_HATS_NONE {
        return Err("no host address translation (EFR.HATS = 11b)");
    }
    Ok(efr)
}

/// **Does every unit remap interrupts, and which IO APIC entry takes the lines?** On only when
/// every IO APIC in `io_apic_ids` (the MADT's, in its order; `None` when it lists more than the
/// kernel kept) is named by an IVRS special device entry whose unit is in `accepted`, as Linux's
/// `check_ioapic_information` (drivers/iommu/amd/init.c, v6.18) requires of every IO APIC. A
/// machine with none remaps too. `Ok` holds the first IO APIC's entry, the one whose lines the
/// kernel routes. Name: provisional (milestone 1068).
fn io_apic_remapping(
    ivrs: &IvrsUnits,
    io_apic_ids: Option<&[u8]>,
    accepted: &[bool],
) -> Result<Option<SpecialDevice>, &'static str> {
    let Some(ids) = io_apic_ids else {
        return Err("the MADT lists more IO APICs than this kernel keeps, so not all were checked");
    };
    for &id in ids {
        let Some(d) = ivrs.io_apic(id) else {
            return Err(
                "no IVRS special device entry names an IO APIC the MADT lists, so its messages \
                 cannot be told apart",
            );
        };
        if !accepted.get(usize::from(d.unit)).copied().unwrap_or(false) {
            return Err(
                "the unit an IVRS special device entry names for an IO APIC is not up, so that IO \
                 APIC's messages would not be remapped",
            );
        }
    }
    Ok(ids.first().and_then(|&id| ivrs.io_apic(id)))
}

/// **Give one unit an all-blocked device table, a command ring and an event log**, with the unit
/// still disabled. `Err` is a unit this driver will not drive, with the reason the boot prints.
fn set_up(
    ivrs: &IvrsUnits,
    i: usize,
    remapping: Result<(), &'static str>,
) -> Result<Unit, &'static str> {
    let efr = accepted(ivrs, i)?;
    let base = ivrs.units()[i].register_base;

    // Firmware may hand over with the unit on. Turn it off before pointing it anywhere new, the
    // same reasoning VT-d's `root_up` gives for clearing `TE`; the base registers may not be
    // written while their rings run (section 3.3.1, MMIO 0008h to 0018h).
    let control = r64(base, CONTROL);
    let running = CONTROL_IOMMU_EN
        | CONTROL_EVENT_LOG_EN
        | CONTROL_CMD_BUF_EN
        | CONTROL_EVENT_INT_EN
        | CONTROL_COM_WAIT_INT_EN;
    if control & running != 0 {
        w64(base, CONTROL, control & !running);
        spin_until("disable", || {
            r64(base, STATUS) & (STATUS_CMD_BUF_RUN | STATUS_EVENT_LOG_RUN) == 0
        });
    }
    // With the unit off, before anything is pointed at it.
    let exclusion = clear_exclusion_range(base);

    // The device table covers every id the IVRS gives this unit, rounded up to a whole page; the
    // hardware target-aborts any id past its end (section 2.2.2).
    let ids = ivrs.last_device_id(i) as u64 + 1;
    let pages = (ids * DTE_BYTES).div_ceil(page_frames::FRAME_BYTES);
    let entries = (pages * page_frames::FRAME_BYTES / DTE_BYTES) as u32;
    let device_table = zeroed_frames(pages as usize, "device table");
    let empty_root = zeroed_frames(1, "blocked domain root");
    let mut blocked = blocked_dte(empty_root);
    if remapping.is_ok() {
        blocked[2] |= DTE_INTERRUPTS_ABORTED;
    }
    for id in 0..entries {
        write_dte(device_table, id, blocked);
    }
    let command_ring = zeroed_frames(1, "command ring");
    let event_log = zeroed_frames(1, "event log");
    let semaphore = zeroed_frames(1, "completion word");
    crate::arch::direct_memory_access_write_barrier();

    // `Size` is pages minus one (section 3.3.1, MMIO 0000h). Writing a ring's base resets its head and tail
    // (section 2.4; QEMU does the same in `amdvi_handle_cmdbase_write`).
    w64(base, DEVICE_TABLE_BASE, device_table | (pages - 1));
    w64(base, COMMAND_BUFFER_BASE, command_ring | RING_LEN_256);
    w64(base, COMMAND_HEAD, 0);
    w64(base, COMMAND_TAIL, 0);
    w64(base, EVENT_LOG_BASE, event_log | RING_LEN_256);
    w64(base, EVENT_HEAD, 0);
    w64(base, EVENT_TAIL, 0);

    Ok(Unit {
        base,
        device_table,
        entries,
        empty_root,
        remapping,
        io_apic_source: None,
        command_ring,
        command_tail: 0,
        event_log,
        semaphore,
        sequence: 0,
        invalidate_all: efr & EFR_IA_SUP != 0,
        // Domain 0 is the blocked domain every unconfined device shares.
        next_domain: 1,
        enabled: false,
        reserved_devices: 0,
        exclusion,
        aliases: [None; MAXIMUM_ALIASES],
        interrupt_aliases: [None; MAXIMUM_ALIASES],
    })
}

/// **Turn one unit on and empty its caches.** The command ring and the event log first, then the
/// unit, as Linux orders it (`early_enable_iommu`, from memory); the unit reads no command until
/// `IommuEn` is set, so the flush comes after.
fn enable(u: &mut Unit) {
    let control = r64(u.base, CONTROL) | CONTROL_CMD_BUF_EN | CONTROL_EVENT_LOG_EN;
    w64(u.base, CONTROL, control);
    w64(u.base, CONTROL, control | CONTROL_IOMMU_EN);
    let base = u.base;
    spin_until("enable", || {
        r64(base, STATUS) & (STATUS_CMD_BUF_RUN | STATUS_EVENT_LOG_RUN)
            == STATUS_CMD_BUF_RUN | STATUS_EVENT_LOG_RUN
    });
    u.enabled = true;

    // Every entry, by name: the specification's way to make the unit reload one, and the only
    // way QEMU's model turns a device's translation on at all (nifeos/record:notes/amd-vi.md's BUGS).
    for id in 0..u.entries {
        u.invalidate_entry(id);
        if u.remapping.is_ok() && !u.invalidate_all {
            u.command(CMD_INVALIDATE_INTERRUPT_TABLE | u64::from(id), 0);
        }
    }
    if u.invalidate_all {
        u.command(CMD_INVALIDATE_IOMMU_ALL, 0);
    } else {
        // Without `INVALIDATE_IOMMU_ALL`, every domain id firmware might have cached under.
        for domain in 0..=0xffffu16 {
            u.invalidate_domain(domain);
        }
    }
    u.sync();
}

/// **Bring every AMD-Vi unit the IVRS names up, each translating the devices it serves.** Three
/// steps, in the order VT-d's `initialize` takes and for the same reason:
///
/// 1. Every unit gets an all-blocked device table and its rings, still disabled.
/// 2. Every device an IVMD names (types 21h and 22h) is confined, through
///    [`crate::iommu::confine`] with no grant of its own, to exactly its reserved regions.
/// 3. Each unit is enabled and its caches emptied.
///
/// Interrupt remapping is decided before step 1 by [`io_apic_remapping`], from `io_apic_ids` (every
/// IO APIC the MADT lists) and the IVRS's special device entries: on in every unit or in none, the
/// same all-or-nothing Linux takes. One `amd-vi` line per unit.
///
/// Name: provisional. Spelled out under the `init` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md.
pub fn initialize(ivrs: &IvrsUnits, io_apic_ids: Option<&[u8]>) {
    record_ivrs(ivrs);
    let mut up = [false; MAXIMUM_TRANSLATION_UNITS];
    for (i, u) in up.iter_mut().enumerate().take(ivrs.units().len()) {
        *u = accepted(ivrs, i).is_ok();
    }
    let io_apic = io_apic_remapping(ivrs, io_apic_ids, &up);
    let remapping = io_apic.map(|_| ());
    {
        let mut g = UNITS.lock();
        assert!(
            g.iter().all(|s| matches!(s, Slot::Absent)),
            "AMD-Vi initialized twice"
        );
        for i in 0..ivrs.units().len() {
            g[i] = match set_up(ivrs, i, remapping) {
                Ok(u) => Slot::Up(u),
                Err(why) => Slot::Refused(why),
            };
        }
        if let Ok(Some(d)) = io_apic
            && let Some(Slot::Up(u)) = g.get_mut(d.unit as usize)
        {
            u.io_apic_source = Some(d.source);
        }
    }

    // Step 2. `confine` asks `for_each_reserved_region` for every region that names the device,
    // so a device two IVMDs name is confined once with both.
    let mut done = 0u32;
    for r in ivrs.unity_regions() {
        if r.first == 0 && r.last == 0xffff {
            continue; // type 20h: see the BUGS in the AMD-Vi note
        }
        for id in r.first..=r.last {
            if done == 256 {
                break; // a bound, not a rule: see the AMD-Vi note's BUGS on IVMDs
            }
            if let Ok(Some((i, _))) = ivrs.owner_index(id)
                && crate::iommu::confine(id as u32, &[]).is_ok()
            {
                done += 1;
                if let Slot::Up(u) = &mut UNITS.lock()[i] {
                    u.reserved_devices += 1;
                }
            }
        }
    }

    // Step 3.
    let mut g = UNITS.lock();
    for s in g.iter_mut() {
        if let Slot::Up(u) = s {
            enable(u);
        }
    }
    let n = ivrs.units().len();
    for (i, d) in ivrs.units().iter().enumerate() {
        match &g[i] {
            Slot::Up(u) => crate::println!(
                "  amd-vi      : unit {:#x} up ({} of {n}, ivhd type {:#x}), {} device table \
                 entries all blocked, translation enabled (status confirmed), {} ivmd device(s) \
                 mapped, {}, {}",
                d.register_base,
                i + 1,
                d.kind,
                u.entries,
                u.reserved_devices,
                u.exclusion,
                RemappingLine(u),
            ),
            Slot::Refused(why) => crate::println!(
                "  amd-vi      : unit {:#x} NOT up ({} of {n}): {why}; the devices it serves are \
                 not translated",
                d.register_base,
                i + 1,
            ),
            Slot::Absent => {}
        }
    }
}

/// A unit's interrupt remapping, as the boot line and the machine description say it.
struct RemappingLine<'a>(&'a Unit);

impl core::fmt::Display for RemappingLine<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match (self.0.remapping, self.0.io_apic_source) {
            (Ok(()), Some(source)) => write!(
                f,
                "interrupt remapping on (every message aborted until granted; IO APIC as \
                 {source:#06x})"
            ),
            (Ok(()), None) => write!(
                f,
                "interrupt remapping on (every message aborted until granted)"
            ),
            (Err(why), _) => write!(f, "interrupt remapping absent: {why}"),
        }
    }
}

/// Keep a copy of the IVRS for the lookups after boot. A function of its own so the copy has its
/// own frame: made inside [`initialize`], it adds whole-table temporaries to a frame that already
/// holds the table's reference.
#[inline(never)]
fn record_ivrs(ivrs: &IvrsUnits) {
    *IVRS.lock() = Some(*ivrs);
}

/// Is any AMD-Vi unit up?
pub fn is_active() -> bool {
    UNITS.lock().iter().any(|s| matches!(s, Slot::Up(_)))
}

/// **Does every AMD-Vi unit that is up remap interrupts?** `None` when none is up. VT-d's
/// [`super::iommu::interrupt_remapping_enabled`] hands over here. Name: provisional (milestone
/// 1068).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn interrupt_remapping_enabled() -> Option<bool> {
    let g = UNITS.lock();
    let mut any = false;
    let mut all = true;
    for s in g.iter() {
        if let Slot::Up(u) = s {
            any = true;
            all &= u.remapping.is_ok();
        }
    }
    any.then_some(all)
}

/// **The message requester `rid` must write to deliver `vector` to the core whose xAPIC id is
/// `destination`** (milestone 1068): `0xfee0_0000` with the vector as data, granted in the
/// interrupt table of every entry [`entries_of`] names, so the unit finds it whichever id the
/// message arrives under. `Ok(None)` is a requester no remapping unit serves, whose messages no
/// unit remaps, so the caller writes the compatibility format. VT-d's
/// [`super::iommu::remap_message`] hands over here. Name: provisional (milestone 1068).
///
/// `Err`, printed in capitals, is a grant that would put `rid`'s vector in a table another sender's
/// messages are looked up in, so that sender could raise it: an id the IVRS names for an IO APIC
/// or a timer, or an entry whose DMA or interrupt table another device holds (two devices behind
/// one bridge alias), the same refusal [`attach`] makes. It is also `Err` when no slot is left to
/// record the alias's holder.
pub(crate) fn remap_message(
    rid: u32,
    vector: u8,
    destination: u8,
) -> Result<Option<MsiTarget>, &'static str> {
    // All before the lock: they take `IVRS`, which shares its rank.
    let Some(i) = owner_index(rid) else {
        return Ok(None);
    };
    let (own, alias) = entries_of(rid);
    let ids = [Some(own), alias];
    let special = ids
        .into_iter()
        .flatten()
        .find(|&x| names_a_special_device(x));
    let mut g = UNITS.lock();
    let Slot::Up(u) = &mut g[i] else {
        return Ok(None);
    };
    if u.remapping.is_err() {
        return Ok(None);
    }
    let conflict = ids.into_iter().flatten().find_map(|x| {
        u.holder(x)
            .filter(|&h| h != rid)
            .or_else(|| u.interrupt_holder(x).filter(|&h| h != rid))
            .map(|h| (x, h))
    });
    let out_of_slots = alias.is_some_and(|a| {
        u.interrupt_holder(a) != Some(rid) && !u.interrupt_aliases.iter().any(Option::is_none)
    });
    if special.is_some() || conflict.is_some() || out_of_slots {
        drop(g);
        return Err(match (special, conflict) {
            (Some(shared), _) => {
                crate::println!(
                    "  amd-vi      : DEVICE {rid:#06x} REACHES THE UNIT AS {shared:#06x}, AN ID \
                     THE IVRS NAMES FOR AN IO APIC OR A TIMER, so it gets NO INTERRUPT (fail \
                     closed)"
                );
                "its messages carry an id the IVRS names for an IO APIC or a timer"
            }
            (None, Some((shared, other))) => {
                crate::println!(
                    "  amd-vi      : DEVICES {rid:#06x} AND {other:#06x} BOTH REACH THE UNIT AS \
                     {shared:#06x}; one interrupt table would serve both, so {rid:#06x} gets NO \
                     INTERRUPT (fail closed)"
                );
                "another device's messages are looked up in the same interrupt table"
            }
            (None, None) => {
                crate::println!(
                    "  amd-vi      : NO SLOT TO RECORD {rid:#06x}'s INTERRUPT ALIAS \
                     ({MAXIMUM_ALIASES} in use), so it gets NO INTERRUPT (fail closed)"
                );
                "no slot is left to record who holds the alias's interrupt table"
            }
        });
    }
    let mut queued = false;
    for x in ids.into_iter().flatten() {
        queued |= u.grant_interrupt(x, vector, destination);
    }
    if let Some(a) = alias {
        u.record_interrupt_alias(a, rid);
    }
    if queued {
        u.sync();
    }
    Ok(Some(MsiTarget {
        message_address: LOCAL_APIC_MSI_BASE,
        data: u32::from(vector),
    }))
}

/// **Does the IVRS name id `id` for an IO APIC or a timer?** Its messages are looked up in that
/// table, so no PCI function's grant may go there. Name: provisional (milestone 1068).
fn names_a_special_device(id: u32) -> bool {
    IVRS.lock().as_ref().is_some_and(|ivrs| {
        ivrs.special_devices()
            .iter()
            .any(|d| u32::from(d.source) == id)
    })
}

/// **The IO APIC redirection entry that delivers `vector` to xAPIC id `destination`**, with the
/// line's polarity and trigger mode (milestone 1068). The entry is in the compatibility format,
/// since AMD-Vi has no other: the IO APIC sends its vector as the message data, and the unit looks
/// it up in the table of the IO APIC's source id, where this grants it. The destination in the
/// entry is what the remapping entry says, and the unit ignores it. `Ok(None)` is a machine where
/// no unit remaps the IO APIC's messages. VT-d's [`super::iommu::remap_io_apic_line`] hands over
/// here. Name: provisional (milestone 1068).
pub(crate) fn remap_io_apic_line(
    vector: u8,
    destination: u8,
    active_low: bool,
    level: bool,
) -> Result<Option<u64>, &'static str> {
    let mut g = UNITS.lock();
    for s in g.iter_mut() {
        let Slot::Up(u) = s else { continue };
        let (Ok(()), Some(source)) = (u.remapping, u.io_apic_source) else {
            continue;
        };
        if u.grant_interrupt(u32::from(source), vector, destination) {
            u.sync();
        }
        return Ok(Some(
            u64::from(vector)
                | u64::from(active_low) << 13
                | u64::from(level) << 15
                | u64::from(destination) << 56,
        ));
    }
    Ok(None)
}

/// The unit that serves `rid`, when it is one this kernel brought up.
fn owner_index(rid: u32) -> Option<usize> {
    // Asked under the lock, through a reference: `owner_index` only reads the recorded table, and
    // copying the whole table out for one lookup costs several copies of it in an unoptimised frame.
    let guard = IVRS.lock();
    match guard.as_ref()?.owner_index(rid as u16) {
        Ok(Some((i, _))) => Some(i),
        _ => None,
    }
}

/// **Every device table entry device `rid`'s DMA can arrive under**: its own and, when an IVRS
/// alias entry covers it, the source id its transactions actually carry (section 5.2.2.1's alias
/// entries, types 42h and 43h). The second is `None` when there is no alias.
fn entries_of(rid: u32) -> (u32, Option<u32>) {
    let source = match *IVRS.lock() {
        Some(ivrs) => ivrs.source_id(rid as u16) as u32,
        None => rid,
    };
    (rid, (source != rid).then_some(source))
}

/// **Confine device `rid` to the domain rooted at `root`** (an [`page_tables::x86_64::AmdVi`] table
/// the portable seam built), in the unit the IVRS says serves it, and make that unit forget what
/// it cached. It writes every entry [`entries_of`] names: the device's own and its alias's, where a
/// device behind a PCIe-to-PCI bridge is translated. A device no unit serves gets no entry.
///
/// An alias already held by another device is never shared (provisional milestone 767 (AMD-Vi
/// hardening before the first AMD boot)): the attach fails closed, setting every entry either
/// device's DMA arrives under to the blocked entry, and the boot prints the pair in capitals.
pub fn attach(rid: u32, root: u64) {
    let Some(i) = owner_index(rid) else {
        return;
    };
    let (own, alias) = entries_of(rid);
    let mut g = UNITS.lock();
    let Slot::Up(u) = &mut g[i] else {
        return;
    };
    let ids = [Some(own), alias];
    let conflict = ids
        .into_iter()
        .flatten()
        .find_map(|x| u.holder(x).filter(|&h| h != rid).map(|h| (x, h)));
    // A new alias needs a slot to record its holder in; without one, fail closed as for a conflict.
    let out_of_slots = alias.is_some_and(|a| u.holder(a) != Some(rid) && !u.alias_slot_free());
    if conflict.is_some() || out_of_slots {
        for x in ids.into_iter().flatten() {
            u.block(x);
        }
        if u.enabled {
            u.sync();
        }
        drop(g);
        match conflict {
            Some((shared, other)) => crate::println!(
                "  amd-vi      : DEVICES {rid:#06x} AND {other:#06x} BOTH REACH THE UNIT AS \
                 {shared:#06x}; they cannot be confined apart, so every entry of {rid:#06x} is \
                 BLOCKED (fail closed)"
            ),
            None => crate::println!(
                "  amd-vi      : NO SLOT TO RECORD {rid:#06x}'s ALIAS ({MAXIMUM_ALIASES} in use), \
                so \
                 every entry of {rid:#06x} is BLOCKED (fail closed)"
            ),
        }
        return;
    }
    let domain = u.domain();
    let dte = translating_dte(root, domain);
    for x in ids.into_iter().flatten() {
        u.set_entry(x, dte);
    }
    if let Some(a) = alias {
        u.record_alias(a, rid);
    }
    if u.enabled {
        u.sync();
    }
}

/// **Switch device `rid` to the blocked entry** (§163's quarantine; milestone 102 is its caller).
/// Every entry the device's DMA can arrive under is reset, its alias's included (provisional
/// milestone 767): a quarantine that left the alias translating left the DMA of a device behind a
/// bridge exactly where it was. If another device shares the alias, it loses its DMA too, which is
/// unavoidable: the unit cannot tell the two apart.
///
/// A quarantine keeps the device's interrupt grants (milestone 1068): [`Unit::set_entry`] leaves
/// the interrupt half as it was, so the device can still raise the vectors it was granted, and
/// only those.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn quarantine(rid: u32) {
    let Some(i) = owner_index(rid) else {
        return;
    };
    let (own, alias) = entries_of(rid);
    let mut g = UNITS.lock();
    let Slot::Up(u) = &mut g[i] else {
        return;
    };
    for x in [Some(own), alias].into_iter().flatten() {
        u.block(x);
    }
    if u.enabled {
        u.sync();
    }
}

/// **Every IVMD the firmware declared for `rid`**, as regions its domain must also map.
pub(crate) fn for_each_reserved_region(
    rid: u32,
    each: &mut dyn FnMut(page_tables::domain::DirectMemoryAccessRegion),
) {
    let Some(ivrs) = *IVRS.lock() else {
        return;
    };
    ivrs.unity_for(rid as u16, &mut |r| {
        each(page_tables::domain::DirectMemoryAccessRegion {
            base: r.base,
            size: r.size,
            writable: r.device_may_write(),
        });
    });
}

/// **Which unit, if any, translates `rid`, and why?** The same answer VT-d's `scope_of` gives,
/// from the IVRS's device ids rather than the DMAR's paths.
pub(crate) fn scope_of(rid: u32) -> crate::iommu::Scope {
    use crate::iommu::Scope;
    let mut up = [None; MAXIMUM_TRANSLATION_UNITS];
    let mut translating = None;
    for (i, s) in UNITS.lock().iter().enumerate() {
        if let Slot::Up(u) = s {
            up[i] = Some(u.base);
            translating.get_or_insert(u.base);
        }
    }
    let Some(translating) = translating else {
        return Scope::NoIommu;
    };
    let Some(ivrs) = *IVRS.lock() else {
        return Scope::Unknown { translating };
    };
    match ivrs.owner_index(rid as u16) {
        Ok(Some((i, how))) => match up[i] {
            Some(unit) => Scope::Owned { unit, how },
            None => Scope::Elsewhere {
                translating,
                owner: Some(ivrs.units()[i].register_base),
            },
        },
        Ok(None) => Scope::Elsewhere {
            translating,
            owner: None,
        },
        Err(()) => Scope::Unknown { translating },
    }
}

/// **Pop one event, if any unit logged one** (section 2.5). The record's device id, its event
/// code (bits 63:60 of the first qword; 2 is `IO_PAGE_FAULT`) and its address. An overflowed log
/// records nothing until software clears `EventOverflow` and restarts logging (section 3.3.1,
/// status register), so that happens here first, as VT-d's `take_fault` clears `PFO`.
pub fn take_fault() -> Option<Fault> {
    let g = UNITS.lock();
    for slot in g.iter() {
        let Slot::Up(u) = slot else { continue };
        if r64(u.base, STATUS) & STATUS_EVENT_OVERFLOW != 0 {
            w64(u.base, STATUS, STATUS_EVENT_OVERFLOW);
            let control = r64(u.base, CONTROL);
            w64(u.base, CONTROL, control & !CONTROL_EVENT_LOG_EN);
            w64(u.base, CONTROL, control | CONTROL_EVENT_LOG_EN);
        }
        let head = r64(u.base, EVENT_HEAD) & 0x7fff0;
        if head == r64(u.base, EVENT_TAIL) & 0x7fff0 {
            continue;
        }
        let at = phys_to_virt(u.event_log + head) as *const u64;
        // SAFETY: `event_log` is a kernel-owned page and `head` a 16-byte offset inside it, behind
        // the tail the unit has published.
        let (first, address) = unsafe {
            (
                core::ptr::read_volatile(at),
                core::ptr::read_volatile(at.add(1)),
            )
        };
        w64(u.base, EVENT_HEAD, (head + 16) % RING_BYTES);
        return Some(Fault {
            rid: (first & 0xffff) as u32,
            code: (first >> 60) as u32,
            // A zero address is QEMU 11.1.1's model writing none (see `Fault::addr`); a real fault
            // at device address 0 is reported as unknown with it, which no test aims at.
            addr: (address != 0).then_some(address & !0xfff),
        });
    }
    None
}

/// **This machine's AMD-Vi, for the machine description.** `true` when there was a unit to
/// describe, so VT-d's `print_summary` knows not to print its own "none".
#[cfg_attr(
    any(test, feature = "system_tests", feature = "bench"),
    allow(dead_code)
)]
pub(crate) fn print_summary() -> bool {
    let g = UNITS.lock();
    let mut any = false;
    for s in g.iter() {
        match s {
            Slot::Up(u) => {
                any = true;
                crate::println!(
                    "  iommu            : AMD-Vi unit at {:#018x}, device table default-deny, \
                     translating, {}",
                    u.base,
                    RemappingLine(u),
                );
            }
            Slot::Refused(why) => {
                any = true;
                crate::println!("  iommu            : AMD-Vi unit refused: {why}");
            }
            Slot::Absent => {}
        }
    }
    any
}

/// Bench diagnostic, the AMD-Vi side of VT-d's `print_faults`: the unit's status, the entry for
/// `rid`, and how many events are waiting. Clears nothing.
#[cfg(feature = "disk_throughput")]
pub(crate) fn print_faults(rid: u32) {
    let owner = owner_index(rid);
    let g = UNITS.lock();
    let Some(Slot::Up(u)) = owner.map(|i| &g[i]) else {
        crate::println!("diag amd-vi no running unit serves {rid:#06x}");
        return;
    };
    let head = r64(u.base, EVENT_HEAD);
    let tail = r64(u.base, EVENT_TAIL);
    crate::println!(
        "diag amd-vi {:#x} control {:#x} status {:#x} events {}",
        u.base,
        r64(u.base, CONTROL),
        r64(u.base, STATUS),
        ((tail + RING_BYTES - head) % RING_BYTES) / 16,
    );
    if rid < u.entries {
        let e = read_dte(u.device_table, rid);
        crate::println!(
            "diag amd-vi dte[{rid:#06x}] {:#x} {:#x} {:#x} {:#x}",
            e[0],
            e[1],
            e[2],
            e[3]
        );
    }
}

#[cfg(test)]
mod tests {
    //! What a boot on an AMD-Vi machine can say about the unit itself. The confinement claim (a
    //! device's DMA outside its grant is refused) is the escape tests', which run on the same
    //! machine: `virtual_io::tests` and `system_tests`' NVMe test.

    use super::*;
    use crate::arch::x86_64::iommu::tests::{
        read_message, vector_pends_within_wait, write_message,
    };

    /// **The DMA half of device table entry `id`**, which is what every confinement test below
    /// compares: the interrupt half belongs to milestone 1068's tests, which read it with
    /// `super::read_dte`.
    fn read_dte(table: u64, id: u32) -> [u64; 4] {
        direct_memory_access_half(super::read_dte(table, id))
    }

    /// **Every unit the IVRS names is translating, with both rings running**, read back from the
    /// unit's own status register rather than from what this driver wrote.
    #[test_case]
    fn every_unit_the_ivrs_names_is_translating() {
        let Some(ivrs) = *IVRS.lock() else {
            crate::testing::skip!("this machine's ACPI names no IVRS, so there is no unit to ask");
        };
        let g = UNITS.lock();
        for (i, d) in ivrs.units().iter().enumerate() {
            match &g[i] {
                Slot::Up(u) => {
                    assert_ne!(r64(u.base, CONTROL) & CONTROL_IOMMU_EN, 0);
                    let s = r64(u.base, STATUS);
                    assert_eq!(
                        s & (STATUS_CMD_BUF_RUN | STATUS_EVENT_LOG_RUN),
                        STATUS_CMD_BUF_RUN | STATUS_EVENT_LOG_RUN,
                        "unit {:#x} status {s:#x}: a ring is not running",
                        u.base
                    );
                }
                Slot::Refused(why) => panic!("unit {:#x} was refused: {why}", d.register_base),
                Slot::Absent => panic!("unit {:#x} was never brought up", d.register_base),
            }
        }
    }

    /// **A device nobody confined has the blocked entry**: the IOMMU's own function, which the
    /// IVRS names and nothing ever attaches. This is the default-deny half of the claim, read
    /// from the table the unit walks.
    #[test_case]
    fn a_device_nobody_confined_is_blocked() {
        let Some(ivrs) = *IVRS.lock() else {
            crate::testing::skip!("this machine's ACPI names no IVRS");
        };
        let g = UNITS.lock();
        for (i, d) in ivrs.units().iter().enumerate() {
            let Slot::Up(u) = &g[i] else { continue };
            let id = d.device_id as u32;
            assert!(
                id < u.entries,
                "the unit's own id {id:#x} is past its table"
            );
            assert_eq!(read_dte(u.device_table, id), blocked_dte(u.empty_root));
        }
    }

    /// **A device no unit serves gets no entry anywhere** (the VT-d test's twin). Device id
    /// `0xfe00` is on a bus QEMU's runner never populates, and past the table QEMU's IVRS sizes.
    #[test_case]
    fn a_device_no_unit_serves_gets_no_entry() {
        match scope_of(0xfe00) {
            crate::iommu::Scope::Elsewhere { owner: None, .. } => {}
            crate::iommu::Scope::NoIommu => crate::testing::skip!("no AMD-Vi unit is up"),
            _ => crate::testing::skip!("device 0xfe00 has an owner on this IVRS"),
        }
        let root = zeroed_frames(1, "test domain root");
        attach(0xfe00, root);
        for s in UNITS.lock().iter() {
            let Slot::Up(u) = s else { continue };
            if 0xfe00 < u.entries {
                assert_eq!(read_dte(u.device_table, 0xfe00), blocked_dte(u.empty_root));
            }
        }
    }

    /// **Interrupt remapping is on wherever it is offered, and absent everywhere else**
    /// (milestone 1068; VT-d's test of the same name). Offered is an IVRS special device entry
    /// naming the MADT's IO APIC, which QEMU writes exactly when `intremap` is on. Where it is on,
    /// every entry has `IV` set and none lets a message pass untouched (`IntCtl` is abort or
    /// remap, never pass), so a device no grant names can raise nothing. Where it is absent, no
    /// entry sets `IV`, because QEMU's model refuses even a valid entry with `intremap` off. On the
    /// default AMD-Vi runner it is offered, so a unit that stayed off fails rather than passing as
    /// "not offered"; under `NIFE_INTREMAP=off` the same test checks the other half.
    #[test_case]
    fn interrupt_remapping_is_on_wherever_it_is_offered() {
        let Some(ivrs) = *IVRS.lock() else {
            crate::testing::skip!("this machine's ACPI names no IVRS, so there is no unit to ask");
        };
        let offered = ivrs
            .special_devices()
            .iter()
            .any(|d| d.variety == machine_discovery::acpi::ivrs::SpecialDevice::IO_APIC);
        let g = UNITS.lock();
        for s in g.iter() {
            let Slot::Up(u) = s else { continue };
            assert_eq!(
                u.remapping.is_ok(),
                offered,
                "unit {:#x}: remapping {:?}, and the IVRS {} the IO APIC",
                u.base,
                u.remapping,
                if offered { "names" } else { "does not name" },
            );
            for id in 0..u.entries {
                let third_quadword = super::read_dte(u.device_table, id)[2];
                if offered {
                    assert_ne!(
                        third_quadword & DTE_IV,
                        0,
                        "unit {:#x} entry {id:#x} has IV clear",
                        u.base
                    );
                    assert_ne!(
                        third_quadword & DTE_INTERRUPT_CONTROL,
                        0b01 << 60,
                        "unit {:#x} entry {id:#x} passes every message",
                        u.base
                    );
                } else {
                    assert_eq!(
                        third_quadword & DTE_IV,
                        0,
                        "unit {:#x} entry {id:#x} has IV set",
                        u.base
                    );
                }
            }
        }
        if offered {
            assert!(
                g.iter()
                    .any(|s| matches!(s, Slot::Up(u) if u.io_apic_source.is_some())),
                "the IVRS names the IO APIC and no unit took its source id"
            );
        }
    }

    /// **A granted message is looked up in its requester's own table** (milestone 1068). A grant
    /// for the first PCI disk gives the message `0xfee0_0000` with the vector as data, and the
    /// disk's device table entry then remaps through a 256-entry table whose entry at that vector
    /// is in use and names the vector and the destination.
    #[test_case]
    fn a_granted_message_is_looked_up_in_its_requesters_own_table() {
        if interrupt_remapping_enabled() != Some(true) {
            crate::testing::skip!("no AMD-Vi unit remaps interrupts on this machine");
        }
        let Some(d) = crate::pci::find_block_device() else {
            crate::testing::skip!("no PCI disk to grant a message to");
        };
        let vector = 0xc3;
        let target = remap_message(d.rid, vector, 0)
            .expect("a table has an entry for every vector")
            .expect("the disk's unit remaps, so its message is remapped");
        assert_eq!(
            (target.message_address, target.data),
            (LOCAL_APIC_MSI_BASE, u32::from(vector))
        );
        let (table, _) = table_of(d.rid);
        let third_quadword = super::read_dte(table, d.rid)[2];
        assert_eq!(
            third_quadword & (DTE_IV | DTE_INTERRUPT_CONTROL | 0b1111 << 1),
            DTE_IV | DTE_INTERRUPT_CONTROL_REMAP | DTE_INTERRUPT_TABLE_LENGTH_256,
            "the disk's entry does not remap through a 256-entry table: {third_quadword:#x}"
        );
        let root = third_quadword & DTE_INTERRUPT_TABLE_ROOT;
        assert_ne!(root, 0);
        // SAFETY: `root` is the table `grant_interrupt` allocated, a whole frame the direct map
        // reaches, and entry 0xc3 of four bytes is inside it.
        let entry = unsafe {
            core::ptr::read_volatile(
                phys_to_virt(root + u64::from(vector) * INTERRUPT_ENTRY_BYTES) as *const u32,
            )
        };
        assert_eq!(entry, remapped_entry(vector, 0));
    }

    /// **Quarantine is the blocked entry, and it takes effect**: a device is attached, then
    /// quarantined, and its entry reads as the default. Run on the IOMMU's own function, which no
    /// driver owns, so the boot loses nothing.
    #[test_case]
    fn quarantine_restores_the_blocked_entry() {
        let Some(ivrs) = *IVRS.lock() else {
            crate::testing::skip!("this machine's ACPI names no IVRS");
        };
        let id = ivrs.units()[0].device_id as u32;
        let root = zeroed_frames(1, "test domain root");
        attach(id, root);
        {
            let g = UNITS.lock();
            let Slot::Up(u) = &g[0] else { return };
            assert_eq!(read_dte(u.device_table, id)[0] & DTE_ROOT_MASK, root);
        }
        quarantine(id);
        let g = UNITS.lock();
        let Slot::Up(u) = &g[0] else { return };
        assert_eq!(read_dte(u.device_table, id), blocked_dte(u.empty_root));
    }

    /// Two device ids an IVRS alias range covers, and the source id both carry: the first two ids
    /// of the first alias range with room for two. On the `NIFE_IOMMU=amd` machine that is the
    /// runner's empty `pci-bridge`'s secondary bus, aliased to the bridge.
    fn an_alias_pair() -> Option<(u32, u32, u32)> {
        let ivrs = (*IVRS.lock())?;
        let r = ivrs
            .ranges()
            .iter()
            .find(|r| !r.all && r.alias.is_some() && r.first < r.last)?;
        Some((r.first as u32, r.first as u32 + 1, r.alias? as u32))
    }

    /// The unit `rid` belongs to, its table and the root a blocked entry points at.
    fn table_of(rid: u32) -> (u64, u64) {
        let i = owner_index(rid).expect("no unit serves the alias range");
        let g = UNITS.lock();
        let Slot::Up(u) = &g[i] else {
            panic!("the unit serving {rid:#x} is not up")
        };
        (u.device_table, u.empty_root)
    }

    /// **Two devices behind one alias never share a domain** (provisional milestone 767). The
    /// first confined behind the bridge gets the alias entry; the second cannot be confined apart
    /// from it, so the alias is blocked rather than handed over, and neither root is left in it.
    /// Before 767 the second attach silently moved the first device's DMA into its own domain. Run
    /// on ids nothing occupies (the runner's bridge is empty), so no device loses DMA.
    ///
    /// Falsification: replayable `kernel/falsifications/arch.x86_64.amd_vi.tests.two_devices_behind_one_alias_never_share_a_domain.patch`
    #[test_case]
    fn two_devices_behind_one_alias_never_share_a_domain() {
        let Some((first, second, alias)) = an_alias_pair() else {
            crate::testing::skip!("no IVRS alias range here (the AMD-Vi runner adds a pci-bridge)");
        };
        let (table, empty) = table_of(first);
        let (a, b) = (
            zeroed_frames(1, "test root a"),
            zeroed_frames(1, "test root b"),
        );
        attach(first, a);
        assert_eq!(
            read_dte(table, alias)[0] & DTE_ROOT_MASK,
            a,
            "the alias is not the first's"
        );
        attach(second, b);
        let held = read_dte(table, alias);
        assert_ne!(
            held[0] & DTE_ROOT_MASK,
            b,
            "the second device took the first's alias"
        );
        assert_eq!(
            held,
            blocked_dte(empty),
            "a shared alias was left translating"
        );
        assert_eq!(read_dte(table, second), blocked_dte(empty));
        quarantine(first);
        quarantine(second);
    }

    /// **A quarantine resets the alias as well as the device's own entry** (provisional milestone
    /// 767), and confining the same device again takes its alias back rather than reading as a
    /// conflict with itself.
    ///
    /// Falsification: replayable `kernel/falsifications/arch.x86_64.amd_vi.tests.a_quarantine_blocks_the_alias_too.patch`
    #[test_case]
    fn a_quarantine_blocks_the_alias_too() {
        let Some((first, _, alias)) = an_alias_pair() else {
            crate::testing::skip!("no IVRS alias range here (the AMD-Vi runner adds a pci-bridge)");
        };
        let (table, empty) = table_of(first);
        let (a, b) = (
            zeroed_frames(1, "test root a"),
            zeroed_frames(1, "test root b"),
        );
        attach(first, a);
        attach(first, b);
        assert_eq!(
            read_dte(table, alias)[0] & DTE_ROOT_MASK,
            b,
            "a second confine of the same device lost its own alias"
        );
        quarantine(first);
        assert_eq!(read_dte(table, first), blocked_dte(empty));
        assert_eq!(
            read_dte(table, alias),
            blocked_dte(empty),
            "the quarantined device's alias still translates"
        );
    }

    /// The interrupt table entry `vector` of device table entry `id`, or `None` when the entry
    /// has no table.
    fn interrupt_entry(table: u64, id: u32, vector: u8) -> Option<u32> {
        let root = super::read_dte(table, id)[2] & DTE_INTERRUPT_TABLE_ROOT;
        // SAFETY: a nonzero root is a table `grant_interrupt` allocated, a whole frame the direct
        // map reaches, and 256 entries of four bytes fit it.
        (root != 0).then(|| unsafe {
            core::ptr::read_volatile(
                phys_to_virt(root + u64::from(vector) * INTERRUPT_ENTRY_BYTES) as *const u32,
            )
        })
    }

    /// **Two devices behind one alias never share an interrupt table** (milestone 1068). The
    /// unit looks both devices' messages up in the alias entry's table, so a grant there for one
    /// is a vector the other can raise. The second grant is refused both when the first device
    /// holds the alias's DMA (an attach) and when it holds the alias's interrupt table (a grant),
    /// and the alias's table never gains the second's vector. Run on ids nothing occupies (the
    /// runner's bridge is empty), so no device loses an interrupt.
    ///
    /// Falsification: replayable `kernel/falsifications/arch.x86_64.amd_vi.tests.two_devices_behind_one_alias_never_share_an_interrupt_table.patch`
    #[test_case]
    fn two_devices_behind_one_alias_never_share_an_interrupt_table() {
        if interrupt_remapping_enabled() != Some(true) {
            crate::testing::skip!("no AMD-Vi unit remaps interrupts on this machine");
        }
        let Some((first, second, alias)) = an_alias_pair() else {
            crate::testing::skip!("no IVRS alias range here (the AMD-Vi runner adds a pci-bridge)");
        };
        let (table, _) = table_of(first);
        let (first_vector, second_vector) = (0xc4, 0xc5);

        attach(first, zeroed_frames(1, "test root"));
        assert!(
            remap_message(second, second_vector, 0).is_err(),
            "the second device was granted a vector in the alias whose DMA the first holds"
        );
        quarantine(first);

        remap_message(first, first_vector, 0)
            .expect("the first device behind the alias was refused")
            .expect("the alias's unit remaps, so the message is remapped");
        assert_eq!(
            interrupt_entry(table, alias, first_vector),
            Some(remapped_entry(first_vector, 0)),
            "the first device's grant is not in the alias's table"
        );
        assert!(
            remap_message(second, second_vector, 0).is_err(),
            "the second device was granted a vector in the alias table the first holds"
        );
        assert_eq!(
            interrupt_entry(table, alias, second_vector),
            Some(0),
            "the second device's vector is in the table the first device's messages use"
        );
    }

    /// **No PCI function is granted a vector under an id the IVRS names for an IO APIC or a
    /// timer** (milestone 1068). Those ids' tables hold the lines the kernel routes; a function
    /// whose messages carried one would raise them. Every special device entry's id is asked for,
    /// and each grant is refused with its table entry left as it was.
    ///
    /// Falsification: replayable `kernel/falsifications/arch.x86_64.amd_vi.tests.an_io_apic_source_id_is_never_granted_to_a_device.patch`
    #[test_case]
    fn an_io_apic_source_id_is_never_granted_to_a_device() {
        if interrupt_remapping_enabled() != Some(true) {
            crate::testing::skip!("no AMD-Vi unit remaps interrupts on this machine");
        }
        let Some(ivrs) = *IVRS.lock() else {
            crate::testing::skip!("this machine's ACPI names no IVRS");
        };
        let vector = 0xc6;
        let mut asked = 0;
        for d in ivrs.special_devices() {
            let source = u32::from(d.source);
            let Some(i) = owner_index(source) else {
                continue;
            };
            let table = match &UNITS.lock()[i] {
                Slot::Up(u) => u.device_table,
                _ => continue,
            };
            let before = interrupt_entry(table, source, vector);
            assert!(
                remap_message(source, vector, 0).is_err(),
                "a device was granted a vector under {source:#06x}, the id of special device \
                 {} (variety {})",
                d.handle,
                d.variety,
            );
            assert_eq!(interrupt_entry(table, source, vector), before);
            asked += 1;
        }
        if asked == 0 {
            crate::testing::skip!("no special device entry names an id a unit here serves");
        }
    }

    /// **Remapping is on only when every IO APIC is named by a unit that is up** (milestone
    /// 1068), the all-or-nothing of Linux's `check_ioapic_information`. Asked of this machine's
    /// own IVRS with made-up MADTs: its IO APIC alone remaps; a second IO APIC no entry names, its
    /// unit refused, or a MADT with more IO APICs than were kept each turn it off; no IO APIC at
    /// all remaps with no line to route.
    ///
    /// Falsification: replayable `kernel/falsifications/arch.x86_64.amd_vi.tests.every_io_apic_must_be_named_by_a_unit_that_is_up.patch`
    #[test_case]
    fn every_io_apic_must_be_named_by_a_unit_that_is_up() {
        let Some(ivrs) = *IVRS.lock() else {
            crate::testing::skip!("this machine's ACPI names no IVRS");
        };
        let Some(named) = ivrs
            .special_devices()
            .iter()
            .find(|d| d.variety == SpecialDevice::IO_APIC)
            .copied()
        else {
            crate::testing::skip!("no IVRS special device entry names an IO APIC here");
        };
        let unnamed = (0..=u8::MAX)
            .find(|&id| ivrs.io_apic(id).is_none())
            .expect("every IO APIC id is named");
        let up = [true; MAXIMUM_TRANSLATION_UNITS];
        let mut refused = up;
        refused[usize::from(named.unit)] = false;

        assert_eq!(
            io_apic_remapping(&ivrs, Some(&[named.handle]), &up),
            Ok(Some(named))
        );
        assert!(
            io_apic_remapping(&ivrs, Some(&[named.handle, unnamed]), &up).is_err(),
            "remapping is on with a second IO APIC no entry names"
        );
        assert!(
            io_apic_remapping(&ivrs, Some(&[unnamed, named.handle]), &up).is_err(),
            "remapping is on with a first IO APIC no entry names"
        );
        assert!(
            io_apic_remapping(&ivrs, Some(&[named.handle]), &refused).is_err(),
            "remapping is on although the IO APIC's unit is not up"
        );
        assert!(io_apic_remapping(&ivrs, None, &up).is_err());
        assert_eq!(io_apic_remapping(&ivrs, Some(&[]), &up), Ok(None));
    }

    /// **A firmware exclusion range does not survive `set_up`**: every unit's Exclusion Base and
    /// Limit read zero after boot, and [`clear_exclusion_range`] zeroes a range the test sets as
    /// firmware would (provisional milestone 767 (AMD-Vi hardening before the first AMD boot)).
    /// QEMU 11.1.1 drops every write to the base register, so under QEMU this proves the limit half
    /// and that the boot left both zero; the base half and the effect on DMA need silicon. The
    /// range is the last 4 KiB of the 52-bit space, which no machine backs. See nifeos/record:notes/amd-vi.md.
    ///
    /// Falsification: replayable `kernel/falsifications/arch.x86_64.amd_vi.tests.a_firmware_exclusion_range_is_cleared.patch`
    #[test_case]
    fn a_firmware_exclusion_range_is_cleared() {
        if !is_active() {
            crate::testing::skip!("no AMD-Vi unit is up");
        }
        const TOP: u64 = 0x000f_ffff_ffff_f000;
        let g = UNITS.lock();
        for s in g.iter() {
            let Slot::Up(u) = s else { continue };
            assert_eq!(r64(u.base, EXCLUSION_BASE), 0, "unit {:#x}", u.base);
            assert_eq!(r64(u.base, EXCLUSION_LIMIT), 0, "unit {:#x}", u.base);

            w64(u.base, EXCLUSION_LIMIT, TOP);
            w64(u.base, EXCLUSION_BASE, TOP | EXCLUSION_ALLOW | EXCLUSION_EN);
            let found = clear_exclusion_range(u.base);
            assert_eq!(
                found.limit, TOP,
                "the limit the test wrote was not what was found"
            );
            assert_eq!(
                r64(u.base, EXCLUSION_LIMIT),
                0,
                "the limit survived the clear"
            );
            assert_eq!(
                r64(u.base, EXCLUSION_BASE),
                0,
                "the base survived the clear"
            );
        }
    }

    /// **A message forged in one device's MSI-X table, naming a vector granted to another, is
    /// refused** (milestone 1068; the AMD-Vi twin of VT-d's test of the same name, and the same
    /// flow). The forger is the second PCI disk and the grant the first's: the test plays the
    /// component that holds the forger's MSI-X table page.
    ///
    /// With interrupts masked, so the local APIC's request register is the witness, it shows
    /// three things in order. The forger's own message lands on its own vector, so the request
    /// really raises an interrupt. The first disk's message, copied into the forger's table, does
    /// not land: the unit looks its data up in the forger's own table, whose entry at that index
    /// is not in use. And a compatibility-format message aimed straight at the first disk's vector
    /// does not land either, since AMD-Vi has no other format and it takes the same lookup. No
    /// fault is asserted: QEMU's model target-aborts the message without an event log entry
    /// (`amdvi_mem_ir_write`, `hw/i386/amd_iommu.c`, QEMU 11.1.2), where section 2.5.3 has real
    /// hardware log an `IO_PAGE_FAULT` event unless `SupIOPF` is set (Table 20).
    ///
    /// Falsification: replayable `kernel/falsifications/arch.x86_64.amd_vi.tests.a_message_forged_from_another_devices_grant_is_refused.patch`
    #[test_case]
    fn a_message_forged_from_another_devices_grant_is_refused() {
        if interrupt_remapping_enabled() != Some(true) {
            crate::testing::skip!("no AMD-Vi unit remaps interrupts on this machine");
        }
        // Quiesce first: finding a disk brings it up again, which grants it a fresh vector and
        // rewrites its MSI-X entry, so the two disks below are found after the others are found.
        let Some(forger_rid) = crate::pci::find_block_device_n(1).map(|d| d.rid) else {
            crate::testing::skip!("two PCI disks are needed, one to grant and one to forge");
        };
        crate::virtual_io::quiesce_block_devices_except(forger_rid);
        let (Some(granted), Some(forger)) = (
            crate::pci::find_block_device_n(0),
            crate::pci::find_block_device_n(1),
        ) else {
            crate::testing::skip!("two PCI disks are needed, one to grant and one to forge");
        };
        assert_ne!(granted.rid, forger.rid);
        let granted_entry = crate::pci::msix_table_entry(granted.bus_device_function)
            .expect("the first disk has MSI-X");
        let forger_entry = crate::pci::msix_table_entry(forger.bus_device_function)
            .expect("the second disk has MSI-X");
        let (granted_address, granted_data) = read_message(granted_entry);
        let (own_address, own_data) = read_message(forger_entry);
        assert_eq!(
            granted_address, LOCAL_APIC_MSI_BASE,
            "the first disk's message is not the remapped form"
        );

        let dma = crate::memory::alloc_zeroed()
            .expect("no DMA frame")
            .physical_address();
        let id = crate::virtual_io::register(
            crate::virtual_io::Transport::pci(&forger),
            dma,
            page_frames::FRAME_BYTES,
            Some(forger.rid),
        )
        .expect("the IOMMU refused the second disk");
        let was = super::super::interrupts::disable();
        let pending = vector_pends_within_wait;
        assert!(
            !pending(granted.intid),
            "the first disk's vector was pending before the test"
        );

        assert!(
            crate::virtual_io::provoke_completion(id),
            "the second disk did not complete"
        );
        assert!(
            pending(forger.intid),
            "the second disk's own message did not land on its own vector {:#x}: the request \
             raises no interrupt, and the refusals below would prove nothing",
            forger.intid,
        );

        write_message(forger_entry, granted_address, granted_data);
        assert!(
            crate::virtual_io::provoke_completion(id),
            "the second disk did not complete"
        );
        assert!(
            !pending(granted.intid),
            "the second disk raised the first disk's vector {:#x} by copying its message: \
             interrupt remapping does not confine it",
            granted.intid,
        );

        let destination = u64::from(super::super::interrupt_controller::local_apic_id());
        write_message(
            forger_entry,
            LOCAL_APIC_MSI_BASE | destination << 12,
            granted.intid,
        );
        assert!(
            crate::virtual_io::provoke_completion(id),
            "the second disk did not complete"
        );
        assert!(
            !pending(granted.intid),
            "a compatibility-format message reached vector {:#x} with remapping on",
            granted.intid,
        );

        write_message(forger_entry, own_address, own_data);
        while take_fault().is_some() {}
        super::super::interrupts::restore(was);
        crate::virtual_io::unregister(id);
        crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
    }

    /// The two entries this driver writes, spelled against Table 7's bit positions: `V` (0), `TV`
    /// (1), `Mode` (11:9) = 4, the root (51:12), `IR` (61), `IW` (62), the domain id in the second
    /// qword's low 16 bits, and nothing in the reserved bits QEMU checks (6:2 and 63).
    #[test_case]
    fn the_entries_are_what_table_7_says() {
        let t = translating_dte(0x1234_5000, 7);
        assert_eq!(t, [0x6000_0000_1234_5803, 7, 0, 0]);
        let b = blocked_dte(0x9000);
        assert_eq!(b, [0x0000_0000_0000_9803, 0, 0, 0]);
        for q in [t[0], b[0]] {
            assert_eq!(q & ((0b11111 << 2) | (1 << 63)), 0);
        }
    }
}

/// Proofs that an interrupt remapping table entry grants exactly what the kernel asked for, and
/// that the interrupt fields of a device table entry are exactly Table 7's (milestone 1068; the
/// AMD-Vi twins of VT-d's two in [`super::iommu`]). They run on an `x86_64` host, where
/// `crate::arch` is this architecture's.
#[cfg(kani)]
mod proofs {
    use super::*;

    /// **An interrupt remapping table entry delivers exactly the vector granted, to exactly the
    /// core named** (section 2.2.5.1, Figure 15 and Table 20): in use, a refusal logged
    /// (`SupIOPF` clear), fixed delivery, no EOI cycle, physical destination, not a guest's, the
    /// destination in bits 15:8, the vector in 23:16, and the reserved byte zero.
    ///
    /// Falsification: attested 2026-12-01. `kernel/falsifications/arch.x86_64.amd_vi.proofs.an_interrupt_entry_delivers_exactly_the_vector_granted.patch`
    /// The record is `attested` rather than `replayable` because a `#[kani::proof]` compiles for
    /// the host and only an x86_64 host compiles this module; the `sweep-x86_64` job in
    /// `.github/workflows/falsifications.yml` replays it with `--sweep-attested`.
    #[kani::proof]
    fn an_interrupt_entry_delivers_exactly_the_vector_granted() {
        let vector: u8 = kani::any();
        let destination: u8 = kani::any();
        let entry = remapped_entry(vector, destination);
        assert!(entry & 1 == 1, "RemapEn: the entry is in use");
        assert!(entry >> 1 & 1 == 0, "SupIOPF clear: a refusal is logged");
        assert!(entry >> 2 & 0b111 == 0, "IntType 000b: fixed delivery");
        assert!(entry >> 5 & 1 == 0, "RqEoi clear: no EOI cycle");
        assert!(entry >> 6 & 1 == 0, "DM clear: physical destination");
        assert!(entry >> 7 & 1 == 0, "GuestMode clear");
        assert!(
            entry >> 8 & 0xff == u32::from(destination),
            "the destination named"
        );
        assert!(
            entry >> 16 & 0xff == u32::from(vector),
            "the vector granted"
        );
        assert!(entry >> 24 == 0, "the reserved byte is zero");
    }

    /// **The interrupt half of a device table entry is exactly Table 7's fields, and the driver's
    /// writes keep the halves apart** (revision 3.11, Table 7, bits 191:128). The field mask is
    /// bits 51:0, 58:56 and 63:60 of the third quadword, and nothing of 55:52 or 59. A grant over
    /// any third quadword keeps its DMA half, sets `IV`, a 256-entry `IntTabLen`, the table root,
    /// `IntCtl` 10b, and clears `IG` and every pass bit. A confinement or a quarantine keeps the
    /// interrupt half it found, and neither DMA entry `page_tables::AmdVi` builds touches a field.
    ///
    /// Falsification: attested 2026-12-01. `kernel/falsifications/arch.x86_64.amd_vi.proofs.the_interrupt_fields_are_what_table_7_says.patch`
    /// The record is `attested` for the reason the proof above gives.
    #[kani::proof]
    fn the_interrupt_fields_are_what_table_7_says() {
        const fn bits(high: u32, low: u32) -> u64 {
            (u64::MAX >> (63 - high)) & (u64::MAX << low)
        }
        assert!(DTE_INTERRUPT_FIELDS == bits(51, 0) | bits(58, 56) | bits(63, 60));
        assert!(DTE_IV == bits(0, 0));
        assert!(DTE_INTERRUPT_TABLE_LENGTH_256 == 8 << 1);
        assert!(DTE_INTERRUPT_TABLE_ROOT == bits(51, 6));
        assert!(DTE_INTERRUPT_CONTROL == bits(61, 60));

        let old: u64 = kani::any();
        let table: u64 = kani::any();
        kani::assume(table & !DTE_INTERRUPT_TABLE_ROOT == 0 && table != 0);
        let new = remapping_through(old, table);
        assert!(
            new & !DTE_INTERRUPT_FIELDS == old & !DTE_INTERRUPT_FIELDS,
            "DMA half kept"
        );
        assert!(new & 1 == 1, "IV set");
        assert!(new >> 1 & 0b1111 == 8, "IntTabLen: 2^8 = 256 entries");
        assert!(new >> 5 & 1 == 0, "IG clear: a refusal is logged");
        assert!(new & DTE_INTERRUPT_TABLE_ROOT == table, "the table granted");
        assert!(new >> 56 & 0b111 == 0, "no INIT, ExtInt or NMI passes");
        assert!(new >> 60 & 0b11 == 0b10, "IntCtl 10b: remapped");
        assert!(new >> 62 == 0, "neither LINT passes");
        assert!(has_interrupt_table(new));

        let dma: u64 = kani::any();
        let interrupts: u64 = kani::any();
        let merged = with_interrupt_half(dma, interrupts);
        assert!(merged & DTE_INTERRUPT_FIELDS == interrupts & DTE_INTERRUPT_FIELDS);
        assert!(merged & !DTE_INTERRUPT_FIELDS == dma & !DTE_INTERRUPT_FIELDS);

        let root: u64 = kani::any();
        let domain: u16 = kani::any();
        if let Some(entry) = page_tables::AmdVi::device_table_entry(root, domain) {
            assert!(entry[2] & DTE_INTERRUPT_FIELDS == 0);
        }
        if let Some(entry) = page_tables::AmdVi::blocked_device_table_entry(root) {
            assert!(entry[2] & DTE_INTERRUPT_FIELDS == 0);
        }
        assert!(DTE_INTERRUPTS_ABORTED & !DTE_INTERRUPT_FIELDS == 0);
    }
}
