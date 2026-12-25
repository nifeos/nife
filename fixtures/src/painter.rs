//! **The client that draws** (milestone 29, the display ladder's rung one).
//!
//! This process paints a pattern into a framebuffer and asks for it to be shown. It holds:
//!
//! - slot 0, a **report** endpoint: its verdict goes to whoever spawned it;
//! - slot 1, a **display** endpoint (WRITE): it CALLs the driver here;
//! - slot 2, an **untyped**: the budget the page tables for its own mappings come out of;
//! - slot 3, the **surface**: one `PageFrame` capability naming the whole
//!   `display::SURFACE_PAGE_FRAMES`-page run (DECISIONS §102 (a Frame names a run of pages)), which
//!   it maps itself in one call (milestone 108 (the drivers move onto frame capabilities)).

//! # What it does not hold
//!
//! No `VirtualIo` capability, no interrupt, no device mapping, and no way to name a physical address;
//! it has never heard of virtio-gpu. The pixels are the only memory it shares, so a hostile version
//! can draw nonsense but cannot program a queue, ring a doorbell, or aim a device at a byte it does
//! not already own. That separation is what rung two (the compositor) is built on, and why this
//! trivial program is a separate binary rather than a function inside the driver.

//! # What it proves
//!
//! It paints [`painter_fixture::pixel`], a per-coordinate function rather than a fill, then flushes, then
//! **reads the whole surface back and digests it**. The digest and the index of the first wrong pixel
//! go to the report endpoint, where the kernel test compares them against a value it computed itself
//! from the same crate. So a pass means the pattern this process wrote is the pattern that was in the
//! frames the device read, byte for byte, and the driver agreed about it from its own address space.
//! See nifeos/record:notes/framebuffer-contract.md for what that does and does not prove about the screen.
//!
//! Name: ratified 2026-07-30 (calef, DECISIONS §39), among the names recorded there as always
//! right.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use driver_process_contract::display;
use moho_abi::graphics::{self, Dimensions, Operation, Rectangle};
use moho_abi::served_versions::ServedVersions;
use moho_abi::service_error::Code;
use painter_fixture::{NO_MISMATCH, PAINTED, first_mismatch, pixel};
use user_mode_runtime::mapped_window::MappedWindow;
use user_mode_runtime::{call, exit, send};

/// Capability slots, by convention with `kernel/src/user/display_service.rs`.
const REPORT: u64 = 0;
const DISPLAY: u64 = 1;
/// The untyped this program spends on the page tables the surface needs.
const BUDGET: u64 = 2;
/// The whole scanout, one `PageFrame` capability naming the `display::SURFACE_PAGE_FRAMES`-page run
/// (DECISIONS §102).
const SURFACE_FRAME: u64 = 3;

/// Where this program puts the surface. **Its choice, not the kernel's**: it holds the frames and
/// maps them (milestone 108).
const SURFACE_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0060_0000,
    ))
    .start()
    .get();

/// Failure codes, reported in a `0xDEAD_...` word so a failure names its step.
// Provisional names: E_DIMENSIONS, E_UNKNOWN_OPERATION, E_SECOND_WORD and E_VERSION.
const E_DIMENSIONS: u64 = 0x01;
const E_GEOMETRY: u64 = 0x02;
const E_FLUSH: u64 = 0x03;
const E_PARTIAL_FLUSH: u64 = 0x04;
/// A surface frame would not map: this program was handed the pixels it could not put anywhere.
const E_SURFACE: u64 = 0x05;
const E_UNKNOWN_OPERATION: u64 = 0x06;
const E_SECOND_WORD: u64 = 0x07;
const E_VERSION: u64 = 0x08;

// SAFETY: the `MAP` loop in `_start` maps `display::SURFACE_PAGE_FRAMES` frames
// (`display::SURFACE_BYTES` bytes) read/write at `SURFACE_VA` before any pixel is touched, shared
// only with the driver (milestone 139 round 4: this collapsed the two hand-rolled
// `read_volatile`/`write_volatile` functions below into one window construction, the same shape
// round 1's `MappedWindow` cluster used). Constructing a window touches no memory, so declaring it
// before the loop that maps the frames is fine; nothing reads or writes through it until after that
// loop succeeds.
const SURFACE: MappedWindow =
    unsafe { MappedWindow::new(SURFACE_VA, display::SURFACE_BYTES as u64) };

fn px_write(i: usize, v: u32) {
    SURFACE.write_volatile::<u32>((i * 4) as u64, v);
}

fn px_read(i: usize) -> u32 {
    SURFACE.read_volatile::<u32>((i * 4) as u64)
}

fn die(code: u64) -> ! {
    send(REPORT, 0xDEAD_0000_0000_0000 | code, 0, 0);
    // Exit so the kernel reaps this one-shot client rather than leaving it spinning on a run queue.
    exit();
}

user_mode_runtime::program_entry!(start);

fn start(_arg0: u64, _arg1: u64, _arg2: u64) -> ! {
    // **Put the surface in our own address space** (milestone 108). One `MAP` call for the whole
    // run (DECISIONS §102): the `PageFrame` capability at `SURFACE_FRAME` names all
    // `display::SURFACE_PAGE_FRAMES` pages, contiguous in physics and in virtual memory, so one
    // `MAP` maps all of them starting at `SURFACE_VA`.
    if !user_mode_runtime::map_page_frame(SURFACE_FRAME, SURFACE_VA, true, BUDGET) {
        die(E_SURFACE);
    }

    // Ask the driver how big the surface is, rather than only trusting the compile-time constants.
    // Rung two hands a client a surface it did not choose, so the runtime question is the one that
    // will still make sense then.
    let Ok(size_query) = graphics::bare(Operation::DIMENSIONS) else {
        die(E_DIMENSIONS)
    };
    let (r0, r1) = call(DISPLAY, size_query, 0);
    let Ok(dimensions) = Dimensions::decode(r0, r1) else {
        die(E_DIMENSIONS)
    };
    let (w, h) = (dimensions.width(), dimensions.height());
    if w != display::WIDTH || h != display::HEIGHT {
        die(E_GEOMETRY);
    }

    // Paint. Every pixel is a function of its coordinates, so no accident produces this buffer:
    // zeroed memory, a fill, a loop that never advanced, and a transposed or shifted write all fail
    // the digest below (crates/painter_fixture asserts exactly those properties on the host).
    for y in 0..h {
        for x in 0..w {
            px_write((y * w + x) as usize, pixel(x, y));
        }
    }

    // Show it. One whole-surface damage rectangle: the driver copies the pixels into the host
    // resource and puts that resource on the scanout, and does not reply until the device has
    // completed both.
    let Ok(whole) = Rectangle::new(0, 0, w, h) else {
        die(E_FLUSH)
    };
    let (r0, r1) = call(DISPLAY, graphics::flush(whole), 0);
    if graphics::acknowledged(r0, r1).is_err() {
        die(E_FLUSH);
    }

    // A rectangle that runs one pixel off the right edge must be **refused, not clamped**: a clamp
    // would hide a client's coordinate bug, and this client is the only thing that can check the
    // driver keeps that promise.
    let Ok(past_the_edge) = Rectangle::new(1, 0, w, h) else {
        die(E_PARTIAL_FLUSH)
    };
    if call(DISPLAY, graphics::flush(past_the_edge), 0) != graphics::refusal(Code::InvalidInput) {
        die(E_PARTIAL_FLUSH);
    }

    // The interface's other refusals, and the version it serves.
    if call(DISPLAY, 3 << moho_abi::OPERATION_SHIFT, 0) != graphics::refusal(Code::UnknownOperation)
    {
        die(E_UNKNOWN_OPERATION);
    }
    if call(DISPLAY, size_query, 1) != graphics::refusal(Code::InvalidInput) {
        die(E_SECOND_WORD);
    }
    let Ok(version_query) = graphics::bare(Operation::VERSION_QUERY) else {
        die(E_VERSION)
    };
    let served = ServedVersions::current_only(graphics::VERSION).word();
    if call(DISPLAY, version_query, 0) != (served, 0) {
        die(E_VERSION);
    }

    // Read the whole surface back and digest it. This is the client half of the pixel proof: the
    // bytes are read after the device consumed them, through this process's own mapping, and the
    // digest is position sensitive, so a surface that came back shifted, mirrored, truncated, or
    // stale cannot match.
    let digest = display::checksum(px_read);
    let mismatch = first_mismatch(px_read).map_or(NO_MISMATCH, |i| i as u64);
    send(REPORT, PAINTED, digest, mismatch);

    // One-shot: reported, so exit and be reaped rather than spin.
    exit();
}

user_mode_runtime::panic_handler!();
