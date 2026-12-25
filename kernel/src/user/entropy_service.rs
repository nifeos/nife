use driver_process_contract::device_hand_off::EntropyRole;
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{
    Capability, Rights, interrupt_capability, rendezvous_capability, virtual_io_capability,
};
use crate::sched::RendezvousId;

/// Where the service maps its DMA page. Must match components/src/entropy.rs.
const DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0090_0000,
    ))
    .start()
    .get();

/// One page, and no more: the rings take 0x16e of it and the buffer 0x100, and a device gets the
/// grant it needs and no more.
pub(super) const DMA_PAGE_FRAMES: u64 = 1;

/// What `Spawn::arg0` means. Must match `components/src/entropy.rs`; the kernel's own spawn-argument
/// convention with the one program it spawns (not a wire contract between two user programs, so
/// rule 7 does not apply), the same footing `DMA_VA` above is already on.
const MODE_VIRTUAL_IO: u64 = 0;
const MODE_INSTRUCTION: u64 = 1;

// What `Spawn::arg2` means in `MODE_VIRTUAL_IO`: no interrupt was routed, so the service polls.
use driver_process_contract::entropy::POLL_WITHOUT_INTERRUPT;

/// Which source to take randomness from: a virtio-rng on mmio or PCIe (one binary over both,
/// §18 (the PCIe transport: one driver, two buses)), an instruction (`RDSEED`, `RNDRRS`), or the
/// JH7110's TRNG.
///
/// `Instruction` and `Jh7110` are not buses. They are variants so that one type picks what
/// `ensure` wires, indexes the once-per-boot state and names the source a failure came from.
/// Provisional; flagged for an architect.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bus {
    Mmio,
    Pci,
    Instruction,
    Jh7110,
}

pub struct Wiring {
    /// The service's readiness endpoint, and **only on the call that did the wiring**: the
    /// report is sent once and whoever asked first has taken it.
    pub ready: Option<RendezvousId>,
    /// The request endpoint. **This is the capability a client is given**, with WRITE; the
    /// service holds READ. Nothing about it names the device.
    pub request: RendezvousId,
    /// Which bus this instance took its device from, so a failure names it.
    pub bus: Bus,
    /// True when the device sat behind an IOMMU, which on this machine means the PCIe wiring.
    pub confined_by_iommu: bool,
    /// True when the service drives the function itself on a direct grant, behind the IOMMU,
    /// rather than through the kernel's `VirtualIo` mediation.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub granted_direct: bool,
    /// What the clock and reset server said of the TRNG's bring-up, only on the call that did the
    /// wiring, as with [`Wiring::ready`]. `None` on every backend but [`Bus::Jh7110`], and on that
    /// one when no server runs. Read only by the riscv64 boot tour; not `cfg`-gated, so `Wiring`
    /// has one shape everywhere.
    #[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))]
    pub clock: Option<super::jh7110_clock_and_reset_service::BroughtUp>,
}

/// One entropy service per device per boot: a second would reset the device and reprogram its
/// queue under the first, which would then wait forever. The first caller gets the readiness
/// endpoint; later callers get the same request endpoint and `None` for it.
///
/// Plain atomics rather than a lock: the only writer is the boot/test thread that calls this.
static WIRED: [core::sync::atomic::AtomicBool; 4] = [
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
];
static REQUEST: [core::sync::atomic::AtomicU64; 4] = [
    core::sync::atomic::AtomicU64::new(0),
    core::sync::atomic::AtomicU64::new(0),
    core::sync::atomic::AtomicU64::new(0),
    core::sync::atomic::AtomicU64::new(0),
];
static CONFINED: [core::sync::atomic::AtomicBool; 4] = [
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
];
static DIRECT: [core::sync::atomic::AtomicBool; 4] = [
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
];

impl Bus {
    const fn index(self) -> usize {
        match self {
            Bus::Mmio => 0,
            Bus::Pci => 1,
            Bus::Instruction => 2,
            Bus::Jh7110 => 3,
        }
    }
}

/// Wire the entropy service on `bus` if this boot has not already, else hand back what is
/// already running. `None` means there is no virtio-rng function on that bus.
pub fn ensure(image: &'static [u8], bus: Bus) -> Option<Wiring> {
    use core::sync::atomic::Ordering;

    let i = bus.index();
    if WIRED[i].load(Ordering::Acquire) {
        return Some(Wiring {
            ready: None,
            request: REQUEST[i].load(Ordering::Relaxed),
            bus,
            confined_by_iommu: CONFINED[i].load(Ordering::Relaxed),
            granted_direct: DIRECT[i].load(Ordering::Relaxed),
            clock: None,
        });
    }
    let w = start(image, bus)?;
    REQUEST[i].store(w.request, Ordering::Relaxed);
    CONFINED[i].store(w.confined_by_iommu, Ordering::Relaxed);
    DIRECT[i].store(w.granted_direct, Ordering::Relaxed);
    WIRED[i].store(true, Ordering::Release);
    Some(w)
}

/// Wire and spawn the entropy service. `None` if `bus` has no virtio-rng function on it (or,
/// for [`Bus::Instruction`], if this machine does not implement the instruction).
fn start(image: &'static [u8], bus: Bus) -> Option<Wiring> {
    if bus == Bus::Instruction {
        return start_instruction(image);
    }
    if bus == Bus::Jh7110 {
        return start_jh7110(image);
    }
    let (transport, intid, rid, shared_line, pci) = match bus {
        Bus::Instruction | Bus::Jh7110 => {
            unreachable!("the two early returns above handle these; see start()'s first lines")
        }
        Bus::Mmio => {
            // The test legs' own mmio device, not the one the boot keeps and reports
            // (`crate::virtual_io::find_test_entropy_device`).
            #[cfg(feature = "system_tests")]
            let d = crate::virtual_io::find_test_entropy_device()?;
            #[cfg(not(feature = "system_tests"))]
            let d = crate::virtual_io::find_entropy_device()?;
            (
                crate::virtual_io::Transport::Mmio {
                    mmio_phys: d.mmio_phys,
                },
                d.intid,
                None,
                false,
                None,
            )
        }
        Bus::Pci => {
            let d = crate::pci::find_rng_device()?;
            (
                crate::virtual_io::Transport::pci(&d),
                d.intid,
                Some(d.rid),
                // No MSI-X vector of its own: the function raises an INTx line it shares with up
                // to three others.
                d.msix_vector == crate::pci::VIRTUAL_IO_MSIX_NO_VECTOR,
                Some(d),
            )
        }
    };

    // A PCI function the IOMMU confines gets the direct grant (milestone 1202 (direct transports
    // for the other four virtio drivers)); every other device the mediated one.
    let window = pci
        .as_ref()
        .and_then(|d| super::virtual_io_grant::choose(d).ok());

    // **One driver per line** (step 1 of milestone 1065 (MSI replaces the interrupt lines on
    // aarch64 and riscv64)): a second bind is refused. This service is wired once and lives for
    // the boot, so a shared INTx line bound here would be refused to every device that shares
    // it for the rest of the boot (on both `virt` boards, the PCIe net function shares the
    // rng's). So on a shared line it routes nothing and the service polls, which its loop
    // already supports, since it looks at the used ring before it waits. A line of its own
    // (mmio, or an MSI-X vector) is bound; if even that is refused, it polls too, and says so.
    let routed = !shared_line && {
        let interrupt_ep = crate::sched::create_rendezvous();
        super::route_interrupt_or_report(intid, interrupt_ep, "entropy", rid)
    };
    if routed {
        crate::arch::interrupt_controller::enable(intid);
    } else if !shared_line {
        crate::println!("  entropy: polling the device instead of waiting on its interrupt");
    }

    // Asked of the unit that owns the device, not of "is any IOMMU up": on a VT-d machine with
    // more than one unit those differ (`iommu::scope_of`).
    let confined_by_iommu = rid.is_some_and(|rid| crate::iommu::scope_of(rid).is_confining());

    let wiring = Wiring {
        ready: Some(crate::sched::create_rendezvous()),
        request: crate::sched::create_rendezvous(),
        bus,
        confined_by_iommu,
        granted_direct: false,
        clock: None,
    };
    match (pci.as_ref(), window) {
        (Some(d), Some(window)) => spawn_direct(image, d, &window, routed, intid, wiring),
        _ => spawn_mediated(image, transport, rid, routed, intid, wiring),
    }
}

/// Slot 1 of either grant: the completion interrupt where one was routed. Where none was, it must
/// still be filled, because grants land in order and the transport belongs at slot 2: it gets a
/// second copy of slot 3, which grants nothing new, and never an `Interrupt` for a line this
/// service does not hold, whose `WAIT` would follow the route to another driver's rendezvous.
fn interrupt_or_stand_in(routed: bool, intid: u32, ready: RendezvousId) -> Capability {
    if routed {
        interrupt_capability(intid)
    } else {
        rendezvous_capability(ready, Rights::WRITE)
    }
}

/// [`start`] on a direct grant of `d`: the function's structure pages and a region the IOMMU
/// confines, the mode as the record's role, and slot 2 the same stand-in as slot 1's. A function
/// of its own, never inlined, so the carved grant's mappings stay out of [`start`]'s frame.
#[inline(never)]
fn spawn_direct(
    image: &'static [u8],
    d: &crate::pci::PciVirtualIoDevice,
    window: &driver_process_contract::virtual_io::RegisterWindow,
    routed: bool,
    intid: u32,
    wiring: Wiring,
) -> Option<Wiring> {
    let ready = wiring.ready?;
    let request = wiring.request;
    let role = if routed {
        EntropyRole::Interrupt
    } else {
        EntropyRole::Polled
    };
    let carved = super::virtual_io_grant::carve(d, window, role, DMA_PAGE_FRAMES as usize)?;
    let slot_1 = interrupt_or_stand_in(routed, intid, ready);
    crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(request, Rights::READ), // slot 0: RECEIVE client requests
                    slot_1, // slot 1: the completion interrupt, or an unused stand-in
                    rendezvous_capability(ready, Rights::WRITE), // slot 2: a stand-in
                    rendezvous_capability(ready, Rights::WRITE), // slot 3: signal readiness once
                ],
                maps: carved.maps(),
                windows: &carved.windows,
            },
        )
    })
    .expect("could not spawn the entropy service");
    Some(Wiring {
        granted_direct: true,
        ..wiring
    })
}

/// [`start`] on the mediated grant: a `VirtualIo` capability for `transport` and one page at
/// `DMA_VA`.
#[inline(never)]
fn spawn_mediated(
    image: &'static [u8],
    transport: crate::virtual_io::Transport,
    rid: Option<u32>,
    routed: bool,
    intid: u32,
    wiring: Wiring,
) -> Option<Wiring> {
    let ready = wiring.ready?;
    let request = wiring.request;
    // Zeroed so no stale descriptor reaches the device, and an unfilled buffer is not somebody's
    // old page posing as entropy.
    let dma = crate::memory::alloc_contiguous_zeroed(DMA_PAGE_FRAMES as usize)
        .expect("no DMA region for the entropy service")
        .physical_address()
        .get();
    let vid = crate::virtual_io::register(
        transport,
        PhysicalMemoryAddress::new(dma),
        DMA_PAGE_FRAMES * FRAME_BYTES,
        rid,
    )?;
    let slot_1 = interrupt_or_stand_in(routed, intid, ready);
    crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: MODE_VIRTUAL_IO,
                arg1: dma, // the DMA region's PHYSICAL base: descriptors speak physical
                arg2: if routed { 0 } else { POLL_WITHOUT_INTERRUPT },
                grants: &[
                    rendezvous_capability(request, Rights::READ), // slot 0: RECEIVE client requests
                    slot_1, // slot 1: the completion interrupt, or an unused stand-in
                    virtual_io_capability(vid), // slot 2: the confined transport
                    rendezvous_capability(ready, Rights::WRITE), // slot 3: signal readiness once
                ],
                maps: &[Mapping {
                    va: DMA_VA,
                    phys: dma,
                    flags: Flags::user_data(),
                }],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the entropy service");
    Some(wiring)
}

/// Does this machine implement an instruction source `entropy` can use? The kernel's call to
/// make, not the process's: `ID_AA64ISAR0_EL1` (aarch64) is not readable from EL0, so `entropy.rs`
/// cannot check `FEAT_RNG` itself, the same way it cannot check whether a `VirtualIo` capability really
/// names a device; it trusts what it was spawned with.
#[cfg(target_arch = "aarch64")]
fn is_instruction_backend_available() -> bool {
    crate::arch::isa::get().rndr
}

/// `x86_64`: `CPUID` leaf 7's `EBX` bit 18, read once at boot (`kernel/src/arch/x86_64/isa.rs`)
/// and cached in `Isa`. `entropy.rs` trusts what it was spawned with, as on aarch64.
#[cfg(target_arch = "x86_64")]
fn is_instruction_backend_available() -> bool {
    crate::arch::isa::get().has_random_seed_instruction()
}

/// riscv64: neither `RDSEED` nor `RNDR`/`RNDRRS` exists on this ISA. Milestone 159's JH7110 TRNG is
/// the real hardware source there, wired through the JH7110 driver rather than through this file.
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
fn is_instruction_backend_available() -> bool {
    false
}

/// The boot information page's seed-instruction fact: which instruction this CPU has, or `None`
/// (milestone 1190 (the progenitor reads its devices from a boot information page)).
pub(super) fn seed_instruction() -> Option<u64> {
    boot_information_contract::seed_instruction::NATIVE
        .filter(|_| is_instruction_backend_available())
}

/// Wire and spawn the entropy service in instruction mode: no virtio device, no DMA page, no
/// interrupt. `None` if this machine does not implement the instruction its architecture would use
/// (see
/// [`is_instruction_backend_available`]), the same "no source, no service" answer the virtio path
/// gives for a missing device.
fn start_instruction(image: &'static [u8]) -> Option<Wiring> {
    if !is_instruction_backend_available() {
        return None;
    }

    let ready = crate::sched::create_rendezvous();
    let request = crate::sched::create_rendezvous();

    crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: MODE_INSTRUCTION,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(request, Rights::READ), // slot 0: RECEIVE client requests
                    rendezvous_capability(ready, Rights::WRITE),  // slot 1: signal readiness once
                ],
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the entropy service");

    Some(Wiring {
        ready: Some(ready),
        request,
        bus: Bus::Instruction,
        // Not a device, so nothing for an IOMMU to confine.
        confined_by_iommu: false,
        granted_direct: false,
        clock: None,
    })
}

/// Where the service maps the TRNG's register page. Must match `components/src/jh7110_entropy.rs`'s
/// `TRNG_VA`; distinct from [`DMA_VA`] so neither constant means two things.
const TRNG_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0094_0000,
    ))
    .start()
    .get();

/// Does this machine have a JH7110 TRNG? The device tree's answer, decoded by
/// `machine_discovery::jh7110::entropy::discover`, which reads the node `jh7110_entropy` names.
///
/// riscv64 only, since the JH7110 is a RISC-V `SoC`. QEMU's `virt` board has no such node, so CI
/// takes the `None` path (`discover_finds_nothing_on_qemus_virt_board` pins it).
///
/// Name: recorded (nifeos/record:design/roadmap/0388-an-acronym-sweep-the-tree-can-do-at-once.md). The block
/// argues the abbreviation is the hardware block's own, spelled `starfive,jh7110-trng` by the
/// vendor's tree and `jh7110-trng.c` by mainline, a name received rather than authored. It does
/// not settle that: AGENTS.md puts public function names in an architect's hands, and calef has
/// not ruled on this one.
#[cfg(target_arch = "riscv64")]
pub fn jh7110_trng_device() -> Option<machine_discovery::jh7110::entropy::Discovered> {
    machine_discovery::jh7110::entropy::discover(&crate::device_tree().ok()?)
        .ok()
        .flatten()
}

/// See the riscv64 arm: no JH7110 anywhere but a JH7110.
#[cfg(not(target_arch = "riscv64"))]
pub fn jh7110_trng_device() -> Option<machine_discovery::jh7110::entropy::Discovered> {
    None
}

/// Wire and spawn the entropy service against the JH7110's TRNG. `None` when this machine's device
/// tree does not describe the device, which is every machine CI boots.
///
/// The driver holds a request endpoint, a readiness endpoint, and one page of device memory: the
/// first `0x1000` of the TRNG's `0x4000` register window at [`TRNG_VA`], which covers every
/// register `jh7110_entropy::registers` names. No DMA page, interrupt or transport. See
/// nifeos/record:notes/entropy/jh7110-trng.md.
fn start_jh7110(image: &'static [u8]) -> Option<Wiring> {
    let device = jh7110_trng_device()?;

    // Ungate the device before the spawn: the driver reads `STAT` first, and a gated block reads
    // as zeros. The clock and reset server does it, for this device's badge alone.
    let clock = super::jh7110_clock_and_reset_service::bring_up(device.registers_physical_address);

    let ready = crate::sched::create_rendezvous();
    let request = crate::sched::create_rendezvous();

    let maps = [Mapping {
        va: TRNG_VA,
        phys: device.registers_physical_address,
        flags: Flags::user_device(),
    }];
    crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(request, Rights::READ), // slot 0: RECEIVE client requests
                    rendezvous_capability(ready, Rights::WRITE),  // slot 1: signal readiness once
                ],
                maps: &maps,
                windows: &[],
            },
        )
    })
    .expect("could not spawn the JH7110 TRNG entropy service");

    Some(Wiring {
        ready: Some(ready),
        request,
        bus: Bus::Jh7110,
        // This device never touches memory, so there is no DMA for an IOMMU to confine.
        confined_by_iommu: false,
        granted_direct: false,
        clock,
    })
}

/// Where this machine's clock-and-reset window is, and who said so, for the boot tour to print
/// beside the bring-up report: [`Wiring::clock`] records what the hardware answered, not where it
/// was asked. `None` on a machine that is not a JH7110.
///
/// Name: recorded (nifeos/record:design/roadmap/0388-an-acronym-sweep-the-tree-can-do-at-once.md). The same
/// received-spelling question as `jh7110_trng_device`, sharpened by calef's 2026-09-13 ruling
/// that the crate spelling this block's clocks expands to `jh7110_clock_and_reset`. The function
/// waits on the name ratification queue beside its sibling; it does not rule for itself.
pub fn jh7110_crg_window()
-> Option<jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::SystemTopGroup>> {
    crate::memory::jh7110_clock_and_reset()
}

impl Wiring {
    /// Take the startup report, or `None` when this caller was not the one that wired the service,
    /// since the report is sent once. Three words, as the JH7110 backend fills them:
    /// - `[0]` the readiness verdict: [`moho_abi::entropy::READY`], or a `0xDEAD_..` word whose low
    ///   byte names the bring-up step that failed.
    /// - `[1]` `(STAT-after-init << 32) | bytes_in_hand`: the status register once programmed
    ///   (the only place `STAT.R256` can be checked), and the bytes the driver had in hand.
    /// - `[2]` `(STAT << 32) | ISTAT` at report time, whatever `[0]` says.
    ///
    /// The virtio-rng and instruction backends fill `[1]` and `[2]` with their own equivalents.
    pub fn wait_for_ready(&self) -> Option<[u64; 5]> {
        self.ready.map(crate::sched::ipc_receive)
    }

    /// Play a client: ask for `n` random bytes over the request endpoint, the one a userspace
    /// client holds, and copy what arrives into `out`. Returns how many landed.
    pub fn get(&self, n: usize, out: &mut [u8]) -> usize {
        let r = crate::sched::ipc_call(
            self.request,
            [
                moho_abi::entropy::request(moho_abi::entropy::Operation::GET, n)
                    .expect("GET is a defined operation"),
                0,
            ],
        );
        match moho_abi::entropy::delivered_length_bytes(r[0]) {
            Some(count) => moho_abi::entropy::copy_delivered_bytes(count, r[1], out),
            None => 0,
        }
    }

    /// Fill `out` completely, however many round trips that takes, and return how many bytes
    /// landed. Stops at the first short reply, since a service short of bytes is out.
    ///
    /// [`get`](Wiring::get) is one exchange of at most
    /// [`MAXIMUM_BYTES`](moho_abi::entropy::MAXIMUM_BYTES) bytes, so `get(32, ..)` returns 8; a
    /// caller that wants a bufferful uses this rather than comparing one `get` against its request.
    pub fn fill(&self, out: &mut [u8]) -> usize {
        let mut got = 0;
        while got < out.len() {
            let n = self.get(moho_abi::entropy::MAXIMUM_BYTES, &mut out[got..]);
            got += n;
            if n == 0 || n < moho_abi::entropy::MAXIMUM_BYTES {
                break;
            }
        }
        got
    }
}

/// What the kernel did with the one virtio-mmio entropy device the aarch64 and riscv64 runners keep
/// (milestone 1203 (the aarch64 and riscv64 runners move virtio to PCI behind their IOMMU)).
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[cfg(feature = "system_tests")]
#[derive(Debug, Clone, Copy)]
pub struct KeptMmioDevice {
    /// Its registers' physical address.
    pub mmio_phys: u64,
    /// Whether a transport is registered for it, which is what starting a driver on it does first.
    pub registered: bool,
    /// Whether its interrupt line is free: no driver bound a route to it.
    pub line_free: bool,
}

/// The kept virtio-mmio entropy device, or `None` on a machine with none. Probes the line by
/// binding a fresh rendezvous to it and taking the bind back.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[cfg(feature = "system_tests")]
pub fn kept_mmio_device() -> Option<KeptMmioDevice> {
    let d = crate::virtual_io::find_entropy_device()?;
    let probe = crate::sched::create_rendezvous();
    let line_free = crate::sched::bind_interrupt(d.intid, probe).is_ok();
    if line_free {
        crate::sched::unbind_interrupt(d.intid, probe);
    }
    Some(KeptMmioDevice {
        mmio_phys: d.mmio_phys,
        registered: crate::virtual_io::mmio_device_is_registered(d.mmio_phys),
        line_free,
    })
}
