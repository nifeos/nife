//! virtio-mmio enumeration, and the confined transport a userspace virtio driver drives. Not a
//! driver.
//!
//! The kernel reads each slot's identity registers and hands the device to the driver that claims
//! its type (`components/src/block_driver.rs` for a disk). It keeps the two DMA-critical powers,
//! the ring addresses and the "go", and validates every descriptor before the device sees it. See
//! nifeos/record:notes/virtual-io.md, "The kernel's half", and nifeos/record:notes/dma.md.

use crate::arch::mmu::{
    self, VIRTUAL_IO_INTERRUPT_NUMBER_BASE, VIRTUAL_IO_MMIO_BASE, VIRTUAL_IO_SLOT_STRIDE,
};
use crate::iommu::identity_device_address;

/// The virtio-mmio slot stride, from the arch: aarch64's `virt` has 32 slots 0x200 apart, RISC-V's
/// has 8 slots 0x1000 apart. The probe walks `mmu::virtual_io_slots()` of them, which is zero on a
/// machine whose tree names no `virtio,mmio` node (on the TH1520 that address is DRAM).
const SLOT_STRIDE: u64 = VIRTUAL_IO_SLOT_STRIDE;

/// "virt", little-endian, at offset 0x000 of every slot.
const MAGIC: u32 = 0x7472_6976;
/// `DeviceID` at offset 0x008. 0 means "empty slot"; the virtio device-type numbers we route: 1 is a
/// network card, 2 is a block device, 4 is an entropy source.
const DEVICE_ID_NET: u32 = 1;
const DEVICE_ID_BLOCK: u32 = 2;
const DEVICE_ID_ENTROPY: u32 = 4;

// Register offsets we read here. The driver knows many more; the kernel knows exactly three.
const REG_MAGIC: u64 = 0x000;
const REG_VERSION: u64 = 0x004;
const REG_DEVICE_ID: u64 = 0x008;

/// A virtio device found on the mmio bus: where its registers are, and which interrupt it raises.
/// Device-neutral on purpose, because the fields the kernel hands a driver (a register base and an
/// interrupt) are the same whether the device is a disk or a NIC; only the driver differs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct VirtualIoMmioDevice {
    /// Physical address of this slot's registers. Handed to the driver as a device mapping.
    pub mmio_phys: u64,
    /// The interrupt this device raises. Handed to the driver as an `Interrupt` capability.
    pub intid: u32,
}

fn read_reg(slot: u64, offset: u64) -> u32 {
    let va = mmu::phys_to_virt(PhysicalMemoryAddress::new(
        VIRTUAL_IO_MMIO_BASE + slot * SLOT_STRIDE + offset,
    ))
    .get();
    // SAFETY: the virtio-mmio window is mapped device memory (mmu::map_everything), and these
    // offsets are within a slot. Reading an ID register has no side effect.
    unsafe { core::ptr::read_volatile(va as *const u32) }
}

/// The only `Version` the kernel's scan accepts: modern virtio-mmio. Version 1 is the legacy
/// layout, whose queue registers differ from the ones [`Transport::setup_queue`] writes, so the
/// kernel could not drive one; no other version is defined. The PCI transport answers 2 for the
/// same offset. Whether a driver checks it too is Decision 3 of milestone 1113 (what an outside
/// maintainer would fix in `virtio` before it leaves this tree), still open.
const SUPPORTED_VERSION: u32 = 2;

/// What the three identity registers of one slot say.
#[derive(Debug, PartialEq, Eq)]
enum SlotIdentity {
    /// No `virt` magic: not a virtio-mmio slot at all.
    NotVirtualIo,
    /// A virtio slot with no device behind it (`DeviceID` 0), whatever its version.
    Empty,
    /// A device whose `Version` is not [`SUPPORTED_VERSION`]. No walk offers it.
    Refused { version: u32, device_id: u32 },
    /// A modern device of this type.
    Device(u32),
}

/// Classify a slot from its three identity registers. Pure, so a test can drive it with any values.
fn classify(magic: u32, version: u32, device_id: u32) -> SlotIdentity {
    if magic != MAGIC {
        SlotIdentity::NotVirtualIo
    } else if device_id == 0 {
        SlotIdentity::Empty
    } else if version != SUPPORTED_VERSION {
        SlotIdentity::Refused { version, device_id }
    } else {
        SlotIdentity::Device(device_id)
    }
}

/// Slots already reported as refused, one bit each (a slot number is below 64 on every arch), so
/// the three walks and every later scan say it once.
static REPORTED_REFUSED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The device type in `slot`, or `None` if the slot is not virtio, is empty, or holds a device the
/// kernel refuses because its `Version` is not 2. The one place every scan reads a slot, so the
/// walks (first of a type, count, `n`-th) cannot disagree about which slots exist. Reports a
/// refused slot once, in every build.
fn slot_device_id(slot: u64) -> Option<u32> {
    let magic = read_reg(slot, REG_MAGIC);
    if magic != MAGIC {
        return None; // skip the other two reads on a slot with no device at all
    }
    match classify(
        magic,
        read_reg(slot, REG_VERSION),
        read_reg(slot, REG_DEVICE_ID),
    ) {
        SlotIdentity::Device(id) => Some(id),
        SlotIdentity::NotVirtualIo | SlotIdentity::Empty => None,
        SlotIdentity::Refused { version, device_id } => {
            let bit = 1u64 << (slot % 64);
            let before = REPORTED_REFUSED.fetch_or(bit, core::sync::atomic::Ordering::Relaxed);
            if before & bit == 0 {
                crate::println!(
                    "  virtio: slot {slot} (device type {device_id}) is Version {version}; the kernel needs 2, skipping it"
                );
            }
            None
        }
    }
}

/// Scan the bus for the first virtio device of type `device_id`. The kernel's whole knowledge of a
/// device at this layer is its type number and its slot; which driver claims the type is a userspace
/// decision (see `virtual_io_service`).
fn find_by_device_id(device_id: u32) -> Option<VirtualIoMmioDevice> {
    for slot in 0..mmu::virtual_io_slots() {
        if slot_device_id(slot) != Some(device_id) {
            continue; // not virtio, empty, refused, or some other kind of device
        }
        return Some(VirtualIoMmioDevice {
            mmio_phys: VIRTUAL_IO_MMIO_BASE + slot * SLOT_STRIDE,
            intid: VIRTUAL_IO_INTERRUPT_NUMBER_BASE + slot as u32,
        });
    }
    None
}

/// The `n`-th (0-based, in slot order) virtio device of type `device_id`.
#[cfg(feature = "system_tests")] // only `find_test_entropy_device` asks for the n-th
fn find_nth_by_device_id(device_id: u32, n: usize) -> Option<VirtualIoMmioDevice> {
    let mut seen = 0;
    for slot in 0..mmu::virtual_io_slots() {
        if slot_device_id(slot) != Some(device_id) {
            continue;
        }
        if seen == n {
            return Some(VirtualIoMmioDevice {
                mmio_phys: VIRTUAL_IO_MMIO_BASE + slot * SLOT_STRIDE,
                intid: VIRTUAL_IO_INTERRUPT_NUMBER_BASE + slot as u32,
            });
        }
        seen += 1;
    }
    None
}

/// Scan the bus for the first virtio block device. `None` if there is no disk attached.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))] // aarch64's runner has no mmio disk, so its callers are the other architectures' (milestone 1203)
pub(crate) fn find_block_device() -> Option<VirtualIoMmioDevice> {
    find_by_device_id(DEVICE_ID_BLOCK)
}

/// How many virtio block devices are on the mmio bus, for the roster and for
/// [`find_block_device_n`], where it marks the end of the mmio half. The same walk as
/// [`mmio_block_device_n`], so the ordinals agree by construction; reads up to three ID registers per slot.
pub(crate) fn count_block_devices() -> usize {
    let mut n = 0;
    for slot in 0..mmu::virtual_io_slots() {
        if slot_device_id(slot) == Some(DEVICE_ID_BLOCK) {
            n += 1;
        }
    }
    n
}

/// Scan the bus for the first virtio network device. `None` if there is no NIC attached.
pub(crate) fn find_net_device() -> Option<VirtualIoMmioDevice> {
    find_by_device_id(DEVICE_ID_NET)
}

/// Scan the bus for the first virtio entropy source. `None` if there is no RNG attached. The PCIe
/// twin is [`crate::pci::find_rng_device`], and the tests run the entropy service over each (§18
/// (the PCIe transport: one driver, two buses, the seam in the kernel)).
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // entropy_service is the caller, and the m56 tests drive it
pub(crate) fn find_entropy_device() -> Option<VirtualIoMmioDevice> {
    find_by_device_id(DEVICE_ID_ENTROPY)
}

/// **The virtio-mmio entropy device a test may drive**: the second in slot order where there is
/// one, else the first. The runners keep one mmio entropy device that no driver takes (milestone
/// 1203 (the aarch64 and riscv64 runners move virtio to PCI behind their IOMMU)), and the test
/// legs attach a second for the one test that drives the mediated transport
/// (`NIFE_RNG_MMIO_TEST`). Where there is no second the first answers, which is riscv64's only one
/// until that runner moves too.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[cfg(feature = "system_tests")]
pub(crate) fn find_test_entropy_device() -> Option<VirtualIoMmioDevice> {
    find_nth_by_device_id(DEVICE_ID_ENTROPY, 1).or_else(find_entropy_device)
}

/// One block device, resolved on whichever bus it is on (provisional name): what
/// [`find_block_device_n`] hands a wiring. Holds the transport, the interrupt to bind, and the
/// IOMMU requester id, `None` on virtio-mmio (no IOMMU fronts that bus) and `Some` on PCI, where
/// `virtual_io::register` keys the domain on it. `pci` is the PCI function, which a starter that
/// can grant it direct needs whole (`user::virtual_io_grant`), and `None` on virtio-mmio.
pub(crate) struct BlockDevice {
    pub transport: Transport,
    pub intid: u32,
    pub rid: Option<u32>,
    pub pci: Option<crate::pci::PciVirtualIoDevice>,
}

/// The `n`-th (0-based) block device this machine offers, on any bus. `None` if there is no such
/// disk.
///
/// The order is a contract, the roster's row order: every virtio-mmio slot in slot order, then
/// every modern virtio-pci function in bus:device.function order. Resolving a PCI ordinal brings
/// the function up; the mmio half only reads identity registers. See nifeos/record:notes/virtual-io.md, "The
/// kernel's half".
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // fs_service is the caller, and the phase-2 test drives it
pub(crate) fn find_block_device_n(n: usize) -> Option<BlockDevice> {
    if let Some(d) = mmio_block_device_n(n) {
        return Some(BlockDevice {
            transport: Transport::Mmio {
                mmio_phys: d.mmio_phys,
            },
            intid: d.intid,
            rid: None, // virtio-mmio has no IOMMU in front of it on either board
            pci: None,
        });
    }
    let d = crate::pci::find_block_device_n(n.checked_sub(count_block_devices())?)?;
    Some(BlockDevice {
        transport: Transport::pci(&d),
        intid: d.intid,
        rid: Some(d.rid), // the PCIe requester id, the IOMMU keys its tables on it
        pci: Some(d),
    })
}

/// The mmio half of [`find_block_device_n`]: the `n`-th virtio-mmio block slot, in slot order.
fn mmio_block_device_n(n: usize) -> Option<VirtualIoMmioDevice> {
    let mut seen = 0;
    for slot in 0..mmu::virtual_io_slots() {
        if slot_device_id(slot) != Some(DEVICE_ID_BLOCK) {
            continue;
        }
        if seen == n {
            return Some(VirtualIoMmioDevice {
                mmio_phys: VIRTUAL_IO_MMIO_BASE + slot * SLOT_STRIDE,
                intid: VIRTUAL_IO_INTERRUPT_NUMBER_BASE + slot as u32,
            });
        }
        seen += 1;
    }
    None
}

// ---------------------------------------------------------------------------------------------
// DMA confinement: the kernel owns the device's transport, keeps the ring addresses and the "go",
// and validates every descriptor against the driver's DMA region first. See nifeos/record:notes/dma.md.
// ---------------------------------------------------------------------------------------------

use crate::sync::{InterruptSafeMutualExclusionLock, rank};

// virtio-mmio v2 registers the kernel drives.
const REG_DEVICE_FEATURES_SEL: u64 = 0x014;
const REG_DRIVER_FEATURES: u64 = 0x020;
const REG_DRIVER_FEATURES_SEL: u64 = 0x024;
const REG_QUEUE_SEL: u64 = 0x030;
const REG_QUEUE_NUM_MAX: u64 = 0x034;
const REG_QUEUE_NUM: u64 = 0x038;
const REG_QUEUE_READY: u64 = 0x044;
const REG_QUEUE_NOTIFY: u64 = 0x050;
const REG_INTERRUPT_ACK: u64 = 0x064;
const REG_STATUS: u64 = 0x070;
const REG_QUEUE_DESC_LOW: u64 = 0x080;
const REG_QUEUE_DESC_HIGH: u64 = 0x084;
const REG_QUEUE_DRIVER_LOW: u64 = 0x090;
const REG_QUEUE_DRIVER_HIGH: u64 = 0x094;
const REG_QUEUE_DEVICE_LOW: u64 = 0x0a0;
const REG_QUEUE_DEVICE_HIGH: u64 = 0x0a4;
// Driver-visible reads the pci transport synthesizes (see `Transport::read_reg`).
const REG_MAGIC_RO: u64 = 0x000;
const REG_VERSION_RO: u64 = 0x004;
const REG_DEVICE_ID_RO: u64 = 0x008;
const REG_DEVICE_FEATURES: u64 = 0x010;
const REG_INTERRUPT_STATUS: u64 = 0x060;
/// (`ConfigGeneration`, virtio 1.2 section 4.2.2) The configuration generation, which the device
/// changes whenever its device-specific configuration changes. A driver reads it before and after a
/// multi-word configuration read (a blk capacity's two halves) and retries when the two differ. On
/// PCI it is the common configuration's `config_generation` byte. Name: provisional.
#[doc(alias = "ConfigGeneration")]
const REG_CONFIGURATION_GENERATION: u64 = 0x0fc;
/// The device-specific config area, in the mmio vocabulary (virtio spec 4.2.2: offset 0x100). A blk
/// device's capacity is at its offset 0, read by `blk::SIZE` in two 32-bit halves. On PCI it is
/// [`Transport::Pci::device_config`].
const REG_DEVICE_CONFIG: u64 = 0x100;

/// The transport seam: everything above it speaks virtio-mmio's register vocabulary, the one
/// `moho_abi::virtual_io` exposes, and a `Transport` answers it on whichever bus the device sits. The mmio
/// variant passes through; the pci variant translates to the common-config layout, the ISR byte
/// and the notify doorbell. See nifeos/record:notes/pcie.md, "The transport seam".
pub(crate) enum Transport {
    /// A virtio-mmio slot: the vocabulary IS this device's register block.
    Mmio { mmio_phys: u64 },
    /// A modern virtio-pci function, resolved by kernel/src/pci.rs: the common-config block, the
    /// ISR byte, and the notify doorbell parameters, all physical addresses in a mapped BAR.
    Pci {
        common: u64,
        notify_base: u64,
        notify_mult: u32,
        /// The virtio device type (2 = block, 1 = net, 16 = gpu), from the PCI device id
        /// (`0x1040 + type`); a driver's `DeviceID` read is answered from it.
        device_type: u32,
        /// Each queue's resolved doorbell, computed at `setup_queue` (it needs `queue_notify_off`,
        /// which is only readable with that queue selected, and it differs per queue). Zero until
        /// the queue is set up. Indexed by queue number; see `MAXIMUM_QUEUES`.
        notify_addr: [u64; MAXIMUM_QUEUES],
        isr: u64,
        /// Which MSI-X table entry this function's queues should raise, or
        /// `crate::pci::VIRTUAL_IO_MSIX_NO_VECTOR` when it delivers INTx. Written at
        /// [`Transport::setup_queue`], since the field is behind the queue selector and a device
        /// reset clears it.
        msix_vector: u16,
        /// The device-specific config region's physical address and length in bytes, `None` for
        /// net, rng and console. The mmio arm reads the same area at [`REG_DEVICE_CONFIG`].
        device_config: Option<(u64, u64)>,
    },
}

// virtio-pci common-config offsets (virtio spec 4.1.4.3), the pci side of the translation.
const PCI_DEVICE_FEATURE_SEL: u64 = 0x00;
const PCI_DEVICE_FEATURE: u64 = 0x04;
const PCI_DRIVER_FEATURE_SEL: u64 = 0x08;
const PCI_DRIVER_FEATURE: u64 = 0x0c;
const PCI_DEVICE_STATUS: u64 = 0x14;
/// The common configuration's generation byte, answered at [`REG_CONFIGURATION_GENERATION`].
/// Name: provisional.
#[doc(alias = "config_generation")]
const PCI_CONFIGURATION_GENERATION: u64 = 0x15;
const PCI_QUEUE_SEL: u64 = 0x16;
const PCI_QUEUE_SIZE: u64 = 0x18;
const PCI_QUEUE_ENABLE: u64 = 0x1c;
const PCI_QUEUE_NOTIFY_OFF: u64 = 0x1e;
/// The MSI-X vector the **selected queue** raises, `0xffff` for none. Behind the queue selector,
/// and reset to `0xffff` by a device reset, which is why the kernel rewrites it at every
/// `setup_queue` rather than once at bring-up.
const PCI_QUEUE_MSIX_VECTOR: u64 = 0x1a;
const PCI_QUEUE_DESC: u64 = 0x20;
const PCI_QUEUE_DRIVER: u64 = 0x28;
const PCI_QUEUE_DEVICE: u64 = 0x30;

/// Volatile accessors at a physical address through the direct map, in the width the pci
/// common-config block prescribes per register (it is packed; mmio is uniformly u32).
///
/// Safe fns over a module invariant: they are private, and every call site passes a field of
/// `Transport::Pci` (resolved from a mapped BAR, copied only by `Transport::pci`) plus a bounded
/// offset. `notify_addr[q]` is zero until set up, so [`notify`] checks
/// [`Transport::is_doorbell_ready`] first. See nifeos/record:notes/virtual-io.md, "The kernel's half".
fn pread<T: Copy>(phys: u64) -> T {
    // SAFETY: `phys` is a field of a `Transport::Pci`, plus at most a common-config offset or a
    // device-config offset. Those fields come from `pci.rs`'s BAR resolution and reach this module
    // only through `Transport::pci`; this fn is private, so that closed set of call sites is the
    // whole population. See the module invariant above.
    unsafe {
        core::ptr::read_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as *const T
        )
    }
}
fn pwrite<T: Copy>(phys: u64, v: T) {
    // SAFETY: as above, and the same closed call set: `pwrite` is private to this module too.
    unsafe {
        core::ptr::write_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as *mut T,
            v,
        );
    }
}

impl Transport {
    /// The physical address that tells this transport's hardware apart from every other's: the
    /// virtio-mmio slot, or the PCI function's common-config block. Two entries with the same
    /// address drive the same device. Name: provisional.
    fn hardware_address(&self) -> u64 {
        match self {
            Transport::Mmio { mmio_phys } => *mmio_phys,
            Transport::Pci { common, .. } => *common,
        }
    }

    /// Wait, bounded by [`RESET_POLLS`], for a reset just written to the status register to read
    /// back zero. Returns whether it did.
    fn reset_has_landed(&self) -> bool {
        for _ in 0..RESET_POLLS {
            if self.read_reg(REG_STATUS) == 0 {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    /// The PCI transport for an enumerated function (kernel/src/pci.rs). The one place its fields
    /// are copied, which [`pread`]'s invariant rests on.
    pub(crate) fn pci(d: &crate::pci::PciVirtualIoDevice) -> Transport {
        Transport::Pci {
            common: d.common,
            notify_base: d.notify_base,
            notify_mult: d.notify_mult,
            device_type: d.device_type,
            notify_addr: [0; MAXIMUM_QUEUES],
            isr: d.isr,
            msix_vector: d.msix_vector,
            device_config: d.device_config,
        }
    }

    /// Answer a read in the mmio vocabulary.
    fn read_reg(&self, off: u64) -> u32 {
        match self {
            Transport::Mmio { mmio_phys } => reg_read(*mmio_phys, off),
            Transport::Pci {
                common,
                isr,
                device_type,
                device_config,
                ..
            } => match off {
                // pci has no magic/version/device-id registers; synthesized so the driver's
                // sanity checks mean the same on both buses.
                REG_MAGIC_RO => 0x7472_6976,
                REG_VERSION_RO => 2,
                REG_DEVICE_ID_RO => *device_type,
                REG_DEVICE_FEATURES => pread::<u32>(common + PCI_DEVICE_FEATURE),
                // The ISR byte is read-to-ack at the device: the read itself deasserts INTx.
                // Same bit 0 (queue interrupt) the mmio register reports.
                REG_INTERRUPT_STATUS => pread::<u8>(*isr) as u32,
                REG_STATUS => pread::<u8>(common + PCI_DEVICE_STATUS) as u32,
                // The device's own generation, so a driver's bracketed configuration read checks
                // the same thing on both buses. Read before the region it brackets.
                REG_CONFIGURATION_GENERATION => {
                    pread::<u8>(common + PCI_CONFIGURATION_GENERATION) as u32
                }
                REG_QUEUE_NUM_MAX => {
                    pwrite::<u16>(common + PCI_QUEUE_SEL, 0);
                    pread::<u16>(common + PCI_QUEUE_SIZE) as u32
                }
                // Any aligned word inside the device-specific region (a block device's capacity
                // at 0 and 4, its `blk_size` at 20), as the mmio arm reads it at the same
                // offsets. Past the region's end, or with no region, it answers as an mmio hole
                // would.
                off if off >= REG_DEVICE_CONFIG => match device_config {
                    Some((config, length)) if off - REG_DEVICE_CONFIG + 4 <= *length => {
                        pread::<u32>(config + (off - REG_DEVICE_CONFIG))
                    }
                    _ => 0,
                },
                _ => 0,
            },
        }
    }

    /// Answer a write in the mmio vocabulary. Only the offsets the kernel itself writes and the
    /// driver-safe set (`write_register`'s SAFE list) reach here.
    fn write_reg(&mut self, off: u64, v: u32) {
        match self {
            Transport::Mmio { mmio_phys } => reg_write(*mmio_phys, off, v),
            Transport::Pci { common, .. } => match off {
                REG_DEVICE_FEATURES_SEL => pwrite::<u32>(*common + PCI_DEVICE_FEATURE_SEL, v),
                REG_DRIVER_FEATURES_SEL => pwrite::<u32>(*common + PCI_DRIVER_FEATURE_SEL, v),
                REG_DRIVER_FEATURES => pwrite::<u32>(*common + PCI_DRIVER_FEATURE, v),
                REG_STATUS => pwrite::<u8>(*common + PCI_DEVICE_STATUS, v as u8),
                // The ISR read already acknowledged; the mmio-style ack has no pci counterpart.
                REG_INTERRUPT_ACK => {}
                _ => {}
            },
        }
    }

    /// Queue `q`'s maximum size, as the device reports it; each queue is selected and read on its
    /// own, since a device may size its queues differently.
    fn queue_num_max(&self, q: u16) -> u16 {
        match self {
            Transport::Mmio { mmio_phys } => {
                reg_write(*mmio_phys, REG_QUEUE_SEL, q as u32);
                reg_read(*mmio_phys, REG_QUEUE_NUM_MAX) as u16
            }
            Transport::Pci { common, .. } => {
                pwrite::<u16>(*common + PCI_QUEUE_SEL, q);
                pread::<u16>(*common + PCI_QUEUE_SIZE)
            }
        }
    }

    /// Program queue `q`: its size and its three ring addresses, then mark it live. The addresses
    /// are the kernel's choice (the shadow page and the driver's used ring); that this method is
    /// the only way they reach the device is the confinement. On PCI the queue's doorbell is
    /// resolved here (it is only readable with the queue selected) and remembered per queue.
    fn setup_queue(
        &mut self,
        q: u16,
        num: u16,
        desc: VirtualDeviceAddress,
        avail: VirtualDeviceAddress,
        used: VirtualDeviceAddress,
    ) {
        let (desc, avail, used) = (desc.get(), avail.get(), used.get());
        match self {
            Transport::Mmio { mmio_phys } => {
                let m = *mmio_phys;
                reg_write(m, REG_QUEUE_SEL, q as u32);
                reg_write(m, REG_QUEUE_NUM, num as u32);
                reg_write(m, REG_QUEUE_DESC_LOW, desc as u32);
                reg_write(m, REG_QUEUE_DESC_HIGH, (desc >> 32) as u32);
                reg_write(m, REG_QUEUE_DRIVER_LOW, avail as u32);
                reg_write(m, REG_QUEUE_DRIVER_HIGH, (avail >> 32) as u32);
                reg_write(m, REG_QUEUE_DEVICE_LOW, used as u32);
                reg_write(m, REG_QUEUE_DEVICE_HIGH, (used >> 32) as u32);
                reg_write(m, REG_QUEUE_READY, 1);
            }
            Transport::Pci {
                common,
                notify_base,
                notify_mult,
                notify_addr,
                msix_vector,
                ..
            } => {
                pwrite::<u16>(*common + PCI_QUEUE_SEL, q);
                pwrite::<u16>(*common + PCI_QUEUE_SIZE, num);
                // Selected, and after the driver's reset cleared it. A device that refuses the
                // vector reads back `NO_VECTOR`, and would otherwise hang its first completion.
                if *msix_vector != crate::pci::VIRTUAL_IO_MSIX_NO_VECTOR {
                    pwrite::<u16>(*common + PCI_QUEUE_MSIX_VECTOR, *msix_vector);
                    let accepted = pread::<u16>(*common + PCI_QUEUE_MSIX_VECTOR);
                    if accepted != *msix_vector {
                        crate::println!(
                            "  virtio: queue {q} refused msi-x vector {msix_vector} (answered {accepted})",
                        );
                    }
                }
                pwrite::<u64>(*common + PCI_QUEUE_DESC, desc);
                pwrite::<u64>(*common + PCI_QUEUE_DRIVER, avail);
                pwrite::<u64>(*common + PCI_QUEUE_DEVICE, used);
                // `queue_notify_off` is readable only with this queue selected.
                let off = pread::<u16>(*common + PCI_QUEUE_NOTIFY_OFF) as u64;
                notify_addr[q as usize] = *notify_base + off * (*notify_mult as u64);
                pwrite::<u16>(*common + PCI_QUEUE_ENABLE, 1);
            }
        }
    }

    /// Is queue `q`'s doorbell a real address yet? On PCI it is zero until
    /// [`Transport::setup_queue`], and ringing it would write through `phys_to_virt(0)`. Always
    /// true on mmio, whose one notify register takes the queue number. [`notify`] checks it.
    fn is_doorbell_ready(&self, q: u16) -> bool {
        match self {
            Transport::Mmio { .. } => true,
            Transport::Pci { notify_addr, .. } => notify_addr[q as usize] != 0,
        }
    }

    /// Ring the doorbell for queue `q`. Only [`notify`] calls this, after validation and after
    /// [`Transport::is_doorbell_ready`]. On mmio the notify register carries the queue number as
    /// its value; on PCI each queue has its own doorbell address, resolved at [`setup_queue`].
    fn notify_queue(&self, q: u16) {
        match self {
            Transport::Mmio { mmio_phys } => reg_write(*mmio_phys, REG_QUEUE_NOTIFY, q as u32),
            Transport::Pci { notify_addr, .. } => pwrite::<u16>(notify_addr[q as usize], 0),
        }
    }
}

// The fixed queue layout, the contract every userspace driver shares with the kernel. The kernel
// places the rings at these offsets in the DMA region, so it always knows where they are. They
// are **relative to a queue's ring block**: a device's queue `q` puts its rings at
// `q * RING_BLOCK_BYTES` plus each offset. `RING_BLOCK_BYTES` (0x200) holds a whole ring area
// (`RINGS_END_OFFSET_BYTES`) and keeps queue 0 identical to the disk's single-queue layout, whose
// data buffers begin at 0x200 (a disk has no queue 1).
//
// The numbers live in `moho_abi::virtual_io`, which the drivers and
// `crates/direct_memory_access_validator` use too, so the layout
// `distinct_queues_occupy_disjoint_blocks` proves is the layout that runs and the layout each
// driver reads.
use memory_address_kinds::{PhysicalMemoryAddress, VirtualDeviceAddress};
use moho_abi::virtual_io::{
    AVAILABLE_RING_OFFSET_BYTES, DESCRIPTOR_TABLE_OFFSET_BYTES, QUEUE_ENTRIES, RING_BLOCK_BYTES,
    RINGS_END_OFFSET_BYTES, USED_RING_OFFSET_BYTES,
};

/// The most virtqueues the confinement drives per device. A virtio-net device needs two (receive =
/// queue 0, transmit = queue 1); the disk uses only queue 0. Fixed and small on purpose: one
/// kernel-private shadow frame per device holds every queue's shadow rings, so the ceiling is what
/// fits there (`MAXIMUM_QUEUES * RING_BLOCK_BYTES <= FRAME_BYTES`), asserted below, not a policy dial.
pub(crate) const MAXIMUM_QUEUES: usize = direct_memory_access_validator::MAXIMUM_QUEUES as usize;

// The shadow frame must hold every queue's ring block, and a queue's ring area must fit in its
// block. Both are compile-time facts, so break the build if a future edit violates either.
const _: () = assert!(
    RINGS_END_OFFSET_BYTES <= RING_BLOCK_BYTES,
    "a queue's rings overflow its ring block"
);
const _: () = assert!(
    MAXIMUM_QUEUES as u64 * RING_BLOCK_BYTES <= page_frames::FRAME_BYTES,
    "the shadow frame cannot hold every queue's ring block",
);

/// The address `offset_bytes` past `base`, inside a region the caller has checked holds it.
///
/// Name: provisional, minted 2026-12-24 (UTC) by lane/virtual-io-address-kinds.
const fn at_offset(base: PhysicalMemoryAddress, offset_bytes: u64) -> PhysicalMemoryAddress {
    PhysicalMemoryAddress::new(base.get() + offset_bytes)
}

/// Queue `q`'s ring block base, relative to a region (driver DMA or shadow) base. The proved
/// function, for the same reason the constants above are aliases.
const fn queue_block(q: u16) -> u64 {
    direct_memory_access_validator::queue_block(q)
}

// Descriptor flags, for the attacker tests in `virtio/tests.rs`, which build descriptor words by
// hand; the validator's own are `direct_memory_access_validator::F_NEXT` and `F_INDIRECT`.
#[cfg(test)]
const VIRTQ_DESC_F_NEXT: u16 = 1;
#[cfg(test)]
const VIRTQ_DESC_F_INDIRECT: u16 = 4;

// Locks that guard struct fields in this file:
//     D    `DEVICES`

/// One block device the kernel operates the transport for.
struct Device {
    /// This slot's generational name: what an `Object::VirtualIo` capability carries, and what
    /// [`unregister`] takes. Kept in the entry so a walk by owner can name the device it finds.
    name: u64, // [D]
    /// The thread whose death releases this device (see [`bind_to_current_thread`]), or `None`
    /// for a device that lives for the boot.
    owner: Option<crate::thread::ThreadId>, // [D]
    transport: Transport,                             // [D]
    direct_memory_access_base: PhysicalMemoryAddress, // [D]
    direct_memory_access_size: u64,                   // [D]
    /// The last available-ring index we have already validated and forwarded, **per queue**.
    /// Descriptors are only ever *added* by the driver, so we validate the new ones each notify;
    /// RX and TX advance independently, so each queue keeps its own high-water mark.
    last_avail: [u16; MAXIMUM_QUEUES], // [D]
    /// Which 32-bit word of the feature bits the driver's next `DRIVER_FEATURES` write targets
    /// (`DRIVER_FEATURES_SEL`: 0 = features 0..31, 1 = 32..63). Tracked so a feature write can have
    /// the ring-layout features the validator cannot police stripped from whichever word carries
    /// them. See `sanitize_driver_features`.
    driver_features_sel: u32, // [D]
    /// Physical base of the kernel-private shadow page: the descriptor table and available ring
    /// the device reads, copied here by `notify` after validation, so the bytes the device reads
    /// are the bytes the kernel validated. See nifeos/record:notes/dma.md, "The shadow descriptor ring".
    shadow_base: PhysicalMemoryAddress, // [D]
    /// Whether another entry for the same hardware has reset the device since this entry's driver
    /// last touched it. Set by [`write_register`] when another entry's driver resets the device and
    /// the reset reads back; cleared whenever this entry's driver writes a register, sets up a
    /// queue or notifies. While it is set the device holds nothing this entry programmed, so
    /// [`unregister`] frees the entry without resetting the device, which would wipe the newer
    /// driver's queues and lose the request it has in flight. Name: provisional.
    superseded: bool, // [D]
}

/// The most virtio transports the kernel drives **at once**. Fixed-size, so probing never allocates.
///
/// A slot comes back when its driver dies ([`bind_to_current_thread`], [`unregister`]), so this
/// counts live transports, not every transport a boot has wired. A name that outlives its device
/// is refused, not resolved to the device that took the slot next (§16 (object revocation), amendment of 2026-10-27).
/// See nifeos/record:notes/virtual-io.md, "The kernel's half".
///
/// Twelve: the full kernel and system suites pass on all three architectures at twelve, where
/// thirty-four were needed while no slot came back. Ten bumps of this number are not coming back.
const MAXIMUM_DEVICES: usize = 12;

/// The device table: `generational_table::Table`, the machinery regions and thread ids use, so a
/// removal bumps the slot's generation and every outstanding name goes stale.
struct Devices {
    table: generational_table::Table<Device, MAXIMUM_DEVICES>, // [D]
}

/// The device table's typed name for a device id. A temporary adapter: a device is still named
/// by a `u64` across the kernel, and this is the one edge where that word becomes the table's
/// `Key`. It goes when the device id is that `Key` itself.
#[inline(always)]
const fn device_entry(id: u64) -> generational_table::Key<Device> {
    generational_table::Key::from_bits(id)
}

impl Devices {
    fn get(&self, id: u64) -> Option<&Device> {
        self.table.get(device_entry(id))
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Device> {
        self.table.get_mut(device_entry(id))
    }
}

static DEVICES: InterruptSafeMutualExclusionLock<Devices> = InterruptSafeMutualExclusionLock::new(
    rank::VIRTUAL_IO,
    Devices {
        table: generational_table::Table::new(),
    },
);

/// How many live devices have an owner. [`release_owned_by`] runs on every thread removal, and
/// reads this first so a boot with no owned device pays one load and no lock.
static OWNED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Register the block device and its DMA region with the transport layer. Returns its id, which
/// is what goes inside an `Object::VirtualIo` capability. The driver never sees the device's
/// registers on either bus; it drives the device through that capability.
///
/// `rid` is the PCIe requester id, `None` on virtio-mmio. With an IOMMU active and a `rid`, the
/// device is confined in hardware to its DMA region plus the shadow page before it is entered in
/// the table; the shadow ring stays as defence in depth (nifeos/record:notes/dma.md). Returns `None`, with the
/// device unregistered and still blocked, when the IOMMU refuses to attach it
/// ([`crate::iommu::confine`] prints why), and `None` when no frame is free for the shadow ring.
///
/// A virtio-mmio device has no IOMMU in front of it, so it is registered only when the owner opted
/// in (§23 (multi-queue DMA confinement), `unconfined_device`); `None` otherwise, and the gate's
/// line says why.
pub(crate) fn register(
    transport: Transport,
    direct_memory_access_base: PhysicalMemoryAddress,
    direct_memory_access_size: u64,
    rid: Option<u32>,
) -> Option<u64> {
    if let Transport::Mmio { .. } = transport {
        crate::unconfined_device::admit(
            machine_discovery::unconfined_direct_memory_access::Driver::VirtualIoMmio,
            None,
        )
        .ok()?;
    }
    // Zeroed so a stale word can never look like a valid descriptor before the first copy.
    let shadow_base = crate::memory::alloc_zeroed()?.physical_address();

    // Confine the device in hardware before it is entered in the table. Done outside the DEVICES
    // lock: building the domain allocates page-table frames, and the IOMMU attach takes its own
    // lock, so keeping both off the VIRTUAL_IO rank keeps the lock order a plain leaf (sync::rank).
    if let Some(rid) = rid
        && crate::iommu::is_active()
    {
        let regions = crate::iommu::virtual_io_regions(
            direct_memory_access_base,
            direct_memory_access_size,
            shadow_base,
        );
        if crate::iommu::confine(rid, &regions).is_err() {
            crate::memory::free(page_frames::PageFrame::from_physical_address(shadow_base));
            return None;
        }
        crate::user::virtual_io_grant::domain_replaced(rid);
    }

    let mut devs = DEVICES.lock();
    let id = devs
        .table
        .insert_with_key(|key| Device {
            name: key.to_bits(),
            owner: None,
            transport,
            direct_memory_access_base,
            direct_memory_access_size,
            last_avail: [0; MAXIMUM_QUEUES],
            driver_features_sel: 0,
            shadow_base,
            superseded: false,
        })
        .expect("more virtio devices live at once than MAXIMUM_DEVICES")
        .to_bits();
    Some(id)
}

/// Make the calling thread the owner of device `id`: when that thread is removed from the thread
/// table, the device is [`unregister`]ed. Called by the thread that becomes the driver, as its
/// first act, so the owner is alive when it is recorded and cannot die before it is.
///
/// A device nobody binds lives for the boot, which is what a long-lived service (the entropy
/// service, the boot-time devices) wants. Returns `false` for a name that is not live.
pub(crate) fn bind_to_current_thread(id: u64) -> bool {
    let tid = crate::arch::read_current_thread();
    let mut devs = DEVICES.lock();
    let Some(dev) = devs.get_mut(id) else {
        return false;
    };
    if dev.owner.replace(tid).is_none() {
        OWNED.fetch_add(1, core::sync::atomic::Ordering::Release);
    }
    true
}

/// Release every device owned by thread `tid`, which has just left the thread table. The hook
/// `Threads::remove` calls, so a driver that exits, is killed or has its region destroyed gives
/// its slot back by the one path they all share.
///
/// Runs under `IPC_TABLES` (rank 60) and takes `DEVICES` (`VIRTUAL_IO`, 56), the frame allocator
/// and nothing above them.
pub(crate) fn release_owned_by(tid: crate::thread::ThreadId) {
    if OWNED.load(core::sync::atomic::Ordering::Acquire) == 0 {
        return;
    }
    loop {
        let found = {
            let devs = DEVICES.lock();
            devs.table
                .values()
                .find(|d| d.owner == Some(tid))
                .map(|d| d.name)
        };
        let Some(id) = found else { return };
        unregister(id);
    }
}

/// **Release device `id`**: reset it, bump its slot's generation and free the slot, so the next
/// `register` can take it and a capability still naming `id` is refused. Returns whether `id` was
/// live.
///
/// The reset writes zero to the status register and waits for it to read back zero, as the virtio
/// specification asks of a driver, so the device holds no queue, feature or interrupt the dead
/// driver programmed and stops reading memory that is about to be reused. The kernel-private shadow
/// frame goes back to the allocator after the reset. The driver's DMA region is the caller's, as it
/// was at `register`. See nifeos/record:notes/virtual-io.md, "The kernel's half".
///
/// The reset is skipped when the entry is [`Device::superseded`]: another driver of the same
/// hardware has reset it since this one last touched it, so the device already holds nothing of
/// this entry's, and resetting it again would take the newer driver's queues and its request in
/// flight with it. That is what happens when a killed driver is reaped after its successor has
/// started (nifeos/nife#4129).
pub(crate) fn unregister(id: u64) -> bool {
    let removed = {
        let mut devs = DEVICES.lock();
        let Some(mut dev) = devs.table.remove(device_entry(id)) else {
            return false;
        };
        if !dev.superseded {
            dev.transport.write_reg(REG_STATUS, 0);
            // Bounded: a device that never reads back zero is as quiet as it will get.
            dev.transport.reset_has_landed();
        }
        dev
    };
    if removed.owner.is_some() {
        OWNED.fetch_sub(1, core::sync::atomic::Ordering::Release);
    }
    crate::memory::free(page_frames::PageFrame::from_physical_address(
        removed.shadow_base,
    ));
    true
}

/// **Take PCI function `d` from every mediated driver and reset it**, for a starter about to grant
/// it direct. Every entry for this hardware leaves the table, so the name of a mediated driver
/// registered before this is refused from here on and its death touches no register of the new
/// driver's device. A starter must not [`register`] the function while a direct driver has it.
///
/// Table removal and reset are one `DEVICES` critical section, so this cannot overlap the reset in
/// [`unregister`]; the poll for the reset is bounded and runs with interrupts masked, as there. Two
/// accesses to one function at once from the kernel are never right, and QEMU
/// refuses the second with a bus error the kernel cannot survive: a virtio-gpu reset waits for
/// QEMU's main loop with its global lock dropped, and the device's re-entrancy guard is set
/// throughout (QEMU `system/memory.c`, `access_with_adjusted_size`; nifeos/nife#4439).
///
/// OpenBSD's autoconf keeps the same rule by construction: one driver is attached to a device, and
/// `config_detach` ends it before another may attach.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/virtio-gpu-reset-reentrancy.
pub(crate) fn take_for_direct_grant(d: &crate::pci::PciVirtualIoDevice) {
    let mut transport = Transport::pci(d);
    let hardware = transport.hardware_address();
    let mut shadows = [None; MAXIMUM_DEVICES];
    {
        let mut devs = DEVICES.lock();
        for shadow in &mut shadows {
            let found = devs
                .table
                .values()
                .find(|dev| dev.transport.hardware_address() == hardware)
                .map(|dev| dev.name);
            let Some(dev) = found.and_then(|name| devs.table.remove(device_entry(name))) else {
                break;
            };
            if dev.owner.is_some() {
                OWNED.fetch_sub(1, core::sync::atomic::Ordering::Release);
            }
            *shadow = Some(dev.shadow_base);
        }
        transport.write_reg(REG_STATUS, 0);
        // Bounded: a device that never reads back zero is as quiet as it will get.
        transport.reset_has_landed();
    }
    for shadow in shadows.into_iter().flatten() {
        crate::memory::free(page_frames::PageFrame::from_physical_address(shadow));
    }
}

/// The second word (bits 32 to 63) of the features PCI function `d` offers. Selecting it changes
/// nothing the device acts on. Read under `DEVICES`, so it cannot overlap a reset of the function
/// (see [`take_for_direct_grant`]).
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/virtio-gpu-reset-reentrancy.
pub(crate) fn high_feature_word(d: &crate::pci::PciVirtualIoDevice) -> u32 {
    let mut transport = Transport::pci(d);
    let _devices = DEVICES.lock();
    transport.write_reg(REG_DEVICE_FEATURES_SEL, 1);
    transport.read_reg(REG_DEVICE_FEATURES)
}

/// Run `access`, the kernel's stores to a PCI function's BAR, while no reset made here is under way
/// (see [`take_for_direct_grant`]).
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/virtio-gpu-reset-reentrancy.
pub(crate) fn outside_any_reset<R>(access: impl FnOnce() -> R) -> R {
    let _devices = DEVICES.lock();
    access()
}

/// How many times a reset reads the status register waiting to land.
const RESET_POLLS: u32 = 100_000;

/// How many devices are registered right now. Test support and the exit criterion's witness.
#[cfg(test)]
pub(crate) fn live_count() -> usize {
    DEVICES.lock().table.len()
}

/// Whether a transport is registered for the virtio-mmio slot at `mmio_phys`: whether anything
/// started a driver on it. Test support, for the one mmio device the aarch64 and riscv64 runners
/// keep (milestone 1203 (the aarch64 and riscv64 runners move virtio to PCI behind their IOMMU)).
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[cfg(feature = "system_tests")]
pub(crate) fn mmio_device_is_registered(mmio_phys: u64) -> bool {
    DEVICES
        .lock()
        .table
        .iter()
        .any(|(_, d)| matches!(d.transport, Transport::Mmio { mmio_phys: p } if p == mmio_phys))
}

fn reg_read(mmio_phys: u64, off: u64) -> u32 {
    // SAFETY: the virtio-mmio window is mapped device memory (mmu::map_everything); off is a v2
    // register within a slot.
    unsafe {
        core::ptr::read_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(mmio_phys + off)).get() as *const u32,
        )
    }
}
fn reg_write(mmio_phys: u64, off: u64, v: u32) {
    // SAFETY: as above.
    unsafe {
        core::ptr::write_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(mmio_phys + off)).get() as *mut u32,
            v,
        );
    }
}

/// Read `n` bytes from a physical address in the DMA region, through the direct map. Used by the
/// validator to walk the driver's descriptor table and available ring.
fn direct_memory_access_read16(phys: PhysicalMemoryAddress) -> u16 {
    // SAFETY: `phys` lies in the DMA region, which `mmu::map_everything` covers, so `phys_to_virt` names mapped memory. Volatile because this is the DRIVER's memory: the validator must read what is there now, not a value the compiler cached.
    unsafe { core::ptr::read_volatile(mmu::phys_to_virt(phys).get() as *const u16) }
}
fn direct_memory_access_read64(phys: PhysicalMemoryAddress) -> u64 {
    // SAFETY: `phys` lies in the DMA region, which `mmu::map_everything` covers, so `phys_to_virt` names mapped memory. Volatile because this is the DRIVER's memory: the validator must read what is there now, not a value the compiler cached.
    unsafe { core::ptr::read_volatile(mmu::phys_to_virt(phys).get() as *const u64) }
}

/// Write into the kernel-private shadow ring, through the direct map. The shadow page is a
/// kernel-owned frame, so this is a plain store to memory only the kernel names.
fn direct_memory_access_write16(phys: PhysicalMemoryAddress, v: u16) {
    // SAFETY: the shadow ring is a kernel-owned frame reached through the direct map, so this is an ordinary store to memory only the kernel names.
    unsafe { core::ptr::write_volatile(mmu::phys_to_virt(phys).get() as *mut u16, v) }
}
fn direct_memory_access_write64(phys: PhysicalMemoryAddress, v: u64) {
    // SAFETY: the shadow ring is a kernel-owned frame reached through the direct map, so this is an ordinary store to memory only the kernel names.
    unsafe { core::ptr::write_volatile(mmu::phys_to_virt(phys).get() as *mut u64, v) }
}

/// The security-critical step: validate the driver's descriptors and copy them into the shadow
/// ring the device reads. Returns false if any descriptor escapes the DMA region.
///
/// A thin adapter over `crates/direct_memory_access_validator::validate_and_shadow`, which Kani
/// proves for every input: ring physical addresses, the direct-map functions and `QUEUE_ENTRIES`
/// pass straight through. See nifeos/record:notes/dma.md and nifeos/record:notes/verification.md.
#[allow(clippy::too_many_arguments)]
fn validate_and_shadow(
    direct_memory_access_base: VirtualDeviceAddress,
    direct_memory_access_size: u64,
    driver_desc: PhysicalMemoryAddress,
    driver_avail: PhysicalMemoryAddress,
    shadow_desc: PhysicalMemoryAddress,
    shadow_avail: PhysicalMemoryAddress,
    from_idx: u16,
    to_idx: u16,
    read16: &dyn Fn(PhysicalMemoryAddress) -> u16,
    read64: &dyn Fn(PhysicalMemoryAddress) -> u64,
    write16: &dyn Fn(PhysicalMemoryAddress, u16),
    write64: &dyn Fn(PhysicalMemoryAddress, u64),
) -> bool {
    direct_memory_access_validator::validate_and_shadow(
        direct_memory_access_base,
        direct_memory_access_size,
        driver_desc,
        driver_avail,
        shadow_desc,
        shadow_avail,
        from_idx,
        to_idx,
        QUEUE_ENTRIES,
        read16,
        read64,
        write16,
        write64,
    )
}

/// Errors the transport can return to the driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportError {
    /// No such device id.
    NoDevice,
    /// The queue is out of range, does not fit in the DMA region, or `QUEUE_NUM_MAX` is too small.
    BadQueue,
    /// The queue is in range but was never set up, so it has no doorbell to ring: milestone 112
    /// (the SAFETY comments that bind nobody).
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1128-step-10-numbers-and-refusals.
    QueueNotSetUp,
    /// **A descriptor pointed outside the driver's DMA region.** The device was NOT told to go.
    DmaEscape,
}

/// Read a device register the driver is allowed to see (status, features, interrupt status).
///
/// `off` is the caller's, and the mmio arm adds it to the slot's physical base and reads through
/// the direct map, so an offset past the slot would read whatever RAM or device lies there. Only
/// an aligned word inside the device's own slot is answered.
pub(crate) fn read_register(id: u64, off: u64) -> Option<u32> {
    if !register_in_slot(off) {
        return None;
    }
    let devs = DEVICES.lock();
    let dev = devs.get(id)?;
    Some(dev.transport.read_reg(off))
}

/// Whether `off` names an aligned 32-bit register inside one virtio-mmio slot.
fn register_in_slot(off: u64) -> bool {
    off.is_multiple_of(4) && off < SLOT_STRIDE
}

/// Write one of the DMA-*safe* registers (status, features selection, interrupt ack). Refuses the
/// DMA-critical ones (queue addresses, notify), which have their own validated paths.
pub(crate) fn write_register(id: u64, off: u64, val: u32) -> Result<(), TransportError> {
    // Only these offsets are safe to pass straight through. Everything to do with queue setup or
    // notification goes through setup_queue / notify, which validate.
    const SAFE: &[u64] = &[
        REG_STATUS,
        REG_DEVICE_FEATURES_SEL,
        REG_DRIVER_FEATURES_SEL,
        REG_DRIVER_FEATURES,
        REG_INTERRUPT_ACK,
    ];
    if !SAFE.contains(&off) {
        return Err(TransportError::BadQueue);
    }
    let mut devs = DEVICES.lock();
    let dev = devs.get_mut(id).ok_or(TransportError::NoDevice)?;
    dev.superseded = false;

    // Feature negotiation is a two-step dance: the driver selects a 32-bit word with
    // `DRIVER_FEATURES_SEL`, then writes that word with `DRIVER_FEATURES`. We remember the selector
    // so the write can have the ring-layout features the validator cannot police stripped from
    // whichever word carries them, before the device ever sees the value.
    let val = match off {
        REG_DRIVER_FEATURES_SEL => {
            dev.driver_features_sel = val;
            val
        }
        REG_DRIVER_FEATURES => sanitize_driver_features(dev.driver_features_sel, val),
        _ => val,
    };

    dev.transport.write_reg(off, val);

    // A reset that lands takes the device from every other entry for the same hardware: none of
    // their queues survive it, so none of their releases may reset it again. See
    // [`Device::superseded`].
    if off == REG_STATUS && val == 0 && dev.transport.reset_has_landed() {
        let hardware = dev.transport.hardware_address();
        for (name, other) in devs.table.iter_mut() {
            if name.to_bits() != id && other.transport.hardware_address() == hardware {
                other.superseded = true;
            }
        }
    }
    Ok(())
}

/// Strip the ring-layout features the descriptor validator cannot police from a `DRIVER_FEATURES`
/// word. `sel` is the word the driver selected: 0 = features 0..31, 1 = features 32..63.
///
/// `INDIRECT_DESC` (bit 28) and `RING_PACKED` (bit 34) both change what the device reads
/// descriptors from, which the validator assumes it controls, so both are forced off. See
/// nifeos/record:notes/dma.md, "The shadow descriptor ring".
fn sanitize_driver_features(sel: u32, val: u32) -> u32 {
    const F_INDIRECT_DESC_LO: u32 = 1 << 28; // feature bit 28
    const F_RING_PACKED_HI: u32 = 1 << (34 - 32); // feature bit 34
    match sel {
        0 => val & !F_INDIRECT_DESC_LO,
        1 => val & !F_RING_PACKED_HI,
        _ => val,
    }
}

/// Set up queue `queue` with `num` entries, the kernel choosing the ring addresses: descriptor
/// table and available ring in the kernel-private shadow page, used ring in the driver's region
/// (the device writes only indices and lengths there). Each queue's rings sit at
/// `queue * RING_BLOCK_BYTES` in both. Refuses a queue that is out of range or does not fit.
pub(crate) fn setup_queue(id: u64, num: u16, queue: u16) -> Result<(), TransportError> {
    if queue as usize >= MAXIMUM_QUEUES {
        return Err(TransportError::BadQueue);
    }
    let mut devs = DEVICES.lock();
    let dev = devs.get_mut(id).ok_or(TransportError::NoDevice)?;
    dev.superseded = false;

    // Every queue's ring block must lie inside the driver's DMA region. The last block ends at
    // `MAXIMUM_QUEUES * RING_BLOCK_BYTES`, but this queue only needs its own block plus a ring area.
    let block = queue_block(queue);
    if num == 0
        || num > QUEUE_ENTRIES
        || dev.direct_memory_access_size < block + RINGS_END_OFFSET_BYTES
    {
        return Err(TransportError::BadQueue);
    }
    if dev.transport.queue_num_max(queue) < num {
        return Err(TransportError::BadQueue);
    }

    let desc = at_offset(dev.shadow_base, block + DESCRIPTOR_TABLE_OFFSET_BYTES); // the SHADOW descriptor table (device-read)
    let avail = at_offset(dev.shadow_base, block + AVAILABLE_RING_OFFSET_BYTES); // the SHADOW available ring
    let used = at_offset(
        dev.direct_memory_access_base,
        block + USED_RING_OFFSET_BYTES,
    ); // the used ring stays in the driver's region
    dev.transport.setup_queue(
        queue,
        num,
        identity_device_address(desc),
        identity_device_address(avail),
        identity_device_address(used),
    );
    Ok(())
}

/// The validated "go" for queue `queue`. Validate the descriptor chains the driver has newly
/// published on that queue, copy the validated ones into the queue's shadow ring the device reads,
/// and only then ring the device. If any descriptor escapes the driver's DMA region, the shadow is
/// not published, the device is NOT notified, and the driver gets `DmaEscape`. Each queue keeps its
/// own last-validated index, so a receive submit and a transmit submit never interfere.
///
/// The validator bounds descriptors against the region's device address, which
/// [`identity_device_address`] gives.
pub(crate) fn notify(id: u64, queue: u16) -> Result<(), TransportError> {
    if queue as usize >= MAXIMUM_QUEUES {
        return Err(TransportError::BadQueue);
    }
    let mut devs = DEVICES.lock();
    let dev = devs.get_mut(id).ok_or(TransportError::NoDevice)?;
    dev.superseded = false;

    // An in-range queue may still be unconfigured, and then has no doorbell.
    if !dev.transport.is_doorbell_ready(queue) {
        return Err(TransportError::QueueNotSetUp);
    }

    let block = queue_block(queue);
    let driver_desc = at_offset(
        dev.direct_memory_access_base,
        block + DESCRIPTOR_TABLE_OFFSET_BYTES,
    );
    let driver_avail = at_offset(
        dev.direct_memory_access_base,
        block + AVAILABLE_RING_OFFSET_BYTES,
    );
    let shadow_desc = at_offset(dev.shadow_base, block + DESCRIPTOR_TABLE_OFFSET_BYTES);
    let shadow_avail = at_offset(dev.shadow_base, block + AVAILABLE_RING_OFFSET_BYTES);
    let to_idx = direct_memory_access_read16(at_offset(driver_avail, 2)); // the driver's avail.idx for this queue

    let ok = validate_and_shadow(
        identity_device_address(dev.direct_memory_access_base),
        dev.direct_memory_access_size,
        driver_desc,
        driver_avail,
        shadow_desc,
        shadow_avail,
        dev.last_avail[queue as usize],
        to_idx,
        &direct_memory_access_read16,
        &direct_memory_access_read64,
        &direct_memory_access_write16,
        &direct_memory_access_write64,
    );
    if !ok {
        return Err(TransportError::DmaEscape);
    }
    dev.last_avail[queue as usize] = to_idx;

    // The shadow writes above must be globally visible before the device is rung: the device is a
    // separate observer that will read the shadow by DMA. See
    // arch::direct_memory_access_write_barrier.
    crate::arch::direct_memory_access_write_barrier();
    dev.transport.notify_queue(queue);
    Ok(())
}

/// Reset device `dev` and take it through the modern handshake up to `FEATURES_OK`, accepting
/// `VERSION_1` and, when the device offers it, `ACCESS_PLATFORM`, and nothing else. The shared first
/// half of the two IOMMU test hooks below; the caller sets up a queue and sets `DRIVER_OK`.
#[cfg(test)]
fn reset_to_features_ok(dev: &mut Device) {
    // Status bits and the two feature words, in the mmio vocabulary the transport speaks.
    const S_ACK: u32 = 1;
    const S_DRIVER: u32 = 2;
    const S_FEATURES_OK: u32 = 8;
    const F_VERSION_1_HI: u32 = 1; // feature bit 32
    const F_ACCESS_PLATFORM_HI: u32 = 1 << 1; // feature bit 33 (set when behind an IOMMU)

    // Reset, then the modern handshake up to FEATURES_OK.
    dev.transport.write_reg(REG_STATUS, 0);
    // Drain after the reset, not before: an earlier test's queue keeps faulting until the reset.
    while crate::iommu::take_fault().is_some() {}
    dev.transport.write_reg(REG_STATUS, S_ACK);
    dev.transport.write_reg(REG_STATUS, S_ACK | S_DRIVER);
    dev.transport.write_reg(REG_DRIVER_FEATURES_SEL, 0);
    dev.transport.write_reg(REG_DRIVER_FEATURES, 0);
    dev.transport.write_reg(REG_DEVICE_FEATURES_SEL, 1);
    let dev_hi = dev.transport.read_reg(REG_DEVICE_FEATURES);
    let mut ack_hi = F_VERSION_1_HI;
    if dev_hi & F_ACCESS_PLATFORM_HI != 0 {
        ack_hi |= F_ACCESS_PLATFORM_HI; // required when iommu_platform=on, else FEATURES_OK sticks off
    }
    dev.transport.write_reg(REG_DRIVER_FEATURES_SEL, 1);
    dev.transport.write_reg(REG_DRIVER_FEATURES, ack_hi);
    dev.transport
        .write_reg(REG_STATUS, S_ACK | S_DRIVER | S_FEATURES_OK);
}

/// The status a test hook sets once its queue is up: `ACKNOWLEDGE | DRIVER | FEATURES_OK |
/// DRIVER_OK`.
#[cfg(test)]
const TEST_HOOK_DRIVER_OK: u32 = 1 | 2 | 8 | 4;

/// Test hook: make device `id` write into its shadow page, which its domain maps read-only, and
/// return the used ring's `flags` word afterwards: `Some(0xffff)` if the write was refused,
/// `Some(0xfffe)` if it landed, or `None` if the device did not serve the request within the
/// bound.
///
/// Points queue 0's used ring into the shadow page, fills `flags` with `0xffff`, and posts one
/// `VIRTIO_BLK_T_IN` read request. The device writes the request's status byte outside the shadow
/// page when it completes the read; once the hook sees status `VIRTIO_BLK_S_OK` it resets the device,
/// waits for the reset to land, and then reads the flags canary, so a device that has not run yet is
/// not mistaken for one whose write was refused and a live device cannot change the word while it is
/// read. No fault record is promised. See nifeos/record:notes/virtual-io.md, "The kernel's half".
#[cfg(test)]
pub(crate) fn provoke_write_to_shadow(id: u64) -> Option<u16> {
    /// (`VIRTIO_BLK_T_IN`) A read (virtio 1.2 section 5.2.6): the device writes the data buffer.
    #[doc(alias = "VIRTIO_BLK_T_IN")]
    const BLOCK_REQUEST_READ: u32 = 0;
    /// (`VIRTQ_DESC_F_WRITE`) The device writes the buffer (virtio 1.2 section 2.7.5): a read's
    /// data, a status byte.
    #[doc(alias = "VIRTQ_DESC_F_WRITE")]
    const DESCRIPTOR_FLAG_DEVICE_WRITES: u16 = 2;
    /// (`VIRTQ_AVAIL_F_NO_INTERRUPT`) The driver asks the device not to interrupt it when a request
    /// completes (virtio 1.2 section 2.7.7).
    #[doc(alias = "VIRTQ_AVAIL_F_NO_INTERRUPT")]
    const AVAILABLE_FLAG_NO_INTERRUPT: u16 = 1;

    let mut devs = DEVICES.lock();
    let dev = devs
        .get_mut(id)
        .expect("provoke_write_to_shadow: no such device");
    reset_to_features_ok(dev);

    let base = dev.direct_memory_access_base;
    let num = dev.transport.queue_num_max(0).min(QUEUE_ENTRIES);
    let desc = at_offset(base, DESCRIPTOR_TABLE_OFFSET_BYTES);
    let avail = at_offset(base, AVAILABLE_RING_OFFSET_BYTES);
    let used = at_offset(dev.shadow_base, USED_RING_OFFSET_BYTES);
    let header = at_offset(base, MAXIMUM_QUEUES as u64 * RING_BLOCK_BYTES);
    let (data, status) = (at_offset(header, 0x40), at_offset(header, 0x240));
    direct_memory_access_write64(header, u64::from(BLOCK_REQUEST_READ)); // type, then reserved
    direct_memory_access_write64(at_offset(header, 8), 0); // sector
    direct_memory_access_write16(status, 0xffff);
    let chain: [(PhysicalMemoryAddress, u64, u16, u16); 3] = [
        (header, 16, VIRTQ_DESC_F_NEXT, 1),
        (
            data,
            512,
            VIRTQ_DESC_F_NEXT | DESCRIPTOR_FLAG_DEVICE_WRITES,
            2,
        ),
        (status, 1, DESCRIPTOR_FLAG_DEVICE_WRITES, 0),
    ];
    for (i, (addr, len, flags, next)) in chain.into_iter().enumerate() {
        let d = at_offset(desc, i as u64 * 16);
        direct_memory_access_write64(d, identity_device_address(addr).get());
        direct_memory_access_write64(
            at_offset(d, 8),
            len | u64::from(flags) << 32 | u64::from(next) << 48,
        );
    }
    // avail = { flags NO_INTERRUPT, idx = 1, ring[0] = head 0 }; used.flags is the canary.
    direct_memory_access_write16(avail, AVAILABLE_FLAG_NO_INTERRUPT);
    direct_memory_access_write16(at_offset(avail, 2), 1);
    direct_memory_access_write16(at_offset(avail, 4), 0);
    direct_memory_access_write16(used, 0xffff);
    direct_memory_access_write16(at_offset(used, 2), 0);
    crate::arch::direct_memory_access_write_barrier();
    dev.transport.setup_queue(
        0,
        num,
        identity_device_address(desc),
        identity_device_address(avail),
        identity_device_address(used),
    );
    dev.transport.write_reg(REG_STATUS, TEST_HOOK_DRIVER_OK);
    // QEMU may serve the kick in the main loop after `notify_queue` returns, so wait for the
    // status byte outside the shadow page; a request no device serves returns `None`.
    dev.transport.notify_queue(0);
    let served = (0..2_000_000).any(|_| {
        core::hint::spin_loop();
        direct_memory_access_read16(status) & 0xff == 0
    });
    // Reset before the read: a live device can still set and clear the word for the kick itself.
    dev.transport.write_reg(REG_STATUS, 0);
    dev.transport.reset_has_landed();
    served.then(|| direct_memory_access_read16(used))
}

/// Test hook: make device `id` emit an address its IOMMU domain does not map, so the IOMMU must
/// fault.
///
/// Goes around the shadow ring, which would refuse first: queue 0's available ring is pointed at
/// `avail_out_of_domain`, filled from the CPU (which the IOMMU does not police), and kicked. The
/// device's first read is the out-of-domain IOVA. See nifeos/record:notes/iommu.md.
#[cfg(test)]
pub(crate) fn provoke_iommu_escape(id: u64, avail_out_of_domain: PhysicalMemoryAddress) {
    let mut devs = DEVICES.lock();
    let dev = devs
        .get_mut(id)
        .expect("provoke_iommu_escape: no such device");
    reset_to_features_ok(dev);

    // Queue 0: descriptor table on the (in-domain) shadow, used ring in the (in-domain) driver
    // region, available ring pointed OUT of the domain. Then DRIVER_OK to make the queue live.
    let num = dev.transport.queue_num_max(0).min(QUEUE_ENTRIES);
    let desc = at_offset(dev.shadow_base, DESCRIPTOR_TABLE_OFFSET_BYTES);
    let used = at_offset(dev.direct_memory_access_base, USED_RING_OFFSET_BYTES);
    dev.transport.setup_queue(
        0,
        num,
        identity_device_address(desc),
        identity_device_address(avail_out_of_domain),
        identity_device_address(used),
    );
    dev.transport.write_reg(REG_STATUS, TEST_HOOK_DRIVER_OK);

    // Publish an available head from the CPU side (bypassing the IOMMU) so the device has a reason to
    // read the available ring. avail = { u16 flags; u16 idx; u16 ring[] }.
    direct_memory_access_write16(avail_out_of_domain, 0); // flags
    direct_memory_access_write16(at_offset(avail_out_of_domain, 2), 1); // idx = 1: one entry available
    direct_memory_access_write16(at_offset(avail_out_of_domain, 4), 0); // ring[0] = head 0
    crate::arch::direct_memory_access_write_barrier();

    // QEMU may serve the kick after `notify_queue(0)` returns; the caller polls the IOMMU's fault
    // queue for the event with a bound.
    dev.transport.notify_queue(0);

    // Reset so a later test does not inherit this queue. The fault event is in the IOMMU's own
    // queue, which a device reset does not touch.
    dev.transport.write_reg(REG_STATUS, 0);
}

/// Test hook: make device `id`, a virtio-blk function, complete one request with every ring and
/// buffer inside its domain, so the device raises queue 0's interrupt (MSI-X table entry 0 on a PCI
/// function). Returns whether the device marked the request used.
///
/// The request is `GET_ID` (virtio 1.1 section 5.2.6): it touches no sector and writes twenty
/// bytes of serial number, so any disk serves. The interrupt confinement tests aim the message it
/// raises somewhere it was never granted. See nifeos/record:notes/iommu.md.
#[cfg(test)]
pub(crate) fn provoke_completion(id: u64) -> bool {
    /// `VIRTIO_BLK_T_GET_ID`, and `VIRTQ_DESC_F_WRITE` (the device writes this buffer).
    const GET_ID: u64 = 8;
    const DEVICE_WRITES: u16 = 2;
    let mut devs = DEVICES.lock();
    let dev = devs
        .get_mut(id)
        .expect("provoke_completion: no such device");
    reset_to_features_ok(dev);

    let base = dev.direct_memory_access_base;
    let num = dev.transport.queue_num_max(0).min(QUEUE_ENTRIES);
    let (desc, avail, used) = (
        at_offset(base, DESCRIPTOR_TABLE_OFFSET_BYTES),
        at_offset(base, AVAILABLE_RING_OFFSET_BYTES),
        at_offset(base, USED_RING_OFFSET_BYTES),
    );
    // The request's three buffers, past every queue's ring block and inside the one frame.
    let header = at_offset(base, MAXIMUM_QUEUES as u64 * RING_BLOCK_BYTES);
    let (serial, status) = (at_offset(header, 0x40), at_offset(header, 0x80));
    direct_memory_access_write64(header, GET_ID); // type, then reserved
    direct_memory_access_write64(at_offset(header, 8), 0); // sector
    direct_memory_access_write16(status, 0xff);
    let chain: [(PhysicalMemoryAddress, u64, u16, u16); 3] = [
        (header, 16, VIRTQ_DESC_F_NEXT, 1),
        (serial, 20, VIRTQ_DESC_F_NEXT | DEVICE_WRITES, 2),
        (status, 1, DEVICE_WRITES, 0),
    ];
    for (i, (addr, len, flags, next)) in chain.into_iter().enumerate() {
        let d = at_offset(desc, i as u64 * 16);
        direct_memory_access_write64(d, identity_device_address(addr).get());
        direct_memory_access_write64(
            at_offset(d, 8),
            len | u64::from(flags) << 32 | u64::from(next) << 48,
        );
    }
    // avail = { flags 0 (interrupt wanted), idx 1, ring[0] = head 0 }; used.idx starts at 0.
    direct_memory_access_write16(avail, 0);
    direct_memory_access_write16(at_offset(avail, 2), 1);
    direct_memory_access_write16(at_offset(avail, 4), 0);
    direct_memory_access_write16(used, 0);
    direct_memory_access_write16(at_offset(used, 2), 0);
    crate::arch::direct_memory_access_write_barrier();
    dev.transport.setup_queue(
        0,
        num,
        identity_device_address(desc),
        identity_device_address(avail),
        identity_device_address(used),
    );
    dev.transport.write_reg(REG_STATUS, TEST_HOOK_DRIVER_OK);
    dev.transport.notify_queue(0);
    // Polled, not read once: QEMU may finish the request on its I/O thread after the kick returns.
    // The interrupt follows the used ring's update, so a caller that wants it polls for it too.
    let completed = (0..2_000_000).any(|_| {
        core::hint::spin_loop();
        direct_memory_access_read16(at_offset(used, 2)) == 1
    });
    dev.transport.write_reg(REG_STATUS, 0);
    completed
}

/// Test hook: reset every block device but the one whose requester id is `keep`, so none of them
/// DMAs, faults or interrupts while a confinement test reads the IOMMU's fault records. Also called
/// by `user::virtual_io_service::start_attacker_direct`, which the system tests' direct escape test
/// drives.
#[cfg(target_arch = "x86_64")]
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) fn quiesce_block_devices_except(keep: u32) {
    // Bounded at 8 so a discovery bug is a fast loop, not a hang.
    for n in 0..8 {
        let Some(mut other) = find_block_device_n(n) else {
            break;
        };
        if other.rid != Some(keep) {
            other.transport.write_reg(REG_STATUS, 0);
        }
    }
}

#[cfg(test)]
mod tests;
