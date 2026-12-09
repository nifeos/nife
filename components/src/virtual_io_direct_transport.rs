//! **The direct grant's virtio transport**, one copy for every virtio driver in this crate: the
//! driver drives its virtio-pci function's registers itself, from the pages its starter mapped,
//! and the IOMMU (Input-Output Memory Management Unit), not the kernel, confines what the device
//! reaches. A driver granted mediated never enters this module.
//!
//! The drivers speak virtio-mmio's register vocabulary, the one the kernel's
//! `VirtualIo` capability answers. On a direct grant `read`, `write`, `setup_queue` and
//! `notify` answer the same vocabulary from the common configuration, the ISR (Interrupt
//! Status Register) byte and the doorbells, as the kernel's own `Transport::Pci` does for a
//! mediated function (`kernel/src/virtual_io.rs`), so every driver role runs unchanged on either
//! grant. The rings sit at the offsets the mediated grant uses, in the driver's own region, and
//! the device reads them there. See
//! nifeos/record:design/roadmap/1062-the-device-control-planes-leave-the-kernel.md, "Step 7".
//!
//! Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-transport, after the
//! grant it serves, as the block driver's `direct` module; the module took this name when it moved
//! out of the block driver, 2026-12-02 (UTC), by milestone/1202-shared-direct-transport.

use core::sync::atomic::{AtomicU64, Ordering};

use driver_process_contract::device_hand_off::{self, DirectRole};
use driver_process_contract::virtual_io::{
    DATA_PLANE_KIND, DEVICE_HAND_OFF_KIND, HandOff, REGISTER_KIND,
};

// The mmio offsets the drivers read and write (virtio 1.2 section 4.2.2).
use crate::virtual_io_net_registers::{
    CONFIGURATION_GENERATION_REGISTER, DEVICE_CONFIGURATION_REGISTER, DEVICE_FEATURES_REGISTER,
    DEVICE_FEATURES_SELECT_REGISTER, DRIVER_FEATURES_REGISTER, DRIVER_FEATURES_SELECT_REGISTER,
    INTERRUPT_STATUS_REGISTER, MAGIC_VALUE_REGISTER, STATUS_REGISTER,
};

// The common configuration's registers (virtio 1.2 section 4.1.4.3).
pub(crate) const COMMON_DEVICE_FEATURE_SELECT: u64 = 0x00;
pub(crate) const COMMON_DEVICE_FEATURE: u64 = 0x04;
pub(crate) const COMMON_DRIVER_FEATURE_SELECT: u64 = 0x08;
pub(crate) const COMMON_DRIVER_FEATURE: u64 = 0x0c;
pub(crate) const COMMON_CONFIGURATION_INTERRUPT_VECTOR: u64 = 0x10;
pub(crate) const COMMON_DEVICE_STATUS: u64 = 0x14;
#[doc(alias = "config_generation")]
pub(crate) const COMMON_CONFIGURATION_GENERATION: u64 = 0x15;
pub(crate) const COMMON_QUEUE_SELECT: u64 = 0x16;
pub(crate) const COMMON_QUEUE_ENTRIES_REGISTER: u64 = 0x18;
pub(crate) const COMMON_QUEUE_INTERRUPT_VECTOR: u64 = 0x1a;
pub(crate) const COMMON_QUEUE_ENABLE: u64 = 0x1c;
pub(crate) const COMMON_QUEUE_NOTIFY_OFF: u64 = 0x1e;
pub(crate) const COMMON_QUEUE_DESCRIPTOR: u64 = 0x20;
pub(crate) const COMMON_QUEUE_DRIVER: u64 = 0x28;
pub(crate) const COMMON_QUEUE_DEVICE: u64 = 0x30;

// The stride between queues' ring blocks in the DMA region, and each ring's offset in its
// block: the layout the mediated grant's kernel uses (`moho_abi::virtual_io`), so a driver
// role writes its descriptors at one place on either grant.
use moho_abi::virtual_io::{
    AVAILABLE_RING_OFFSET_BYTES, DESCRIPTOR_TABLE_OFFSET_BYTES, RING_BLOCK_BYTES,
    USED_RING_OFFSET_BYTES,
};

/// The queues a driver role uses: a disk one, a NIC two.
const QUEUES: usize = 2;

/// The register window's base, zero while the grant is mediated.
static REGISTERS: AtomicU64 = AtomicU64::new(0);
/// The register window's length in bytes, zero while the grant is mediated.
static WINDOW_BYTES: AtomicU64 = AtomicU64::new(0);
/// The DMA region's base, zero while the grant is mediated.
static REGION: AtomicU64 = AtomicU64::new(0);
/// The handoff, as [`HandOff::pack`]'s three words.
static WORDS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Each queue's doorbell, as a virtual address, zero until [`setup_queue`] resolves it.
static DOORBELLS: [AtomicU64; QUEUES] = [const { AtomicU64::new(0) }; QUEUES];

/// **What a direct grant gives the driver to run**: its role, with the arguments its device
/// handoff record carries, and its DMA region's physical and virtual bases.
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-transport.
#[derive(Debug, Clone, Copy)]
pub struct Granted<R> {
    /// The role to run, with its arguments.
    pub role: R,
    /// The DMA region's physical base, which every descriptor names.
    pub physical_address: u64,
    /// Where the region is mapped.
    pub virtual_address: u64,
}

/// Whether the device's status reads zero, as it does after a reset and before a handshake. Asked
/// after [`take`] found a direct grant.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
#[cfg(any(
    feature = "block_driver_restart_probe",
    feature = "graphical_session_reset_probe"
))]
pub fn is_reset() -> bool {
    read(STATUS_REGISTER) == 0
}

/// **Take a direct grant, if this process holds one**: the startup page lists a register window,
/// a DMA region and a device handoff record, and the record names one of `R`'s roles, the virtio
/// device type that role drives, and a handoff whose structures fit the window. `None` for a
/// process granted mediated, whose startup page lists no register window. A direct grant whose
/// record is missing, refused ([`device_hand_off::read`]) or does not fit panics before any
/// register access: no starter writes one, and a driver that went on would drive a device it does
/// not know.
///
/// Called once, first thing in `_start`, before any register access.
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-transport.
pub fn take<R: DirectRole>() -> Option<Granted<R>> {
    // SAFETY: every spawner maps a startup page at its address, read-only, for the process's
    // life; a process the kernel builds by hand is never this driver.
    let page = unsafe { startup_page_contract::StartupPage::mapped() }?;
    let registers = page.window(REGISTER_KIND)?;
    let region = page
        .window(DATA_PLANE_KIND)
        .expect("a direct grant lists its DMA region");
    // A driver's DMA accessors check offsets against one page and rely on this base for
    // alignment.
    assert!(
        region.pages >= 1
            && region
                .virtual_address
                .is_multiple_of(moho_abi::layout::PAGE_BYTES),
        "a direct grant's DMA region is page aligned and at least one page"
    );
    let record = page
        .window(DEVICE_HAND_OFF_KIND)
        .expect("a direct grant lists its device handoff record");
    // SAFETY: the startup page lists the record's page, and the kernel checks that every listed
    // window's first page is mapped before the process runs; the starter maps it read-only for
    // the process's life.
    let bytes = unsafe {
        core::slice::from_raw_parts(
            record.virtual_address as *const u8,
            moho_abi::layout::PAGE_BYTES as usize,
        )
    };
    let (role, hand_off) = match device_hand_off::read(bytes) {
        Ok(read) => read,
        Err(refusal) => panic!("a direct grant's device handoff record is refused: {refusal:?}"),
    };
    assert!(
        hand_off.fits(registers.pages),
        "the handoff's structures fit the register window"
    );
    REGISTERS.store(registers.virtual_address, Ordering::Relaxed);
    WINDOW_BYTES.store(
        u64::from(registers.pages) * moho_abi::layout::PAGE_BYTES,
        Ordering::Relaxed,
    );
    REGION.store(region.virtual_address, Ordering::Relaxed);
    for (slot, word) in WORDS.iter().zip(hand_off.pack()) {
        slot.store(word, Ordering::Relaxed);
    }
    Some(Granted {
        role,
        physical_address: hand_off.data_plane_physical_address,
        virtual_address: region.virtual_address,
    })
}

/// **Whether this process holds a direct grant.**
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-transport.
pub fn is_direct() -> bool {
    REGISTERS.load(Ordering::Relaxed) != 0
}

/// The DMA region's virtual base on a direct grant, or `None` on a mediated one.
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-transport.
pub fn region() -> Option<u64> {
    match REGION.load(Ordering::Relaxed) {
        0 => None,
        va => Some(va),
    }
}

fn hand_off() -> HandOff {
    let words = core::array::from_fn(|n| WORDS[n].load(Ordering::Relaxed));
    HandOff::unpack(words).expect("take() stored a handoff that unpacks")
}

/// One register of the window, by its byte offset there.
fn at(offset: u64) -> u64 {
    REGISTERS.load(Ordering::Relaxed) + offset
}

fn load<T: Copy>(offset: u64) -> T {
    // SAFETY: `take` checked the structures fit the window the starter mapped, device-typed and
    // read-write, for the process's life; every offset here is a structure base plus a register
    // inside that structure's specified layout, or a word `device_configuration_word` checked
    // against the window.
    unsafe { core::ptr::read_volatile(at(offset) as *const T) }
}

fn store<T: Copy>(offset: u64, value: T) {
    // SAFETY: as `load`.
    unsafe { core::ptr::write_volatile(at(offset) as *mut T, value) }
}

/// **Where the window holds the device configuration word the mmio vocabulary names `offset`**,
/// for a device configuration at `device` in a window of `window_size_bytes`. `None` when the device
/// has no configuration, the offset is not a whole word's, or the word lies past the window. The
/// handoff carries no length, so a word past the structure and inside the window is answered from
/// the window: a driver reads a field only once the feature that puts it there is negotiated.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-block-server-direct.
fn device_configuration_word(
    device: Option<u16>,
    offset: u64,
    window_size_bytes: u64,
) -> Option<u64> {
    let field = offset.checked_sub(DEVICE_CONFIGURATION_REGISTER)?;
    let word = u64::from(device?).checked_add(field)?;
    (field.is_multiple_of(4) && word.checked_add(4)? <= window_size_bytes).then_some(word)
}

/// **Answer a read in the mmio vocabulary**, from the common configuration, the ISR byte or the
/// device configuration. Reading the ISR byte acknowledges the interrupt and deasserts the
/// legacy pin interrupt.
pub(crate) fn read(offset: u64) -> u32 {
    let h = hand_off();
    let common = u64::from(h.common);
    match offset {
        // virtio-pci has no magic register; answered so a driver's check means the same here.
        MAGIC_VALUE_REGISTER => 0x7472_6976,
        DEVICE_FEATURES_REGISTER => load::<u32>(common + COMMON_DEVICE_FEATURE),
        INTERRUPT_STATUS_REGISTER => u32::from(load::<u8>(u64::from(h.interrupt_status))),
        STATUS_REGISTER => u32::from(load::<u8>(common + COMMON_DEVICE_STATUS)),
        CONFIGURATION_GENERATION_REGISTER => {
            u32::from(load::<u8>(common + COMMON_CONFIGURATION_GENERATION))
        }
        o if o >= DEVICE_CONFIGURATION_REGISTER => {
            match device_configuration_word(h.device, o, WINDOW_BYTES.load(Ordering::Relaxed)) {
                Some(word) => load::<u32>(word),
                None => 0,
            }
        }
        _ => 0,
    }
}

/// **Answer a write in the mmio vocabulary.** The interrupt acknowledgement has no virtio-pci
/// register: the ISR read already acknowledged.
pub(crate) fn write(offset: u64, value: u32) {
    let common = u64::from(hand_off().common);
    match offset {
        DEVICE_FEATURES_SELECT_REGISTER => {
            store::<u32>(common + COMMON_DEVICE_FEATURE_SELECT, value);
        }
        DRIVER_FEATURES_SELECT_REGISTER => {
            store::<u32>(common + COMMON_DRIVER_FEATURE_SELECT, value);
        }
        DRIVER_FEATURES_REGISTER => store::<u32>(common + COMMON_DRIVER_FEATURE, value),
        STATUS_REGISTER => store::<u8>(common + COMMON_DEVICE_STATUS, value as u8),
        _ => {}
    }
}

/// **Set up queue `queue` with `size` entries**, its rings at the mediated layout's offsets in
/// the driver's own region, aimed at `physical_address`'s pages. Writes the armed interrupt
/// table entry into the queue's and the configuration's vector, resolves the queue's doorbell
/// and enables it. Returns 0, or -1 for a queue past what this transport tracks or a device
/// that refuses the vector.
pub(crate) fn setup_queue(size: u64, queue: u64) -> i64 {
    if queue as usize >= QUEUES {
        return -1;
    }
    let h = hand_off();
    let common = u64::from(h.common);
    store::<u16>(common + COMMON_QUEUE_SELECT, queue as u16);
    store::<u16>(common + COMMON_QUEUE_ENTRIES_REGISTER, size as u16);
    if let Some(vector) = h.interrupt_vector {
        store::<u16>(common + COMMON_QUEUE_INTERRUPT_VECTOR, vector);
        store::<u16>(common + COMMON_CONFIGURATION_INTERRUPT_VECTOR, vector);
        if load::<u16>(common + COMMON_QUEUE_INTERRUPT_VECTOR) != vector {
            return -1;
        }
    }
    let block = h.data_plane_physical_address + queue * RING_BLOCK_BYTES;
    store::<u64>(
        common + COMMON_QUEUE_DESCRIPTOR,
        block + DESCRIPTOR_TABLE_OFFSET_BYTES,
    );
    store::<u64>(
        common + COMMON_QUEUE_DRIVER,
        block + AVAILABLE_RING_OFFSET_BYTES,
    );
    store::<u64>(common + COMMON_QUEUE_DEVICE, block + USED_RING_OFFSET_BYTES);
    let notify_offset = load::<u16>(common + COMMON_QUEUE_NOTIFY_OFF);
    DOORBELLS[queue as usize].store(at(h.doorbell(notify_offset)), Ordering::Relaxed);
    store::<u16>(common + COMMON_QUEUE_ENABLE, 1);
    0
}

/// **Ring queue `queue`'s doorbell**: one store, no system call. Returns 0, or -1 for a queue
/// [`setup_queue`] has not resolved.
pub(crate) fn notify(queue: u64) -> i64 {
    let Some(doorbell) = DOORBELLS
        .get(queue as usize)
        .map(|d| d.load(Ordering::Relaxed))
    else {
        return -1;
    };
    if doorbell == 0 {
        return -1;
    }
    // The ring writes before the doorbell, to the device and not only to other CPUs.
    user_mode_runtime::virtual_io::doorbell_barrier();
    // SAFETY: `setup_queue` resolved the doorbell inside the notify structure, which `take`
    // checked lies in the device-typed window.
    unsafe { core::ptr::write_volatile(doorbell as *mut u16, queue as u16) };
    0
}

/// **A driver's transport on whichever grant it holds**: the mediated system calls on the
/// `VirtualIo` capability at `slot`, or this module's direct accesses once [`take`] has found a
/// direct grant. A driver writes its handshake and its rings once, against this, and runs on
/// either grant.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
#[derive(Debug, Clone, Copy)]
pub struct EitherGrant {
    /// The `VirtualIo` capability's slot, used only on a mediated grant.
    pub slot: u64,
}

impl EitherGrant {
    /// Read a register in the mmio vocabulary.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub fn read_register(self, offset: u64) -> u32 {
        if is_direct() {
            return read(offset);
        }
        user_mode_runtime::virtual_io::read_register(self.slot, offset) as u32
    }

    /// Write a DMA-safe register in the mmio vocabulary: status, features, the interrupt
    /// acknowledgement.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub fn write_register(self, offset: u64, value: u32) {
        if is_direct() {
            return write(offset, value);
        }
        user_mode_runtime::virtual_io::write_register(self.slot, offset, u64::from(value));
    }

    /// Set up `queue` with `entries` entries at the fixed layout's offsets: the kernel places the
    /// rings on a mediated grant, this module on a direct one. 0 on success.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub fn setup_queue(self, entries: u64, queue: u64) -> i64 {
        if is_direct() {
            return setup_queue(entries, queue);
        }
        user_mode_runtime::virtual_io::setup_queue(self.slot, entries, queue)
    }

    /// Ring `queue`: through the kernel, which validates the new descriptors, on a mediated
    /// grant; one doorbell store on a direct one. Negative when the kernel refuses.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub fn notify(self, queue: u64) -> i64 {
        if is_direct() {
            return notify(queue);
        }
        user_mode_runtime::virtual_io::notify(self.slot, queue)
    }

    /// The DMA region's virtual base: the direct grant's window, or `mediated`, the fixed address
    /// the driver's starter maps a mediated grant's page at.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub fn region(self, mediated: u64) -> u64 {
        region().unwrap_or(mediated)
    }
}

#[cfg(all(test, not(target_os = "none")))]
mod tests;
