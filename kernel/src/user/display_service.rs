//! The display seam's wiring: a confined virtio-gpu driver, the client that paints through it, and
//! the terminal that takes the client's place.
//!
//! Each program holds its pages as `PageFrame` capabilities and maps them itself, out of a memory
//! region it also holds. A capability names a whole run (§102 (a Frame names a run of pages)), so
//! the [`display::SURFACE_PAGE_FRAMES`]-page scanout is one capability and one `MAP` call.
//! The kernel places no page at spawn beyond the one `load` gives every process.
//!
//! See nifeos/record:notes/framebuffer-contract.md and nifeos/record:notes/framebuffer-contract/kernel-wiring.md.

use core::num::NonZeroU64;

use driver_process_contract::device_hand_off::{
    BackingEscapeBlock, DirectRole, DisplayRole, VictimFrame,
};
use driver_process_contract::display;
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{
    Rights, interrupt_capability, memory_region_capability, page_frame_run_capability,
    page_frame_run_len, rendezvous_capability, virtual_io_capability,
};
use crate::sched::RendezvousId;

/// The DMA region, in frames: one for the rings and control buffers, then the surface.
const DMA_PAGE_FRAMES: u64 = 1 + display::SURFACE_PAGE_FRAMES as u64;

/// The three run lengths this file grants.
///
/// They are `const` so that [`crate::capability_object::page_frame_run_len`]'s refusal of a zero-page run fails
/// the build, not a driver at boot. Name: provisional.
const SURFACE_RUN: NonZeroU64 = page_frame_run_len(display::SURFACE_PAGE_FRAMES as u64);
const DMA_RUN: NonZeroU64 = page_frame_run_len(DMA_PAGE_FRAMES);
const ONE_PAGE_RUN: NonZeroU64 = NonZeroU64::MIN;

/// The budget, in pages, every program on this path draws its page tables from.
///
/// At 1120x624 the 683-page surface spans two 2 MiB windows (two L3 tables) and the terminal's
/// output page a third. Twenty-four pages has also booted a 900-page 1280x720 surface, and is under
/// one percent of the free pool. See nifeos/record:notes/frames.md.
const MAP_BUDGET_PAGES: u64 = 24;

// The driver's capability table. Must match components/src/gpu_driver.rs.
const DRIVER_SLOT_REPORT: u64 = 0;
#[doc(alias = "irq")]
const DRIVER_SLOT_INTERRUPT: u64 = 1;
const DRIVER_SLOT_VIRTUAL_IO: u64 = 2;
const DRIVER_SLOT_DISPLAY: u64 = 3;
const DRIVER_SLOT_BUDGET: u64 = 4;
/// The whole DMA region, one capability (§102).
const DRIVER_SLOT_DMA: u64 = 5;

// The painting client's capability table. Must match fixtures/src/painter.rs.
const CLIENT_SLOT_REPORT: u64 = 0;
const CLIENT_SLOT_DISPLAY: u64 = 1;
const CLIENT_SLOT_BUDGET: u64 = 2;
/// The whole scanout, one capability (§102).
const CLIENT_SLOT_SURFACE: u64 = 3;

// The display terminal's capability table. Must match components/src/display_terminal.rs.
const TERM_SLOT_REPORT: u64 = 0;
const TERM_SLOT_DISPLAY: u64 = 1;
const TERM_SLOT_TERM: u64 = 2;
const TERM_SLOT_BUDGET: u64 = 3;
/// The whole scanout, one capability (§102).
const TERM_SLOT_SURFACE: u64 = 4;
/// The page an application writes text into. Still its own single-page capability: it is not part
/// of the scanout's contiguous run.
const TERM_SLOT_OUT: u64 = TERM_SLOT_SURFACE + 1;

// No grant list on this path may reach the fault slot. The supervisor writes the process's fault
// endpoint at `moho_abi::fault::FAULT_RENDEZVOUS_SLOT`, and `grant_at` on an empty slot succeeds, so a grant
// there would overwrite it silently: the process would hang on a fault instead of being reaped.
// Each assertion is the highest slot one grant list uses.
const _: () = {
    assert!(DRIVER_SLOT_DMA < moho_abi::fault::FAULT_RENDEZVOUS_SLOT);
    assert!(CLIENT_SLOT_SURFACE < moho_abi::fault::FAULT_RENDEZVOUS_SLOT);
    assert!(TERM_SLOT_OUT < moho_abi::fault::FAULT_RENDEZVOUS_SLOT);
};

/// Grant one capability naming the `count`-frame run at `base`, read/write, at `slot`; the program
/// maps it with one `MAP` call (§102). Panics, naming `what`, if `slot` is occupied.
fn grant_run(slot: u64, base: PhysicalMemoryAddress, count: NonZeroU64, what: &str) {
    crate::sched::grant_at(
        slot,
        page_frame_run_capability(base.get(), count, Rights::READ.union(Rights::WRITE)),
    )
    .unwrap_or_else(|_| panic!("{what}: slot {slot} was occupied"));
}

/// Wire and spawn the GPU driver and the painting client.
///
/// Returns `(driver report, client report)`, or `None` if no virtio-gpu function is on the bus.
/// The client holds a report endpoint, the display endpoint, a map budget and the surface, and
/// nothing else. The two share one spawn site because only it knows both halves of the endpoint
/// and the frames that join them.
pub fn start(
    driver_image: &'static [u8],
    client_image: &'static [u8],
) -> Option<(RendezvousId, RendezvousId)> {
    let (driver_report, display_ep, surface) = wire_driver(driver_image, DisplayRole::Serve)?;

    let client_report = crate::sched::create_rendezvous();
    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the client");
    crate::sched::spawn(move || {
        crate::sched::grant_at(
            CLIENT_SLOT_REPORT,
            rendezvous_capability(client_report, Rights::WRITE),
        )
        .expect("client slot 0 was occupied");
        crate::sched::grant_at(
            CLIENT_SLOT_DISPLAY,
            rendezvous_capability(display_ep, Rights::WRITE),
        )
        .expect("client slot 1 was occupied");
        crate::sched::grant_at(CLIENT_SLOT_BUDGET, memory_region_capability(budget))
            .expect("client slot 2 was occupied");
        grant_run(
            CLIENT_SLOT_SURFACE,
            surface,
            SURFACE_RUN,
            "the painting client",
        );
        run(
            client_image,
            Spawn {
                arg0: 0,
                arg1: 0, // no physical address: a client has no business knowing one
                arg2: 0,
                grants: &[], // every one of them is placed above, at its own slot
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the painting client");

    Some((driver_report, client_report))
}

/// Spawn a driver that attacks its own confinement (`components/src/gpu_driver.rs`
/// `run_backing_escape`) by asking the device to read a frame outside its grant.
///
/// Returns `(report endpoint, the victim frame's physical address)`, or `None` if no GPU is on the
/// bus. The driver gets the honest driver's world exactly, and no client. The kernel picks the
/// victim frame, passes it (in `arg2` on a mediated grant, in the device handoff record on a direct
/// one), and never frees it, since a device has been told to read it.
/// See nifeos/record:notes/framebuffer-contract/kernel-wiring.md.
pub fn start_backing_escape(
    driver_image: &'static [u8],
) -> Option<(RendezvousId, PhysicalMemoryAddress)> {
    let victim = crate::memory::alloc()
        .expect("no victim frame for the backing-escape test")
        .physical_address();
    let (report, _, _) = wire_driver(
        driver_image,
        DisplayRole::BackingEscape(BackingEscapeBlock {
            victim: VictimFrame::at(victim.get()),
        }),
    )?;
    Some((report, victim))
}

/// A virtio-gpu, wired and confined but driven by nobody yet: what [`wire_device`] returns.
///
/// The transport is registered and confined to [`dma`](GpuDevice::dma)'s run, the interrupt routed
/// and enabled, and the region's physical base written into its first page at
/// `moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`. [`wire_driver`]
/// spawns a driver on it; the progenitor is granted it as capabilities by
/// `kernel::user::boot_progenitor` and builds `gpu_driver` and `display_terminal` itself.
/// Name: provisional.
pub struct GpuDevice {
    /// The `VirtualIo` capability's id (`crate::virtual_io::register`'s return value).
    pub vid: u64,
    /// The completion interrupt, routed and enabled.
    pub intid: u32,
    /// The rendezvous `intid` is routed to, which the driver's owner is recorded against.
    pub interrupt_ep: crate::sched::RendezvousId,
    /// The DMA region's physical base: [`DMA_PAGE_FRAMES`] contiguous frames, the rings and
    /// control buffers in the first and the surface after it.
    pub dma: PhysicalMemoryAddress,
    /// The surface's physical base, `dma` plus one frame: [`SURFACE_PAGE_FRAMES`] frames, the part
    /// of the region a client also maps.
    ///
    /// [`SURFACE_PAGE_FRAMES`]: display::SURFACE_PAGE_FRAMES
    pub surface: PhysicalMemoryAddress,
}

/// The run lengths a holder of a [`GpuDevice`] grants, so `kernel::user::boot_progenitor` mints the
/// same two runs this file does rather than recomputing them.
pub(crate) const GPU_DMA_RUN: NonZeroU64 = DMA_RUN;
/// See [`GPU_DMA_RUN`].
pub(crate) const GPU_SURFACE_RUN: NonZeroU64 = SURFACE_RUN;

/// Find the GPU, build its DMA region, route its interrupt and register its confined transport,
/// spawning nothing. `None` if no virtio-gpu function is on the bus.
///
/// The region is one contiguous, zeroed run of [`DMA_PAGE_FRAMES`] frames, registered with
/// `crate::virtual_io` as one region and granted as one `PageFrame` capability (§102).
pub(crate) fn wire_device() -> Option<GpuDevice> {
    let Some(d) = crate::pci::find_gpu_device() else {
        crate::println!("  display: REFUSED, no display function is found");
        return None;
    };

    // Contiguous, so the device's backing is one memory entry and the IOMMU domain one range.
    // A direct carve refused for want of memory falls back to here: no region wires nothing.
    let Some(dma) = crate::memory::alloc_contiguous_zeroed(DMA_PAGE_FRAMES as usize) else {
        crate::println!("  display: REFUSED, no contiguous DMA region is free");
        return None;
    };
    let dma = dma.physical_address();
    // A progenitor-built driver has no other way to learn the region's physical base.
    super::write_dma_phys(dma);
    let surface = PhysicalMemoryAddress::new(dma.get() + FRAME_BYTES); // page 1 onward: the frames the client also maps

    // Register the transport: the kernel keeps the registers and the two DMA-critical powers,
    // and confines the device in hardware to exactly this region plus the shadow page. Before the
    // line is routed, so a refusal here leaves no route behind (milestone 1065 step 1).
    let Some(vid) = crate::virtual_io::register(
        crate::virtual_io::Transport::pci(&d),
        dma,
        DMA_PAGE_FRAMES * FRAME_BYTES,
        Some(d.rid), // the PCIe requester id the IOMMU keys its tables on
    ) else {
        crate::println!("  display: REFUSED, the transport did not register it");
        free_dma(dma);
        return None;
    };

    // Routed to an endpoint, so the driver's WAIT receives the interrupt as a message.
    let interrupt_ep = crate::sched::create_rendezvous();
    // A line that already has a driver is refused (step 1 of milestone 1065 (MSI replaces the
    // interrupt lines on aarch64 and riscv64)), and the GPU is not wired: its driver would wait on
    // interrupts that go to the other one.
    if !super::route_interrupt_or_report(d.intid, interrupt_ep, "display", Some(d.rid)) {
        crate::virtual_io::unregister(vid);
        free_dma(dma);
        return None;
    }
    crate::arch::interrupt_controller::enable(d.intid);
    Some(GpuDevice {
        vid,
        intid: d.intid,
        interrupt_ep,
        dma,
        surface,
    })
}

/// Give back [`wire_device`]'s DMA run, on a path that wires nothing.
fn free_dma(dma: PhysicalMemoryAddress) {
    for k in 0..DMA_PAGE_FRAMES {
        let page = PhysicalMemoryAddress::new(dma.get() + k * FRAME_BYTES);
        crate::memory::free(page_frames::PageFrame::from_physical_address(page));
    }
}

/// The GPU driver [`wire_driver`] last started, plus one (0 means none): the only driver it may
/// retire, because on a shared INTx line another PCI function's driver can own the same line.
static LAST_GPU_DRIVER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The shared half of both spawns: [`wire_device`], then spawn `driver_image` at `role`.
/// Returns `(report endpoint, display endpoint, the surface's physical base)`.
///
/// BUGS: the GPU driver it started last is retired before [`wire_device`] runs, because the new
/// bind would be refused while that driver holds the line. So when `wire_device` then fails, the
/// old driver is already on its way out and the display has no driver until the next wiring.
fn wire_driver(
    driver_image: &'static [u8],
    role: DisplayRole,
) -> Option<(RendezvousId, RendezvousId, PhysicalMemoryAddress)> {
    // One GPU: a driver this function started earlier and left serving is replaced, not refused
    // (milestone 1065 step 1). A line held for the boot, by a progenitor's driver, stays held.
    let last = LAST_GPU_DRIVER.swap(0, core::sync::atomic::Ordering::Relaxed);
    if last != 0
        && let Some(d) = crate::pci::find_gpu_device()
    {
        // `false` when the last driver already gave the line back by leaving: nothing to retire.
        let _retired = crate::sched::retire_interrupt_driver(d.intid, last - 1);
    }
    // Either role, on a function the IOMMU confines, gets the direct grant (milestone 1202
    // (direct transports for the other four virtio drivers)). The escape role's victim frame is its
    // block in the device handoff record instead of the third spawn word.
    if let Some(d) = crate::pci::find_gpu_device()
        && let Ok(window) = super::virtual_io_grant::choose(&d)
    {
        return wire_direct_driver(driver_image, &d, &window, role);
    }
    LAST_GPU_GRANT_DIRECT.store(false, core::sync::atomic::Ordering::Relaxed);
    let GpuDevice {
        vid,
        intid,
        interrupt_ep,
        dma,
        surface,
    } = wire_device()?;

    // The escape role's victim frame; unused (0) by the GPU driver.
    let arg2 = match role {
        DisplayRole::Serve => 0,
        DisplayRole::BackingEscape(block) => block.victim.physical_address(),
    };
    let display_ep = crate::sched::create_rendezvous(); // client WRITE (CALL) -> driver READ
    let driver_report = crate::sched::create_rendezvous();

    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the driver");
    let driver = crate::sched::spawn(move || {
        // The driver's death gives the slot back (§16 (object revocation), amendment of
        // 2026-10-27); the line is given back the same way, owned by the spawner below.
        crate::virtual_io::bind_to_current_thread(vid);
        crate::sched::grant_at(
            DRIVER_SLOT_REPORT,
            rendezvous_capability(driver_report, Rights::WRITE),
        )
        .expect("driver slot 0 was occupied");
        crate::sched::grant_at(DRIVER_SLOT_INTERRUPT, interrupt_capability(intid))
            .expect("driver slot 1 was occupied");
        crate::sched::grant_at(DRIVER_SLOT_VIRTUAL_IO, virtual_io_capability(vid))
            .expect("driver slot 2 was occupied");
        crate::sched::grant_at(
            DRIVER_SLOT_DISPLAY,
            rendezvous_capability(display_ep, Rights::READ),
        )
        .expect("driver slot 3 was occupied");
        crate::sched::grant_at(DRIVER_SLOT_BUDGET, memory_region_capability(budget))
            .expect("driver slot 4 was occupied");
        grant_run(DRIVER_SLOT_DMA, dma, DMA_RUN, "the GPU driver");
        run(
            driver_image,
            Spawn {
                arg0: u64::from(role.number()), // 0 = the GPU driver; 1 = the escape attempt
                // The region's first page carries its address, as for a progenitor-built driver.
                arg1: 0,
                arg2,
                grants: &[], // every one of them is placed above, at its own slot
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the GPU driver");
    if super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "display") {
        LAST_GPU_DRIVER.store(driver + 1, core::sync::atomic::Ordering::Relaxed);
    }

    Some((driver_report, display_ep, surface))
}

/// Whether the GPU driver [`wire_driver`] last started holds a direct grant.
static LAST_GPU_GRANT_DIRECT: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// **Whether the GPU driver started last drives its function on a direct grant**, behind the
/// IOMMU, rather than through the kernel's `VirtualIo` mediation.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub fn was_last_driver_granted_direct() -> bool {
    LAST_GPU_GRANT_DIRECT.load(core::sync::atomic::Ordering::Relaxed)
}

/// [`wire_driver`]'s GPU driver on a direct grant of `d`: the function's structure pages, and the
/// whole DMA run confined by the IOMMU and mapped where the startup page lists it, too long for
/// [`Mapping`]s and so a spawn-time run. Slot 2 gets a stand-in the driver never uses, and slot 5,
/// the run the driver maps itself on a mediated grant, stays empty. `role` travels, with its
/// arguments, in the device handoff record. `None` when
/// [`super::virtual_io_grant::carve_unmapped`] finds no run, the IOMMU refuses the function, or the
/// line already has a driver.
fn wire_direct_driver(
    driver_image: &'static [u8],
    d: &crate::pci::PciVirtualIoDevice,
    window: &driver_process_contract::virtual_io::RegisterWindow,
    role: DisplayRole,
) -> Option<(RendezvousId, RendezvousId, PhysicalMemoryAddress)> {
    let (direct, dma) =
        super::virtual_io_grant::carve_unmapped(d, window, role, DMA_PAGE_FRAMES as usize)?;
    let surface = PhysicalMemoryAddress::new(dma.get() + FRAME_BYTES); // page 1 onward: the frames the client also maps
    let interrupt_ep = crate::sched::create_rendezvous();
    // A line that already has a driver is refused (milestone 1065 step 1). The carved run stays
    // the function's, as it does across grants.
    if !super::route_interrupt_or_report(d.intid, interrupt_ep, "display", Some(d.rid)) {
        return None;
    }
    crate::arch::interrupt_controller::enable(d.intid);
    let intid = d.intid;

    let display_ep = crate::sched::create_rendezvous(); // client WRITE (CALL) -> driver READ
    let driver_report = crate::sched::create_rendezvous();
    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the driver");
    let driver = crate::sched::spawn(move || {
        crate::sched::grant_at(
            DRIVER_SLOT_REPORT,
            rendezvous_capability(driver_report, Rights::WRITE),
        )
        .expect("driver slot 0 was occupied");
        crate::sched::grant_at(DRIVER_SLOT_INTERRUPT, interrupt_capability(intid))
            .expect("driver slot 1 was occupied");
        crate::sched::grant_at(
            DRIVER_SLOT_VIRTUAL_IO,
            rendezvous_capability(driver_report, Rights::WRITE),
        )
        .expect("driver slot 2 was occupied");
        crate::sched::grant_at(
            DRIVER_SLOT_DISPLAY,
            rendezvous_capability(display_ep, Rights::READ),
        )
        .expect("driver slot 3 was occupied");
        crate::sched::grant_at(DRIVER_SLOT_BUDGET, memory_region_capability(budget))
            .expect("driver slot 4 was occupied");
        run_with_device_run(
            driver_image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[], // every one of them is placed above, at its own slot
                maps: direct.maps(),
                windows: &direct.windows,
            },
            DeviceRun {
                va: direct.windows[1].virtual_address,
                phys: dma,
                pages: DMA_PAGE_FRAMES,
                flags: Flags::user_data(),
            },
        )
    })
    .expect("could not spawn the GPU driver");
    if super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "display") {
        LAST_GPU_DRIVER.store(driver + 1, core::sync::atomic::Ordering::Relaxed);
    }
    LAST_GPU_GRANT_DIRECT.store(true, core::sync::atomic::Ordering::Relaxed);
    Some((driver_report, display_ep, surface))
}

/// Wire and spawn the GPU driver alone, with no client, for the compositor to take `painter`'s
/// place: `(report endpoint, display endpoint, the surface's physical base)`, or `None` if no
/// virtio-gpu is on the bus.
///
/// The caller must receive `FLUSHED` on the report endpoint after the client's first flush, or
/// the driver never serves a second one; see [`start_terminal`].
pub fn start_driver(
    driver_image: &'static [u8],
) -> Option<(RendezvousId, RendezvousId, PhysicalMemoryAddress)> {
    wire_driver(driver_image, DisplayRole::Serve)
}

/// What the kernel keeps after wiring a display terminal onto the scanout.
pub struct TerminalWiring {
    /// The GPU driver's status endpoint.
    pub driver_report: RendezvousId,
    /// The terminal's status endpoint.
    pub term_report: RendezvousId,
    /// The endpoint the terminal serves. The kernel holds WRITE, so it can play **both** classes
    /// of sender: an application (`Operation::WRITE`) and an input source (`Operation::BYTES`).
    pub term: RendezvousId,
    /// The application's output page, so the kernel can put the bytes of an `Operation::WRITE` there.
    pub out: PhysicalMemoryAddress,
    /// The scanout frames, so the kernel can read the picture back through the direct map and
    /// grade it against a value it computed itself.
    pub surface: PhysicalMemoryAddress,
    /// How many frames [`Self::surface`] is, which a caller that frees them needs: the contract's
    /// [`display::SURFACE_PAGE_FRAMES`] on the virtio path, and on a firmware screen
    /// whatever covers that screen (see [`start_screen_terminal`]).
    pub surface_frames: u64,
    /// What a caller hands back to end it: the threads, the region its endpoints live in, and the
    /// map budgets. Filled by [`start_screen_terminal`], whose endpoints come out of a region so a
    /// server parked in `RECEIVE` can be woken to die (`user::holding`'s BUGS). Empty on the virtio
    /// path, which no caller tears down. The surface and the output page are frames, not in it; a
    /// caller that releases this frees them after.
    pub held: super::holding::Holding,
}

/// Wire and spawn the GPU driver with a terminal on the whole scanout. `None` if no virtio-gpu
/// function is on the bus.
///
/// The terminal holds exactly `painter`'s authority (a report endpoint, the display endpoint, the
/// surface) plus the terminal contract's two additions: an endpoint it serves and a page an
/// application writes bytes into (§10 (process model: capability-based, microkernel)).
///
/// The caller must receive three blocking reports, or the screen freezes after one frame: `UP` and
/// then `FLUSHED` on `driver_report`, and `TERM_UP` on `term_report`. The tests read `FLUSHED`'s
/// digest, so this does not swallow it. See nifeos/record:notes/framebuffer-contract/kernel-wiring.md.
pub fn start_terminal(
    driver_image: &'static [u8],
    term_image: &'static [u8],
) -> Option<TerminalWiring> {
    // At least one character cell, not a whole number: a strip no cell covers is painted as
    // background and `Vt::pixel` answers for it, so the picture is a function of the state.
    const _: () = assert!(
        display::WIDTH >= video_terminal::CELL_W && display::HEIGHT >= video_terminal::CELL_H,
        "the scanout is too small for one character cell",
    );
    // And the script's geometry is the scanout's, checked here rather than trusted, because the
    // script is what three independent parties predict the picture from.
    const _: () = assert!(
        display::WIDTH / video_terminal::CELL_W == video_terminal::script::COLS
            && display::HEIGHT / video_terminal::CELL_H == video_terminal::script::ROWS,
        "video_terminal::script's geometry and the scanout's have drifted apart",
    );

    let (driver_report, display_ep, surface) = wire_driver(driver_image, DisplayRole::Serve)?;
    let t = spawn_terminal(
        SURFACE_RUN,
        term_image,
        display_ep,
        surface,
        &crate::sched::create_rendezvous,
    );
    Some(TerminalWiring {
        driver_report,
        term_report: t.term_report,
        term: t.term,
        out: t.out,
        surface,
        surface_frames: display::SURFACE_PAGE_FRAMES as u64,
        held: super::holding::Holding::new(),
    })
}

/// **`display_terminal` on a display endpoint and a surface somebody else already serves**: the
/// half of [`start_terminal`] that does not care which driver is on the other side, shared with
/// [`start_screen_terminal`] so the terminal's authority is written down once. Returns
/// `(its report endpoint, the endpoint it serves, its output page)`.
///
/// `endpoint` makes its two endpoints: the kernel's own chunks on the virtio path, a region the
/// caller can reclaim on the firmware-screen path (see [`start_screen_terminal`]). The terminal's
/// thread and its map budget come back beside them, for a caller that tears it down.
fn spawn_terminal(
    surface_run: NonZeroU64,
    term_image: &'static [u8],
    display_ep: RendezvousId,
    surface: PhysicalMemoryAddress,
    endpoint: &dyn Fn() -> RendezvousId,
) -> SpawnedTerminal {
    let out = crate::memory::alloc_zeroed()
        .expect("no output-page frame for the display terminal")
        .physical_address();

    let term_report = endpoint();
    let term = endpoint();
    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the terminal");

    let tid = crate::sched::spawn(move || {
        crate::sched::grant_at(
            TERM_SLOT_REPORT,
            rendezvous_capability(term_report, Rights::WRITE),
        )
        .expect("terminal slot 0 was occupied");
        crate::sched::grant_at(
            TERM_SLOT_DISPLAY,
            rendezvous_capability(display_ep, Rights::WRITE),
        )
        .expect("terminal slot 1 was occupied");
        crate::sched::grant_at(TERM_SLOT_TERM, rendezvous_capability(term, Rights::READ))
            .expect("terminal slot 2 was occupied");
        crate::sched::grant_at(TERM_SLOT_BUDGET, memory_region_capability(budget))
            .expect("terminal slot 3 was occupied");
        grant_run(
            TERM_SLOT_SURFACE,
            surface,
            surface_run,
            "the display terminal",
        );
        grant_run(TERM_SLOT_OUT, out, ONE_PAGE_RUN, "the display terminal");
        run(
            term_image,
            Spawn {
                arg0: video_terminal::status::MODE_DISPLAY,
                arg1: 0, // no physical address: a terminal has no business knowing one
                arg2: 0,
                grants: &[], // every one of them is placed above, at its own slot
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the display terminal");

    SpawnedTerminal {
        term_report,
        term,
        out,
        tid,
        budget,
    }
}

/// What [`spawn_terminal`] started, including what a teardown needs.
struct SpawnedTerminal {
    term_report: RendezvousId,
    term: RendezvousId,
    out: PhysicalMemoryAddress,
    tid: crate::thread::ThreadId,
    budget: u64,
}

/// Where `framebuffer_driver` finds the covered part of the aperture, a service window on the
/// address-space map. Must match `components/src/framebuffer_driver.rs`'s `APERTURE_VA`.
const SCREEN_APERTURE_VA: u64 = moho_abi::layout::SERVICE_WINDOWS
    .page(memory_address_kinds::VirtualCpuAddress::new(0x5800_0000))
    .start()
    .get();

/// The most aperture pages this wiring maps: everything from [`SCREEN_APERTURE_VA`] to the end of
/// its band, 128 MiB, which holds a 7680x4320 screen of four-byte pixels.
///
/// Only the address space bounds it. The driver's region grows by the tables and mapping records
/// the mapped pages need (`load`'s `windowed` count), so a screen costs in proportion to itself: a
/// 3840x2160 one is 8,100 pages, for 16 tables and 48 record pages. A larger screen gets a
/// terminal over the rows that fit (see [`start_screen_terminal`]).
const MAXIMUM_APERTURE_PAGES: u64 =
    (moho_abi::layout::SERVICE_WINDOWS.end().get() - SCREEN_APERTURE_VA) / FRAME_BYTES;

// The firmware screen driver's capability table. Must match components/src/framebuffer_driver.rs.
const SCREEN_SLOT_REPORT: u64 = 0;
const SCREEN_SLOT_DISPLAY: u64 = 1;
const SCREEN_SLOT_BUDGET: u64 = 2;
const SCREEN_SLOT_SURFACE: u64 = 3;
const _: () = assert!(SCREEN_SLOT_SURFACE < moho_abi::fault::FAULT_RENDEZVOUS_SLOT);

/// The part of `screen` the terminal covers, and the pages of it the driver maps:
/// [`start_screen_terminal`]'s first step. `None` when the screen cannot show a surface or its
/// covered rows would need more than [`MAXIMUM_APERTURE_PAGES`].
///
/// The surface is the screen divided by `screen_console::ScreenConsole::scale_for_cell`'s scale,
/// the boot console's rule, capped at what one terminal grid can lay out. See
/// nifeos/record:notes/framebuffer-contract/kernel-wiring.md.
fn screen_terminal_aperture(
    screen: &machine_discovery::framebuffer::Framebuffer,
) -> Option<(screen_console::Aperture, u64)> {
    let mut aperture = screen_console::Aperture::new(
        screen,
        video_terminal::CELL_W,
        video_terminal::MAXIMUM_COLUMNS as u32 * video_terminal::CELL_W,
        u32::MAX,
    )?;
    // The rows one `Vt` can hold at that width (`video_terminal::MAXIMUM_CELLS` is a cell budget,
    // not a rectangle): the whole screen on xenon and OVMF, the top rows on a taller one.
    let cols = (aperture.size().0 / video_terminal::CELL_W).max(1) as usize;
    let rows = (video_terminal::MAXIMUM_CELLS / cols).min(video_terminal::MAXIMUM_ROWS) as u32;
    aperture = screen_console::Aperture::new(
        screen,
        video_terminal::CELL_W,
        aperture.size().0,
        rows * video_terminal::CELL_H,
    )?;
    // The aperture need not start on a page: the run is mapped from the page that holds pixel
    // (0, 0), and the driver is told how far into it that pixel is.
    let offset = screen.base % FRAME_BYTES;
    let mut pages = (offset + aperture.span() as u64).div_ceil(FRAME_BYTES);
    if pages > MAXIMUM_APERTURE_PAGES {
        // A screen too large to map whole gets the shell over the rows that fit rather than no
        // shell at all. Each surface row is `scale`
        // screen rows of `stride` bytes.
        let row_bytes = screen.stride as u64 * aperture.scale() as u64;
        let fit = (MAXIMUM_APERTURE_PAGES * FRAME_BYTES - offset) / row_bytes;
        aperture = screen_console::Aperture::new(
            screen,
            video_terminal::CELL_W,
            aperture.size().0,
            fit as u32,
        )?;
        pages = (offset + aperture.span() as u64).div_ceil(FRAME_BYTES);
        crate::println!(
            "  screen    : too large to map whole; the terminal covers its top {} rows",
            aperture.size().1 * aperture.scale()
        );
    }
    if pages > MAXIMUM_APERTURE_PAGES {
        return None;
    }
    Some((aperture, pages))
}

/// The terminal on a screen the firmware already set up: `framebuffer_driver` serving the
/// framebuffer contract over `screen`, and `display_terminal` on it as [`start_terminal`] wires it.
/// `None`, with nothing spawned, when the screen cannot show a surface or its covered rows would
/// need more than [`MAXIMUM_APERTURE_PAGES`].
///
/// `screen` must already be off the kernel's console (`console::yield_screen`), or two painters
/// share it. The driver holds no interrupt, DMA, transport or physical address, and only the rows
/// its surface reaches, mapped at spawn. See nifeos/record:notes/framebuffer-contract/kernel-wiring.md.
pub fn start_screen_terminal(
    driver_image: &'static [u8],
    term_image: &'static [u8],
    screen: machine_discovery::framebuffer::Framebuffer,
) -> Option<TerminalWiring> {
    let (aperture, pages) = screen_terminal_aperture(&screen)?;
    // Where pixel (0, 0) is in the first mapped page (see `screen_terminal_aperture`).
    let offset = screen.base % FRAME_BYTES;

    // RAM at four bytes a pixel and no padding: the terminal paints it at a stride of four times
    // the width `DIMENSIONS` answers. No ring page, because the driver copies it with the CPU.
    let (sw, sh) = aperture.size();
    let surface_frames = (sw as u64 * sh as u64 * 4).div_ceil(FRAME_BYTES);
    let surface_run = NonZeroU64::new(surface_frames)?;
    let surface = crate::memory::alloc_contiguous_zeroed(surface_frames as usize)
        .expect("no contiguous surface for the framebuffer driver")
        .physical_address();

    // The endpoints come out of a region of their own: both programs park in `RECEIVE` for good,
    // and reclaiming that region is the only thing that wakes them to die (`user::holding`). One
    // page per endpoint, and one spare.
    let ep_region =
        crate::memory_region::create(5).expect("no endpoint region for the screen terminal");
    let endpoint = || {
        crate::sched::create_rendezvous_from(ep_region)
            .expect("no endpoint for the screen terminal")
    };
    let display_ep = endpoint(); // terminal WRITE (CALL) -> driver READ
    let driver_report = endpoint();
    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the driver");
    let (size, layout) = aperture.to_words();
    let device = DeviceRun {
        va: SCREEN_APERTURE_VA,
        phys: PhysicalMemoryAddress::new(screen.base - offset),
        pages,
        // A framebuffer, written and never read (`Aperture::copy_wide` reads the surface, in
        // RAM): the mapping `page_tables::Flags::user_write_combining` exists for.
        flags: Flags::user_write_combining(),
    };
    let driver_tid = crate::sched::spawn(move || {
        crate::sched::grant_at(
            SCREEN_SLOT_REPORT,
            rendezvous_capability(driver_report, Rights::WRITE),
        )
        .expect("screen driver slot 0 was occupied");
        crate::sched::grant_at(
            SCREEN_SLOT_DISPLAY,
            rendezvous_capability(display_ep, Rights::READ),
        )
        .expect("screen driver slot 1 was occupied");
        crate::sched::grant_at(SCREEN_SLOT_BUDGET, memory_region_capability(budget))
            .expect("screen driver slot 2 was occupied");
        grant_run(
            SCREEN_SLOT_SURFACE,
            surface,
            surface_run,
            "the framebuffer driver",
        );
        run_with_device_run(
            driver_image,
            Spawn {
                arg0: size,
                arg1: layout,
                arg2: offset, // where pixel (0, 0) is in the first mapped page
                grants: &[],  // every one of them is placed above, at its own slot
                maps: &[],
                windows: &[],
            },
            device,
        )
    })
    .expect("could not spawn the framebuffer driver");

    let t = spawn_terminal(surface_run, term_image, display_ep, surface, &endpoint);
    let mut held = super::holding::Holding::new();
    held.add_thread(driver_tid);
    held.add_thread(t.tid);
    held.add_region(ep_region);
    held.add_region_after_death(budget);
    held.add_region_after_death(t.budget);
    Some(TerminalWiring {
        driver_report,
        term_report: t.term_report,
        term: t.term,
        out: t.out,
        surface,
        surface_frames,
        held,
    })
}

impl TerminalWiring {
    /// **Play the application**: put `text` in the output page and `Operation::WRITE` it.
    ///
    /// Returns when the terminal has drawn it and the GPU driver has put it on the scanout,
    /// because that is what the terminal contract says an `Operation::WRITE` reply means (the bytes are
    /// on the console's side). So a test needs no polling and no sleep between writes.
    pub fn print(&self, text: &[u8]) {
        super::term_print(self.out, self.term, text);
    }

    /// **Play the input driver**: `Operation::BYTES` these keystrokes, eight to a message.
    ///
    /// Byte for byte the framing `components/src/input.rs` sends and the compositor forwards
    /// (DECISIONS §33), which is the point: the display terminal is fed by the same driver half
    /// as the serial one, so neither contract had to grow anything to carry a keystroke to a
    /// screen.
    pub fn type_bytes(&self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut w1 = 0u64;
            for (k, &b) in chunk.iter().enumerate() {
                w1 |= (b as u64) << (8 * k);
            }
            let w0 = moho_abi::terminal::request(moho_abi::terminal::Operation::BYTES, chunk.len())
                .expect("a count the operation takes");
            assert_eq!(
                crate::sched::ipc_call(self.term, [w0, w1])[0],
                0,
                "the terminal refused a keystroke",
            );
        }
    }

    /// A scanout pixel, read by the **kernel** through the direct map: a witness that belongs to
    /// no process in userspace.
    pub(crate) fn screen_pixel(&self, x: u32, y: u32) -> u32 {
        let at = mmu::phys_to_virt(self.surface).get() + (y * display::WIDTH + x) as u64 * 4;
        // SAFETY: inside the scanout frames this kernel allocated.
        unsafe { core::ptr::read_volatile(at as *const u32) }
    }

    /// **The scanout holds exactly the picture `expect` describes.** Compared pixel for pixel
    /// rather than by digest, so a failure names a coordinate.
    pub fn assert_screen_is(&self, expect: &video_terminal::Vt, what: &str) {
        for y in 0..display::HEIGHT {
            for x in 0..display::WIDTH {
                let (got, want) = (self.screen_pixel(x, y), expect.pixel(x, y));
                assert_eq!(
                    got,
                    want,
                    "{what}: the framebuffer is wrong at ({x},{y}) [cell ({},{})]: {got:#010x}, \
                     expected {want:#010x}",
                    x / video_terminal::CELL_W,
                    y / video_terminal::CELL_H,
                );
            }
        }
    }
}
