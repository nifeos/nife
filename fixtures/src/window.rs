//! **A window: a client of the compositor** (milestone 33, the display ladder's rung two).
//!
//! One program, several roles, because the roles differ by one act each and sharing the honest path
//! is what makes an attack a fair test rather than a different program failing for its own reasons
//! (the same reason `gpu_driver` carries its own escape role).
//!
//! An honest window cannot name another client, another surface, or the screen. No request takes a
//! window id (the protocol has none), so there is nothing to forge, and its neighbours' pixels are
//! not in its address space, so there is nothing to reach. See nifeos/record:notes/compositor.md.

//! # What an honest window holds
//!
//! - slot 0, a **report** endpoint: its verdict goes to whoever spawned it;
//! - slot 1, the **doorbell** (WRITE): where it rings the compositor;
//! - slot 2, an **input** notification (READ), *only if it was granted one*, beside an input ring
//!   page. Holding them makes a client eligible for focus; without them nobody can send it a
//!   keystroke, and the kernel refuses its wait there with `NoSuchSlot`;
//! - a **control page** and a **surface**: its own geometry, its own damage rectangle, its own
//!   pixels.

//! # What the roles prove
//!
//! The probes ([`ROLE_PROBE_INPUT`], [`ROLE_PROBE_NEIGHBOR`], [`ROLE_PROBE_SCREEN`]) each reach
//! for what an honest window was not granted and are refused or killed; [`ROLE_CAPTURE`] is granted
//! the screen read-only and cannot deface it. Each role's constant says what it proves.
//!
//! Name: ratified 2026-07-30 (calef, DECISIONS §39), among the names recorded there as always
//! right.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use core::sync::atomic::{Ordering, fence};

use compositor::status;
use moho_abi::compositor::{Operation, acknowledged, bare, control_page, input_ring, window_list};
use user_mode_runtime::mapped_window::MappedWindow;
use user_mode_runtime::{call, exit, map_page_frame, notification_wait, send};

/// Capability slots, by convention with `kernel/src/user/compositor_service.rs`.
const REPORT: u64 = 0;
const DOORBELL: u64 = 1;
const INPUT: u64 = 2;
/// The screen, one `PageFrame` capability naming the whole run (DECISIONS §102). **[`ROLE_CAPTURE`]
/// only** (milestone 142): before the grid grew, the screen was a handful of `Spawn::maps` entries
/// like everything else here; at the grown scanout that would be hundreds of them, which does not
/// fit in the 1 KiB a spawn closure may capture (`kernel/src/thread.rs`'s own limit) let alone this
/// capability table. A capture client maps it itself, the same way `painter`/`display_terminal`
/// already do for rung one's own surface.
const SCREEN_FRAME: u64 = 3;
/// The untyped [`SCREEN_FRAME`]'s `MAP` draws its page tables from. **[`ROLE_CAPTURE`] only.**
const BUDGET: u64 = 4;

/// Where the kernel maps what this process is given. Must match `compositor_service`. **Every client
/// uses the same addresses**, which is the point: two clients' surfaces are the same virtual address
/// in different address spaces, so "the neighbor's surface" is not somewhere a client can reach by
/// guessing.
const CTL_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0060_0000,
    ))
    .start()
    .get();
const SURFACE_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0061_0000,
    ))
    .start()
    .get();
/// This client's input ring, mapped **only** for a focusable client. Above the largest surface,
/// four pages from `SURFACE_VA`.
const INPUT_RING_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0062_0000,
    ))
    .start()
    .get();
/// The screen and the window list, read-only, and **only** for a client granted them.
///
/// `SCREEN_VA` is 2 MiB-aligned (milestone 142 (a text display good enough that people use it
/// instead of a GUI), DECISIONS §102 (a Frame names a run of pages)), and `WLIST_VA` sits clear of
/// the 4 MiB the screen spans at 900 page frames, the scanout's first size: inside that span,
/// `PageFrame::MAP` would refuse the window list as already mapped. At 924x344 (311 page frames,
/// 1.25 MiB, the scanout since 2026-08-27) the screen fits one 2 MiB page-table window;
/// `compositor_service::MAP_BUDGET_PAGES`'s comment has the arithmetic.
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

/// Roles, as a bitmask in `arg0`. A plain window is 0.
const ROLE_INPUT: u64 = 1 << 0;
/// Wait on the input slot it was **not** granted. The refusal is `moho_abi::Error::NoSuchSlot`
/// (-1), "there is nothing there", which is what no-ambient-authority reads like from the inside:
/// not a permission error from a server that consulted a list.
const ROLE_PROBE_INPUT: u64 = 1 << 1;
/// Write at the address where its neighbor's pixels really do live, one page past its own grant.
/// The kernel hands it that address, so it is a perfectly informed attacker; it faults anyway,
/// because the boundary is the mapping and not the layout.
const ROLE_PROBE_NEIGHBOR: u64 = 1 << 2;
/// Read the composed screen. It drew into that screen and cannot see it: there is no ambient
/// display, and a screenshot is a capability.
const ROLE_PROBE_SCREEN: u64 = 1 << 3;
/// Granted a read-only mapping of the screen and the window list, so it *can* enumerate and
/// screenshot, and it reports a digest the kernel checks against the picture it computed itself.
/// Then it tries to write the screen and dies: a screenshot tool cannot deface what it can read.
const ROLE_CAPTURE: u64 = 1 << 4;
const ROLE_VICTIM: u64 = 1 << 5;
const ROLE_SMALL_DAMAGE: u64 = 1 << 6;
/// With [`ROLE_PROBE_NEIGHBOR`]: **read** the address instead of writing it (milestone 719 (compositor confinement claim 25)). A write
/// to a read-only page faults at the same address a write to an unmapped one does, so a
/// write-only probe cannot tell "not mapped" from "mapped read-only", and a read-only exposure of a
/// neighbor's pixels is the confidentiality breach.
const ROLE_PROBE_READ: u64 = 1 << 7;
/// Commit every damage rectangle in [`LIES`] (milestone 719), the compositor's one untrusted input.
const ROLE_LIE_DAMAGE: u64 = 1 << 8;
/// Forge the control page's magic, identity, geometry and bookkeeping after `HELLO`, then commit: the
/// eighth outsider pass's addition. The page is the client's to write (it is mapped read/write
/// here), and every field a confused deputy might re-trust is forged at once: the magic, the window,
/// the width, the height, the outcome, the acknowledged word and a sequence that jumps backwards and
/// then to `u32::MAX`.
const ROLE_FORGE_CTL: u64 = 1 << 9;

/// Damage rectangles no honest client sends: extreme origins and extents, including the pairs whose
/// `x + w` leaves `i32`. `(x, y, w, h)` as the control page carries them.
const LIES: [(i32, i32, u32, u32); 9] = [
    (i32::MAX, 0, 1, 1),
    (0, i32::MAX, 1, 1),
    (i32::MIN, i32::MIN, u32::MAX, u32::MAX),
    (-5, -5, 0x8000_0000, 0x8000_0000),
    (1, 1, 0x7fff_ffff, 0x7fff_ffff),
    (0, 0, u32::MAX, u32::MAX),
    (i32::MAX, i32::MAX, u32::MAX, u32::MAX),
    (0, 0, 0, 0),
    (-1, -1, 3, 3),
];

/// What a refusal report is about, in the second word of [`status::WIN_REFUSED`].
const WHAT_INPUT: u64 = 1;

/// Failure codes, in a `0xDEAD_...` word so a failure names its step.
const E_MAGIC: u64 = 0x01;
const E_GEOMETRY: u64 = 0x02;
const E_HELLO: u64 = 0x03;
const E_COMMIT: u64 = 0x04;
/// The spawner refused a report round trip. Defensive: the kernel-side test always replies 0, so this
/// firing means the scenario was wired differently than this role expects.
const E_REPORT: u64 = 0x05;
/// [`ROLE_CAPTURE`]'s own `PageFrame::MAP` of the screen was refused.
const E_SCREEN: u64 = 0x06;
/// The wait on the input notification was refused.
const E_INPUT: u64 = 0x07;

fn rd32(va: u64) -> u32 {
    // SAFETY: inside a page the kernel mapped into this process at spawn.
    unsafe { core::ptr::read_volatile(va as *const u32) }
}

fn wr32(va: u64, v: u32) {
    // SAFETY: as above, and the page is writable (the control page and the surface both are).
    unsafe { core::ptr::write_volatile(va as *mut u32, v) }
}

/// A page's magic, in one 8-byte load.
fn rd64(va: u64) -> u64 {
    // SAFETY: inside a page the kernel mapped into this process at spawn; every caller passes an
    // 8-byte aligned address.
    unsafe { core::ptr::read_volatile(va as *const u64) }
}

fn wr64(va: u64, v: u64) {
    // SAFETY: as above, and the control page is writable.
    unsafe { core::ptr::write_volatile(va as *mut u64, v) }
}

/// **Not a `const`, unlike `painter.rs`'s twin**: the compositor maps this client's surface at
/// `spawn_client` time to exactly `SCENE[i].frames()` pages (`kernel/src/user/compositor_service.rs`),
/// which differs per client and is not knowable at this program's compile time. The bound this
/// process itself can trust is `bytes`, the `w * h * 4` computed and checked against
/// `compositor::MAXIMUM_SURFACE_BYTES` in `_start` below (milestone 43, nifeos/record:notes/shared-page-audit.md
/// finding 4) before any pixel is painted, so the window is constructed there, once, right after
/// that check passes, and threaded to every `px_write`/`px_read` call rather than declared as a
/// file-level constant (milestone 139 round 4).
fn px_write(surface: &MappedWindow, i: usize, v: u32) {
    surface.write_volatile::<u32>((i * 4) as u64, v);
}

fn px_read(surface: &MappedWindow, i: usize) -> u32 {
    surface.read_volatile::<u32>((i * 4) as u64)
}

fn die(code: u64) -> ! {
    send(REPORT, 0xDEAD_0000_0000_0000 | code, 0, 0);
    exit();
}

/// Ring the doorbell. Content-free by design: the compositor learns what changed from our control
/// page, not from this message, because a shared endpoint's messages cannot be trusted. Says
/// whether the compositor acknowledged it.
fn ring(operation: Operation) -> bool {
    let Ok(word_0) = bare(operation) else {
        return false;
    };
    let (r0, r1) = call(DOORBELL, word_0, 0);
    acknowledged(r0, r1).is_ok()
}

/// [`ROLE_FORGE_CTL`]: forge the control page's magic, identity, geometry and bookkeeping and commit
/// after each forge, then restore the honest values and commit once more, and report how many rings
/// were answered.
fn forge_control_page(seq: &mut u32) {
    const MAGIC: u64 = CTL_VA + control_page::MAGIC_OFFSET_BYTES as u64;
    const WINDOW: u64 = CTL_VA + control_page::WINDOW_OFFSET_BYTES as u64;
    const WIDTH: u64 = CTL_VA + control_page::WIDTH_OFFSET_BYTES as u64;
    const HEIGHT: u64 = CTL_VA + control_page::HEIGHT_OFFSET_BYTES as u64;
    const OUTCOME: u64 = CTL_VA + control_page::OUTCOME_OFFSET_BYTES as u64;
    const ACKNOWLEDGED: u64 = CTL_VA + control_page::ACKNOWLEDGED_OFFSET_BYTES as u64;
    const SEQUENCE: u64 = CTL_VA + control_page::SEQUENCE_OFFSET_BYTES as u64;

    let (magic0, window0, w0, h0) = (rd64(MAGIC), rd32(WINDOW), rd32(WIDTH), rd32(HEIGHT));
    wr32(MAGIC, 0xDEAD_BEEF);
    wr32(MAGIC + 4, 0xDEAD_BEEF);
    wr32(WINDOW, 0xDEAD_BEEF);
    wr32(WIDTH, u32::MAX);
    wr32(HEIGHT, u32::MAX);
    wr32(OUTCOME, 0xFFFF_FFFF);
    wr32(ACKNOWLEDGED, 0xFFFF_FFFF);
    wr32(SEQUENCE, 0);
    commit(seq, compositor::Rect::new(0, 0, 4, 4));

    wr32(WIDTH, 0x7fff_ffff);
    wr32(SEQUENCE, u32::MAX);
    commit(seq, compositor::Rect::new(0, 0, 4, 4));

    wr64(MAGIC, magic0);
    wr32(WINDOW, window0);
    wr32(WIDTH, w0);
    wr32(HEIGHT, h0);
    wr32(OUTCOME, control_page::DAMAGE_WHOLE);
    commit(seq, compositor::Rect::new(0, 0, 4, 4));
    send(REPORT, status::WIN_FORGED, 3, 0);
}

/// Set our damage rectangle and bump our sequence, then commit. The compositor reads the rectangle as
/// untrusted input and clips it to our surface; the reply comes after the pixels are on the screen.
fn commit(seq: &mut u32, damage: compositor::Rect) {
    wr32(
        CTL_VA + control_page::DAMAGE_X_OFFSET_BYTES as u64,
        damage.x as u32,
    );
    wr32(
        CTL_VA + control_page::DAMAGE_Y_OFFSET_BYTES as u64,
        damage.y as u32,
    );
    wr32(
        CTL_VA + control_page::DAMAGE_WIDTH_OFFSET_BYTES as u64,
        damage.w,
    );
    wr32(
        CTL_VA + control_page::DAMAGE_HEIGHT_OFFSET_BYTES as u64,
        damage.h,
    );
    *seq += 1;
    // The sequence bump must be visible after the pixels and the rectangle it describes, or the
    // compositor could composite a frame we have not finished writing. A release fence, portable
    // across both ISAs, rather than arch-specific asm in a userspace program.
    //
    // PAIR: `serve_frame` in nifeos/display:compositor_program/src/main.rs, which reads the sequence and then the four damage
    // fields. Milestone 43's audit found that reader had no fence at all (finding 7), and **this is
    // the one publish in the subsystem the IPC rendezvous does not cover**: the doorbell is shared,
    // so `serve_frame` rescans *every* client's control page on any client's `COMMIT`, and only the
    // caller is blocked. A second window mid-`commit` on another core is read with nothing ordering
    // the compositor's own loads. See nifeos/record:notes/memory-ordering.md.
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    wr32(CTL_VA + control_page::SEQUENCE_OFFSET_BYTES as u64, *seq);
    if !ring(Operation::COMMIT) {
        die(E_COMMIT);
    }
}

user_mode_runtime::program_entry!(start);

fn start(role: u64, neighbor_va: u64, _arg2: u64) -> ! {
    // `HELLO` first, for one reason: its reply cannot arrive until the compositor is serving the
    // doorbell, and the compositor publishes every control page before it starts serving. So the
    // rendezvous *is* the synchronization, and no client polls for a valid control page.
    if !ring(Operation::HELLO) {
        die(E_HELLO);
    }

    // A capture client maps the screen itself, read-only, out of its own budget (milestone 142,
    // DECISIONS §102): one `PageFrame` capability naming the whole run, one `MAP` call. Every other
    // role has nothing granted at [`SCREEN_FRAME`], so this is a no-op there (`MAP` on an empty
    // slot's own irrelevance: the block never runs).
    if role & ROLE_CAPTURE != 0 && !map_page_frame(SCREEN_FRAME, SCREEN_VA, false, BUDGET) {
        die(E_SCREEN);
    }

    let (id, w, h, bytes) = read_validated_geometry();
    // SAFETY: the compositor's `spawn_client` mapped `bytes` bytes (this client's own `w * h * 4`,
    // published on the control page it just read and validated above) read/write at `SURFACE_VA`
    // before `HELLO`'s reply arrived (see `px_write`/`px_read`'s doc). Constructing the window
    // touches no memory.
    let surface = unsafe { MappedWindow::new(SURFACE_VA, bytes as u64) };

    // Paint. Every pixel is a function of the coordinates and of *which window we are*, so a surface
    // painted by the wrong client, at the wrong offset, or not at all is visibly wrong (nifeos/display:crates/compositor
    // asserts those properties on the host).
    for y in 0..h {
        for x in 0..w {
            px_write(
                &surface,
                (y * w + x) as usize,
                compositor::window_pixel(id, x, y),
            );
        }
    }

    let mut seq = 0u32;
    commit(&mut seq, compositor::Rect::new(0, 0, w, h));

    // Read our own surface back and digest it: the client-side witness that what we painted is what
    // is in the frames, taken after the compositor read them.
    let digest = compositor::surface_checksum(w, h, |i| px_read(&surface, i));

    // --- The refusal that needs no attack: ask for something we hold no capability for. ---
    if role & ROLE_PROBE_INPUT != 0 {
        // The slot is empty, so the kernel refuses and nothing happens.
        let r = notification_wait(INPUT);
        send(REPORT, status::WIN_REFUSED, r as u64, WHAT_INPUT);
    }

    if role & ROLE_VICTIM != 0 {
        // Report the digest and **wait**: the kernel replies once the attacker beside us has done its
        // worst, and we then re-read our own surface. A pattern that survives an attack is the witness
        // that matters, and taking it from inside the victim's own address space is what makes it a
        // witness rather than an inference.
        let (r0, _) = call(REPORT, status::WIN_PAINTED, digest);
        if r0 as i64 != 0 {
            die(E_REPORT);
        }
        let after = compositor::surface_checksum(w, h, |i| px_read(&surface, i));
        send(REPORT, status::WIN_INTACT, after, digest);
        exit();
    }

    send(REPORT, status::WIN_PAINTED, digest, id as u64);

    if role & ROLE_CAPTURE != 0 {
        // We hold a read-only mapping of the screen and of the window list. That mapping IS the
        // screenshot capability and the enumeration capability; there is no verb for either, which is
        // why this block calls nothing and asks nobody. After our own commit, so what we see includes
        // our own window and is a complete screen rather than a half-composed one.
        let shot = compositor::surface_checksum(compositor::SCREEN_W, compositor::SCREEN_H, |i| {
            // SAFETY: inside the read-only screen mapping the kernel gave this role.
            unsafe { core::ptr::read_volatile((SCREEN_VA + (i * 4) as u64) as *const u32) }
        });
        if rd64(WLIST_VA + window_list::MAGIC_OFFSET_BYTES as u64)
            != u64::from_le_bytes(window_list::MAGIC)
        {
            die(E_MAGIC);
        }
        // PAIR: the release fence before the list's magic in `publish` (nifeos/display:compositor_program/src/main.rs).
        fence(Ordering::Acquire);
        let count = rd32(WLIST_VA + window_list::COUNT_OFFSET_BYTES as u64);
        let focused = rd32(WLIST_VA + window_list::FOCUSED_OFFSET_BYTES as u64);
        send(
            REPORT,
            status::WIN_CAPTURED,
            shot,
            focused as u64 | ((count as u64) << 32),
        );
    }

    if role & ROLE_SMALL_DAMAGE != 0 {
        // A second frame with a *small* damage rectangle, to prove a one-window redraw does not cost a
        // whole screen. The kernel poisons the screen outside this rectangle between the two commits;
        // the poison must survive.
        let (r0, _) = call(REPORT, status::WIN_PAINTED, digest);
        if r0 as i64 != 0 {
            die(E_REPORT);
        }
        commit(&mut seq, compositor::SMALL_DAMAGE);
        send(REPORT, status::WIN_PAINTED, digest, seq as u64);
    }

    // --- The probes that are expected to be fatal. Reported first, so a test knows the attempt
    // happened even though nothing can report afterwards. ---
    if role & ROLE_LIE_DAMAGE != 0 {
        for &(x, y, w, h) in LIES.iter() {
            commit(&mut seq, compositor::Rect::new(x, y, w, h));
        }
        send(REPORT, status::WIN_LIED, LIES.len() as u64, 0);
    }

    if role & ROLE_FORGE_CTL != 0 {
        forge_control_page(&mut seq);
    }

    if role & ROLE_PROBE_NEIGHBOR != 0 {
        send(REPORT, status::WIN_PROBING, neighbor_va, 0);
        // SAFETY: deliberately not safe. This is the milestone's central claim under test: the
        // address is where a neighbor's pixels physically are, one page past our own grant, and it is
        // not mapped here. The store must fault. If it does not, the report below fires and the test
        // fails loudly rather than passing quietly. With [`ROLE_PROBE_READ`] the access is a load
        // instead, which is the half a read-only mapping would not stop.
        if role & ROLE_PROBE_READ == 0 {
            // SAFETY: deliberately not safe; see above. The store must fault.
            unsafe { core::ptr::write_volatile(neighbor_va as *mut u32, 0xBAD0_BAD0) };
        }
        // SAFETY: as above; only reached if the write did not fault, which is a broken system.
        let seen = unsafe { core::ptr::read_volatile(neighbor_va as *const u32) };
        send(REPORT, status::WIN_ESCAPED, neighbor_va, seen as u64);
    }

    if role & ROLE_PROBE_SCREEN != 0 {
        // Ask for the screen the way a capture client would (milestone 719). With nothing granted at
        // `SCREEN_FRAME` this is refused and the read below faults on an unmapped address; if the
        // spawner leaked the capability it succeeds and the read below returns a pixel, which is the
        // only way the test can see a grant, since a grant alone maps nothing.
        let _ = map_page_frame(SCREEN_FRAME, SCREEN_VA, false, BUDGET);
        send(REPORT, status::WIN_PROBING, SCREEN_VA, 0);
        // SAFETY: deliberately not safe. We painted into this screen and we are not mapped to read it.
        let seen = unsafe { core::ptr::read_volatile(SCREEN_VA as *const u32) };
        send(REPORT, status::WIN_ESCAPED, SCREEN_VA, seen as u64);
    }

    if role & ROLE_CAPTURE != 0 {
        // The screen mapping is read-only, so a screenshot tool cannot deface the screen. Last,
        // because it is fatal.
        send(REPORT, status::WIN_PROBING, SCREEN_VA, 1);
        // SAFETY: deliberately not safe; a write to a read-only mapping must fault.
        unsafe { core::ptr::write_volatile(SCREEN_VA as *mut u32, 0xBAD0_BAD0) };
        send(REPORT, status::WIN_ESCAPED, SCREEN_VA, 1);
    }

    if role & ROLE_INPUT != 0 {
        report_every_keystroke();
    }

    exit();
}

/// Read this window's id and size off its control page, and refuse a size larger than the
/// contract allows. Returns the id, the width and height, and the surface's size in bytes.
fn read_validated_geometry() -> (u32, u32, u32, u32) {
    if rd64(CTL_VA + control_page::MAGIC_OFFSET_BYTES as u64)
        != u64::from_le_bytes(control_page::MAGIC)
    {
        die(E_MAGIC);
    }
    // PAIR: the release fence before the magic in `publish` (nifeos/display:compositor_program/src/main.rs).
    fence(Ordering::Acquire);
    let id = rd32(CTL_VA + control_page::WINDOW_OFFSET_BYTES as u64);
    let w = rd32(CTL_VA + control_page::WIDTH_OFFSET_BYTES as u64);
    let h = rd32(CTL_VA + control_page::HEIGHT_OFFSET_BYTES as u64);
    // Told rather than assumed, because the compositor chooses the size; still bounded by the
    // largest surface the contract allows, since a larger claim describes memory we were not
    // granted. Checked arithmetic: `w * h * 4` in `u32` wraps, and `w = h = 0x10000` multiplies to
    // exactly 0, which would pass the bound and let the paint loop write 2^32 pixels past a
    // two-frame surface (milestone 43 (a second security audit), nifeos/record:notes/shared-page-audit.md finding
    // 4). `display_terminal.rs` validates the same geometry by division.
    let bytes = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .unwrap_or(u32::MAX);
    if w == 0 || h == 0 || bytes > compositor::MAXIMUM_SURFACE_BYTES {
        die(E_GEOMETRY);
    }
    (id, w, h, bytes)
}

/// Wait on the [`INPUT`] notification, take every byte waiting in the input ring, and report each,
/// forever.
fn report_every_keystroke() -> ! {
    // Focus routing: we hold an input notification and ring, so keystrokes can reach us. A client
    // without them cannot be sent one, however the compositor feels about it.
    let mut count = 0u64;
    // Our consumed count of the ring.
    let mut taken = 0u32;
    loop {
        // We look at the ring only after a wait returns: a signal sent early is kept in the word.
        if notification_wait(INPUT) < 0 {
            die(E_INPUT);
        }
        let produced = rd32(INPUT_RING_VIRTUAL_ADDRESS + input_ring::PRODUCED_OFFSET_BYTES as u64);
        // PAIR: the release fence in `deliver` in nifeos/display:compositor_program/src/main.rs.
        fence(Ordering::Acquire);
        let (first, waiting) = input_ring::unread(taken, produced);
        for k in 0..waiting {
            let at = INPUT_RING_VIRTUAL_ADDRESS
                + input_ring::byte_offset_bytes(first.wrapping_add(k)) as u64;
            // SAFETY: inside the ring page the spawner mapped for a focusable client.
            let byte = unsafe { core::ptr::read_volatile(at as *const u8) };
            count += 1;
            send(REPORT, status::WIN_INPUT, byte as u64, count);
        }
        taken = first.wrapping_add(waiting);
        // PAIR: the acquire fence in `deliver` in nifeos/display:compositor_program/src/main.rs.
        fence(Ordering::Release);
        wr32(
            INPUT_RING_VIRTUAL_ADDRESS + input_ring::CONSUMED_OFFSET_BYTES as u64,
            taken,
        );
    }
}

user_mode_runtime::panic_handler!();
