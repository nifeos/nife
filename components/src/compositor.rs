//! The compositor: one screen, several mutually distrusting clients (milestone 33 (a compositor)).
//!
//! It is `gpu_driver`'s client exactly as `painter` was, and holds only: slot 0, a report
//! endpoint; slot 1, the display endpoint (WRITE, `FLUSH(damage)`); slot 2, the doorbell
//! (READ) every client rings; slot 3, the screen; slot 4, its map budget; slots 5.., one
//! notification per focusable client (WRITE). Focus is which client's input ring it writes and
//! which notification it signals, so a client with neither cannot be sent input. Its mappings are
//! the scanout, the window-list page, the source's input ring, each focusable client's input ring
//! and each client's control page and surface; it holds no device, interrupt, DMA authority or
//! physical address. Nothing in a doorbell message is trusted. It makes no call to any client, so
//! a client that never takes its input stalls nothing, and a client may ring the doorbell at any
//! moment (`moho_abi::compositor`, "Input"). A display that refuses the first paint stops it before
//! any client is served. Once it serves, what can still stop the compositor is a display driver
//! that never answers. A flush the display refuses is a refused `COMMIT`. See
//! nifeos/record:notes/compositor.md.
//!
//! Name: ratified 2026-07-30 (calef, DECISIONS §39, landed by milestone 46), replacing `compd`.
//! Refused `compd` (the `-d` claim). Sharing the crate's name is deliberate: the crate is this
//! program's logic and the program is its authority (DECISIONS §63).

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use core::sync::atomic::{Ordering, fence};

use compositor::{Rect, SCENE};
use driver_process_contract::compositor_input::COMPOSITOR_RINGS_KIND;
use moho_abi::compositor::{
    self as interface, Request, control_page, input_ring, refusal, window_list,
};
use moho_abi::graphics::{self, Rectangle};
use moho_abi::served_versions::ServedVersions;
use moho_abi::service_error::Code;
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::PAGE_BYTES;
use user_mode_runtime::{call, map_page_frame, notification_signal, receive_request, reply, send};

/// Capability slots, by convention with `kernel/src/user/compositor_service.rs`.
const REPORT: u64 = 0;
const DISPLAY: u64 = 1;
const DOORBELL: u64 = 2;
/// The screen, one `PageFrame` capability naming the whole run (DECISIONS §102, milestone 142).
/// Before the scanout grew, the screen arrived as `SCREEN_PAGE_FRAMES` `Spawn::maps` entries, like
/// everything else here; at 900 frames that no longer fits in the 1 KiB a spawn closure may capture
/// (`kernel/src/thread.rs`'s own limit), so the compositor maps it itself, the same way
/// `painter`/`display_terminal` already do for rung one's own surface.
const SCREEN_FRAME: u64 = 3;
/// The untyped [`SCREEN_FRAME`]'s `MAP` draws its page tables from.
const BUDGET: u64 = 4;
/// The first per-client notification. Client `i` (for `i < focusable`) is at `INPUT + i`.
const INPUT: u64 = 5;

/// Where the kernel maps what this process is given. Must match `compositor_service`.
///
/// **`SCREEN_VA` claims a real span** (milestone 142 (a text display good enough that people use it
/// instead of a GUI), DECISIONS §102 (a Frame names a run of pages)): 683 page frames at the
/// 1120x624 scanout, up to 2.7 MiB from `SCREEN_VA`. Every other address here is clear of it:
/// `WLIST_VA`, `RING_VA` and `CLIENT_BASE` sit far past the 4 MiB the largest scanout this path has
/// booted with (1280x720) needed. `SCREEN_VA` itself stays 2 MiB-aligned, so the run spans exactly
/// two page-table windows (`compositor_service`'s own `MAP_BUDGET_PAGES` comment has the
/// arithmetic).
const SCREEN_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0080_0000,
    ))
    .start()
    .get();
const WLIST_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0c00_0000,
    ))
    .start()
    .get();
const RING_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0c01_0000,
    ))
    .start()
    .get();
const CLIENT_BASE: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0e00_0000,
    ))
    .start()
    .get();
const CLIENT_STRIDE: u64 = 0x0000_0000_0010_0000;

// SAFETY: the spawner (`compositor_service`) lists this window on the startup page when a client
// can have focus, and maps the page of each such client read/write before `_start` runs. Only
// those pages are touched.
static CLIENT_RINGS: StartupWindow = unsafe {
    StartupWindow::new(
        COMPOSITOR_RINGS_KIND,
        compositor::MAXIMUM_WINDOWS as u64 * PAGE_BYTES,
    )
};

/// Bring-up failures, reported in a `0xDEAD_...` word so a failure names its step instead of hanging.
const E_TOO_MANY_WINDOWS: u64 = 0x01;
const E_FLUSH: u64 = 0x02;
/// `PageFrame::MAP` of the screen ([`SCREEN_FRAME`]) was refused.
const E_SCREEN: u64 = 0x03;

fn ctl_va(i: usize) -> u64 {
    CLIENT_BASE + i as u64 * CLIENT_STRIDE
}

fn surface_va(i: usize) -> u64 {
    ctl_va(i) + 0x1000
}

/// Client `i`'s input ring page. Call it only for a focusable client: the others have no page.
fn client_ring_virtual_address(i: usize) -> u64 {
    CLIENT_RINGS.virtual_address() + i as u64 * PAGE_BYTES
}

fn rd32(va: u64) -> u32 {
    // SAFETY: `va` is inside a page the kernel mapped read/write into this process at spawn.
    unsafe { core::ptr::read_volatile(va as *const u32) }
}

fn wr32(va: u64, v: u32) {
    // SAFETY: as above.
    unsafe { core::ptr::write_volatile(va as *mut u32, v) }
}

/// The scanout, as a slice. The compositor's whole output.
///
/// # Safety
/// The kernel maps exactly `SCREEN_PIXELS` pixels at [`SCREEN_VA`], read/write, shared with the
/// GPU driver. No other thread in this process exists, so there is no aliasing question.
fn screen() -> &'static mut [u32] {
    // SAFETY: see above.
    unsafe { core::slice::from_raw_parts_mut(SCREEN_VA as *mut u32, compositor::SCREEN_PIXELS) }
}

/// Client `i`'s surface, as a slice. The pixels the client writes and this process only reads.
fn source(i: usize) -> &'static [u32] {
    // SAFETY: the kernel maps `SCENE[i].page_frames()` frames at `surface_va(i)`, which is at least
    // `pixels()` words. Read-only use here by discipline: the client owns these pixels.
    unsafe { core::slice::from_raw_parts(surface_va(i) as *const u32, SCENE[i].pixels()) }
}

/// Store a page's magic in one 8-byte write, which a reader loads in one.
fn write_magic(va: u64, magic: [u8; 8]) {
    // SAFETY: `va` is the start of a page the kernel mapped read/write into this process at spawn,
    // so it is 8-byte aligned.
    unsafe { core::ptr::write_volatile(va as *mut u64, u64::from_le_bytes(magic)) }
}

fn die(code: u64) -> ! {
    send(REPORT, 0xDEAD_0000_0000_0000 | code, 0, 0);
    user_mode_runtime::exit();
}

/// **Publish every client's control page and the window list.** After this a client may read its own
/// geometry out of its own memory, which is how a per-client answer is delivered on a protocol whose
/// messages carry no identity.
fn publish(n: usize, focus: u32) {
    for (i, win) in SCENE.iter().take(n).enumerate() {
        let c = ctl_va(i);
        wr32(c + control_page::WINDOW_OFFSET_BYTES as u64, i as u32);
        wr32(c + control_page::WIDTH_OFFSET_BYTES as u64, win.w);
        wr32(c + control_page::HEIGHT_OFFSET_BYTES as u64, win.h);
        wr32(
            c + control_page::OUTCOME_OFFSET_BYTES as u64,
            control_page::DAMAGE_WHOLE,
        );
        wr32(c + control_page::ACKNOWLEDGED_OFFSET_BYTES as u64, 0);
        // PAIR: the acquire fence after the magic load in `read_validated_geometry`
        // (fixtures/src/window.rs) and `negotiate_geometry` (components/src/display_terminal.rs).
        fence(Ordering::Release);
        write_magic(
            c + control_page::MAGIC_OFFSET_BYTES as u64,
            control_page::MAGIC,
        );
    }

    wr32(WLIST_VA + window_list::COUNT_OFFSET_BYTES as u64, n as u32);
    wr32(WLIST_VA + window_list::FOCUSED_OFFSET_BYTES as u64, focus);
    for (i, win) in SCENE.iter().take(n).enumerate() {
        let r = WLIST_VA
            + (window_list::RECORDS_OFFSET_BYTES + i * window_list::RECORD_SIZE_BYTES) as u64;
        wr32(
            r + window_list::RECORD_X_OFFSET_BYTES as u64,
            win.origin_x as u32,
        );
        wr32(
            r + window_list::RECORD_Y_OFFSET_BYTES as u64,
            win.origin_y as u32,
        );
        wr32(r + window_list::RECORD_WIDTH_OFFSET_BYTES as u64, win.w);
        wr32(r + window_list::RECORD_HEIGHT_OFFSET_BYTES as u64, win.h);
    }
    // PAIR: the acquire fence after the magic load in the capture role of fixtures/src/window.rs.
    // A holder of this list may have no doorbell, so only the fence orders it.
    fence(Ordering::Release);
    write_magic(
        WLIST_VA + window_list::MAGIC_OFFSET_BYTES as u64,
        window_list::MAGIC,
    );
}

/// Put `damage` on the screen: `FLUSH`, the same request `painter` made, through the same
/// endpoint. The driver copies those pixels into the device's resource and shows them. A refused or
/// malformed reply is `Err(Code::InputOutputError)`.
fn flush(damage: Rect) -> Result<(), Code> {
    let Some((x, y, w, h)) = damage.as_flush_rect() else {
        return Ok(()); // nothing on screen changed; asking the driver to flush nothing is a refused request
    };
    // The pixels must be visible to whoever reads them next: the GPU driver in another address
    // space, and through it a device. A release fence is the portable way to say that (it lowers to
    // `dmb ish` on aarch64 and `fence` on RISC-V), and it belongs here rather than in arch code
    // because this is a userspace program (DECISIONS rule 1).
    //
    // PAIR: `barrier()` in components/src/gpu_driver.rs, which the driver issues before it moves the
    // virtqueue index and again before it notifies the device. The `call(DISPLAY, FLUSH, ...)` below
    // is what orders these pixels against the driver *reading* them (the driver is blocked in
    // `receive_capability`); this fence is what covers the driver-to-device leg not being ours to see.
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    let Ok(rectangle) = Rectangle::new(x, y, w, h) else {
        die(E_FLUSH)
    };
    let (r0, r1) = call(DISPLAY, graphics::flush(rectangle), 0);
    graphics::acknowledged(r0, r1).map_err(|_| Code::InputOutputError)
}

/// What this process keeps about input from one frame to the next.
struct Input {
    /// The window that has focus.
    focus: u32,
    /// How many bytes of the source's ring this process has taken: its consumed count.
    taken: u32,
    /// How many bytes this process has put in each client's ring: its produced counts.
    produced: [u32; compositor::MAXIMUM_WINDOWS],
}

/// **Put one byte in client `client`'s input ring** by the writer's rule of
/// `moho_abi::compositor::input_ring`, and say whether there was room. The byte is dropped when
/// [`input_ring::CAPACITY_BYTES`] are unread.
///
/// The client's consumed count is untrusted. A false one costs that client its own keys and
/// nothing else.
fn deliver(client: usize, produced: &mut u32, byte: u8) -> bool {
    let ring = client_ring_virtual_address(client);
    let consumed = rd32(ring + input_ring::CONSUMED_OFFSET_BYTES as u64);
    // PAIR: the reader's release fence before it writes its consumed count, in
    // fixtures/src/window.rs and components/src/display_terminal.rs.
    fence(Ordering::Acquire);
    if produced.wrapping_sub(consumed) >= input_ring::CAPACITY_BYTES as u32 {
        return false;
    }
    let at = ring + input_ring::byte_offset_bytes(*produced) as u64;
    // SAFETY: inside this client's ring page, which the kernel mapped read/write.
    unsafe { core::ptr::write_volatile(at as *mut u8, byte) };
    *produced = produced.wrapping_add(1);
    // PAIR: the reader's acquire fence after it loads the produced count, in
    // fixtures/src/window.rs and components/src/display_terminal.rs.
    fence(Ordering::Release);
    wr32(ring + input_ring::PRODUCED_OFFSET_BYTES as u64, *produced);
    true
}

/// **Drain the source's input ring and route what is in it.** The ring is a page shared with the
/// input source alone, so a keystroke's authority is a mapping no client has: this is why input
/// cannot be forged over the shared doorbell.
///
/// `FOCUS_NEXT` moves focus, which is the compositor's decision and nobody else's. Every other byte
/// goes into the focused client's ring, and each client that got one is signaled once. Nothing
/// here waits on a client.
fn drain_input(focusable: usize, input: &mut Input) {
    let produced = rd32(RING_VA + input_ring::PRODUCED_OFFSET_BYTES as u64);
    // PAIR: the release fences in `ring_publish` (components/src/keyboard_driver.rs) and
    // `put_typed` (kernel/src/user/compositor_service.rs), each between the bytes and the produced
    // count loaded above. No rendezvous covers this: any client's commit drains this ring, so the
    // source may be writing it while this runs.
    fence(Ordering::Acquire);
    // **At most one ring's worth a frame.** The produced count sits on a page the input source
    // writes, so it says whatever the source likes; `unread` never names more than the ring holds.
    let (first, count) = input_ring::unread(input.taken, produced);
    let mut got = [false; compositor::MAXIMUM_WINDOWS];
    for k in 0..count {
        let at = RING_VA + input_ring::byte_offset_bytes(first.wrapping_add(k)) as u64;
        // SAFETY: inside the ring page, which the kernel mapped read/write.
        let byte = unsafe { core::ptr::read_volatile(at as *const u8) };

        if byte == compositor::FOCUS_NEXT {
            if focusable > 0 {
                input.focus = (input.focus + 1) % focusable as u32;
                wr32(
                    WLIST_VA + window_list::FOCUSED_OFFSET_BYTES as u64,
                    input.focus,
                );
            }
            continue;
        }
        let focus = input.focus as usize;
        if focus < focusable && deliver(focus, &mut input.produced[focus], byte) {
            got[focus] = true;
        }
        // A byte with no focusable client to receive it is dropped, and so is one whose ring is
        // full. Neither is a queue that grows forever.
    }
    input.taken = first.wrapping_add(count);
    for (i, _) in got.iter().enumerate().filter(|(_, got)| **got) {
        // The answer is ignored: a client that is gone has nothing to hear.
        let _ = notification_signal(INPUT + i as u64, input_ring::BYTES_WAITING);
    }
    // PAIR: the acquire fences in `ring_push` (components/src/keyboard_driver.rs) and `put_typed`
    // (kernel/src/user/compositor_service.rs), each after it loads the consumed count.
    fence(Ordering::Release);
    wr32(
        RING_VA + input_ring::CONSUMED_OFFSET_BYTES as u64,
        input.taken,
    );
}

/// **Serve one frame.** Read every client's control page, composite whatever changed, flush exactly
/// that, and nothing more. Then tell each client it read what became of its commit.
///
/// The caller is blocked in `CALL` throughout, which is what makes reading a client's pixels safe
/// without a lock: the client that rang cannot be writing while we read. A client that rang *for*
/// another client's damage gains nothing, since it is still only its own control page it can write.
///
/// On an `Err` from [`paint`] no control page and no `last_seq` is written.
fn serve_frame(
    n: usize,
    focusable: usize,
    input: &mut Input,
    last_seq: &mut [u32],
    committed: &mut [bool],
) -> Result<(), Code> {
    drain_input(focusable, input);

    let mut damage = compositor::EMPTY;
    // The sequence and the outcome of each client read, written back once the frame is shown.
    let mut read: [Option<(u32, u32)>; compositor::MAXIMUM_WINDOWS] =
        [None; compositor::MAXIMUM_WINDOWS];
    for i in 0..n {
        let c = ctl_va(i);
        let seq = rd32(c + control_page::SEQUENCE_OFFSET_BYTES as u64);
        if seq == last_seq[i] {
            continue; // an idle client costs nothing
        }
        committed[i] = true;

        // The acquire half of each client's release (nifeos/record:notes/shared-page-audit.md finding 7):
        // without it a fresh sequence can be read beside the previous frame's pixels.
        // PAIR: each client's release fence in fixtures/src/window.rs and components/src/display_terminal.rs
        // (milestone 43 (a second security audit)), and `publish_commit`'s in
        // kernel/src/user/compositor_service.rs, between the pixel/rectangle stores and the sequence
        // store loaded above.
        fence(Ordering::Acquire);

        // The client's rectangle is **untrusted input**: `commit_damage` clips it to the surface the
        // client owns and says whether it was whole. Read here, decided there, so the host fuzz
        // target (`fuzz/fuzz_targets/compositor_session.rs`) runs the same decode.
        let (seen, whole) = compositor::commit_damage(
            &SCENE[i],
            rd32(c + control_page::DAMAGE_X_OFFSET_BYTES as u64),
            rd32(c + control_page::DAMAGE_Y_OFFSET_BYTES as u64),
            rd32(c + control_page::DAMAGE_WIDTH_OFFSET_BYTES as u64),
            rd32(c + control_page::DAMAGE_HEIGHT_OFFSET_BYTES as u64),
        );
        let outcome = if whole {
            control_page::DAMAGE_WHOLE
        } else {
            control_page::DAMAGE_CLIPPED
        };
        damage = damage.union(&seen);
        read[i] = Some((seq, outcome));
    }

    if !damage.is_empty() {
        paint(n, damage, committed)?;
    }

    for (i, (seq, outcome)) in read
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.map(|r| (i, r)))
    {
        let c = ctl_va(i);
        wr32(c + control_page::OUTCOME_OFFSET_BYTES as u64, outcome);
        // PAIR: none in this tree: no client here reads its outcome.
        fence(Ordering::Release);
        wr32(c + control_page::ACKNOWLEDGED_OFFSET_BYTES as u64, seq);
        last_seq[i] = seq;
    }
    Ok(())
}

/// Composite `damage` and put it on the screen. A client that has never committed contributes an
/// **empty** source, so it is not drawn: before anyone has painted, the screen is the background, not
/// whatever the surfaces happened to hold.
fn paint(n: usize, damage: Rect, committed: &[bool]) -> Result<(), Code> {
    let mut srcs: [&[u32]; compositor::MAXIMUM_WINDOWS] = [&[]; compositor::MAXIMUM_WINDOWS];
    for (i, s) in srcs.iter_mut().enumerate().take(n) {
        if committed[i] {
            *s = source(i);
        }
    }
    compositor::composite(screen(), &srcs[..n], n, damage);
    flush(damage)
}

user_mode_runtime::program_entry!(start);

fn start(windows: u64, focusable: u64, _arg2: u64) -> ! {
    let n = windows as usize;
    let focusable = focusable as usize;
    if n > SCENE.len() || n > compositor::MAXIMUM_WINDOWS || focusable > n {
        die(E_TOO_MANY_WINDOWS);
    }
    let mut input = Input {
        focus: 0,
        taken: 0,
        produced: [0; compositor::MAXIMUM_WINDOWS],
    };
    let mut last_seq = [0u32; compositor::MAXIMUM_WINDOWS];
    let mut committed = [false; compositor::MAXIMUM_WINDOWS];

    // The screen: one `PageFrame` capability naming the whole run (DECISIONS §102), mapped here
    // instead of arriving as `Spawn::maps` entries. Before `publish`/`paint`, both of which touch
    // `screen()`.
    if !map_page_frame(SCREEN_FRAME, SCREEN_VA, true, BUDGET) {
        die(E_SCREEN);
    }

    publish(n, input.focus);

    // **Paint the background once, over the whole screen.** Every frame after this is damage-only, so
    // without this pass the parts of the screen no window ever damages would keep whatever the frames
    // held at boot. A real compositor does the same thing for the same reason, and it is also the one
    // full-screen flush in the program's life. Nobody has committed, so no window is drawn: the screen
    // a spawner sees before its clients run is exactly the background, which is a picture a test can
    // predict rather than "whatever was in those frames".
    if paint(n, Rect::screen(), &committed).is_err() {
        die(E_FLUSH);
    }

    send(
        REPORT,
        compositor::status::COMP_UP,
        n as u64,
        input.focus as u64,
    );

    loop {
        // One wait point, and everything arrives here: a client's HELLO or COMMIT, and the input
        // source's ring. `receive_request`'s `delivered` is the kernel-minted one-shot Reply naming
        // the caller, which is how a reply reaches whoever rang without this program ever knowing
        // who that was. Anything else (a client's SEND_CAPABILITY; milestone 706 (a `CALL` server can tell
        // a Reply from a delegation)) gets no reply, and a delegated capability is deleted rather
        // than answered into.
        let req = receive_request(DOORBELL);
        // Both words, read before the reply capability is taken.
        let request = Request::decode(req.w0, req.w1);
        let reply_slot = req.delivered.into_reply();
        let (r0, r1) = match request {
            Ok(Request::VersionQuery) => {
                (ServedVersions::current_only(interface::VERSION).word(), 0)
            }
            Ok(Request::Hello) => (0, 0),
            Ok(Request::Commit) => {
                match serve_frame(n, focusable, &mut input, &mut last_seq, &mut committed) {
                    Ok(()) => (0, 0),
                    Err(code) => refusal(code),
                }
            }
            // `Request` is non-exhaustive: an operation a later `moho_abi` adds is one this
            // compositor does not serve.
            Ok(_) => refusal(Code::UnknownOperation),
            Err(error) => refusal(error.code()),
        };
        if let Some(to) = reply_slot {
            reply(to, r0, r1);
        }
    }
}

user_mode_runtime::panic_handler!();
