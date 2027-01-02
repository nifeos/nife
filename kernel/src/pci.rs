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
//! - Memory BARs are sized with memory decoding as it was found. Where firmware left it on, and on
//!   each repeated search for a function already brought up, the function decodes at the
//!   address the all-ones write leaves until sizing puts the BAR back.

use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};

use memory_address_kinds::PhysicalMemoryAddress;
use page_tables::PAGE_SIZE;
use pci_configuration_space::{
    Bar, BarError, BarSlot, BarSpace, BusDeviceFunction, ConfigurationAccess, HEADER_TYPE_BRIDGE,
    Register, walk,
};

use crate::arch::mmu::{self, PCI_BAR_MAPPED, PCI_ECAM_BUSES};
use crate::drivers::register_window::mapped;
use crate::memory::MAXIMUM_PCI_HOSTS;
use crate::pci_messages::{program_msi, program_msix};

/// One bus of ECAM configuration space: 32 devices of 8 functions of 4 KiB.
const BUS_BYTES: u64 = 0x10_0000;

/// How many buses of configuration space this kernel has mapped on each host, and may therefore
/// read. Zero means no survey has run and [`ecam_buses`] answers the architecture's compiled-in
/// default. While a host's survey runs the count is the buses the machine described for that host.
/// A runtime value because a controller behind a root port needs the bus behind that port mapped,
/// and nothing compiled in knows which bus that is (nifeos/record:notes/pcie.md, "More than one
/// bus").
static ECAM_BUSES: [AtomicU16; MAXIMUM_PCI_HOSTS] =
    [const { AtomicU16::new(0) }; MAXIMUM_PCI_HOSTS];

/// Each host's ECAM window physical base, cached from `memory::pci_host_regions` by
/// [`is_host_present`]. Zero means "not cached yet, or no bridge", and cannot collide with a real
/// value: no machine puts config space at physical zero (that is RAM or a vector table everywhere
/// this runs).
static ECAM_BASE: [AtomicU64; MAXIMUM_PCI_HOSTS] = [const { AtomicU64::new(0) }; MAXIMUM_PCI_HOSTS];

/// Each host's bump cursor for kernel-assigned BARs, starting at that host's discovered 32-bit
/// memory window's base. One cursor per host that only advances, because every function the kernel
/// places on a host (the virtio devices, and on riscv the IOMMU) draws from it and two cursors
/// would hand out one address twice. Two hosts never share one: each decodes only its own window.
/// Enumeration runs on the boot hart alone; the atomics are not for contention.
static BAR_NEXT: [AtomicU64; MAXIMUM_PCI_HOSTS] = [const { AtomicU64::new(0) }; MAXIMUM_PCI_HOSTS];

/// One past the last byte a BAR may occupy on each host: the discovered window base plus the mapped
/// slice (`mmu::map_everything` maps the same `PCI_BAR_MAPPED`-capped slice, so this limit is
/// exactly what is addressable).
static BAR_LIMIT: [AtomicU64; MAXIMUM_PCI_HOSTS] = [const { AtomicU64::new(0) }; MAXIMUM_PCI_HOSTS];

/// The one interrupt source every INTx pin of a host reaches, or zero for a host whose pins swizzle
/// onto the machine's own interrupt-map ([`intx_intid`]). The JH7110's root complex gathers its four
/// pins into one line of the platform interrupt controller, so no swizzle applies there.
static INTX_SOURCE: [AtomicU32; MAXIMUM_PCI_HOSTS] =
    [const { AtomicU32::new(0) }; MAXIMUM_PCI_HOSTS];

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
/// Name: provisional (milestone 320 (every PCI bus the machine has)), with [`ecam_size_bytes`]. calef
/// names public items.
pub(crate) fn ecam_buses() -> u16 {
    ecam_buses_of(0)
}

/// **How many buses of host `host`'s configuration space are mapped**, [`ecam_buses`] for the host
/// numbered. The architecture's compiled-in default until that host's survey has run; while that
/// host's survey runs the count is the buses the machine described for that host.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
pub(crate) fn ecam_buses_of(host: usize) -> u16 {
    match ECAM_BUSES[host].load(Ordering::Relaxed) {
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
pub fn ecam_size_bytes() -> u64 {
    ecam_size_bytes_of(0)
}

/// [`ecam_size_bytes`] for host `host`: what `map_everything` must cover of that host's ECAM window.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // only the JH7110 has a second host
pub fn ecam_size_bytes_of(host: usize) -> u64 {
    u64::from(ecam_buses_of(host)) * BUS_BYTES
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
/// Name: provisional (milestone 320 (every PCI bus the machine has)), with [`ecam_size_bytes`]. calef
/// names public items.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
#[cfg_attr(target_arch = "riscv64", allow(dead_code))]
pub(crate) fn survey() -> usize {
    survey_host(0)
}

/// [`survey`] of host `host`: its functions printed, and its bus count recorded for
/// [`ecam_buses_of`].
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub(crate) fn survey_host(host: usize) -> usize {
    if !is_host_present(host) {
        return 0;
    }
    // The whole window the machine described, which is what is readable right now and is never
    // what stays mapped. `pci_configuration_space::walk` clamps this to 256 itself.
    let described = crate::memory::pci_host_regions(host)
        .map_or(0, |((_, size), _)| (size / BUS_BYTES).min(256) as u16);
    // Every described bus is readable during the survey, so a configuration window built while it
    // runs covers all of them; the store after the walk narrows the count to the buses found.
    ECAM_BUSES[host].store(described.max(1), Ordering::Relaxed);

    let (mut functions, mut highest) = (0usize, 0u8);
    for f in walk(&mut Ecam::on(host), 0, described) {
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
    ECAM_BUSES[host].store(buses.min(described.max(1)), Ordering::Relaxed);
    crate::println!(
        "                {functions} function(s) over {} bus(es) of the {described} described; \
         mapping {} KiB of config space",
        buses,
        ecam_size_bytes_of(host) / 1024,
    );
    functions
}

/// True when `memory::pci_regions()` named a host bridge, caching its windows on first call.
/// Every public entry point checks this before touching config space, so a machine with nothing
/// recorded (the JH7110's tree, an x86 machine with no MCFG) reports nobody home with no MMIO
/// access. Host 0 only; [`is_host_present`] answers for any host.
pub(crate) fn is_host_bridge_present() -> bool {
    is_host_present(0)
}

/// **True when `memory::pci_host_regions(host)` named a host bridge**, caching its windows on first
/// call. Single-hart boot-path code (see `BAR_NEXT`); the store order (cursor and limit before the
/// base that stands for "present") is documentation, not synchronization.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
pub(crate) fn is_host_present(host: usize) -> bool {
    if host >= MAXIMUM_PCI_HOSTS {
        return false;
    }
    if ECAM_BASE[host].load(Ordering::Relaxed) != 0 {
        return true;
    }
    let Some(((ecam, _), (bar, bar_size))) = crate::memory::pci_host_regions(host) else {
        return false;
    };
    BAR_NEXT[host].store(bar, Ordering::Relaxed);
    BAR_LIMIT[host].store(bar + PCI_BAR_MAPPED.min(bar_size), Ordering::Relaxed);
    ECAM_BASE[host].store(ecam, Ordering::Relaxed);
    true
}

/// **How many hosts this machine has recorded**, counted from host 0 without a gap.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
pub(crate) fn host_count() -> usize {
    (0..MAXIMUM_PCI_HOSTS)
        .take_while(|&host| is_host_present(host))
        .count()
}

/// Size the memory BARs of `bus_device_function` with [`pci_configuration_space::read_bars`],
/// saying which BARs it refused and why. A refused BAR is absent from the result, so a driver that
/// needs it finds no BAR there.
fn read_bars(host: usize, bus_device_function: BusDeviceFunction) -> [Option<Bar>; 6] {
    memory_bars(
        bus_device_function,
        &mut Ecam::on(host),
        &mut |index, reason| {
            crate::println!(
                "  pci: {:02x}:{:02x}.{} BAR{index} refused ({reason:?}); leaving it out",
                bus_device_function.bus(),
                bus_device_function.device(),
                bus_device_function.function(),
            );
        },
    )
}

/// **The memory BARs of a function**, by slot, with each refused slot and its reason passed to
/// `refused`. An I/O BAR is left out: its base is a port number, and [`place_bars`] maps and moves
/// what it is given as physical memory.
///
/// The crate sizes an I/O BAR too, by writing all-ones to it, so I/O decoding is off for as long as
/// the sizing lasts and then put back as it was. Memory decoding is left as the caller has it:
/// where firmware turned it on, turning it off could stop a device that is still in use (see BUGS).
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
    let command = pci_configuration_space::command(bus_device_function, access);
    pci_configuration_space::write_command(
        bus_device_function,
        access,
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
    pci_configuration_space::write_command(bus_device_function, access, command);
    bars
}

/// Command register bit 0, I/O Space Enable (PCI Local Bus Specification 3.0, section 6.2.2).
const COMMAND_IO_SPACE_ENABLE: u16 = pci_configuration_space::COMMAND_INPUT_OUTPUT_SPACE_ENABLE;

/// The byte offsets of the crate's typed registers, for [`cfg_read32`] and [`cfg_write32`], which
/// take a raw offset.
const VENDOR_ID_OFFSET: u32 = pci_configuration_space::VENDOR_ID_REGISTER.offset();
/// The Command register's offset: the low half of the dword the status register shares.
const COMMAND_OFFSET: u32 = pci_configuration_space::COMMAND_REGISTER.offset();
/// The first base address register's offset.
const BAR0_OFFSET: u32 = pci_configuration_space::BAR0_REGISTER.offset();
/// The capabilities pointer's offset.
#[cfg(feature = "e1000e_interrupt_probe")]
const CAPABILITIES_POINTER_OFFSET: u32 =
    pci_configuration_space::CAPABILITIES_POINTER_REGISTER.offset();

/// **A BAR where this kernel left it**: its physical base and size in bytes, after [`place_bars`]
/// kept, adopted or moved it.
///
/// Name: provisional. Considered: writing the placed address back into the crate's `Bar`, which
/// has no setter, since a `Bar` states what the function reported.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlacedBar {
    pub(crate) base_physical_address: u64,
    pub(crate) size_bytes: u64,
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
    host: usize,
    bus_device_function: BusDeviceFunction,
    bars: &[Option<Bar>; 6],
) -> Option<[Option<PlacedBar>; 6]> {
    // The window `mmu::map_everything` mapped. `BAR_LIMIT` is the same `PCI_BAR_MAPPED` clamp that
    // call computed, so it agrees even where the tree describes a larger window.
    let mapped_lo = crate::memory::pci_host_regions(host).map(|(_, (base, _))| base);
    let mapped_hi = BAR_LIMIT[host].load(Ordering::Relaxed);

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
            let cur = BAR_NEXT[host].load(Ordering::Relaxed);
            let placed = cur
                .checked_next_multiple_of(align)
                .and_then(|base| Some((base, base.checked_add(size_bytes)?)));
            let Some((base, end)) =
                placed.filter(|&(_, end)| end <= BAR_LIMIT[host].load(Ordering::Relaxed))
            else {
                crate::println!("  pci: BAR window exhausted; cannot place BAR{i}");
                return None;
            };
            if BAR_NEXT[host]
                .compare_exchange(cur, end, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                break base;
            }
        };
        let off = BAR0_OFFSET + i as u32 * 4;
        cfg_write32_on(
            host,
            bus_device_function,
            off,
            base as u32 | if bar.is_64_bit() { 0b100 } else { 0 },
        );
        if bar.is_64_bit() {
            cfg_write32_on(host, bus_device_function, off + 4, (base >> 32) as u32);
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
/// Refuses three kinds of BAR: one whose direct-map address is not its own, which
/// [`mmu::direct_map_address_is_own`] answers (on x86_64, one that ends past `DIRECT_MAP_BYTES`;
/// on riscv64, one outside the direct map and the device window; on aarch64, one that ends
/// above 2^48 or overlapping the thread-stack area); one that
/// overlaps RAM; and one with a page that fails to map for any reason other than `AlreadyMapped`,
/// which is success here and nowhere else in this tree. Unreachable on the device-tree
/// architectures, where every BAR arrives zero. See nifeos/record:notes/pcie.md, "Placing BARs,
/// and routing interrupts".
fn adopt(bus_device_function: BusDeviceFunction, index: usize, bar: &PlacedBar) -> bool {
    let lo = bar.base_physical_address & !(PAGE_SIZE - 1);
    let Some(hi) = bar
        .base_physical_address
        .checked_add(bar.size_bytes)
        .and_then(|end| end.checked_next_multiple_of(PAGE_SIZE))
    else {
        return false;
    };
    // A BAR whose direct-map address is not its own moves into the kernel's window like one
    // that overlaps RAM: the device would read and write something else's memory.
    if !mmu::direct_map_address_is_own(lo, hi) {
        crate::println!(
            "  pci: {:02x}:{:02x}.{} BAR{index} at {:#x} has no address of its own in the \
             direct map; moving it",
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
        match mmu::map_page(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(pa)),
            memory_address_kinds::PhysicalMemoryAddress::new(pa),
            page_tables::Flags::device(),
        ) {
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
pub(crate) fn cfg_read32(bus_device_function: BusDeviceFunction, off: u32) -> u32 {
    cfg_read32_on(0, bus_device_function, off)
}

/// [`cfg_read32`] on host `host`, whose [`is_host_present`] the caller has established.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
pub(crate) fn cfg_read32_on(host: usize, bus_device_function: BusDeviceFunction, off: u32) -> u32 {
    let ecam = ECAM_BASE[host].load(Ordering::Relaxed);
    // SAFETY: `is_host_present` stored `ecam` as this host's physical ECAM base, and
    // `mmu::initialize` maps `ecam_size_bytes_of(host)` of it, or, during the x86_64 survey, which
    // runs before that, the boot map reaches every described bus, so the range this window covers
    // is readable. Config reads are side-effect-free.
    let window = unsafe { mapped(PhysicalMemoryAddress::new(ecam), ecam_size_bytes_of(host)) };
    window.read_volatile::<u32>(u64::from(bus_device_function.ecam_offset()) + u64::from(off & !3))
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
    if cfg_read32(bus_device_function, VENDOR_ID_OFFSET) & 0xffff == 0xffff {
        return None;
    }
    if pci_configuration_space::header_type(bus_device_function, &mut Ecam::first())
        != pci_configuration_space::HEADER_TYPE_BRIDGE
    {
        return None;
    }
    let b = pci_configuration_space::bridge_buses(bus_device_function, &mut Ecam::first());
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
    let w = cfg_read32(ep, COMMAND_OFFSET);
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
            let w = cfg_read32(b, COMMAND_OFFSET);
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

pub(crate) fn cfg_write32(bus_device_function: BusDeviceFunction, off: u32, v: u32) {
    cfg_write32_on(0, bus_device_function, off, v);
}

/// [`cfg_write32`] on host `host`, whose [`is_host_present`] the caller has established.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
pub(crate) fn cfg_write32_on(
    host: usize,
    bus_device_function: BusDeviceFunction,
    off: u32,
    v: u32,
) {
    let ecam = ECAM_BASE[host].load(Ordering::Relaxed);
    // SAFETY: `is_host_present` stored `ecam` as this host's physical ECAM base, and
    // `mmu::initialize` maps `ecam_size_bytes_of(host)` of it, or, during the x86_64 survey, which
    // runs before that, the boot map reaches every described bus, so the range this window covers
    // is readable; config writes go to the one function this bus_device_function names.
    let window = unsafe { mapped(PhysicalMemoryAddress::new(ecam), ecam_size_bytes_of(host)) };
    window.write_volatile::<u32>(
        u64::from(bus_device_function.ecam_offset()) + u64::from(off & !3),
        v,
    );
}

/// **One host's mapped ECAM window as `pci_configuration_space` reads it**, through [`cfg_read32_on`]
/// and [`cfg_write32_on`]. Callers sit behind [`is_host_present`] for the host they name, as those
/// two require. Bus numbers are the host's own: two hosts each have a bus 0, and a function is named
/// by its host and its `BusDeviceFunction` together.
///
/// Name: provisional. Considered: `EcamWindow`; the type holds no window, only the way in.
pub(crate) struct Ecam {
    host: usize,
}

impl Ecam {
    /// Host 0, the only host every machine but a JH7110 has.
    pub(crate) const fn first() -> Self {
        Self { host: 0 }
    }

    /// Host `host`.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
    pub(crate) const fn on(host: usize) -> Self {
        Self { host }
    }
}

impl ConfigurationAccess for Ecam {
    fn read32(&mut self, function: BusDeviceFunction, register: Register<u32>) -> u32 {
        cfg_read32_on(self.host, function, register.offset())
    }

    fn write32(&mut self, function: BusDeviceFunction, register: Register<u32>, value: u32) {
        cfg_write32_on(self.host, function, register.offset(), value);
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
    /// `machine_discovery::pci_host_bridge::intx_interrupt_number`) where
    /// [`is_intx_routed`], else the vector `arch::interrupt_controller::alloc_msi_vector` reserved.
    /// An `Interrupt` capability names it and the arch layer resolves it.
    pub intid: u32,
    /// Which MSI-X table entry [`intid`](Self::intid) was programmed into, or
    /// [`VIRTUAL_IO_MSIX_NO_VECTOR`] when this function does not deliver
    /// MSI-X. It travels with the transport because a virtio queue is told its vector at
    /// queue-setup time, in `virtual_io::setup_queue`, and a device reset clears it.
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
    pub bar_size_bytes: [u64; 6],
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
    let found = walk(&mut Ecam::first(), 0, ecam_buses())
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

/// Find the `n`-th (0-based) modern virtio-net function on the bus and bring it up, in
/// bus:device.function order. `None` if the bus has no such function.
///
/// The aarch64 runner attaches two (milestone 1203 (the aarch64 and riscv64 runners move virtio to
/// PCI behind their IOMMU)): the first, which [`find_net_device`] answers, and a second whose
/// slirp network the host forwards a port into, the NIC the inbound tests need.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[cfg(target_arch = "aarch64")]
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // virtual_io_service is the caller, and the tests drive it
pub(crate) fn find_net_device_n(n: usize) -> Option<PciVirtualIoDevice> {
    if !is_host_bridge_present() {
        return None;
    }
    let found = walk(&mut Ecam::first(), 0, ecam_buses())
        .filter(|f| {
            f.vendor_id() == VIRTUAL_IO_VENDOR && f.device_id() == VIRTUAL_IO_NETWORK_MODERN
        })
        .nth(n)?;
    bring_up(found.bus_device_function(), VIRTUAL_IO_TYPE_NETWORK)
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
    walk(&mut Ecam::first(), 0, ecam_buses())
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
    let hi = BAR_LIMIT[0].load(Ordering::Relaxed);
    let (mut functions, mut stranded) = (0usize, 0usize);
    for function in walk(&mut Ecam::first(), 0, ecam_buses()) {
        let bus_device_function = function.bus_device_function();
        functions += 1;
        // Raw BAR registers, not `pci_configuration_space::read_bars`, which sizes them by writing
        // all-ones.
        let mut registers = [0u32; 6];
        for (slot, register) in (0u32..).zip(&mut registers) {
            *register = cfg_read32(bus_device_function, BAR0_OFFSET + slot * 4);
        }
        if has_stranded_bar(function.header_type(), &registers, &(lo..hi)) {
            stranded += 1;
        }
    }
    (functions, stranded)
}

/// Does a memory BAR in `registers`, the six raw registers from BAR 0 on, begin outside `window`
/// and where [`adopt`] would refuse it? A bridge (`header_type` 1) has two BARs, and its other four
/// registers hold bus numbers and forwarding windows. An I/O BAR (bit 0 set) is passed over, and a
/// 64-bit BAR (type bits `0b10`) has its upper half in the next register. Unsized, so only a BAR's
/// first page is checked.
fn has_stranded_bar(header_type: u8, registers: &[u32; 6], window: &core::ops::Range<u64>) -> bool {
    let slots = match header_type {
        0 => 6,
        HEADER_TYPE_BRIDGE => 2,
        _ => 0,
    };
    let mut registers = registers[..slots].iter();
    while let Some(&low) = registers.next() {
        if low & 1 != 0 {
            continue;
        }
        let mut base = u64::from(low & !0xf);
        if low & 0b110 == 0b100 {
            base |= u64::from(registers.next().copied().unwrap_or(0)) << 32;
        }
        let page_end = base.saturating_add(PAGE_SIZE);
        if base != 0
            && !window.contains(&base)
            && (!mmu::direct_map_address_is_own(base, page_end) || overlaps_ram(base, page_end))
        {
            return true;
        }
    }
    false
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
    for function in walk(&mut Ecam::first(), 0, ecam_buses()) {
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
/// 1. size BARs, with memory decoding as the caller left it (the sizing dance writes the BARs; see
///    BUGS);
/// 2. assign addresses to unassigned BARs (with `-bios default`, OpenSBI has done no PCI setup,
///    so every BAR arrives zero and the kernel is the firmware here);
/// 3. parse the virtio vendor capabilities and resolve them against the assigned BARs;
/// 4. only then set Memory-Space Enable, and Bus-Master last: DMA permission is granted at the
///    final moment, after the transport the confinement layer owns is fully described.
fn bring_up(
    bus_device_function: BusDeviceFunction,
    device_type: u32,
) -> Option<PciVirtualIoDevice> {
    let bars = place_bars(0, bus_device_function, &read_bars(0, bus_device_function))?;

    // The first capability of each type, as virtio 1.2 section 4.1.4 has a driver prefer it. The
    // walk is the contract's, so the mediated transport and a direct grant's window read one list
    // the same way.
    let (structures, notify_mult) =
        driver_process_contract::virtual_io::structures(bus_device_function, &mut Ecam::first())?;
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
    // say is refused before this kernel enables it.
    let withheld =
        driver_process_contract::virtual_io::withheld(bus_device_function, &mut Ecam::first())
            .map_err(|reason| say_msix_refused(bus_device_function, reason))
            .ok()?;
    let direct = PciVirtualIoDirect {
        structures,
        bar_bases: core::array::from_fn(|n| {
            bars[n].as_ref().map_or(0, |b| b.base_physical_address)
        }),
        bar_size_bytes: core::array::from_fn(|n| bars[n].as_ref().map_or(0, |b| b.size_bytes)),
        withheld,
    };

    // The upper half of this dword is STATUS, whose error bits are write-1-to-clear, so it is
    // written as zero.
    let cmd = cfg_read32(bus_device_function, COMMAND_OFFSET) as u16;
    cfg_write32(
        bus_device_function,
        COMMAND_OFFSET,
        (cmd | pci_configuration_space::COMMAND_MEMORY_SPACE_ENABLE
            | pci_configuration_space::COMMAND_BUS_MASTER_ENABLE) as u32,
    );

    // A function refused an interrupt stops decoding and mastering, as it was found.
    let Some((intid, msix_vector)) = function_interrupt(0, bus_device_function, &bars, false)
    else {
        cfg_write32(bus_device_function, COMMAND_OFFSET, u32::from(cmd));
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
/// swizzle where [`is_intx_routed`], and nothing on x86_64, under the AIA or under a GICv3's ITS
/// ([`bind_function_interrupt`]).
///
/// `msi_fallback` lets a function with MSI and no MSI-X (the xHCI on an Intel PCH) take plain MSI;
/// virtio functions pass `false`, since a virtio queue names its vector by MSI-X table index.
/// `msix_vector` is [`VIRTUAL_IO_MSIX_NO_VECTOR`] whenever the answer was not MSI-X. `None` when no
/// route exists. See nifeos/record:notes/pcie.md, "Placing BARs, and routing interrupts".
fn function_interrupt(
    host: usize,
    bus_device_function: BusDeviceFunction,
    bars: &[Option<PlacedBar>; 6],
    msi_fallback: bool,
) -> Option<(u32, u16)> {
    bind_function_interrupt(
        host,
        bus_device_function,
        bars,
        msi_fallback,
        crate::arch::interrupt_controller::alloc_msi_vector(u32::from(
            bus_device_function.requester_id(),
        )),
    )
}

/// **Does a function with no MSI vector fall back to its INTx pin here?** On aarch64 without an
/// ITS and on riscv64 under the PLIC; [`bind_function_interrupt`] says why not elsewhere.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
fn is_intx_routed() -> bool {
    #[cfg(target_arch = "riscv64")]
    return !crate::arch::interrupt_controller::is_aia();
    #[cfg(target_arch = "aarch64")]
    return !crate::arch::interrupt_controller::is_msi_routed();
    #[cfg(target_arch = "x86_64")]
    return false;
}

/// [`function_interrupt`] given what `alloc_msi_vector` answered, so a test can hand it the `None`
/// of a spent band.
///
/// On x86_64, under the AIA and under an ITS, `None` refuses the function, loudly. On x86_64 the
/// kernel interprets no AML, so it cannot learn which IO APIC input a function's INTx pin drives,
/// and a swizzle onto interrupt 0 names the PIT's line, which would arm the driver on the timer.
/// Under the AIA and the ITS a swizzled line is one other functions share, and its driver would
/// wake for theirs. A function that cannot be heard is better not brought up than brought up deaf.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/msi-band-spent-refuses-the-function.
fn bind_function_interrupt(
    host: usize,
    bus_device_function: BusDeviceFunction,
    bars: &[Option<PlacedBar>; 6],
    msi_fallback: bool,
    granted: Option<(u32, MsiTarget)>,
) -> Option<(u32, u16)> {
    match granted {
        Some((intid, target)) => {
            // No fallback to INTx when MSI is refused. On x86_64 no INTx route is known (this
            // function's doc); under the AIA and the ITS a function that declares no message is not
            // brought up, rather than sharing a line.
            if msi_fallback
                && matches!(
                    pci_configuration_space::msix_capability(
                        bus_device_function,
                        &mut Ecam::on(host)
                    ),
                    Ok(None)
                )
                && program_msi(host, bus_device_function, target)
            {
                return Some((intid, VIRTUAL_IO_MSIX_NO_VECTOR));
            }
            match program_msix(host, bus_device_function, bars, target) {
                Some(vector) => Some((intid, vector)),
                None => {
                    crate::println!(
                        "  pci: {:02x}:{:02x}.{} was handed message vector {intid} and cannot send \
                         it; the function is not brought up",
                        bus_device_function.bus(),
                        bus_device_function.device(),
                        bus_device_function.function()
                    );
                    None
                }
            }
        }
        None if !is_intx_routed() => {
            crate::println!(
                "  pci: no MSI vector could be had for {:02x}:{:02x}.{}, and this kernel does not \
                 route INTx on this machine; the function is not brought up",
                bus_device_function.bus(),
                bus_device_function.device(),
                bus_device_function.function()
            );
            None
        }
        #[cfg(target_arch = "x86_64")]
        None => None,
        #[cfg(not(target_arch = "x86_64"))]
        None => Some((
            intx_intid(host, bus_device_function)?,
            VIRTUAL_IO_MSIX_NO_VECTOR,
        )),
    }
}

/// **Where entry 0 of `bus_device_function`'s MSI-X table lives, as a physical address**: the BAR its BIR names,
/// read back from configuration space as placed, plus the table's offset. `None` for a function
/// with no MSI-X. The interrupt confinement tests write it, as a component holding the table's
/// page could.
#[cfg(all(test, any(target_arch = "x86_64", target_arch = "riscv64")))]
pub(crate) fn msix_table_entry(bus_device_function: BusDeviceFunction) -> Option<u64> {
    let capability =
        pci_configuration_space::msix_capability(bus_device_function, &mut Ecam::first())
            .ok()
            .flatten()?;
    let at = BAR0_OFFSET + u32::from(capability.table_bar()) * 4;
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
fn intx_intid(host: usize, bus_device_function: BusDeviceFunction) -> Option<u32> {
    // The host test `pci_host_bridge_windows` holds the swizzle against the machine's own
    // interrupt-map.
    let pin = match pci_configuration_space::interrupt_pin(bus_device_function, &mut Ecam::on(host))
    {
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
    // A host that gathers its four pins into one line has no swizzle to apply.
    let fixed = INTX_SOURCE[host].load(Ordering::Relaxed);
    if fixed != 0 {
        return Some(fixed);
    }
    Some(machine_discovery::pci_host_bridge::intx_interrupt_number(
        mmu::PCI_INTERRUPT_NUMBER_BASE,
        bus_device_function,
        pin,
    ))
}

/// **The line each of two functions' INTx pin swizzles onto**: the first virtio-blk disk's and the
/// `e1000e`'s, whether or not this machine routes INTx. `None` unless both are on the bus. Reads
/// configuration space and brings neither function up. System tests only.
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-two-functions-one-line.
#[cfg(all(feature = "system_tests", not(target_arch = "x86_64")))]
pub(crate) fn disk_and_e1000e_interrupt_lines() -> Option<(u32, u32)> {
    let disk = find_virtual_io_bdf(VIRTUAL_IO_BLOCK_MODERN, None, "virtio-blk")?;
    let network = walk(&mut Ecam::first(), 0, ecam_buses())
        .find(|f| ::e1000e_ethernet::is_supported_device(f.vendor_id(), f.device_id()))?
        .bus_device_function();
    Some((intx_intid(0, disk)?, intx_intid(0, network)?))
}

/// Every function on the bus carrying the NVMe class code, in bus-walk order. One walk for the
/// driver and the roster, so the controller [`find_nvme_device`] brings up is always the one the
/// roster calls ordinal 0.
fn each_non_volatile_memory_express_controller(found: &mut dyn FnMut(BusDeviceFunction)) {
    if !is_host_bridge_present() {
        return;
    }
    for function in walk(&mut Ecam::first(), 0, ecam_buses()) {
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

    let bars = place_bars(0, bus_device_function, &read_bars(0, bus_device_function))?;
    let bar0 = bars[0].as_ref().map(|b| b.base_physical_address)?;

    let cmd = cfg_read32(bus_device_function, COMMAND_OFFSET) as u16;
    cfg_write32(
        bus_device_function,
        COMMAND_OFFSET,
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
    pub bar_size_bytes: u64,
    /// The PCIe requester id the IOMMU confines DMA by.
    pub rid: u32,
    /// The interrupt a driver binds and waits on, as [`PciVirtualIoDevice::intid`].
    pub intid: u32,
    /// The MSI-X table and pending-bit array, as byte ranges into BAR0, `(0, 0)` where one is
    /// absent or lives in another BAR. Withheld from the driver's mapping.
    pub withheld: [(u64, u64); 2],
    /// The PCI vendor and device ids, which say which part this is ([`is_via_vl805`]).
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
    pub vendor_and_device: (u16, u16),
}

/// VIA Labs' PCI vendor id, 0x1106 (the PCI SIG's vendor list; Linux's `PCI_VENDOR_ID_VIA`).
const VIA_VENDOR: u16 = 0x1106;

/// The VL805's PCI device id, 0x3483 (Linux's `PCI_DEVICE_ID_VIA_VL805`, `xhci-pci.c`). The
/// controller behind port 0 of a `VisionFive` 2.
const VIA_VL805_DEVICE: u16 = 0x3483;

/// **Is this function VIA's VL805 xHCI controller?** Linux's `xhci_pci_quirks` keys its VL805 and
/// VIA workarounds on these two ids.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
#[must_use]
pub(crate) const fn is_via_vl805(vendor: u16, device: u16) -> bool {
    vendor == VIA_VENDOR && device == VIA_VL805_DEVICE
}

/// **How many address bits a DMA master's descriptors and buffers can reach**, 64 unless the part
/// is known to reach fewer. The VL805 reaches 36: Linux sets `dma_mask_bits = 36` for it in
/// `xhci_pci_quirks` and notes the controller cannot address above that (`xhci-pci.c`, v6.12).
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
#[must_use]
pub(crate) const fn direct_memory_access_address_bits(vendor_and_device: (u16, u16)) -> u32 {
    if is_via_vl805(vendor_and_device.0, vendor_and_device.1) {
        36
    } else {
        64
    }
}

/// Find the first xHCI controller on any host and bring its transport up, the
/// [`find_nvme_device`] shape plus an interrupt: size and place the BARs, enable memory decoding and
/// bus mastering, resolve how its interrupt arrives. `None` if no function carries the xHCI class
/// code, or one does and has no BAR0, an MSI-X capability naming a BAR that does not exist, or no
/// interrupt this machine can route. Hosts are searched in order, so a machine with a controller
/// behind each (a `VisionFive` 2 has only the one, behind port 0) gives the first host's.
///
/// Bus-Master before confinement, as [`find_nvme_device`] does and for its reason: on a machine
/// with an IOMMU the controller cannot reach a byte until `iommu::confine` maps its region.
pub(crate) fn find_xhci_device() -> Option<PciXhciDevice> {
    let (host, function) = (0..host_count()).find_map(|host| {
        walk(&mut Ecam::on(host), 0, ecam_buses_of(host))
            .find(|f| f.class() == CLASS_EXTENSIBLE_HOST_CONTROLLER_INTERFACE)
            .map(|f| (host, f))
    })?;
    let (bus_device_function, vendor_and_device) = (
        function.bus_device_function(),
        (function.vendor_id(), function.device_id()),
    );

    let bars = place_bars(
        host,
        bus_device_function,
        &read_bars(host, bus_device_function),
    )?;
    let bar = bars[0].as_ref()?;
    let (bar0, bar_size_bytes) = (bar.base_physical_address, bar.size_bytes);

    // The MSI-X table's and pending-bit array's byte ranges in BAR0, whether or not this machine
    // uses MSI-X: a driver that could write the table could enable and aim it, whatever this
    // kernel chose. A capability naming a BAR that does not exist does not say where they are, so
    // its function is refused, before this kernel enables it.
    let mut withheld = [(0, 0); 2];
    if let Some(capability) =
        pci_configuration_space::msix_capability(bus_device_function, &mut Ecam::on(host))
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

    let cmd = cfg_read32_on(host, bus_device_function, COMMAND_OFFSET) as u16;
    cfg_write32_on(
        host,
        bus_device_function,
        COMMAND_OFFSET,
        (cmd | pci_configuration_space::COMMAND_MEMORY_SPACE_ENABLE
            | pci_configuration_space::COMMAND_BUS_MASTER_ENABLE) as u32,
    );

    // A function refused an interrupt stops decoding and mastering, as it was found.
    let Some((intid, _)) = function_interrupt(host, bus_device_function, &bars, true) else {
        cfg_write32_on(host, bus_device_function, COMMAND_OFFSET, u32::from(cmd));
        return None;
    };

    Some(PciXhciDevice {
        bar0,
        bar_size_bytes,
        rid: u32::from(bus_device_function.requester_id()),
        intid,
        withheld,
        vendor_and_device,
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
    let (bus_device_function, device) = walk(&mut Ecam::first(), 0, ecam_buses())
        .find(|f| ::e1000e_ethernet::is_supported_device(f.vendor_id(), f.device_id()))
        .map(|f| (f.bus_device_function(), f.device_id()))?;

    let bars = place_bars(0, bus_device_function, &read_bars(0, bus_device_function))?;
    let bar0 = bars[0].as_ref().map(|b| b.base_physical_address)?;

    let cmd = cfg_read32(bus_device_function, COMMAND_OFFSET) as u16;
    cfg_write32(
        bus_device_function,
        COMMAND_OFFSET,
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
/// routed nothing, where no vector exists: aarch64 without an ITS, and riscv64 without the AIA, answer none
/// from `alloc_msi_vector`, so their stack keeps polling (milestone 1065 (MSI replaces the interrupt
/// lines on aarch64 and riscv64)), and so does a function without MSI. The interrupt-probe build hands the route to its probe instead.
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
    program_msi(0, bus_device_function, target).then_some(intid)
}

/// **Route the `e1000e`'s interrupt by plain MSI for the interrupt probe**, and tell the probe what
/// the function offers. Plain MSI even when the function has MSI-X too, because MSI is the route
/// milestone 1181 (the `e1000e` driver waits on a receive interrupt instead of polling) measures.
/// See `kernel/src/e1000e_interrupt_probe.rs`.
#[cfg(feature = "e1000e_interrupt_probe")]
fn route_e1000e_for_the_probe(bus_device_function: BusDeviceFunction) {
    let mut identifiers = [0u8; 16];
    let mut count = 0;
    let status = (cfg_read32(bus_device_function, COMMAND_OFFSET) >> 16) as u16;
    if status & (1 << 4) != 0 {
        let mut at = cfg_read32(bus_device_function, CAPABILITIES_POINTER_OFFSET) & 0xfc;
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
    let message_signaled =
        pci_configuration_space::msi_capability(bus_device_function, &mut Ecam::first())
            .map(|capability| capability.is_64_bit());
    let message_signaled_extended =
        pci_configuration_space::msix_capability(bus_device_function, &mut Ecam::first())
            .ok()
            .flatten()
            .map(|capability| capability.table_entries());
    let vector = message_signaled.and_then(|_| {
        let (intid, target) = crate::arch::interrupt_controller::alloc_msi_vector(u32::from(
            bus_device_function.requester_id(),
        ))?;
        program_msi(0, bus_device_function, target).then_some(intid)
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

/// **Bring up the JH7110's root ports, each the tree names, and hand them to this module**
/// (milestone 163 (the JH7110's PCIe root complex)): the M.2 slot's port 1, then port 0, behind
/// which a `VisionFive` 2 has its VL805. They become hosts 0 and 1 in that order, and one that
/// stays off leaves the other where it is, as host 0.
///
/// Each port is brought up, configured to forward bus 1, and only then recorded in
/// `memory::pci_host_regions`, so every walk sees a host that answers; a link that never trained
/// records one bus. Every step prints, for nifeos/record:notes/jh7110-pci-express-bench.md. A no-op
/// where the tree names no such port, which is every machine CI boots.
///
/// # BUGS
///
/// - Port 0 as host 1 has run on no board. Interrupt sources 56 and 57 (`jh7110_intx_source`) are
///   mainline's and unconfirmed, the bridge's interrupt enable is never set, and a requester id has no host part.
/// - The VL805's TRB overfetch (Linux's `XHCI_TRB_OVERFETCH`) is not handled, and Linux loads no
///   VL805 firmware either. Port 0's U-Boot node (PERST# pin 26) is a bench edit. All of it is in
///   `notes/vl805-behind-jh7110-port-zero.md`.
/// - An xHCI controller with no IOMMU needs the owner's word, and a proof entry (none yet) or a
///   bench build with `NIFE_BENCH_DRIVER_UNDER_TEST=usb_host`.
#[cfg(target_arch = "riscv64")]
pub(crate) fn bring_up_jh7110_root_port() {
    let mut tree_printed = false;
    for number in crate::memory::JH7110_PORT_ORDER {
        bring_up_jh7110_port(number, &mut tree_printed);
    }
}

/// **The platform interrupt controller source a JH7110 root port's INTx pins reach**: 56 for port 0
/// and 57 for port 1, the `interrupts` of mainline's `pcie0` and `pcie1` nodes in `jh7110.dtsi`
/// (Linux v6.12). Mainline's `pcie_intc` child gathers all four pins into that one line. The
/// firmware's own tree is printed beside it at boot ([`print_jh7110_tree_nodes`]) and no board has
/// confirmed either number.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
#[cfg(target_arch = "riscv64")]
const fn jh7110_intx_source(number: jh7110_pci_express::PortNumber) -> u32 {
    match number {
        jh7110_pci_express::PortNumber::Zero => 56,
        jh7110_pci_express::PortNumber::One => 57,
    }
}

/// [`bring_up_jh7110_root_port`] for the one port `number`; `tree_printed` is whether the tree's
/// `pcie` nodes have been printed yet, which the first port with anything to say does.
#[cfg(target_arch = "riscv64")]
fn bring_up_jh7110_port(number: jh7110_pci_express::PortNumber, tree_printed: &mut bool) {
    use crate::drivers::jh7110_pci_express::{CONFIGURATION_BUSES, Controller};
    let mut print_tree_once = || {
        if !core::mem::replace(tree_printed, true) {
            print_jh7110_tree_nodes();
        }
    };
    if let Some(why) = crate::memory::jh7110_pci_express_absent(number) {
        print_tree_once();
        crate::println!("{JH7110_MARKER} port {number:?} stays off: {why}");
        return;
    }
    let (Some(found), Some(top_group)) = (
        crate::memory::jh7110_pci_express_port(number),
        crate::memory::jh7110_clock_and_reset(),
    ) else {
        return;
    };
    print_tree_once();
    let port = found.port;
    let windows = jh7110_windows(&found, top_group);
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
    // SAFETY: `memory::jh7110_pci_express_port` recorded this port only from its own tree node on a
    // JH7110 (the STG window is recorded too), and `mmu::map_everything` mapped every page of
    // `regions(&port)` device-typed, and both clock-and-reset windows whole.
    let mut controller = unsafe { Controller::new(windows, &mut wait) };
    let brought_up = jh7110_pci_express::bring_up(&mut controller, &port);
    print_jh7110_clocks_and_refusals(&controller);
    let brought_up = match brought_up {
        Ok(b) => b,
        Err(failure) => {
            crate::println!(
                "{JH7110_MARKER} port {number:?} bring-up stopped: {failure:?}; the port stays off"
            );
            return;
        }
    };
    print_jh7110_link(&brought_up);
    let forwarding =
        match jh7110_pci_express::root_port::configure(&mut controller, port.memory_32_bit) {
            Ok(forwarding) => forwarding,
            Err(refusal) => {
                crate::println!("{JH7110_MARKER} root port does not forward: {refusal:?}");
                return;
            }
        };
    let window = forwarding.memory_window();
    crate::println!(
        "{JH7110_MARKER} root port forwards: buses {} to {}, memory {:#x}+{:#x}",
        forwarding.secondary_bus(),
        forwarding.subordinate_bus(),
        window.physical_address,
        window.size_bytes,
    );
    let buses = if brought_up.is_link_up() {
        CONFIGURATION_BUSES
    } else {
        1
    };
    let Some(host) = crate::memory::record_pci_host(
        (
            port.configuration.physical_address,
            (u64::from(buses) * BUS_BYTES).min(windows.configuration.bytes),
        ),
        (
            port.memory_32_bit.physical_address,
            port.memory_32_bit.size_bytes,
        ),
    ) else {
        crate::println!(
            "{JH7110_MARKER} port {number:?}: no host slot left; the port stays unread"
        );
        return;
    };
    INTX_SOURCE[host].store(jh7110_intx_source(number), Ordering::Relaxed);
    crate::println!(
        "{JH7110_MARKER} port {number:?} is host {host}, INTx on source {}; the walk over {buses} \
         bus(es):",
        jh7110_intx_source(number),
    );
    survey_host(host);
}

/// The pages `bring_up_jh7110_root_port` hands its driver: each of `regions`' windows in the direct
/// map, and the two clock-and-reset windows.
#[cfg(target_arch = "riscv64")]
fn jh7110_windows(
    found: &crate::memory::Jh7110PciExpress,
    system_top_group_clock_and_reset: jh7110_clock_and_reset::WindowLocation<
        jh7110_clock_and_reset::SystemTopGroup,
    >,
) -> crate::drivers::jh7110_pci_express::Windows {
    use crate::drivers::jh7110_pci_express::{Page, Windows, regions};
    let page = |(physical_address, bytes): (u64, u64)| Page {
        virtual_address: mmu::phys_to_virt(PhysicalMemoryAddress::new(physical_address)).get()
            as usize,
        bytes,
    };
    let [
        bridge,
        top_group_controller,
        physical_layer,
        gpio,
        configuration,
        system_controller,
    ] = regions(&found.port);
    Windows {
        bridge: page(bridge),
        system_top_group_controller: page(top_group_controller),
        physical_layer: page(physical_layer),
        system_controller: page(system_controller),
        general_purpose_input_output: page(gpio),
        system_clock_and_reset: found.sys,
        system_top_group_clock_and_reset,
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
    if brought_up.is_link_up() {
        crate::println!(
            "{JH7110_MARKER} link up after {} read(s), status {:#010x}, {} window(s) translated",
            brought_up.link_polls(),
            brought_up.link_status(),
            brought_up.windows(),
        );
    } else {
        crate::println!(
            "{JH7110_MARKER} link down after {} reads, status {:#010x}: an empty slot or a drive \
             that did not train",
            brought_up.link_polls(),
            brought_up.link_status(),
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
    let Some(bus_device_function) = walk(&mut Ecam::first(), 0, ecam_buses())
        .find(|f| f.vendor_id() == IOMMU_VENDOR && f.device_id() == IOMMU_DEVICE)
        .map(|f| f.bus_device_function())
    else {
        return;
    };

    let Some(bars) = place_bars(0, bus_device_function, &read_bars(0, bus_device_function)) else {
        crate::println!("  pci: could not place the IOMMU's BAR; leaving the IOMMU off");
        return;
    };
    let Some(base) = bars[0].as_ref().map(|b| b.base_physical_address) else {
        crate::println!("  pci: the IOMMU function has no BAR0; leaving the IOMMU off");
        return;
    };

    let cmd = cfg_read32(bus_device_function, COMMAND_OFFSET) as u16;
    cfg_write32(
        bus_device_function,
        COMMAND_OFFSET,
        (cmd | pci_configuration_space::COMMAND_MEMORY_SPACE_ENABLE) as u32,
    );

    crate::arch::iommu::initialize(base);
}

#[cfg(test)]
mod tests;
