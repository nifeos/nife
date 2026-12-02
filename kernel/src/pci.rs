//! PCIe enumeration and virtio-pci bring-up. Not a driver.
//!
//! The kernel walks the bus, finds a device, brings its register blocks up and hands a userspace
//! driver a confined transport capability. The decode logic (ECAM addressing, BAR sizing,
//! capability parsing) lives in the host-tested `pci` crate; this module supplies the volatile
//! accessors into the mapped ECAM window and the policy: which device, where BARs go, which command
//! bits to set. Every window comes through `memory::pci_regions()`, and a machine that names none
//! answers every probe with "nobody home", no MMIO touched. How a function's interrupt is chosen
//! is the machine's answer (nifeos/record:notes/pcie.md, "Placing BARs, and routing interrupts"). See
//! nifeos/record:notes/pcie.md and nifeos/record:notes/pcie-transport-scope.md.
//!
//! # BUGS
//!
//! - INTx is routed right only on bus 0: `intx_intid` swizzles by the function's own device number
//!   and does not compose each bridge's rotation (PCI-to-PCI Bridge Architecture Specification
//!   1.2, section 9). No run meets it, since both `virt` boards are flat and `x86_64` routes by
//!   MSI. The bus server of milestone 1064 (PCI enumeration leaves the kernel) owns the route.

use core::sync::atomic::{AtomicU16, AtomicU64, Ordering};

use page_tables::PAGE_SIZE;
use pci_configuration_space::{
    Bar, BarError, BarSlot, BarSpace, BusDeviceFunction, ConfigurationAccess, walk,
};

use crate::arch::mmu::{self, PCI_BAR_MAPPED, PCI_ECAM_BUSES};

/// One bus of ECAM configuration space: 32 devices of 8 functions of 4 KiB.
const BUS_BYTES: u64 = 0x10_0000;

/// How many buses of configuration space this kernel has mapped, and may therefore read. Zero
/// means no survey has run and [`ecam_buses`] answers the architecture's compiled-in default.
/// A runtime value because a controller behind a root port needs the bus behind that port mapped,
/// and nothing compiled in knows which bus that is (nifeos/record:notes/pcie.md, "More than one bus").
static ECAM_BUSES: AtomicU16 = AtomicU16::new(0);

/// The ECAM window's physical base, cached from `memory::pci_regions` by
/// [`is_host_bridge_present`]. Zero means "not cached yet, or no bridge", and cannot collide with a
/// real value: no machine puts config space at physical zero (that is RAM or a vector table
/// everywhere this runs).
static ECAM_BASE: AtomicU64 = AtomicU64::new(0);

/// The shared bump cursor for kernel-assigned BARs, starting at the discovered 32-bit memory
/// window's base. One cursor that only advances, because every function the kernel places (the
/// virtio devices, and on riscv the IOMMU) draws from it and two cursors would hand out one address
/// twice. Enumeration runs on the boot hart alone; the atomics are not for contention.
static BAR_NEXT: AtomicU64 = AtomicU64::new(0);

/// One past the last byte a BAR may occupy: the discovered window base plus the mapped slice
/// (`mmu::map_everything` maps the same `PCI_BAR_MAPPED`-capped slice, so this limit is exactly
/// what is addressable).
static BAR_LIMIT: AtomicU64 = AtomicU64::new(0);

/// virtio's PCI vendor id (Red Hat, 0x1af4), from virtio 1.2, section 4.1.2.
const VIRTUAL_IO_VENDOR: u16 = 0x1af4;
/// The modern virtio block device id: 0x1040 plus device type 2 (virtio 1.2, section 4.1.2.1).
const VIRTUAL_IO_BLOCK_MODERN: u16 = 0x1042;
/// The transitional (legacy-capable) virtio block device id (virtio 1.2, section 4.1.2.1). This
/// module does not drive legacy functions, but it recognizes the id so it can say "found a disk,
/// but it is transitional" instead of "no disk".
const VIRTUAL_IO_BLOCK_TRANSITIONAL: u16 = 0x1001;
/// The modern virtio network device id: 0x1040 plus device type 1 (virtio 1.2, section 4.1.2.1).
const VIRTUAL_IO_NETWORK_MODERN: u16 = 0x1041;
/// The transitional virtio network device id, the legacy twin of [`VIRTUAL_IO_NETWORK_MODERN`].
const VIRTUAL_IO_NETWORK_TRANSITIONAL: u16 = 0x1000;
/// The modern virtio GPU device id: 0x1040 plus device type 16 (virtio 1.2, section 4.1.2.1).
/// There is no transitional twin: the legacy id space (0x1000 to 0x103f) was allocated before
/// virtio-gpu existed.
const VIRTUAL_IO_GPU_MODERN: u16 = 0x1050;
/// The modern virtio input device id: 0x1040 plus device type 18 (virtio 1.2, section 4.1.2.1).
/// No transitional twin, for the GPU's reason. The id names the device class, not the keyboard:
/// QEMU's `virtio-keyboard-pci` and `virtio-tablet-pci` both present it.
const VIRTUAL_IO_INPUT_MODERN: u16 = 0x1052;
/// The modern virtio entropy device id: 0x1040 plus device type 4 (virtio 1.2, section 4.1.2.1).
const VIRTUAL_IO_ENTROPY_MODERN: u16 = 0x1044;
/// The transitional virtio entropy device id, the legacy twin of [`VIRTUAL_IO_ENTROPY_MODERN`].
const VIRTUAL_IO_ENTROPY_TRANSITIONAL: u16 = 0x1005;

/// The virtio network device type (virtio 1.2, section 5), as the virtio-mmio `DeviceID` register
/// reports it and the PCI ids above encode it (`0x1040 + type`). A PCI function wrapped in a
/// virtio transport carries its type, so a driver's `DeviceID` read answers on either bus.
const VIRTUAL_IO_TYPE_NETWORK: u32 = 1;
/// The virtio block device type (virtio 1.2, section 5.2).
const VIRTUAL_IO_TYPE_BLOCK: u32 = 2;
/// The virtio entropy device type (virtio 1.2, section 5.4).
const VIRTUAL_IO_TYPE_ENTROPY: u32 = 4;
/// The virtio GPU device type (virtio 1.2, section 5.7).
const VIRTUAL_IO_TYPE_GPU: u32 = 16;
/// The virtio input device type (virtio 1.2, section 5.8).
const VIRTUAL_IO_TYPE_INPUT: u32 = 18;

/// The virtio-pci "no vector" value for `config_msix_vector` and `queue_msix_vector` (virtio 1.2,
/// section 4.1.4.3). Written to a queue's vector field it means "raise no MSI-X for this queue",
/// which is also what a device reset leaves there.
pub(crate) const VIRTUAL_IO_MSIX_NO_VECTOR: u16 = 0xffff;

/// The NVMe class code: mass storage (0x01), non-volatile memory (0x08), NVMe I/O (0x02). Matched
/// by class rather than by vendor and device id: QEMU's controller is Red Hat 1b36:0010, real
/// drives are anything at all, and the class triple is the one identity the Non-Volatile Memory
/// Express Base Specification 1.4, section 3.1 requires of every one of them.
const CLASS_NON_VOLATILE_MEMORY_EXPRESS: u32 = 0x01_08_02;

/// The xHCI class code: serial bus (0x0c), USB (0x03), xHCI (0x30). Matched by class for
/// [`CLASS_NON_VOLATILE_MEMORY_EXPRESS`]'s reason: the class triple is what the eXtensible Host
/// Controller Interface specification 1.2, section 5.2.1 requires of every controller.
const CLASS_EXTENSIBLE_HOST_CONTROLLER_INTERFACE: u32 = 0x0c_03_30;

/// **Where a function writes to raise an interrupt, and what it writes there.** One MSI or MSI-X
/// message (PCI Local Bus Specification 3.0, section 6.8.2.7), as the machine's interrupt
/// controller defines it.
///
/// The pair is the PCI specification's, not any one architecture's: the x86 local APIC takes a
/// vector in `data` at an address encoding the destination processor, and a GICv3 interrupt
/// translation service takes an event id at its doorbell register. This module writes whatever
/// pair `arch::interrupt_controller::alloc_msi_vector` hands it and understands neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MsiTarget {
    /// The address the function writes to, the specification's "Message Address" (section
    /// 6.8.1.4). Written to the low two dwords of an MSI-X entry.
    pub message_address: u64,
    /// The value it writes there, the specification's "Message Data".
    pub data: u32,
}

/// The exclusive bus-number bound every walk in this module passes to `pci_configuration_space::walk`: how many buses
/// of configuration space are mapped, so how many can be read without faulting.
///
/// Returns the compiled-in `PCI_ECAM_BUSES` until [`survey`] has run, and what the survey found
/// afterwards. On both `virt` boards no survey runs and this is 1.
///
/// Name: provisional (milestone 320 (every PCI bus the machine has)), with [`ecam_bytes`]. calef
/// names public items.
pub(crate) fn ecam_buses() -> u16 {
    match ECAM_BUSES.load(Ordering::Relaxed) {
        0 => PCI_ECAM_BUSES,
        n => n,
    }
}

/// Bytes of ECAM the direct map must cover, for each architecture's `map_everything`.
///
/// The caller still clamps against the window the machine described: a survey cannot report a bus
/// outside it, but `PCI_ECAM_BUSES` on a machine that describes less than one bus could.
///
/// Name: provisional (milestone 320 (every PCI bus the machine has)), every name listed here: this,
/// [`ecam_buses`], [`survey`] and `NIFE_PCIE_ROOT_PORT` in `helpers/qemu-runner-x86_64.sh`. calef
/// names public items.
pub fn ecam_bytes() -> u64 {
    u64::from(ecam_buses()) * BUS_BYTES
}

/// Print every function on every bus the machine has, and record how many buses that is.
/// Returns the number of functions found.
///
/// On `x86_64` it runs before the fine map replaces the boot map, while every bus the MCFG
/// describes is readable; called later it would read off the end of the mapped window. On riscv64
/// `bring_up_jh7110_root_port` calls it once the port forwards, over exactly the buses mapped. It
/// prints the list rather than a count, because a missing disk hides in an ordinary count. The bus
/// range it records is contiguous from 0, not the set found (nifeos/record:notes/pcie.md, "More than one bus",
/// and its `BUGS`).
///
/// Name: provisional (milestone 320 (every PCI bus the machine has)), with [`ecam_bytes`]. calef
/// names public items.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub(crate) fn survey() -> usize {
    if !is_host_bridge_present() {
        return 0;
    }
    // The whole window the machine described, which is what is readable right now and is never
    // what stays mapped. `pci_configuration_space::walk` clamps this to 256 itself.
    let described =
        crate::memory::pci_regions().map_or(0, |((_, size), _)| (size / BUS_BYTES).min(256) as u16);

    let (mut functions, mut highest) = (0usize, 0u8);
    for f in walk(&mut Ecam, 0, described) {
        functions += 1;
        let at = f.bus_device_function();
        highest = highest.max(at.bus());
        match f.bridge() {
            Some(b) => {
                highest = highest.max(b.subordinate());
                crate::println!(
                    "                {:02x}:{:02x}.{} {:04x}:{:04x} class {:06x} \
                     bridge to buses {:02x}..={:02x}",
                    at.bus(),
                    at.device(),
                    at.function(),
                    f.vendor_id(),
                    f.device_id(),
                    f.class(),
                    b.secondary(),
                    b.subordinate(),
                );
            }
            None => crate::println!(
                "                {:02x}:{:02x}.{} {:04x}:{:04x} class {:06x}",
                at.bus(),
                at.device(),
                at.function(),
                f.vendor_id(),
                f.device_id(),
                f.class(),
            ),
        }
    }

    // `highest` takes a bridge's SUBORDINATE bus and not only the buses that answered, because a
    // subtree firmware left room in is a subtree a hotplugged device appears in, and because a
    // bridge whose secondary bus is empty still decodes it.
    let buses = u16::from(highest) + 1;
    ECAM_BUSES.store(buses.min(described.max(1)), Ordering::Relaxed);
    crate::println!(
        "                {functions} function(s) over {} bus(es) of the {described} described; \
         mapping {} KiB of config space",
        buses,
        ecam_bytes() / 1024,
    );
    functions
}

/// True when `memory::pci_regions()` named a host bridge, caching its windows on first call.
/// Every public entry point checks this before touching config space, so a machine with nothing
/// recorded (the JH7110's tree, an x86 machine with no MCFG) reports nobody home with no MMIO
/// access. Single-hart boot-path code (see `BAR_NEXT`); the store order (cursor and limit before
/// the base that stands for "present") is documentation, not synchronization.
fn is_host_bridge_present() -> bool {
    if ECAM_BASE.load(Ordering::Relaxed) != 0 {
        return true;
    }
    let Some(((ecam, _), (bar, bar_size))) = crate::memory::pci_regions() else {
        return false;
    };
    BAR_NEXT.store(bar, Ordering::Relaxed);
    BAR_LIMIT.store(bar + PCI_BAR_MAPPED.min(bar_size), Ordering::Relaxed);
    ECAM_BASE.store(ecam, Ordering::Relaxed);
    true
}

/// Size the memory BARs of `bus_device_function` with [`pci_configuration_space::read_bars`],
/// saying which BARs it refused and why. A refused BAR is absent from the result, so a driver that
/// needs it finds no BAR there.
fn read_bars(bus_device_function: BusDeviceFunction) -> [Option<Bar>; 6] {
    memory_bars(bus_device_function, &mut Ecam, &mut |index, reason| {
        crate::println!(
            "  pci: {:02x}:{:02x}.{} BAR{index} refused ({reason:?}); leaving it out",
            bus_device_function.bus(),
            bus_device_function.device(),
            bus_device_function.function(),
        );
    })
}

/// **The memory BARs of a function**, by slot, with each refused slot and its reason passed to
/// `refused`. An I/O BAR is left out: its base is a port number, and [`place_bars`] maps and moves
/// what it is given as physical memory.
///
/// The crate sizes an I/O BAR too, by writing all-ones to it, so I/O decoding is off for as long as
/// the sizing lasts and then put back as it was. Memory decoding is left as the caller has it.
///
/// Name: provisional. Considered: a filter at each caller, which every new caller would have to
/// remember.
fn memory_bars<A: ConfigurationAccess + ?Sized>(
    bus_device_function: BusDeviceFunction,
    access: &mut A,
    refused: &mut dyn FnMut(usize, BarError),
) -> [Option<Bar>; 6] {
    // The upper half of this dword is STATUS, whose error bits are write-1-to-clear, so it is
    // written as zero.
    let command = access.read(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
    ) & 0xffff;
    access.write(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
        command & !COMMAND_IO_SPACE_ENABLE,
    );
    let mut bars = [None; 6];
    for (index, slot) in pci_configuration_space::read_bars(bus_device_function, access).enumerate()
    {
        match slot {
            Ok(BarSlot::Bar(bar)) if bar.space() == BarSpace::Memory => bars[index] = Some(bar),
            Ok(_) => {}
            Err(reason) => refused(index, reason),
        }
    }
    access.write(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
        command,
    );
    bars
}

/// Command register bit 0, I/O Space Enable (PCI Local Bus Specification 3.0, section 6.2.2).
const COMMAND_IO_SPACE_ENABLE: u32 = 1 << 0;

/// **A BAR where this kernel left it**: its physical base and size in bytes, after [`place_bars`]
/// kept, adopted or moved it.
///
/// Name: provisional. Considered: writing the placed address back into the crate's `Bar`, which
/// has no setter, since a `Bar` states what the function reported.
#[derive(Debug, Clone, Copy)]
struct PlacedBar {
    base_physical_address: u64,
    size_bytes: u64,
}

/// Say that a function is refused because its MSI-X capability is.
///
/// Name: provisional.
fn say_msix_refused(
    bus_device_function: BusDeviceFunction,
    reason: pci_configuration_space::MsixCapabilityError,
) {
    crate::println!(
        "  pci: {:02x}:{:02x}.{} MSI-X capability refused ({reason:?}); leaving the function out",
        bus_device_function.bus(),
        bus_device_function.device(),
        bus_device_function.function(),
    );
}

/// Place every unassigned BAR of `bus_device_function` at a size-aligned address drawn from the shared cursor,
/// writing the config-space BAR registers, and answer where each BAR now is. `None` (after saying
/// so) if the window is exhausted.
///
/// A BAR already inside the window `mmu::map_everything` mapped is left alone; a nonzero one
/// outside it is adopted where it stands ([`adopt`]); only one that is unassigned, or assigned
/// somewhere this kernel cannot honour, is moved. Nonzero alone is not evidence of mapped: see
/// nifeos/record:notes/pcie.md, "Placing BARs, and routing interrupts".
fn place_bars(
    bus_device_function: BusDeviceFunction,
    bars: &[Option<Bar>; 6],
) -> Option<[Option<PlacedBar>; 6]> {
    // The window `mmu::map_everything` mapped. `BAR_LIMIT` is the same `PCI_BAR_MAPPED` clamp that
    // call computed, so it agrees even where the tree describes a larger window.
    let mapped_lo = crate::memory::pci_regions().map(|(_, (base, _))| base);
    let mapped_hi = BAR_LIMIT.load(Ordering::Relaxed);

    let mut placed_bars = [None; 6];
    for (i, bar) in bars.iter().enumerate() {
        let Some(bar) = bar.as_ref() else { continue };
        let (reported, size_bytes) = (bar.base_physical_address(), bar.size_bytes());
        let here = PlacedBar {
            base_physical_address: reported,
            size_bytes,
        };
        if reported != 0
            && let Some(lo) = mapped_lo
            && reported >= lo
            && reported
                .checked_add(size_bytes)
                .is_some_and(|end| end <= mapped_hi)
        {
            placed_bars[i] = Some(here); // already placed, and inside memory this kernel actually mapped
            continue;
        }
        // The fine map covers only the kernel's own window, so adoption must map the BAR itself.
        if reported != 0 && adopt(bus_device_function, i, &here) {
            placed_bars[i] = Some(here);
            continue;
        }
        // A BAR's address must be aligned to its size (the writable-bits mask encodes that).
        let align = size_bytes.max(0x10);
        let base = loop {
            let cur = BAR_NEXT.load(Ordering::Relaxed);
            let placed = cur
                .checked_next_multiple_of(align)
                .and_then(|base| Some((base, base.checked_add(size_bytes)?)));
            let Some((base, end)) =
                placed.filter(|&(_, end)| end <= BAR_LIMIT.load(Ordering::Relaxed))
            else {
                crate::println!("  pci: BAR window exhausted; cannot place BAR{i}");
                return None;
            };
            if BAR_NEXT
                .compare_exchange(cur, end, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                break base;
            }
        };
        let off = pci_configuration_space::BAR0_REGISTER + i as u32 * 4;
        cfg_write32(
            bus_device_function,
            off,
            base as u32 | if bar.is_64_bit() { 0b100 } else { 0 },
        );
        if bar.is_64_bit() {
            cfg_write32(bus_device_function, off + 4, (base >> 32) as u32);
        }
        placed_bars[i] = Some(PlacedBar {
            base_physical_address: base,
            size_bytes,
        });
    }
    Some(placed_bars)
}

/// Does `lo..hi` overlap any region the machine called usable RAM? The one safety question
/// adoption turns on (nifeos/record:notes/pcie.md, "Placing BARs, and routing interrupts").
fn overlaps_ram(lo: u64, hi: u64) -> bool {
    crate::memory::ram_regions().any(|(start, size)| lo < start + size && hi > start)
}

/// Take a BAR the machine already placed, and map it where it stands. True when it was adopted,
/// false when the caller must place it instead.
///
/// Refuses three kinds of BAR: on x86_64, one that ends past the direct map; one that overlaps RAM;
/// and one with a page that fails to map for any reason other than `AlreadyMapped`, which is
/// success here and nowhere else in this tree. Unreachable on the
/// device-tree architectures, where every BAR arrives zero. See nifeos/record:notes/pcie.md, "Placing BARs, and
/// routing interrupts".
fn adopt(bus_device_function: BusDeviceFunction, index: usize, bar: &PlacedBar) -> bool {
    let lo = bar.base_physical_address & !(PAGE_SIZE - 1);
    let Some(hi) = bar
        .base_physical_address
        .checked_add(bar.size_bytes)
        .and_then(|end| end.checked_next_multiple_of(PAGE_SIZE))
    else {
        return false;
    };
    // x86_64's direct map ends at `DIRECT_MAP_BYTES`, and a BAR past it has no address there: it
    // moves into the kernel's window like one that overlaps RAM.
    #[cfg(target_arch = "x86_64")]
    if hi > mmu::DIRECT_MAP_BYTES {
        crate::println!(
            "  pci: {:02x}:{:02x}.{} BAR{index} at {:#x} lies past the direct map; moving it",
            bus_device_function.bus(),
            bus_device_function.device(),
            bus_device_function.function(),
            bar.base_physical_address,
        );
        return false;
    }
    if overlaps_ram(lo, hi) {
        crate::println!(
            "  pci: {:02x}:{:02x}.{} BAR{index} at {:#x} overlaps RAM; moving it",
            bus_device_function.bus(),
            bus_device_function.device(),
            bus_device_function.function(),
            bar.base_physical_address,
        );
        return false;
    }
    let mut pa = lo;
    while pa < hi {
        match mmu::map_page(mmu::phys_to_virt(pa), pa, page_tables::Flags::device()) {
            Ok(()) | Err(page_tables::MapError::AlreadyMapped) => {}
            Err(e) => {
                crate::println!(
                    "  pci: {:02x}:{:02x}.{} BAR{index} at {:#x} could not be mapped ({e:?}); \
                     moving it",
                    bus_device_function.bus(),
                    bus_device_function.device(),
                    bus_device_function.function(),
                    bar.base_physical_address,
                );
                return false;
            }
        }
        pa += PAGE_SIZE;
    }
    true
}

/// Callers sit behind [`is_host_bridge_present`], which is what makes the cached base nonzero and
/// the window below it device-mapped.
fn cfg_read32(bus_device_function: BusDeviceFunction, off: u32) -> u32 {
    let va = mmu::phys_to_virt(
        ECAM_BASE.load(Ordering::Relaxed)
            + u64::from(bus_device_function.ecam_offset())
            + u64::from(off & !3),
    );
    // SAFETY: the ECAM window for the buses we enumerate is device-mapped (mmu::map_everything's
    // PCIe step maps it whenever the tree described one), and ECAM config reads are
    // side-effect-free.
    unsafe { core::ptr::read_volatile(va as *const u32) }
}

/// **A bridge's `(secondary, subordinate)` bus numbers**, or `None` when `bus:dev.func` is absent
/// or is not a bridge. The live-bus half of resolving a DMAR device-scope path, which is firmware
/// naming a device by the route to it rather than by its number (milestone 261 (the NVMe driver leaves the kernel)'s bench rehearsal;
/// `machine_discovery::acpi::DmarUnits::owner`).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn bridge_bus_range(bus: u8, dev: u8, func: u8) -> Option<(u8, u8)> {
    if !is_host_bridge_present() {
        return None;
    }
    let bus_device_function = BusDeviceFunction::new(bus, dev, func).ok()?;
    if cfg_read32(
        bus_device_function,
        pci_configuration_space::VENDOR_ID_REGISTER,
    ) & 0xffff
        == 0xffff
    {
        return None;
    }
    if pci_configuration_space::header_type(bus_device_function, &mut Ecam)
        != pci_configuration_space::HEADER_TYPE_BRIDGE
    {
        return None;
    }
    let b = pci_configuration_space::bridge_buses(bus_device_function, &mut Ecam);
    Some((b.secondary(), b.subordinate()))
}

/// Bench diagnostic for fatal risk 6's `CompletionTimeout` on xenon (2026-10-04). The command
/// and status words of the NVMe function `rid` and of every bridge on bus 0 whose range holds its
/// bus. A root port with Bus-Master clear forwards no upstream DMA, and this kernel sets
/// Bus-Master on the endpoint only; status bits name an abort the endpoint saw. Two short lines,
/// at most, so the photograph holds them.
#[cfg(feature = "disk_throughput")]
pub(crate) fn print_dma_path(rid: u32) {
    let Ok(ep) =
        BusDeviceFunction::new((rid >> 8) as u8, ((rid >> 3) & 0x1f) as u8, (rid & 7) as u8)
    else {
        return;
    };
    let w = cfg_read32(ep, pci_configuration_space::COMMAND_REGISTER);
    crate::println!(
        "diag pci  {:02x}:{:02x}.{} cmd {:#06x} sts {:#06x} (bme {})",
        ep.bus(),
        ep.device(),
        ep.function(),
        w & 0xffff,
        w >> 16,
        w >> 2 & 1
    );
    for dev in 0..32u8 {
        for func in 0..8u8 {
            let Some((sec, sub)) = bridge_bus_range(0, dev, func) else {
                continue;
            };
            if ep.bus() == 0 || ep.bus() < sec || ep.bus() > sub {
                continue;
            }
            let Ok(b) = BusDeviceFunction::new(0, dev, func) else {
                continue;
            };
            let w = cfg_read32(b, pci_configuration_space::COMMAND_REGISTER);
            // Secondary status is the upper half of the dword at 0x1c (I/O base and limit below).
            let sec_sts = cfg_read32(b, 0x1c) >> 16;
            crate::println!(
                "diag pci  bridge 00:{dev:02x}.{func} cmd {:#06x} sts {:#06x} secsts {sec_sts:#06x} (bme {})",
                w & 0xffff,
                w >> 16,
                w >> 2 & 1
            );
        }
    }
}

fn cfg_write32(bus_device_function: BusDeviceFunction, off: u32, v: u32) {
    let va = mmu::phys_to_virt(
        ECAM_BASE.load(Ordering::Relaxed)
            + u64::from(bus_device_function.ecam_offset())
            + u64::from(off & !3),
    );
    // SAFETY: as above; config writes go to the one function this bus_device_function names.
    unsafe { core::ptr::write_volatile(va as *mut u32, v) }
}

/// **The mapped ECAM window as `pci_configuration_space` reads it**, through [`cfg_read32`] and
/// [`cfg_write32`]. Callers sit behind [`is_host_bridge_present`], as those two require.
///
/// Name: provisional. Considered: `EcamWindow`; the type holds no window, only the way in.
struct Ecam;

impl ConfigurationAccess for Ecam {
    fn read(&mut self, function: BusDeviceFunction, offset: u32) -> u32 {
        cfg_read32(function, offset)
    }

    fn write(&mut self, function: BusDeviceFunction, offset: u32, value: u32) {
        cfg_write32(function, offset, value);
    }
}

/// A modern virtio device on the PCI bus, brought up: every register block resolved to a
/// physical address, memory decoding and bus mastering enabled, its INTx line known. Device-neutral
/// (a disk and a NIC differ only in the driver above this), so both `find_block_device` and
/// `find_net_device` return it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PciVirtualIoDevice {
    /// Which function this is, for the boot tours' prints; every other build (tests, the shell
    /// and bench boots) drives the device without ever naming it, so the lint is quieted rather
    /// than chased through four cfg combinations.
    #[allow(dead_code)]
    pub bus_device_function: BusDeviceFunction,
    /// The virtio common-config block (queue setup, status, features), physical.
    pub common: u64,
    /// The notify region base and the per-queue multiplier; queue N's doorbell is at
    /// `notify_base + queue_notify_off(N) * notify_mult`.
    pub notify_base: u64,
    pub notify_mult: u32,
    /// The ISR byte (read-to-ack), physical.
    pub isr: u64,
    /// The interrupt a driver binds and waits on: the PLIC/GIC input the INTx pin swizzles to (see
    /// `machine_discovery::pci_host_bridge::intx_interrupt_number`) on the two device-tree boards, the MSI-X vector
    /// `arch::interrupt_controller::alloc_msi_vector` reserved on `x86_64`. An `Interrupt`
    /// capability names it and the
    /// arch layer resolves it.
    pub intid: u32,
    /// Which MSI-X table entry [`intid`](Self::intid) was programmed into, or
    /// [`VIRTUAL_IO_MSIX_NO_VECTOR`] when this function delivers INTx (both `virt` boards). It
    /// travels with the transport because a virtio queue is told its vector at queue-setup time, in
    /// `virtual_io::setup_queue`, and a device reset clears it.
    pub msix_vector: u16,
    /// The PCIe requester id (`bus:8 | dev:5 | fn:3`), the id the IOMMU keys its per-device tables
    /// on (milestone 16b (real hardware and IOMMU-backed driver isolation)). Carried through to `virtual_io::register` so the device is confined to its
    /// DMA region in hardware.
    pub rid: u32,
    /// The virtio device type (2 = block, 1 = net, 16 = gpu), recovered from the PCI device id
    /// (`0x1040 + type`). The transport answers a driver's `DeviceID` read from it, since PCI
    /// config space has no such register.
    pub device_type: u32,
    /// The device-specific config region (virtio spec 4.1.4.4's `DEVICE_CFG` capability), its
    /// physical address and its length in bytes, when the function carries one. A blk function
    /// keeps its capacity there (eight bytes at offset 0, what `blk::SIZE` answers from) and its
    /// `blk_size` at offset 20; net, rng and console carry `None`. The mmio transport's config
    /// area is at a fixed offset (0x100) instead.
    pub device_config: Option<(u64, u64)>,
    /// What a starter needs to draw a direct grant's register window
    /// (`driver_process_contract::virtual_io::register_window`): the four structures as the capability
    /// list names them, each BAR's base and size, and the MSI-X table and pending-bit array this
    /// function must never map. A mediated grant reads none of it.
    pub direct: PciVirtualIoDirect,
}

/// The parts of a virtio-pci function a direct grant is drawn from, read once at bring-up.
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-starter.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PciVirtualIoDirect {
    /// The four structures, by BAR and offset.
    pub structures: driver_process_contract::virtual_io::Structures,
    /// Each BAR's physical base, zero for one the function does not have.
    pub bar_bases: [u64; 6],
    /// Each BAR's size in bytes, zero for one the function does not have.
    pub bar_bytes: [u64; 6],
    /// The MSI-X table and pending-bit array, as byte ranges of their BARs.
    pub withheld: [driver_process_contract::virtual_io::Withheld; 2],
}

/// Find the first modern virtio-blk function on the bus and bring it up. `None` if there is no
/// PCI disk (an empty bus reads all-ones and enumerates nothing).
pub(crate) fn find_block_device() -> Option<PciVirtualIoDevice> {
    let bus_device_function = find_virtual_io_bdf(
        VIRTUAL_IO_BLOCK_MODERN,
        Some(VIRTUAL_IO_BLOCK_TRANSITIONAL),
        "virtio-blk",
    )?;
    bring_up(bus_device_function, VIRTUAL_IO_TYPE_BLOCK)
}

/// Find the `n`-th (0-based) modern virtio-blk function on the bus and bring it up, in
/// bus:device.function order. `None` if the bus has no such function.
///
/// The PCI half of [`crate::virtual_io::find_block_device_n`]'s ordering, for `q35`, which has no
/// virtio-mmio bus. [`find_block_device`] stays separate because the PCIe transport tests
/// (`virtual_io_service::start_role_pci`) want "the PCI disk", not an ordinal across both buses.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // the mmio half answers first on both virt boards
pub(crate) fn find_block_device_n(n: usize) -> Option<PciVirtualIoDevice> {
    if !is_host_bridge_present() {
        return None;
    }
    let found = walk(&mut Ecam, 0, ecam_buses())
        .filter(|f| f.vendor_id() == VIRTUAL_IO_VENDOR && f.device_id() == VIRTUAL_IO_BLOCK_MODERN)
        .nth(n)?;
    bring_up(found.bus_device_function(), VIRTUAL_IO_TYPE_BLOCK)
}

/// Find the first modern virtio-net function on the bus and bring it up. `None` if there is no
/// PCI NIC. Same bring-up as the disk; the transport seam and the DMA confinement do not know or
/// care that a NIC sits behind them (milestone 30).
pub(crate) fn find_net_device() -> Option<PciVirtualIoDevice> {
    let bus_device_function = find_virtual_io_bdf(
        VIRTUAL_IO_NETWORK_MODERN,
        Some(VIRTUAL_IO_NETWORK_TRANSITIONAL),
        "virtio-net",
    )?;
    bring_up(bus_device_function, VIRTUAL_IO_TYPE_NETWORK)
}

/// Find the first modern virtio-gpu function on the bus and bring it up (milestone 29, the display
/// ladder's first rung). `None` if there is no PCI GPU.
///
/// PCIe only: no configuration we attach puts a virtio-gpu on either `virt` machine's mmio bus.
/// Same bring-up and IOMMU confinement as the disk.
pub(crate) fn find_gpu_device() -> Option<PciVirtualIoDevice> {
    // No transitional twin exists for virtio-gpu (the legacy id range predates the device), so this
    // asks for the modern id and nothing else rather than warning about a legacy device that cannot
    // be on the bus.
    let bus_device_function = find_virtual_io_bdf(VIRTUAL_IO_GPU_MODERN, None, "virtio-gpu")?;
    bring_up(bus_device_function, VIRTUAL_IO_TYPE_GPU)
}

/// Find the first modern virtio-input function on the bus and bring it up (milestone 29's keyboard).
/// `None` if there is no PCI input device.
///
/// PCIe only by choice, so the keyboard sits behind the IOMMU the way the GPU does (nifeos/record:notes/pcie.md,
/// "Placing BARs, and routing interrupts").
pub(crate) fn find_input_device() -> Option<PciVirtualIoDevice> {
    let bus_device_function = find_virtual_io_bdf(VIRTUAL_IO_INPUT_MODERN, None, "virtio-input")?;
    bring_up(bus_device_function, VIRTUAL_IO_TYPE_INPUT)
}

/// Find the first modern virtio-rng function on the bus and bring it up (milestone 56's entropy
/// source). `None` if there is no PCI RNG.
///
/// The mmio twin is [`crate::virtual_io::find_entropy_device`]; the entropy service is wired over
/// whichever the wiring asks for, and the milestone-56 test runs each.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // entropy_service is the caller, and the m56 tests drive it
pub(crate) fn find_rng_device() -> Option<PciVirtualIoDevice> {
    let bus_device_function = find_virtual_io_bdf(
        VIRTUAL_IO_ENTROPY_MODERN,
        Some(VIRTUAL_IO_ENTROPY_TRANSITIONAL),
        "virtio-rng",
    )?;
    bring_up(bus_device_function, VIRTUAL_IO_TYPE_ENTROPY)
}

/// How many modern virtio-blk functions are on the bus (milestone 57's roster).
///
/// Reads config space and nothing else: bring-up sizes BARs and enables decoding, which would
/// disturb whichever driver owns the function (`moho_abi::block_roster`).
pub fn count_block_devices() -> usize {
    if !is_host_bridge_present() {
        return 0;
    }
    walk(&mut Ecam, 0, ecam_buses())
        .filter(|f| f.vendor_id() == VIRTUAL_IO_VENDOR && f.device_id() == VIRTUAL_IO_BLOCK_MODERN)
        .count()
}

/// A read-only census of what the machine left on the bus, provisional name.
///
/// Returns `(functions, stranded)`: how many functions answer, and how many carry a memory BAR this
/// kernel can neither use where it is nor adopt. Zero stranded is the passing answer. Counting
/// only, like [`count_block_devices`] and for its reason. See nifeos/record:notes/pcie.md, "Placing BARs, and
/// routing interrupts".
// The x86 boot tour is the only caller: on both `virt` boards every BAR arrives zero.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn bar_census() -> (usize, usize) {
    if !is_host_bridge_present() {
        return (0, 0);
    }
    let lo = crate::memory::pci_regions().map_or(0, |(_, (base, _))| base);
    let hi = BAR_LIMIT.load(Ordering::Relaxed);
    let (mut functions, mut stranded) = (0usize, 0usize);
    for function in walk(&mut Ecam, 0, ecam_buses()) {
        let bus_device_function = function.bus_device_function();
        functions += 1;
        // The raw BAR registers, not `pci_configuration_space::read_bars`, which sizes them by writing all-ones.
        // Unsized, so only a BAR's first page is checked against RAM; `adopt` refuses the rest.
        let stuck = (0..6).any(|i| {
            let raw = cfg_read32(
                bus_device_function,
                pci_configuration_space::BAR0_REGISTER + i * 4,
            );
            let base = u64::from(raw & !0xf);
            raw & 1 == 0
                && base != 0
                && !(lo..hi).contains(&base)
                && overlaps_ram(base, base + PAGE_SIZE)
        });
        if stuck {
            stranded += 1;
        }
    }
    (functions, stranded)
}

/// Enumerate the bus for the first function matching `modern`, warning (once) if only a
/// `transitional` (legacy) twin is present, since we drive modern only. `kind` names the device for
/// that warning. `transitional` is `None` for a device type that has no legacy id at all
/// (virtio-gpu): there is then no such warning to give, and inventing an id to compare against
/// would be a fact nobody checked.
fn find_virtual_io_bdf(
    modern: u16,
    transitional: Option<u16>,
    kind: &str,
) -> Option<BusDeviceFunction> {
    if !is_host_bridge_present() {
        return None;
    }
    let mut found: Option<BusDeviceFunction> = None;
    for function in walk(&mut Ecam, 0, ecam_buses()) {
        let (bus_device_function, device) = (function.bus_device_function(), function.device_id());
        if function.vendor_id() == VIRTUAL_IO_VENDOR {
            if device == modern {
                found = Some(bus_device_function);
                break;
            } else if Some(device) == transitional {
                crate::println!(
                    "  pci: {kind} at {:02x}:{:02x}.{} is transitional (legacy); \
                     we drive modern only",
                    bus_device_function.bus(),
                    bus_device_function.device(),
                    bus_device_function.function(),
                );
            }
        }
    }
    found
}

/// Bring an enumerated virtio function up and resolve its transport, in this order:
/// 1. size BARs while memory decoding is off (the sizing dance writes the BARs);
/// 2. assign addresses to unassigned BARs (with `-bios default`, OpenSBI has done no PCI setup,
///    so every BAR arrives zero and the kernel is the firmware here);
/// 3. parse the virtio vendor capabilities and resolve them against the assigned BARs;
/// 4. only then set Memory-Space Enable, and Bus-Master last: DMA permission is granted at the
///    final moment, after the transport the confinement layer owns is fully described.
fn bring_up(
    bus_device_function: BusDeviceFunction,
    device_type: u32,
) -> Option<PciVirtualIoDevice> {
    let bars = place_bars(bus_device_function, &read_bars(bus_device_function))?;

    // The first capability of each type, as virtio 1.2 section 4.1.4 has a driver prefer it. The
    // walk is the contract's, so the mediated transport and a direct grant's window read one list
    // the same way.
    let (structures, notify_mult) =
        driver_process_contract::virtual_io::structures(bus_device_function, &mut Ecam)?;
    let resolve = |s: &driver_process_contract::virtual_io::Structure| -> Option<u64> {
        let bar = bars.get(s.bar as usize)?.as_ref()?;
        (s.offset.checked_add(s.length)? <= bar.size_bytes)
            .then(|| bar.base_physical_address.checked_add(s.offset))
            .flatten()
    };
    let (common, notify_base, isr) = (
        resolve(&structures.common)?,
        resolve(&structures.notify)?,
        resolve(&structures.interrupt_status)?,
    );
    // Optional per the spec; absent or unresolvable stays `None` rather than failing bring-up.
    let device_config = structures
        .device
        .as_ref()
        .and_then(|s| Some((resolve(s)?, s.length)));
    // Where its MSI-X structures are decides what a driver may be mapped, so a function that does not
    // say is refused before it decodes anything.
    let withheld = driver_process_contract::virtual_io::withheld(bus_device_function, &mut Ecam)
        .map_err(|reason| say_msix_refused(bus_device_function, reason))
        .ok()?;
    let direct = PciVirtualIoDirect {
        structures,
        bar_bases: core::array::from_fn(|n| {
            bars[n].as_ref().map_or(0, |b| b.base_physical_address)
        }),
        bar_bytes: core::array::from_fn(|n| bars[n].as_ref().map_or(0, |b| b.size_bytes)),
        withheld,
    };

    // The upper half of this dword is STATUS, whose error bits are write-1-to-clear, so it is
    // written as zero.
    let cmd = cfg_read32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
    ) as u16;
    cfg_write32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
        (cmd | pci_configuration_space::COMMAND_MEMORY_SPACE_ENABLE
            | pci_configuration_space::COMMAND_BUS_MASTER_ENABLE) as u32,
    );

    // A function refused an interrupt stops decoding and mastering, as it was found.
    let Some((intid, msix_vector)) = function_interrupt(bus_device_function, &bars, false) else {
        cfg_write32(
            bus_device_function,
            pci_configuration_space::COMMAND_REGISTER,
            u32::from(cmd),
        );
        return None;
    };

    Some(PciVirtualIoDevice {
        bus_device_function,
        common,
        notify_base,
        notify_mult,
        isr,
        intid,
        msix_vector,
        rid: u32::from(bus_device_function.requester_id()),
        device_type,
        device_config,
        direct,
    })
}

/// How this function's interrupt reaches a driver: `(intid, msix_vector)`. MSI-X where
/// `arch::interrupt_controller::alloc_msi_vector` answers `Some`; where it answers `None`, the INTx
/// swizzle on aarch64 and riscv64, and on x86_64 nothing ([`bind_function_interrupt`]).
///
/// `msi_fallback` lets a function with MSI and no MSI-X (the xHCI on an Intel PCH) take plain MSI;
/// virtio functions pass `false`, since a virtio queue names its vector by MSI-X table index.
/// `msix_vector` is [`VIRTUAL_IO_MSIX_NO_VECTOR`] whenever the answer was not MSI-X. `None` when no
/// route exists. See nifeos/record:notes/pcie.md, "Placing BARs, and routing interrupts".
fn function_interrupt(
    bus_device_function: BusDeviceFunction,
    bars: &[Option<PlacedBar>; 6],
    msi_fallback: bool,
) -> Option<(u32, u16)> {
    bind_function_interrupt(
        bus_device_function,
        bars,
        msi_fallback,
        crate::arch::interrupt_controller::alloc_msi_vector(u32::from(
            bus_device_function.requester_id(),
        )),
    )
}

/// [`function_interrupt`] given what `alloc_msi_vector` answered, so a test can hand it the `None`
/// of a spent band.
///
/// On x86_64 `None` refuses the function, loudly: the kernel interprets no AML, so it cannot
/// learn which IO APIC input a function's INTx pin drives, and a swizzle onto interrupt 0 names the
/// PIT's line, which would arm the driver on the timer. A function that cannot be heard is better
/// not brought up than brought up deaf.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/msi-band-spent-refuses-the-function.
fn bind_function_interrupt(
    bus_device_function: BusDeviceFunction,
    bars: &[Option<PlacedBar>; 6],
    msi_fallback: bool,
    granted: Option<(u32, MsiTarget)>,
) -> Option<(u32, u16)> {
    match granted {
        Some((intid, target)) => {
            // No fallback to INTx when MSI is refused: a machine that answered `Some` is x86_64,
            // where no INTx route is known (this function's doc).
            if msi_fallback
                && !matches!(
                    pci_configuration_space::msix_capability(bus_device_function, &mut Ecam),
                    Ok(Some(_))
                )
                && program_msi(bus_device_function, target)
            {
                return Some((intid, VIRTUAL_IO_MSIX_NO_VECTOR));
            }
            let vector = program_msix(bus_device_function, bars, target)?;
            Some((intid, vector))
        }
        #[cfg(target_arch = "x86_64")]
        None => {
            crate::println!(
                "  pci: no MSI vector could be had for {:02x}:{:02x}.{}, and this kernel cannot \
                 route INTx on x86_64; the function is not brought up",
                bus_device_function.bus(),
                bus_device_function.device(),
                bus_device_function.function()
            );
            None
        }
        #[cfg(not(target_arch = "x86_64"))]
        None => Some((intx_intid(bus_device_function)?, VIRTUAL_IO_MSIX_NO_VECTOR)),
    }
}

/// Point this function's one MSI vector at `target` and enable it. `false`, having touched
/// nothing, when the function has no MSI capability.
///
/// Address and data first, enable last, so no half-written message is ever live; one vector
/// (Multiple Message Enable left 0), because one is what every driver here asks for.
fn program_msi(bus_device_function: BusDeviceFunction, target: MsiTarget) -> bool {
    let Some(capability) = pci_configuration_space::msi_capability(bus_device_function, &mut Ecam)
    else {
        return false;
    };
    cfg_write32(
        bus_device_function,
        capability.message_address_low(),
        target.message_address as u32,
    );
    if capability.is_64_bit() {
        cfg_write32(
            bus_device_function,
            capability.message_address_low() + 4,
            (target.message_address >> 32) as u32,
        );
    }
    // The data register is 16 bits, and the dword holding it has the (64-bit) layout's reserved
    // half or the next register above it; a read-modify-write keeps whichever it is.
    let old = cfg_read32(bus_device_function, capability.message_data_register());
    cfg_write32(
        bus_device_function,
        capability.message_data_register(),
        (old & 0xffff_0000) | (target.data & 0xffff),
    );
    let head = cfg_read32(bus_device_function, capability.capability_offset());
    let control = ((head >> 16) as u16 & !(0x7 << 4)) | pci_configuration_space::MSI_ENABLE;
    cfg_write32(
        bus_device_function,
        capability.capability_offset(),
        (head & 0xffff) | (control as u32) << 16,
    );
    true
}

/// **Where entry 0 of `bus_device_function`'s MSI-X table lives, as a physical address**: the BAR its BIR names,
/// read back from configuration space as placed, plus the table's offset. `None` for a function
/// with no MSI-X. The interrupt confinement tests write it, as a component holding the table's
/// page could.
#[cfg(all(test, target_arch = "x86_64"))]
pub(crate) fn msix_table_entry(bus_device_function: BusDeviceFunction) -> Option<u64> {
    let capability = pci_configuration_space::msix_capability(bus_device_function, &mut Ecam)
        .ok()
        .flatten()?;
    let at = pci_configuration_space::BAR0_REGISTER + u32::from(capability.table_bar()) * 4;
    let low = cfg_read32(bus_device_function, at);
    // Bits 2:1 = 10 is a 64-bit memory BAR, whose upper half is the next register.
    let high = if low & 0b110 == 0b100 {
        u64::from(cfg_read32(bus_device_function, at + 4)) << 32
    } else {
        0
    };
    Some((high | u64::from(low & !0xf)) + u64::from(capability.table_offset()))
}

/// The INTx path: read the function's interrupt pin and swizzle it onto this board's controller.
///
/// `None`, loudly, for a function that declares no pin at all or a reserved one, because on a board
/// that routes INTx a device with no pin has no way to interrupt anybody, and a driver bound to a
/// guessed line would wait forever on a line nothing drives.
///
/// Not on x86_64, where no INTx route is known ([`bind_function_interrupt`]).
#[cfg(not(target_arch = "x86_64"))]
fn intx_intid(bus_device_function: BusDeviceFunction) -> Option<u32> {
    // The host test `pci_host_bridge_windows` holds the swizzle against the machine's own
    // interrupt-map.
    let pin = match pci_configuration_space::interrupt_pin(bus_device_function, &mut Ecam) {
        Ok(Some(pin)) => pin,
        Ok(None) => {
            crate::println!(
                "  pci: the virtio function at {:02x} declares no INTx pin",
                bus_device_function.device()
            );
            return None;
        }
        Err(refused) => {
            crate::println!(
                "  pci: the virtio function at {:02x} has no usable INTx pin ({refused})",
                bus_device_function.device()
            );
            return None;
        }
    };
    Some(machine_discovery::pci_host_bridge::intx_interrupt_number(
        mmu::PCI_INTERRUPT_NUMBER_BASE,
        bus_device_function,
        pin,
    ))
}

/// Point entry 0 of this function's MSI-X table at `target` and arm it. Returns the table index
/// the device must be told to raise, or `None` (loudly) when the function has no usable table.
///
/// `bars` are the placed BARs: the table lives in the one its BIR names, and one that is unplaced
/// or too small is refused. The entry is written before MSI-X Enable, its mask cleared last, and
/// Function Mask cleared explicitly because some parts set it at reset. See nifeos/record:notes/pcie.md,
/// "Placing BARs, and routing interrupts".
fn program_msix(
    bus_device_function: BusDeviceFunction,
    bars: &[Option<PlacedBar>; 6],
    target: MsiTarget,
) -> Option<u16> {
    let capability = match pci_configuration_space::msix_capability(bus_device_function, &mut Ecam)
    {
        Ok(Some(capability)) => capability,
        Ok(None) => {
            crate::println!(
                "  pci: the function at {:02x}:{:02x}.{} declares no MSI-X, and this machine has \
                 no other route for a PCI interrupt",
                bus_device_function.bus(),
                bus_device_function.device(),
                bus_device_function.function(),
            );
            return None;
        }
        Err(refused) => {
            crate::println!(
                "  pci: the MSI-X capability of the function at {:02x}:{:02x}.{} was refused \
                 ({refused}), and this machine has no other route for a PCI interrupt",
                bus_device_function.bus(),
                bus_device_function.device(),
                bus_device_function.function(),
            );
            return None;
        }
    };

    // Entry 0: every device this tree attaches uses a single queue's completion.
    let bar = bars.get(usize::from(capability.table_bar()))?.as_ref()?;
    let entry = u64::from(capability.table_offset());
    if entry + pci_configuration_space::MSIX_ENTRY_BYTES > bar.size_bytes {
        crate::println!(
            "  pci: the MSI-X table of the function at {:02x} does not fit its own BAR{}",
            bus_device_function.device(),
            capability.table_bar(),
        );
        return None;
    }
    let at = mmu::phys_to_virt(bar.base_physical_address + entry);

    // SAFETY: `at` is inside BAR `capability.table_bar()`, which `place_bars` put inside the window
    // `mmu::map_everything` maps as device memory, and the bounds check above keeps all sixteen
    // bytes inside it. The four words are the specified layout of one MSI-X table entry.
    unsafe {
        core::ptr::write_volatile(at as *mut u32, target.message_address as u32);
        core::ptr::write_volatile((at + 4) as *mut u32, (target.message_address >> 32) as u32);
        core::ptr::write_volatile((at + 8) as *mut u32, target.data);
        core::ptr::write_volatile((at + 12) as *mut u32, 0); // unmasked, last
    }

    // Message Control is the upper half of the capability's first dword, so it is written back
    // with the (read-only) id and next-pointer bytes underneath it, which is what a 32-bit config
    // write to a capability header means.
    let head = cfg_read32(bus_device_function, capability.capability_offset());
    let control = ((head >> 16) as u16 | pci_configuration_space::MSIX_ENABLE)
        & !pci_configuration_space::MSIX_FUNCTION_MASK;
    cfg_write32(
        bus_device_function,
        capability.capability_offset(),
        (head & 0xffff) | ((control as u32) << 16),
    );

    Some(0)
}

/// Every function on the bus carrying the NVMe class code, in bus-walk order. One walk for the
/// driver and the roster, so the controller [`find_nvme_device`] brings up is always the one the
/// roster calls ordinal 0.
fn each_non_volatile_memory_express_controller(found: &mut dyn FnMut(BusDeviceFunction)) {
    if !is_host_bridge_present() {
        return;
    }
    for function in walk(&mut Ecam, 0, ecam_buses()) {
        if function.class() == CLASS_NON_VOLATILE_MEMORY_EXPRESS {
            found(function.bus_device_function());
        }
    }
}

/// How many NVMe controllers are on the bus, for milestone 421 (the block roster names an NVMe
/// disk).
///
/// Config space only, for [`count_block_devices`]'s reason: [`find_nvme_device`] places BARs and
/// enables bus mastering, and the kernel's bring-up then resets the controller, none of which a
/// listing may cause.
///
/// Name: provisional. Says controllers rather than disks because that is what the class code
/// identifies; one namespace per controller is what makes the two the same here.
pub(crate) fn count_non_volatile_memory_express_controllers() -> usize {
    let mut n = 0;
    each_non_volatile_memory_express_controller(&mut |_| n += 1);
    n
}

/// An enumerated, brought-up NVMe controller: its register file (BAR0) placed and decoding, bus
/// mastering enabled, requester id known so the caller can confine its DMA before any process can enable the
/// controller. No INTx line, on purpose: the driver completes by polling the phase tag
/// (`components/src/non_volatile_memory_express.rs`), so wiring an interrupt here would record a
/// fact nothing checks.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PciNvmeDevice {
    /// The register file's physical base (BAR0; the doorbells live in it too).
    pub bar0: u64,
    /// The PCIe requester id, the key the IOMMU confines DMA by (as `PciVirtualIoDevice::rid`).
    pub rid: u32,
}

/// Find the first NVMe controller on the bus and bring its transport up: size and place its BARs,
/// resolve BAR0, and enable memory decoding and bus mastering. `None` if no function on the bus
/// carries the NVMe class code.
///
/// Same bring-up order as [`bring_up`], for the same reasons; what it does not share is the virtio
/// capability walk (NVMe's register layout is fixed by its own spec, not described by vendor
/// capabilities) and the INTx resolution (the driver polls). Bus-Master last, as everywhere: DMA
/// permission is granted at the final moment, and on a machine with an IOMMU the device still
/// cannot reach a byte until `iommu::confine` maps its region (denied by default, milestone 16b).
pub(crate) fn find_nvme_device() -> Option<PciNvmeDevice> {
    let mut found: Option<BusDeviceFunction> = None;
    each_non_volatile_memory_express_controller(&mut |bus_device_function| {
        if found.is_none() {
            found = Some(bus_device_function);
        }
    });
    let bus_device_function = found?;

    let bars = place_bars(bus_device_function, &read_bars(bus_device_function))?;
    let bar0 = bars[0].as_ref().map(|b| b.base_physical_address)?;

    let cmd = cfg_read32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
    ) as u16;
    cfg_write32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
        (cmd | pci_configuration_space::COMMAND_MEMORY_SPACE_ENABLE
            | pci_configuration_space::COMMAND_BUS_MASTER_ENABLE) as u32,
    );

    Some(PciNvmeDevice {
        bar0,
        rid: u32::from(bus_device_function.requester_id()),
    })
}

/// An enumerated, brought-up xHCI controller: its register
/// file placed and decoding, bus mastering on, its interrupt resolved, and the byte ranges of BAR0
/// its MSI-X structures occupy, which the driver must never be mapped.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PciXhciDevice {
    /// The register file's physical base (BAR0).
    pub bar0: u64,
    /// BAR0's size in bytes.
    pub bar_bytes: u64,
    /// The PCIe requester id the IOMMU confines DMA by.
    pub rid: u32,
    /// The interrupt a driver binds and waits on, as [`PciVirtualIoDevice::intid`].
    pub intid: u32,
    /// The MSI-X table and pending-bit array, as byte ranges into BAR0, `(0, 0)` where one is
    /// absent or lives in another BAR. Withheld from the driver's mapping.
    pub withheld: [(u64, u64); 2],
}

/// Find the first xHCI controller on the bus and bring its transport up, the
/// [`find_nvme_device`] shape plus an interrupt: size and place the BARs, enable memory decoding and
/// bus mastering, resolve how its interrupt arrives. `None` if no function carries the xHCI class
/// code, or one does and has no BAR0, an MSI-X capability naming a BAR that does not exist, or no
/// interrupt this machine can route.
///
/// Bus-Master before confinement, as [`find_nvme_device`] does and for its reason: on a machine
/// with an IOMMU the controller cannot reach a byte until `iommu::confine` maps its region.
pub(crate) fn find_xhci_device() -> Option<PciXhciDevice> {
    if !is_host_bridge_present() {
        return None;
    }
    let bus_device_function = walk(&mut Ecam, 0, ecam_buses())
        .find(|f| f.class() == CLASS_EXTENSIBLE_HOST_CONTROLLER_INTERFACE)?
        .bus_device_function();

    let bars = place_bars(bus_device_function, &read_bars(bus_device_function))?;
    let bar = bars[0].as_ref()?;
    let (bar0, bar_bytes) = (bar.base_physical_address, bar.size_bytes);

    // The MSI-X table's and pending-bit array's byte ranges in BAR0, whether or not this machine
    // uses MSI-X: a driver that could write the table could enable and aim it, whatever this
    // kernel chose. A capability naming a BAR that does not exist does not say where they are, so
    // its function is refused, before it decodes anything.
    let mut withheld = [(0, 0); 2];
    if let Some(capability) =
        pci_configuration_space::msix_capability(bus_device_function, &mut Ecam)
            .map_err(|reason| say_msix_refused(bus_device_function, reason))
            .ok()?
    {
        if capability.table_bar() == 0 {
            let at = u64::from(capability.table_offset());
            withheld[0] = (
                at,
                at + u64::from(capability.table_entries())
                    * pci_configuration_space::MSIX_ENTRY_BYTES,
            );
        }
        if capability.pending_bit_array_bar() == 0 {
            let at = u64::from(capability.pending_bit_array_offset());
            // One bit per entry, in whole quadwords.
            withheld[1] = (
                at,
                at + u64::from(capability.table_entries()).div_ceil(64) * 8,
            );
        }
    }

    let cmd = cfg_read32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
    ) as u16;
    cfg_write32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
        (cmd | pci_configuration_space::COMMAND_MEMORY_SPACE_ENABLE
            | pci_configuration_space::COMMAND_BUS_MASTER_ENABLE) as u32,
    );

    // A function refused an interrupt stops decoding and mastering, as it was found.
    let Some((intid, _)) = function_interrupt(bus_device_function, &bars, true) else {
        cfg_write32(
            bus_device_function,
            pci_configuration_space::COMMAND_REGISTER,
            u32::from(cmd),
        );
        return None;
    };

    Some(PciXhciDevice {
        bar0,
        bar_bytes,
        rid: u32::from(bus_device_function.requester_id()),
        intid,
        withheld,
    })
}

/// An enumerated, brought-up `e1000e`-family NIC (milestone 494 (a driver for the network card a
/// PC actually has)): BAR0 placed and decoding, bus mastering on, the requester id known so the
/// caller can confine its DMA before the device is told where any ring is. No INTx line, for the
/// reason [`PciNvmeDevice`] has none: the data plane polls.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PciE1000eDevice {
    /// The register file's physical base (BAR0, 128 KiB on the 82574L).
    pub bar0: u64,
    /// The PCIe requester id, the key the IOMMU confines DMA by.
    pub rid: u32,
    /// The PCI device id, which says which part this is (`e1000e_ethernet::model_name`).
    pub device: u16,
    /// The interrupt number its receive interrupt arrives on, where [`route_e1000e`] routed one.
    pub interrupt: Option<u32>,
    bus_device_function: BusDeviceFunction,
}

impl PciE1000eDevice {
    /// Read a dword of this function's configuration space. The I219's descriptor-ring flush
    /// reads its status word at `0xe4` (`e1000e_ethernet::platform_controller_hub::flush`), which is the one reason a NIC
    /// driver here needs configuration space after bring-up.
    pub(crate) fn config_read32(&self, off: u32) -> u32 {
        cfg_read32(self.bus_device_function, off)
    }
}

/// Find the first function `e1000e_ethernet::is_supported_device` claims and bring its transport up, in
/// [`find_nvme_device`]'s order and for its reasons: BARs placed, then memory decoding and bus
/// mastering last. `None` if no such function is on the bus.
///
/// The same shape as `find_nvme_device` with a different predicate; a shared
/// `find_function(predicate)` would replace the copies.
pub(crate) fn find_e1000e_device() -> Option<PciE1000eDevice> {
    if !is_host_bridge_present() {
        return None;
    }
    let (bus_device_function, device) = walk(&mut Ecam, 0, ecam_buses())
        .find(|f| ::e1000e_ethernet::is_supported_device(f.vendor_id(), f.device_id()))
        .map(|f| (f.bus_device_function(), f.device_id()))?;

    let bars = place_bars(bus_device_function, &read_bars(bus_device_function))?;
    let bar0 = bars[0].as_ref().map(|b| b.base_physical_address)?;

    let cmd = cfg_read32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
    ) as u16;
    cfg_write32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
        (cmd | pci_configuration_space::COMMAND_MEMORY_SPACE_ENABLE
            | pci_configuration_space::COMMAND_BUS_MASTER_ENABLE) as u32,
    );

    Some(PciE1000eDevice {
        bar0,
        rid: u32::from(bus_device_function.requester_id()),
        device,
        interrupt: route_e1000e(bus_device_function),
        bus_device_function,
    })
}

/// The `e1000e`'s vector and the message that raises it, once [`route_e1000e`] has taken them.
static E1000E_ROUTE: crate::sync::InterruptSafeMutualExclusionLock<Option<(u32, MsiTarget)>> =
    crate::sync::InterruptSafeMutualExclusionLock::new(crate::sync::rank::E1000E_ROUTE, None);

/// The `e1000e`'s interrupt number, once [`route_e1000e`] has taken one this boot (test support,
/// through `e1000e_service::interrupt_this_boot`).
#[cfg(feature = "system_tests")]
pub(crate) fn e1000e_interrupt() -> Option<u32> {
    E1000E_ROUTE.lock().map(|(intid, _)| intid)
}

/// **Route the `e1000e`'s interrupt by plain MSI**, and answer its interrupt number. `None`, having
/// routed nothing, where no vector exists: aarch64 and riscv64 answer none from `alloc_msi_vector`,
/// so their stack keeps polling (milestone 1065 (MSI replaces the interrupt lines on aarch64 and
/// riscv64)), and so does a function without MSI. The interrupt-probe build hands the route to its probe instead.
///
/// Plain MSI even where the function has MSI-X too: the I219 offers MSI alone, so one route serves
/// both parts and QEMU's 82574L proves the one xenon takes. Every bring-up programs the function
/// again, with the vector `alloc_msi_vector` hands the function each time.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
fn route_e1000e(bus_device_function: BusDeviceFunction) -> Option<u32> {
    if cfg!(feature = "e1000e_interrupt_probe") {
        #[cfg(feature = "e1000e_interrupt_probe")]
        route_e1000e_for_the_probe(bus_device_function);
        return None;
    }
    let mut route = E1000E_ROUTE.lock();
    *route = crate::arch::interrupt_controller::alloc_msi_vector(u32::from(
        bus_device_function.requester_id(),
    ));
    let (intid, target) = (*route)?;
    program_msi(bus_device_function, target).then_some(intid)
}

/// **Route the `e1000e`'s interrupt by plain MSI for the interrupt probe**, and tell the probe what
/// the function offers. Plain MSI even when the function has MSI-X too, because MSI is the route
/// milestone 1181 (the `e1000e` driver waits on a receive interrupt instead of polling) measures.
/// See `kernel/src/e1000e_interrupt_probe.rs`.
#[cfg(feature = "e1000e_interrupt_probe")]
fn route_e1000e_for_the_probe(bus_device_function: BusDeviceFunction) {
    let mut identifiers = [0u8; 16];
    let mut count = 0;
    let status = (cfg_read32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
    ) >> 16) as u16;
    if status & (1 << 4) != 0 {
        let mut at = cfg_read32(
            bus_device_function,
            pci_configuration_space::CAPABILITIES_POINTER_REGISTER,
        ) & 0xfc;
        // 48 hops is the most a 256-byte space can hold past its header, so a cycle ends here.
        for _ in 0..48 {
            if at == 0 || count == identifiers.len() {
                break;
            }
            let head = cfg_read32(bus_device_function, at);
            identifiers[count] = head as u8;
            count += 1;
            at = (head >> 8) & 0xfc;
        }
    }
    let message_signaled = pci_configuration_space::msi_capability(bus_device_function, &mut Ecam)
        .map(|capability| capability.is_64_bit());
    let message_signaled_extended =
        pci_configuration_space::msix_capability(bus_device_function, &mut Ecam)
            .ok()
            .flatten()
            .map(|capability| capability.table_entries());
    let vector = message_signaled.and_then(|_| {
        let (intid, target) = crate::arch::interrupt_controller::alloc_msi_vector(u32::from(
            bus_device_function.requester_id(),
        ))?;
        program_msi(bus_device_function, target).then_some(intid)
    });
    crate::e1000e_interrupt_probe::routed(
        &crate::e1000e_interrupt_probe::Offered {
            identifiers: &identifiers[..count],
            message_signaled,
            message_signaled_extended,
        },
        vector,
    );
}

/// The QEMU `riscv-iommu-pci` function's PCI identity (Red Hat vendor, RISC-V IOMMU device id).
/// riscv-only: aarch64's SMMUv3 is a device-tree platform node, not a PCI function, and x86's
/// IOMMUs are discovered through ACPI, so a PCI-function IOMMU is a RISC-V shape today.
#[cfg(target_arch = "riscv64")]
const IOMMU_VENDOR: u16 = 0x1b36;
#[cfg(target_arch = "riscv64")]
const IOMMU_DEVICE: u16 = 0x0014;

/// How the JH7110 bring-up's lines start, so a bench log can be searched for them.
#[cfg(target_arch = "riscv64")]
const JH7110_MARKER: &str = "  jh7110 pcie:";

/// **Bring up the JH7110's M.2 root port, if the tree names one, and hand it to this module**
/// (milestone 163 (the JH7110's PCIe root complex)).
///
/// Runs `jh7110_pci_express::bring_up` through `drivers::jh7110_pci_express`, configures the root
/// port to forward bus 1, and only then records the port's windows in `memory::pci_regions`, so
/// every walk here sees a host that answers. A link that never trained still records the root port,
/// with one bus, so no walk reads bus 1. Prints each step, the clock and reset reports and the
/// [`survey`] list; nifeos/record:notes/jh7110-pci-express-bench.md reads them. A no-op on every machine whose
/// tree names no such port, which is every machine CI boots.
#[cfg(target_arch = "riscv64")]
pub(crate) fn bring_up_jh7110_root_port() {
    use crate::drivers::jh7110_pci_express::{CONFIGURATION_BUSES, Controller};
    if let Some(why) = crate::memory::jh7110_pci_express_absent() {
        print_jh7110_tree_nodes();
        crate::println!("{JH7110_MARKER} port One stays off: {why}");
        return;
    }
    let (Some(found), Some(top_group)) = (
        crate::memory::jh7110_pci_express(),
        crate::memory::jh7110_clock_and_reset(),
    ) else {
        return;
    };
    print_jh7110_tree_nodes();
    let port = found.port;
    let windows = jh7110_windows(&found, top_group.base_physical_address);
    crate::println!(
        "{JH7110_MARKER} port {:?}: bridge {:#x}, cfg {:#x}, 32-bit memory {:#x}+{:#x}, PERST# pin \
         {:?}",
        port.number,
        port.bridge.physical_address,
        port.configuration.physical_address,
        port.memory_32_bit.physical_address,
        port.memory_32_bit.size_bytes,
        port.reset_pin,
    );
    let mut wait = |milliseconds: u32| {
        spin_milliseconds(milliseconds);
    };
    // SAFETY: `memory::jh7110_pci_express` recorded this port only from its own tree node on a
    // JH7110 (the STG window is recorded too), and `mmu::map_everything` mapped every page of
    // `regions(&port)` device-typed, and both clock-and-reset windows for their whole domain.
    let mut controller = unsafe { Controller::new(windows, &mut wait) };
    let brought_up = jh7110_pci_express::bring_up(&mut controller, &port);
    print_jh7110_clocks_and_refusals(&controller);
    let brought_up = match brought_up {
        Ok(b) => b,
        Err(failure) => {
            crate::println!("{JH7110_MARKER} bring-up stopped: {failure:?}; the port stays off");
            return;
        }
    };
    print_jh7110_link(&brought_up);
    let configured = jh7110_pci_express::root_port::configure(&mut controller, port.memory_32_bit);
    let jh7110_pci_express::root_port::Configured::Forwarding {
        bus_numbers,
        memory_base_and_limit,
    } = configured
    else {
        crate::println!("{JH7110_MARKER} root port does not forward: {configured:?}");
        return;
    };
    crate::println!(
        "{JH7110_MARKER} root port forwards: bus numbers {bus_numbers:#010x}, memory base and \
         limit {memory_base_and_limit:#010x}"
    );
    let buses = if brought_up.link_up {
        CONFIGURATION_BUSES
    } else {
        1
    };
    crate::memory::record_pci_regions(
        (
            port.configuration.physical_address,
            (u64::from(buses) * BUS_BYTES).min(windows.configuration.bytes),
        ),
        (
            port.memory_32_bit.physical_address,
            port.memory_32_bit.size_bytes,
        ),
    );
    crate::println!("{JH7110_MARKER} the walk over {buses} bus(es):");
    survey();
}

/// The pages `bring_up_jh7110_root_port` hands its driver: each of `regions`' windows in the direct
/// map, and the two clock-and-reset windows.
#[cfg(target_arch = "riscv64")]
fn jh7110_windows(
    found: &crate::memory::Jh7110PciExpress,
    system_top_group_clock_and_reset_physical_address: u64,
) -> crate::drivers::jh7110_pci_express::Windows {
    use crate::drivers::jh7110_pci_express::{Page, Windows, regions};
    let page = |(physical_address, bytes): (u64, u64)| Page {
        virtual_address: mmu::phys_to_virt(physical_address) as usize,
        bytes,
    };
    let [
        bridge,
        top_group_controller,
        physical_layer,
        gpio,
        configuration,
    ] = regions(&found.port);
    Windows {
        bridge: page(bridge),
        system_top_group_controller: page(top_group_controller),
        physical_layer: page(physical_layer),
        system_controller: Page::UNMAPPED,
        general_purpose_input_output: page(gpio),
        system_clock_and_reset_virtual_address: mmu::phys_to_virt(found.sys.base_physical_address)
            as usize,
        system_top_group_clock_and_reset_virtual_address: mmu::phys_to_virt(
            system_top_group_clock_and_reset_physical_address,
        ) as usize,
        configuration: page(configuration),
    }
}

/// **One line for each `pcie` node the boot device tree holds**, with the four properties port
/// One's discovery reads to accept or refuse it: `compatible`, `reg` (every cell, in hex),
/// `reg-names` and `linux,pci-domain`, and `status`. A missing property prints `absent`.
///
/// Printed on a JH7110 only, before the port's verdict, so a bench log answers what the firmware's
/// tree says about the M.2 port without anyone typing `fdt` commands at the firmware prompt
/// (nifeos/record:notes/jh7110-pci-express-bench.md, step 1). The nodes print in tree order; a
/// node is named `pcie` or `pcie@<unit address>`, and a JH7110 tree has two.
#[cfg(target_arch = "riscv64")]
fn print_jh7110_tree_nodes() {
    let Ok(tree) = crate::device_tree() else {
        crate::println!("{JH7110_MARKER} tree: unreadable");
        return;
    };
    let ports = || {
        tree.nodes()
            .filter(|node| node.name() == b"pcie" || node.name().starts_with(b"pcie@"))
    };
    crate::println!("{JH7110_MARKER} tree: {} pcie@ node(s)", ports().count());
    for (index, port) in ports().enumerate() {
        crate::println!(
            "{JH7110_MARKER} tree node {index}: compatible {}, reg {}, reg-names {}, \
             linux,pci-domain {}, status {}",
            TreeStrings(port.property(b"compatible")),
            TreeCells(port.property(b"reg")),
            TreeStrings(port.property(b"reg-names")),
            TreeCells(port.property(b"linux,pci-domain")),
            TreeStrings(port.property(b"status")),
        );
    }
}

/// A device-tree string-list property for a bench line: its strings in quotes, comma-separated,
/// or `absent`.
#[cfg(target_arch = "riscv64")]
struct TreeStrings<'a>(Option<&'a [u8]>);

#[cfg(target_arch = "riscv64")]
impl core::fmt::Display for TreeStrings<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Some(value) = self.0 else {
            return f.write_str("absent");
        };
        let value = value.strip_suffix(b"\0").unwrap_or(value);
        for (index, piece) in value.split(|&b| b == 0).enumerate() {
            if index > 0 {
                f.write_str(",")?;
            }
            f.write_str("\"")?;
            for &byte in piece {
                if byte.is_ascii_graphic() || byte == b' ' {
                    write!(f, "{}", char::from(byte))?;
                } else {
                    write!(f, "\\x{byte:02x}")?;
                }
            }
            f.write_str("\"")?;
        }
        Ok(())
    }
}

/// A device-tree cell-array property for a bench line: `<` its big-endian 32-bit cells in hex `>`,
/// trailing bytes that make no whole cell in hex after a `+`, or `absent`.
#[cfg(target_arch = "riscv64")]
struct TreeCells<'a>(Option<&'a [u8]>);

#[cfg(target_arch = "riscv64")]
impl core::fmt::Display for TreeCells<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Some(value) = self.0 else {
            return f.write_str("absent");
        };
        let (cells, rest) = value.as_chunks::<4>();
        f.write_str("<")?;
        for (index, cell) in cells.iter().enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{:#x}", u32::from_be_bytes(*cell))?;
        }
        f.write_str(">")?;
        for byte in rest {
            write!(f, "+{byte:02x}")?;
        }
        Ok(())
    }
}

/// The bring-up's two clock and reset reports, and any access its driver refused.
#[cfg(target_arch = "riscv64")]
fn print_jh7110_clocks_and_refusals(controller: &crate::drivers::jh7110_pci_express::Controller) {
    for (name, report) in [
        ("SYS", &controller.system),
        ("STG", &controller.system_top_group),
    ] {
        crate::println!(
            "{JH7110_MARKER} {name} clocks: {} turned on, {} of {} reset(s) released, {} step(s) \
             rejected{}",
            report.clocks,
            report.resets_released,
            report.resets,
            report.rejected,
            if report.was_already_up() {
                " (already up)"
            } else {
                ""
            },
        );
    }
    if controller.refused != 0 {
        crate::println!(
            "{JH7110_MARKER} {} register access(es) fell outside the mapped pages and were not made",
            controller.refused,
        );
    }
}

/// Whether the link trained, with the reads it took and the status word.
#[cfg(target_arch = "riscv64")]
fn print_jh7110_link(brought_up: &jh7110_pci_express::BroughtUp) {
    if brought_up.link_up {
        crate::println!(
            "{JH7110_MARKER} link up after {} read(s), status {:#010x}, {} window(s) translated",
            brought_up.link_polls,
            brought_up.link_status,
            brought_up.windows,
        );
    } else {
        crate::println!(
            "{JH7110_MARKER} link down after {} reads, status {:#010x}: an empty slot or a drive \
             that did not train",
            brought_up.link_polls,
            brought_up.link_status,
        );
    }
}

/// Busy-wait `milliseconds` on the free-running counter, for the JH7110 bring-up's delays: it runs
/// before interrupts are on, so nothing can sleep.
#[cfg(target_arch = "riscv64")]
fn spin_milliseconds(milliseconds: u32) {
    let timer = crate::arch::timer::frequency();
    crate::arch::timer::spin_for(timer * u64::from(milliseconds) / 1000);
}

/// Bring up the RISC-V IOMMU, if the machine has one. The ratified RISC-V IOMMU is a PCI function:
/// the kernel places its BAR0 (the register file) from the shared cursor, enables memory-space
/// decoding and hands the base to the arch driver's `initialize`. No such function on the bus,
/// no-op. No Bus-Master: the IOMMU polices DMA and does not initiate it.
#[cfg(target_arch = "riscv64")]
pub(crate) fn initialize_iommu() {
    if !is_host_bridge_present() {
        return;
    }
    let Some(bus_device_function) = walk(&mut Ecam, 0, ecam_buses())
        .find(|f| f.vendor_id() == IOMMU_VENDOR && f.device_id() == IOMMU_DEVICE)
        .map(|f| f.bus_device_function())
    else {
        return;
    };

    let Some(bars) = place_bars(bus_device_function, &read_bars(bus_device_function)) else {
        crate::println!("  pci: could not place the IOMMU's BAR; leaving the IOMMU off");
        return;
    };
    let Some(base) = bars[0].as_ref().map(|b| b.base_physical_address) else {
        crate::println!("  pci: the IOMMU function has no BAR0; leaving the IOMMU off");
        return;
    };

    let cmd = cfg_read32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
    ) as u16;
    cfg_write32(
        bus_device_function,
        pci_configuration_space::COMMAND_REGISTER,
        (cmd | pci_configuration_space::COMMAND_MEMORY_SPACE_ENABLE) as u32,
    );

    crate::arch::iommu::initialize(base);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The third clip path**: `adopt` refuses a BAR that ends past the direct map, so the
    /// caller moves it into the kernel's window. Both cases return at the bound's check, before
    /// anything maps or reads configuration space; the test log shows the two refusal lines.
    #[cfg(target_arch = "x86_64")]
    #[test_case]
    fn a_bar_past_the_direct_map_is_refused() {
        let nowhere = BusDeviceFunction::new(0xff, 0x1f, 7).expect("the last function");
        let past = PlacedBar {
            base_physical_address: mmu::DIRECT_MAP_BYTES,
            size_bytes: 0x1000,
        };
        assert!(
            !adopt(nowhere, 0, &past),
            "a BAR wholly past the map was adopted"
        );
        let straddling = PlacedBar {
            base_physical_address: mmu::DIRECT_MAP_BYTES - 0x1000,
            size_bytes: 0x2000,
        };
        assert!(
            !adopt(nowhere, 0, &straddling),
            "a BAR across the map's end was adopted"
        );
    }

    /// **A spent MSI band refuses the function** rather than binding it to the INTx swizzle,
    /// which on x86_64 names the PIT's line. Hands [`bind_function_interrupt`] the `None` that
    /// `alloc_msi_vector` answers once the band of 63 is spent, for a real function that declares
    /// an INTx pin (the swizzle would answer `Some` for it), and expects no route.
    #[cfg(target_arch = "x86_64")]
    #[test_case]
    fn a_function_left_without_an_msi_vector_is_not_brought_up() {
        assert!(is_host_bridge_present(), "no ECAM window on this machine");
        let with_a_pin = walk(&mut Ecam, 0, ecam_buses())
            .map(|function| function.bus_device_function())
            .find(|&function| {
                matches!(
                    pci_configuration_space::interrupt_pin(function, &mut Ecam),
                    Ok(Some(_))
                )
            });
        // q35's virtio functions declare INTA, so a machine with none cannot tell the old swizzle
        // from a refusal; that is a failure, not a skip.
        let bus_device_function =
            with_a_pin.expect("no function on this machine declares an INTx pin");
        assert_eq!(
            bind_function_interrupt(bus_device_function, &[const { None }; 6], false, None),
            None,
            "a function with no MSI vector was bound to an interrupt this kernel cannot route"
        );
        assert_eq!(
            bind_function_interrupt(bus_device_function, &[const { None }; 6], true, None),
            None,
            "a function with no MSI vector was bound to an interrupt this kernel cannot route"
        );
    }

    /// The discovered PCIe windows are the machine's own, and on QEMU `virt` they equal the old
    /// `PCI_ECAM_BASE` and `PCI_BAR_BASE` constants. A fresh parse of the live DTB must agree with
    /// what `memory::initialize` recorded. The JH7110's answer (no generic-ECAM node, no window) is
    /// witnessed on the host (`crates/machine_discovery/tests/pci_host_bridge_windows.rs`). Not on `x86_64`, which has no
    /// device tree; see [`acpi_mcfg_wires_a_real_ecam_window_that_finds_the_host_bridge`].
    #[cfg(not(target_arch = "x86_64"))]
    #[test_case]
    fn the_discovered_pci_windows_are_the_machines_own_and_match_the_old_constants() {
        let Some((ecam, mem32)) = crate::memory::pci_regions() else {
            // The JH7110 has no generic-ECAM node at all (comment above).
            crate::testing::skip!(
                "no pci-host-ecam-generic bridge in the device tree (expected on the JH7110)"
            );
        };

        let dt = crate::device_tree().expect("device tree is unreadable");
        let mut regs = [device_tree_blob::Region::new(0, 0); 1];
        let n = dt
            .node_register_regions_compatible(b"pci-host-ecam-generic", &mut regs)
            .expect("the bridge's reg parses");
        assert_eq!(n, 1, "one host bridge, one register window");
        assert_eq!(
            (regs[0].start, regs[0].size_bytes),
            ecam,
            "the recorded ECAM window is not the tree's"
        );
        let ranges = dt
            .node_property_compatible(b"pci-host-ecam-generic", b"ranges")
            .expect("the bridge's ranges parses")
            .expect("the bridge states its ranges");
        assert_eq!(
            machine_discovery::pci_host_bridge::memory_window_32_bit(ranges),
            Some(mem32),
            "the recorded BAR window is not the tree's"
        );

        #[cfg(target_arch = "riscv64")]
        {
            assert_eq!(ecam, (0x3000_0000, 0x1000_0000), "was PCI_ECAM_BASE");
            assert_eq!(mem32, (0x4000_0000, 0x4000_0000), "was PCI_BAR_BASE");
        }
        #[cfg(target_arch = "aarch64")]
        {
            assert_eq!(ecam, (0x40_1000_0000, 0x1000_0000), "was PCI_ECAM_BASE");
            assert_eq!(mem32, (0x1000_0000, 0x2eff_0000), "was PCI_BAR_BASE");
        }
    }

    /// A function with an I/O BAR of 32 ports at 0xc000, and 4 KiB of memory at 0x4000_0000 behind
    /// it. Its command register decodes both spaces. Each BAR write is taken only while I/O
    /// decoding is off, so sizing with it on would find no region.
    struct PortsThenMemory {
        command: u32,
        bars: [u32; 2],
    }

    impl ConfigurationAccess for PortsThenMemory {
        fn read(&mut self, _: BusDeviceFunction, offset: u32) -> u32 {
            match offset {
                pci_configuration_space::COMMAND_REGISTER => self.command,
                pci_configuration_space::BAR0_REGISTER => self.bars[0] & 0xffff_ffe0 | 1,
                0x14 => self.bars[1] & 0xffff_f000,
                _ => 0,
            }
        }

        fn write(&mut self, _: BusDeviceFunction, offset: u32, value: u32) {
            let quiet = self.command & COMMAND_IO_SPACE_ENABLE == 0;
            match offset {
                pci_configuration_space::COMMAND_REGISTER => self.command = value,
                pci_configuration_space::BAR0_REGISTER if quiet => self.bars[0] = value,
                0x14 if quiet => self.bars[1] = value,
                _ => {}
            }
        }
    }

    /// An I/O BAR is sized with I/O decoding off and left out, and the memory BAR behind it keeps
    /// its slot. The command register ends as it began.
    #[test_case]
    fn an_io_bar_is_not_placed_as_memory() {
        let mut access = PortsThenMemory {
            command: 0x0007,
            bars: [0xc000, 0x4000_0000],
        };
        let function = BusDeviceFunction::new(0, 1, 0).expect("device 1 is in range");
        let mut refusals = 0;
        let bars = memory_bars(function, &mut access, &mut |_, _| refusals += 1);
        assert_eq!(refusals, 0);
        assert!(bars[0].is_none(), "the I/O BAR was taken as memory");
        let memory = bars[1].expect("the memory BAR was sized");
        assert_eq!(
            (memory.base_physical_address(), memory.size_bytes()),
            (0x4000_0000, 0x1000)
        );
        assert!(bars[2..].iter().all(Option::is_none));
        assert_eq!(access.command, 0x0007);
        assert_eq!(access.bars, [0xc001, 0x4000_0000]);
    }

    /// The window ACPI's MCFG named decodes real PCI configuration space once
    /// `arch::x86_64::machine::enable_pcie_ecam` has run. The host bridge (0:0.0) is on every
    /// x86_64 machine whatever `-device` flags are passed, and before `enable_pcie_ecam` its
    /// address faults (QEMU's monitor, 2026-08-24) rather than reading all-ones, so a wrong address
    /// or a skipped enable reads as "nothing found", not a false pass.
    #[cfg(target_arch = "x86_64")]
    #[test_case]
    fn acpi_mcfg_wires_a_real_ecam_window_that_finds_the_host_bridge() {
        assert!(
            is_host_bridge_present(),
            "ACPI's MCFG did not leave a usable window in memory::pci_regions()"
        );

        let mut found_host_bridge = false;
        let mut count = 0usize;
        for function in walk(&mut Ecam, 0, ecam_buses()) {
            let bus_device_function = function.bus_device_function();
            let (vendor, device) = (function.vendor_id(), function.device_id());
            count += 1;
            if (
                bus_device_function.bus(),
                bus_device_function.device(),
                bus_device_function.function(),
            ) == (0, 0, 0)
            {
                // The ids are a diagnostic, not a pass condition: a real machine's bridge
                // answers an id other than q35's.
                assert_ne!(
                    vendor, 0xffff,
                    "bus 0 device 0 function 0 read back all-ones, which is what an absent \
                     device looks like; the ECAM window is not decoding"
                );
                assert_ne!(
                    vendor, 0x0000,
                    "bus 0 device 0 function 0 read back zero, which is neither a device nor \
                     the absent pattern; the window is reading memory rather than config space"
                );
                crate::println!("    host bridge: vendor {vendor:#06x}, device {device:#06x}");
                found_host_bridge = true;
            }
        }
        assert!(
            found_host_bridge,
            "bus 0 device 0 function 0 (the host bridge) was not found; ECAM reads are not \
             reaching real config space"
        );
        assert!(
            count >= 1,
            "enumeration walked the bus and found nothing at all"
        );
    }

    /// A controller behind a PCIe root port is found on the bus behind it.
    ///
    /// Asserts the whole chain, since "an NVMe was found" passes on a flat machine too: the survey
    /// recorded more than one bus, a bridge states a subtree, and the controller is on a bus a
    /// bridge named. It does not bring the controller up: under PVH nothing programs the bridge's
    /// memory window (nifeos/record:notes/pcie.md, "More than one bus", `BUGS`).
    #[cfg(target_arch = "x86_64")]
    #[test_case]
    fn a_controller_behind_a_bridge_is_found_on_the_bus_behind_it() {
        assert!(is_host_bridge_present(), "no ECAM window on this machine");

        // Every bridge's secondary bus, not just the first: the AMD-Vi leg also carries an empty
        // `pci-bridge` for its alias tests.
        let (mut secondaries, mut bridges) = ([0u8; 8], 0usize);
        let mut controller_on = None;
        for f in walk(&mut Ecam, 0, ecam_buses()) {
            if let Some(behind) = f.bridge()
                && behind.secondary() != 0
                && bridges < secondaries.len()
            {
                secondaries[bridges] = behind.secondary();
                bridges += 1;
            }
            if f.class() == CLASS_NON_VOLATILE_MEMORY_EXPRESS && controller_on.is_none() {
                controller_on = Some(f.bus_device_function().bus());
            }
        }
        let secondaries = &secondaries[..bridges];

        if secondaries.is_empty() {
            // The flat `q35` every other leg boots; the skip names the knob.
            crate::testing::skip!(
                "no configured PCI bridge on this machine: q35 is a flat root complex unless \
                 NIFE_PCIE_ROOT_PORT=1 puts the NVMe controller behind a root port, which \
                 `cargo xtask test --arch x86_64` does on its own leg"
            );
        }
        if controller_on == Some(0) {
            crate::testing::skip!(
                "the NVMe controller is on bus 0 and no bridge leads to it: the bridges here (the \
                 AMD-Vi leg's empty alias bridge) have nothing behind them"
            );
        }

        assert!(
            ecam_buses() >= 2,
            "a bridge states a subtree at bus {} but the survey mapped {} bus(es)",
            secondaries[0],
            ecam_buses(),
        );
        assert!(
            controller_on.is_some_and(|bus| secondaries.contains(&bus)),
            "the NVMe controller ({controller_on:?}) was not on a bus a bridge named \
             ({secondaries:?}); before milestone 320 this read as None, because the walk never \
             left bus 0"
        );
    }
}
