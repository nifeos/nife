//! **`display_terminal` is replaced live, and the screen and its history do not change**
//! (milestone 23 (a capability-routed component OS with live replacement); calef's rulings of
//! 2026-10-19 (UTC): a dedicated swap reserve, "everything" handed off, the spawner supervises).
//!
//! A real `terminal_supervisor` in display mode builds a real `display_terminal` on the kernel's
//! display stand-in, with a `line_editor` printing through it. The test plays the application,
//! holds the supervisor's swap endpoint and the machine's one swap reserve (the installer's on a
//! real boot: milestone 694 (the installer asks the terminal to swap), not built).

//! # Why a kernel test
//!
//! Its two witnesses are memory no program holds. The scanout, read through the direct map, is
//! compared pixel for pixel with an engine the kernel runs itself, which shows the screen survived.
//! The handoff blob, read out of the reserve after the swap, is compared byte for byte with the
//! blob that engine writes, which shows the scrollback, cursor, rendition and parser state did; no
//! pixel on a live view can show those.
//!
//! Name: provisional, minted 2026-10-19 (UTC) by the lane for milestone 23.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use line_editor_component::supervisor as s;
use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::graphics::{self, Request};
use moho_abi::service_error::Code;
use moho_abi::terminal as proto;
use video_terminal::component as display;
use video_terminal::handoff::HANDOFF_BYTES;
use video_terminal::script::{COLS, ROWS};

use super::compositor_tests::display_dimensions;
use super::*;
use crate::capability_object::{
    Rights, memory_region_root_capability, page_frame_capability, page_frame_run_capability,
    page_frame_run_len, rendezvous_capability,
};
use crate::sched;
use crate::sched::inter_process_communication_send_capability as send_capability;
use crate::user::holding::Holding;

/// `display_terminal`'s image is the largest, about 220 pages: its `Vt` is initialized to
/// blank cells, which are not zero bytes, so the grid is in `.data` rather than `.bss`.
const MAXIMUM_ELF_PAGES: usize = 256;
/// Stack pages below the one `run` maps; `terminal_swap_tests`' constant, for its reason.
const EXTRA_STACK_PAGES: usize = 7;
const MAXIMUM_WINDOWS: usize = 3 * MAXIMUM_ELF_PAGES + EXTRA_STACK_PAGES;
/// The swap endpoint's slot in the supervisor, after the eight terminal objects.
const SWAP_SLOT: u64 = 8;

/// The supervisor's view of its three images, a static for `spawn`'s 1 KiB capture limit.
static mut ELF_MAPS: [Mapping; MAXIMUM_WINDOWS] = [const {
    Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_read_only_data(),
    }
}; MAXIMUM_WINDOWS];

/// The engine the kernel runs beside the terminal, fed every byte the terminal is: what the screen
/// and the blob must be. A static because a `Vt` is far past a kernel stack.
static mut EXPECT: video_terminal::Vt = video_terminal::Vt::new(COLS, ROWS);
/// The blob [`EXPECT`] writes, compared with the one in the reserve.
static mut EXPECT_BLOB: [u8; HANDOFF_BYTES] = [0; HANDOFF_BYTES];

/// The test has begun its swap. The display stand-in holds the first `FLUSH` after this is set,
/// which is the reserve instance's first paint.
static SWAP_STARTED: AtomicBool = AtomicBool::new(false);
/// The display stand-in is holding the reserve instance's first paint.
static STARTUP_FLUSH_HELD: AtomicBool = AtomicBool::new(false);
/// The test has queued its write ahead of the quiesce and lets the first paint through.
static RELEASE_STARTUP_FLUSH: AtomicBool = AtomicBool::new(false);
/// The test arms the stand-in to hold the next `FLUSH` instead of answering it.
static WEDGE_NEXT_FLUSH: AtomicBool = AtomicBool::new(false);
/// The display stand-in is holding a `FLUSH`, so the instance that made it is blocked.
static WRITE_FLUSH_HELD: AtomicBool = AtomicBool::new(false);
/// The writer entered its call.
static WRITER_CALLED: AtomicBool = AtomicBool::new(false);
/// The writer's call returned.
static WRITER_DONE: AtomicBool = AtomicBool::new(false);
/// The writer's call was aborted `Gone`.
static WRITER_ABORTED: AtomicBool = AtomicBool::new(false);
/// The swap answered.
static SWAP_DONE: AtomicBool = AtomicBool::new(false);
/// The swap's first reply word.
static SWAP_REPLY_0: AtomicU64 = AtomicU64::new(0);
/// The swap's second reply word.
static SWAP_REPLY_1: AtomicU64 = AtomicU64::new(0);

/// **The machine's one swap reserve**, as its holder sees it (ruled D, 2026-10-19 UTC). A lend
/// splits the whole of it, so a second lend while one is out finds nothing to split: that refusal
/// is what serializes swaps, and it lasts exactly until the lent region is destroyed.
struct Reserve(u64);

impl Reserve {
    fn lend(&self) -> Option<u64> {
        crate::memory_region::split(self.0, s::SWAP_RESERVE_PAGES).ok()
    }
}

/// **A display stand-in the test holds at two points.** It answers `DIMENSIONS` and `FLUSH` as
/// `compositor_tests::kernel_display`'s does, with two holds the test drives:
///
/// 1. The first `FLUSH` after `SWAP_STARTED` is the reserve instance's first paint. It is held
///    until `RELEASE_STARTUP_FLUSH`, so the test can queue its `WRITE` on the terminal ahead of the
///    supervisor's quiesce on the way home.
/// 2. With `WEDGE_NEXT_FLUSH` set, the next `FLUSH` is a write the reserve instance is serving. Its
///    reply is never sent: the reserve instance stays blocked in its own call, so the supervisor's
///    quiesce on the way home goes unanswered. The supervisor destroys the hung instance, which
///    answers the writer `Gone`. The stand-in answers later `FLUSH`es so the home instance can
///    start and paint.
///
/// The held reply slot stays in the stand-in's capability table until the test retires it.
fn controlled_display() -> (sched::RendezvousId, PhysicalMemoryAddress, u64) {
    let frames = driver_process_contract::display::SURFACE_PAGE_FRAMES as u64;
    let region = crate::memory_region::create(frames + 1)
        .expect("no contiguous screen frames for the test's display");
    let (screen, _) =
        crate::memory_region::retype_run(region, frames).expect("no screen run in its region");
    let ep = sched::create_rendezvous_from(region).expect("no display rendezvous");
    sched::spawn(move || {
        let mut startup_done = false;
        let mut held = false;
        loop {
            let m = sched::inter_process_communication_receive_capability(ep);
            if sched::take_ipc_aborted() {
                return;
            }
            let slot = m[1];
            let crate::capability_object::Object::Reply(..) = *sched::current_capability(slot)
                .expect("the display stand-in got no reply capability")
                .object()
            else {
                panic!("the display stand-in was sent something that was not a CALL");
            };
            match Request::decode(m[0], m[2]) {
                Ok(Request::Dimensions) => {
                    let (r0, r1) = display_dimensions().words();
                    let _ = sched::ipc_reply(slot, [r0, r1]);
                }
                Ok(Request::Flush { .. }) => {
                    if SWAP_STARTED.load(Ordering::Acquire) && !startup_done {
                        startup_done = true;
                        STARTUP_FLUSH_HELD.store(true, Ordering::Release);
                        while !RELEASE_STARTUP_FLUSH.load(Ordering::Acquire) {
                            sched::yield_now();
                        }
                        let _ = sched::ipc_reply(slot, [0, 0]);
                    } else if WEDGE_NEXT_FLUSH.load(Ordering::Acquire) && !held {
                        held = true;
                        WRITE_FLUSH_HELD.store(true, Ordering::Release);
                    } else {
                        let _ = sched::ipc_reply(slot, [0, 0]);
                        if held {
                            held = false;
                            WEDGE_NEXT_FLUSH.store(false, Ordering::Release);
                        }
                    }
                }
                Ok(_) => {
                    let (r0, r1) = graphics::refusal(Code::UnknownOperation);
                    let _ = sched::ipc_reply(slot, [r0, r1]);
                }
                Err(error) => {
                    let (r0, r1) = graphics::refusal(error.code());
                    let _ = sched::ipc_reply(slot, [r0, r1]);
                }
            }
        }
    })
    .expect("could not spawn the test's display stand-in");
    (ep, PhysicalMemoryAddress::new(screen), region)
}

/// The scanout's witness, the screen half of `display_service::TerminalWiring` with the terminal's
/// endpoint and output page this test made.
fn wiring(
    term: sched::RendezvousId,
    out: PhysicalMemoryAddress,
    surface: PhysicalMemoryAddress,
) -> display_service::TerminalWiring {
    display_service::TerminalWiring {
        // Not read by `print` or `assert_screen_is`; the supervisor takes the terminal's reports.
        driver_report: term,
        term_report: term,
        term,
        out,
        surface,
        surface_frames: driver_process_contract::display::SURFACE_PAGE_FRAMES as u64,
        held: Holding::new(),
    }
}

/// Print `bytes` to the terminal and feed them to the expectation.
fn both(w: &display_service::TerminalWiring, expect: &mut video_terminal::Vt, bytes: &[u8]) {
    w.print(bytes);
    expect.feed(bytes);
}

/// `count` numbered lines in eight colors, a page at a time.
fn lines(
    w: &display_service::TerminalWiring,
    expect: &mut video_terminal::Vt,
    from: u32,
    count: u32,
) {
    let mut page = [0u8; 2048];
    let mut n = 0;
    for i in from..from + count {
        let mut line = [0u8; 32];
        let mut cursor = Cursor {
            buf: &mut line,
            at: 0,
        };
        let _ = core::fmt::write(
            &mut cursor,
            format_args!("\x1b[3{}mline {i}\x1b[0m\r\n", i % 8),
        );
        let len = cursor.at;
        if n + len > page.len() {
            both(w, expect, &page[..n]);
            n = 0;
        }
        page[n..n + len].copy_from_slice(&line[..len]);
        n += len;
    }
    both(w, expect, &page[..n]);
}

struct Cursor<'a> {
    buf: &'a mut [u8],
    at: usize,
}

impl core::fmt::Write for Cursor<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.at + s.len();
        self.buf
            .get_mut(self.at..end)
            .ok_or(core::fmt::Error)?
            .copy_from_slice(s.as_bytes());
        self.at = end;
        Ok(())
    }
}

/// **Lend the reserve, swap `display_terminal`, and check what the swap left**: the answer, every
/// pixel, the blob in the reserve, and the reserve coming back whole when it is destroyed.
fn swap_and_check(
    swap: sched::RendezvousId,
    lent: u64,
    w: &display_service::TerminalWiring,
    expect: &video_terminal::Vt,
    started: u64,
    what: &str,
) {
    // With `GRANT`, because the supervisor endows the replacement with a map budget it splits
    // from the reserve. Lending it whole is safe for the reason a lend is: the `DESTROY` below
    // takes back everything made from it, wherever it was delegated.
    send_capability(swap, s::LEND, memory_region_root_capability(lent), 0);
    let swapped = sched::ipc_call(swap, [s::SWAP, s::CHILD_DISPLAY_TERMINAL]);
    assert_eq!(
        (swapped[0], swapped[1]),
        (s::SWAPPED, started),
        "{what}: the display swap did not commit (reply {:#x}, detail {}); {started} instances \
         were expected, one in the reserve and one home again",
        swapped[0],
        swapped[1],
    );
    w.assert_screen_is(expect, what);

    // The run is the first thing the supervisor retypes from the reserve, so it sits at the
    // lent region's base, holding the blob the last instance wrote on its way home.
    let (base, _) = crate::memory_region::region_bounds(lent).expect("the lent region went stale");
    let blob_p = &raw mut EXPECT_BLOB;
    // SAFETY: this test is the only user of `EXPECT_BLOB`, and the suite runs one test at a time.
    let want = unsafe { &mut *blob_p };
    let len = expect
        .write_handoff(want)
        .expect("the expectation's blob does not fit");
    for (i, &b) in want[..len].iter().enumerate() {
        // SAFETY: inside the lent region, which this test made and has not yet destroyed.
        let got = unsafe {
            core::ptr::read_volatile(
                (mmu::phys_to_virt(PhysicalMemoryAddress::new(base)).get() + i as u64) as *const u8,
            )
        };
        assert_eq!(
            got,
            b,
            "{what}: the blob carried home differs from the engine's at byte {i} of {len}: the \
             swap lost state (the scrollback starts at byte {})",
            4 * (33 + 3 * (COLS * ROWS) as usize),
        );
    }

    // The supervisor gave everything back before answering, so the reserve destroys whole, which
    // revokes the run from the instance that absorbed it.
    sched::reclaim_region(lent).unwrap_or_else(|()| {
        panic!("{what}: the lent reserve would not reclaim: the supervisor kept part of it")
    });
}

/// A running `terminal_supervisor` holding `display_terminal` and `line_editor`, as the swap's
/// requester sees it.
struct Rig {
    sink: sched::RendezvousId,
    sink_page: PhysicalMemoryAddress,
    swap: sched::RendezvousId,
    budget: u64,
    held: Holding,
}

impl Rig {
    /// Build the supervisor in display mode with all three images, on the driver's display endpoint
    /// and scanout.
    fn start(display_ep: sched::RendezvousId, surface: PhysicalMemoryAddress) -> Self {
        let supervisor_image =
            program("terminal_supervisor").expect("no terminal_supervisor in the initial ramdisk");
        let editor_image = program("line_editor").expect("no line_editor in the initial ramdisk");
        let display_image =
            program("display_terminal").expect("no display_terminal in the initial ramdisk");

        let ep_region = crate::memory_region::create(4).expect("no endpoint region");
        let term = sched::create_rendezvous_from(ep_region).expect("term");
        let sink = sched::create_rendezvous_from(ep_region).expect("sink");
        let swap = sched::create_rendezvous_from(ep_region).expect("swap");
        let budget =
            crate::memory_region::create(s::SWAPPING_BUDGET_PAGES + display::SUPERVISOR_PAGES)
                .expect("no supervisor budget");
        let image_pages: usize = [editor_image, supervisor_image, display_image]
            .iter()
            .map(|i| i.len().div_ceil(FRAME_BYTES as usize))
            .sum();
        let frames = crate::memory_region::create((image_pages + EXTRA_STACK_PAGES + 3) as u64)
            .expect("no frame region");
        let alloc = || crate::memory_region::retype_page(frames).expect("frame region exhausted");
        let (sink_page, app_out, app_in) = (alloc(), alloc(), alloc());
        let windows = copy_the_images_into_frames(
            [
                (editor_image, s::ELF_VA),
                (supervisor_image, s::OWN_IMAGE_ADDRESS),
                (display_image, s::DISPLAY_IMAGE_ADDRESS),
            ],
            alloc,
        );
        let maps_p = &raw const ELF_MAPS;
        // SAFETY: written above, and read only by the supervisor's spawn below.
        let maps: &'static [Mapping; MAXIMUM_WINDOWS] = unsafe { &*maps_p };

        let lengths = s::image_lengths(
            editor_image.len() as u64,
            supervisor_image.len() as u64,
            display_image.len() as u64,
        )
        .expect("an image is too long for its start argument");
        let surface_run =
            page_frame_run_len(driver_process_contract::display::SURFACE_PAGE_FRAMES as u64);
        let supervisor_tid = sched::spawn(move || {
            run(
                supervisor_image,
                Spawn {
                    arg0: 1, // `line_editor`'s display sink
                    arg1: lengths,
                    arg2: SWAP_SLOT,
                    grants: &[
                        memory_region_root_capability(budget),               // BUDGET
                        rendezvous_capability(term, Rights::ALL),            // TERMINAL
                        rendezvous_capability(sink, Rights::ALL), // SINK: display_terminal serves it
                        page_frame_capability(sink_page.get(), Rights::ALL), // SINK_PAGE
                        page_frame_capability(app_out.get(), Rights::ALL), // CLIENT_OUT
                        page_frame_capability(app_in.get(), Rights::ALL), // CLIENT_IN
                        rendezvous_capability(display_ep, Rights::WRITE.union(Rights::GRANT)), // PRESENT
                        page_frame_run_capability(surface.get(), surface_run, Rights::ALL), // SURFACE
                        rendezvous_capability(swap, Rights::READ), // the swap endpoint
                    ],
                    maps: &maps[..windows],
                    windows: &[],
                },
            )
        })
        .expect("could not spawn terminal_supervisor");
        let mut held = Holding::new();
        held.add_thread(supervisor_tid);
        held.add_region(ep_region);
        held.add_region(frames);
        Rig {
            sink,
            sink_page,
            swap,
            budget,
            held,
        }
    }

    /// Retire the supervisor, so every region it built comes home to its budget.
    fn stop(self) {
        let stopped = sched::ipc_call(self.swap, [s::STOP, 0]);
        assert_eq!(stopped[0], s::STOPPED);
        let deadline = crate::arch::timer::now() + crate::arch::timer::frequency() / 20;
        while crate::arch::timer::now() < deadline {
            sched::yield_now();
        }
        self.held.release_or_fail("terminal_supervisor");
        sched::reclaim_region(self.budget).expect(
            "the supervisor's budget would not reclaim: an instance's region never came home",
        );
    }
}

/// Falsification: replayable `system_tests/falsifications/user.terminal_display_swap_tests.the_display_terminal_is_replaced_live_and_its_screen_and_history_survive.patch`
#[test_case]
fn the_display_terminal_is_replaced_live_and_its_screen_and_history_survive() {
    // The kernel's display stand-in rather than the GPU: every `start_driver` takes a virtio slot
    // for the rest of the boot (`kernel::virtual_io`'s `MAXIMUM_DEVICES`), and the pixels this test
    // grades are the surface's, which the stand-in's frames hold as a driver's would.
    let (display_ep, surface, display_region) = super::compositor_tests::kernel_display();
    let rig = Rig::start(display_ep, surface);
    let (swap, sink, sink_page) = (rig.swap, rig.sink, rig.sink_page);

    let expect_p = &raw mut EXPECT;
    // SAFETY: this test is the only user of `EXPECT`, and the suite runs one test at a time.
    let expect: &mut video_terminal::Vt = unsafe { &mut *expect_p };
    expect.reset_to(COLS, ROWS);
    let w = wiring(sink, sink_page, surface);
    // An empty write is answered only once the terminal is serving, which is after its first,
    // blank, paint: the stand-in sends no report a driver would.
    w.print(b"");
    w.assert_screen_is(
        expect,
        "the supervised terminal before anything was printed",
    );

    // Everything a swap must carry: a hundred and twenty colored lines, so seventy-eight rows of
    // history; a bold underlined rendition left on; and a 24-bit color cut after its `2;`.
    lines(&w, expect, 0, 120);
    both(&w, expect, b"\x1b[1;4mstill bold ");
    both(&w, expect, b"\x1b[38;2;");
    w.assert_screen_is(expect, "before the swap");

    // Without a reserve, a display swap is refused before anything is quiesced, and says so.
    let refused = sched::ipc_call(swap, [s::SWAP, s::CHILD_DISPLAY_TERMINAL]);
    assert_eq!(
        refused[0],
        s::NEEDS_RESERVE,
        "a display swap with no reserve lent was not refused (reply {:#x})",
        refused[0],
    );

    let reserve =
        Reserve(crate::memory_region::create(s::SWAP_RESERVE_PAGES).expect("no swap reserve"));
    let first = reserve.lend().expect("the swap reserve could not be lent");
    // A second swap while the first holds the reserve is refused, and retryably: it is asked
    // again once the first is answered, below.
    assert!(
        reserve.lend().is_none(),
        "the reserve was lent twice at once, so two swaps could run together"
    );
    swap_and_check(swap, first, &w, expect, 3, "the first swap");

    // The terminal carries on where the incumbent stopped: the cut sequence finishes as
    // red-orange, the rendition is still on, and more lines push the history ring on.
    both(&w, expect, b"255;64;0mR\x1b[0m\r\n");
    lines(&w, expect, 120, 30);
    w.assert_screen_is(expect, "output after the swap");

    let second = reserve
        .lend()
        .expect("the swap refused while the first held the reserve could not be retried");
    swap_and_check(swap, second, &w, expect, 5, "the retried swap");

    rig.stop();
    sched::reclaim_region(reserve.0).expect("the swap reserve would not reclaim");
    super::compositor_tests::retire_kernel_display(display_region);
}

/// **A supervised `display_terminal` takes a quiesce from its supervisor and from nobody else**
/// (§232 (the `line_editor` swap contract): "only a supervisor sends it"). The test holds the
/// endpoint `display_terminal` serves unbadged, as the `line_editor` printing through it does, and
/// quiesces it. Honored, that would stop the screen on a control endpoint only the supervisor
/// speaks on, and a supervisor that did not ask never says `Control::RESUME`. So it is refused, the
/// terminal goes on drawing, and the supervisor's own quiesce, sent through its badged copy when
/// the test stops it, still works.
///
/// Falsification: replayable `system_tests/falsifications/user.terminal_display_swap_tests.a_supervised_display_terminal_refuses_a_quiesce_from_anyone_but_its_supervisor.patch`
#[test_case]
fn a_supervised_display_terminal_refuses_a_quiesce_from_anyone_but_its_supervisor() {
    let (display_ep, surface, display_region) = super::compositor_tests::kernel_display();
    let rig = Rig::start(display_ep, surface);
    let (sink, sink_page) = (rig.sink, rig.sink_page);

    let expect_p = &raw mut EXPECT;
    // SAFETY: this test is the only user of `EXPECT` while it runs, and the suite runs one test
    // at a time.
    let expect: &mut video_terminal::Vt = unsafe { &mut *expect_p };
    expect.reset_to(COLS, ROWS);
    let w = wiring(sink, sink_page, surface);
    both(&w, expect, b"before ");

    use moho_abi::terminal as proto;
    let quiesce = [
        proto::request(proto::Operation::QUIESCE, 0).expect("a count the operation takes"),
        0,
    ];
    // Each answer is checked before the next call: a terminal that honored one would never
    // answer the next, and the run would end at the watchdog rather than at the assertion.
    for (badge, what) in [
        (0, "an unbadged holder"),
        (u64::from(proto::Badge::RAW_ONLY), "a raw-only holder"),
    ] {
        let q = match badge {
            0 => sched::ipc_call(sink, quiesce),
            b => sched::ipc_call_badged(sink, quiesce, b),
        };
        assert_eq!(
            q[0],
            Code::PermissionDenied.word() as u64,
            "{what} quiesced a supervised display_terminal (reply {:#x}): any application could \
             freeze the screen until a CTL_RESUME nobody sends",
            q[0],
        );
    }

    // The supervisor's copy carries a quiesce and nothing else: it cannot print.
    let printed = sched::ipc_call_badged(
        sink,
        [
            proto::request(proto::Operation::WRITE, 0).expect("a count the operation takes"),
            0,
        ],
        u64::from(proto::Badge::SUPERVISOR),
    );
    assert_eq!(
        printed[0],
        Code::PermissionDenied.word() as u64,
        "the supervisor's badged copy was served OPERATION_WRITE"
    );

    both(&w, expect, b"and after");
    w.assert_screen_is(
        expect,
        "a display_terminal that refused a stranger's quiesce",
    );

    rig.stop();
    super::compositor_tests::retire_kernel_display(display_region);
}

/// **A hang on the way home from the reserve is reported as `REPLACED_HUNG`.** The reserve
/// instance's quiesce on the second hop goes unanswered because the display driver refuses the
/// acknowledgement of a flush the instance is serving. The reply must carry the milliseconds
/// waited, not `SWAPPED`; the replacement serves empty, since the hung instance's state is lost;
/// the writer that instance held is answered `Gone`; and the reserve comes back whole.
///
/// A kernel test because it withholds one `FLUSH` acknowledgement from the display stand-in and
/// reads the swap reply and the scanout through the kernel's direct map; no system call can make a
/// driver stop answering or observe the screen a process painted.
///
/// Falsification: replayable `system_tests/falsifications/user.terminal_display_swap_tests.a_hang_on_the_way_home_from_the_reserve_is_reported_as_replaced_hung.patch`
#[test_case]
fn a_hang_on_the_way_home_from_the_reserve_is_reported_as_replaced_hung() {
    SWAP_STARTED.store(false, Ordering::Release);
    STARTUP_FLUSH_HELD.store(false, Ordering::Release);
    RELEASE_STARTUP_FLUSH.store(false, Ordering::Release);
    WEDGE_NEXT_FLUSH.store(false, Ordering::Release);
    WRITE_FLUSH_HELD.store(false, Ordering::Release);
    WRITER_CALLED.store(false, Ordering::Release);
    WRITER_DONE.store(false, Ordering::Release);
    WRITER_ABORTED.store(false, Ordering::Release);
    SWAP_DONE.store(false, Ordering::Release);
    SWAP_REPLY_0.store(0, Ordering::Release);
    SWAP_REPLY_1.store(0, Ordering::Release);

    let (display_ep, surface, display_region) = controlled_display();
    let rig = Rig::start(display_ep, surface);
    let (swap, sink, sink_page) = (rig.swap, rig.sink, rig.sink_page);
    let w = wiring(sink, sink_page, surface);

    let expect_p = &raw mut EXPECT;
    // SAFETY: this test is the only user of `EXPECT` while it runs, and the suite runs one test
    // at a time.
    let expect: &mut video_terminal::Vt = unsafe { &mut *expect_p };
    expect.reset_to(COLS, ROWS);
    both(&w, expect, b"before the swap\r\n");
    w.assert_screen_is(expect, "before the swap");

    let reserve =
        Reserve(crate::memory_region::create(s::SWAP_RESERVE_PAGES).expect("no swap reserve"));
    let lent = reserve.lend().expect("the swap reserve could not be lent");
    send_capability(swap, s::LEND, memory_region_root_capability(lent), 0);
    SWAP_STARTED.store(true, Ordering::Release);
    sched::spawn(move || {
        let r = sched::ipc_call(swap, [s::SWAP, s::CHILD_DISPLAY_TERMINAL]);
        SWAP_REPLY_0.store(r[0], Ordering::Release);
        SWAP_REPLY_1.store(r[1], Ordering::Release);
        SWAP_DONE.store(true, Ordering::Release);
    })
    .expect("could not spawn the swap requester");
    assert!(
        wait_for(|| STARTUP_FLUSH_HELD.load(Ordering::Acquire)),
        "the reserve instance's first paint never reached the display stand-in"
    );

    WEDGE_NEXT_FLUSH.store(true, Ordering::Release);
    sched::spawn(move || {
        let at = mmu::phys_to_virt(sink_page).get();
        // SAFETY: inside the output page this test allocated and shares with the terminal.
        unsafe { core::ptr::write_volatile(at as *mut u8, b'X') };
        core::sync::atomic::fence(Ordering::SeqCst);
        WRITER_CALLED.store(true, Ordering::Release);
        let w0 = proto::request(proto::Operation::WRITE, 1).expect("a count the operation takes");
        let _ = sched::ipc_call(sink, [w0, 0]);
        WRITER_ABORTED.store(sched::take_ipc_aborted(), Ordering::Release);
        WRITER_DONE.store(true, Ordering::Release);
    })
    .expect("could not spawn the writer");
    assert!(
        wait_for(|| WRITER_CALLED.load(Ordering::Acquire)),
        "the writer never reached its call"
    );
    assert!(
        wait_for(|| sched::rendezvous_waiting_senders(sink) == 1),
        "the writer's write never queued on the terminal ahead of the quiesce"
    );
    RELEASE_STARTUP_FLUSH.store(true, Ordering::Release);

    assert!(
        wait_for(|| SWAP_DONE.load(Ordering::Acquire)),
        "the swap did not answer"
    );
    let reply0 = SWAP_REPLY_0.load(Ordering::Acquire);
    let reply1 = SWAP_REPLY_1.load(Ordering::Acquire);
    assert_eq!(
        reply0,
        s::REPLACED_HUNG,
        "the hang on the way home was not reported as REPLACED_HUNG (reply {reply0:#x}, detail {reply1})",
    );
    assert!(
        (s::QUIESCE_BOUND_MILLISECONDS..4 * s::QUIESCE_BOUND_MILLISECONDS).contains(&reply1),
        "the supervisor waited {reply1} ms, against a bound of {} ms",
        s::QUIESCE_BOUND_MILLISECONDS,
    );
    assert!(
        WRITE_FLUSH_HELD.load(Ordering::Acquire),
        "the reserve instance never served the writer's write into a held flush"
    );
    assert!(
        wait_for(|| WRITER_DONE.load(Ordering::Acquire)),
        "the writer was not answered"
    );
    assert!(
        WRITER_ABORTED.load(Ordering::Acquire),
        "the writer held by the hung reserve instance was not answered Gone"
    );

    expect.reset_to(COLS, ROWS);
    w.assert_screen_is(expect, "after the hang on the way home");
    both(&w, expect, b"after\r\n");
    w.assert_screen_is(expect, "after the replacement served a write");

    sched::reclaim_region(lent).unwrap_or_else(|()| {
        panic!("the lent reserve would not reclaim: the supervisor kept part of it")
    });
    rig.stop();
    sched::reclaim_region(reserve.0).expect("the swap reserve would not reclaim");
    sched::reclaim_region(display_region).expect("the test's display region would not reclaim");
}

/// Copy each image into fresh frames from `alloc` at its address in the supervisor, and add the
/// extra stack pages, into [`ELF_MAPS`]. Returns how many of its entries are in use.
fn copy_the_images_into_frames(
    images: [(&[u8], u64); 3],
    alloc: impl Fn() -> PhysicalMemoryAddress,
) -> usize {
    let maps_p = &raw mut ELF_MAPS;
    // SAFETY: this test is its only user, and the supervisor it is written for has not started.
    let maps: &mut [Mapping; MAXIMUM_WINDOWS] = unsafe { &mut *maps_p };
    let mut windows = 0;
    for (image, va) in images {
        assert!(
            image.len().div_ceil(FRAME_BYTES as usize) <= MAXIMUM_ELF_PAGES,
            "an image of {} bytes outgrew the test's mapping",
            image.len()
        );
        for (i, chunk) in image.chunks(FRAME_BYTES as usize).enumerate() {
            let phys = alloc();
            // SAFETY: a frame just allocated for this copy and not yet mapped anywhere else.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    chunk.as_ptr(),
                    mmu::phys_to_virt(phys).get() as *mut u8,
                    chunk.len(),
                );
            }
            maps[windows] = Mapping {
                va: va + i as u64 * FRAME_BYTES,
                phys,
                flags: Flags::user_read_only_data(),
            };
            windows += 1;
        }
    }
    for k in 0..EXTRA_STACK_PAGES {
        maps[windows] = Mapping {
            va: USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES,
            phys: alloc(),
            flags: Flags::user_data(),
        };
        windows += 1;
    }
    windows
}
