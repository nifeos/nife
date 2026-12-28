//! The display terminal: the terminal contract's IPC half (nifeos/record:notes/terminal-contract.md) served
//! against a grid and a font, on a screen it does not own (milestone 29 (a display terminal)).
//!
//! One binary, two wirings chosen by `arg0`, neither holding a device: [`MODE_DISPLAY`] holds rung
//! one's display endpoint and the scanout (`painter`'s authority) and presents with `FLUSH`;
//! [`MODE_WINDOW`] holds rung two's doorbell and one window's control page and surface (`window`'s).
//! Its whole world is a report endpoint, one to present through, the one it serves (slot 2), an
//! application's output page and its own pixels: no device, interrupt, DMA authority, physical
//! address, or way to name another client's anything. With a control endpoint it can be replaced
//! live, by `video_terminal::component`'s `OPERATION_QUIESCE`/`START_ABSORB` exchange, and it takes
//! the quiesce only on its supervisor's `moho_abi::terminal::Badge::SUPERVISOR` copy.

//! # One wait point: the served endpoint and the input ring
//!
//! With one wait point (§33 (the compositor's authority is memory, not messages)), output and
//! keystrokes end the same receive. An application `CALL`s the served endpoint. In [`MODE_WINDOW`]
//! the compositor writes keystrokes into an `input_ring` page it shares with this process alone and
//! signals a notification that the spawner binds to this thread; this process holds no capability
//! for it (`moho_abi::compositor`, "Input"). The compositor never calls this process, so every
//! present in [`MODE_WINDOW`] rings the doorbell. In [`MODE_DISPLAY`] the input driver sends
//! `Operation::BYTES` on the served endpoint. An application that holds the endpoint can send its
//! own terminal a key that way and gains nothing. See
//! nifeos/record:notes/glyphs/terminal-and-proof.md.
//!
//! Name: ratified 2026-08-01 (calef, milestone 63), replacing `vterm`. Refused `vterm` (an
//! abbreviation), `text_console` (`console` is already a program) and `video_terminal` for the
//! program (the crate is named for the protocol it implements and this program for its role, next
//! to `gpu_driver`, the virtio-gpu driver it is a client of, so the display ladder reads straight from
//! the filenames).

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use core::sync::atomic::{Ordering, fence};

use driver_process_contract::compositor_input::TERMINAL_RING_KIND;
use moho_abi::compositor::{acknowledged, bare, control_page, input_ring};
use moho_abi::graphics::{self, Dimensions, Operation, Rectangle};
use moho_abi::service_error::Code;
use moho_abi::terminal as proto;
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::{
    Delivered, Received, call, receive_capability_message, receive_request, reply, send,
};
use video_terminal::status::{MODE_DISPLAY, MODE_WINDOW};
use video_terminal::{component, handoff};

/// Capability slots, from `video_terminal::component`, which every builder reads too.
const REPORT: u64 = component::REPORT;
/// The endpoint this terminal presents through: the display driver in [`MODE_DISPLAY`], the
/// compositor's doorbell in [`MODE_WINDOW`].
const PRESENT: u64 = component::PRESENT;
/// The endpoint it serves. **One**, for both classes of sender; see the module note.
const TERM: u64 = component::TERM;
/// The untyped it spends on the page tables its own mappings need. [`MODE_DISPLAY`] only; see the
/// note on [`SURFACE_FRAME`].
const BUDGET: u64 = component::BUDGET;
/// The whole scanout, one `PageFrame` capability naming the run the surface lives in (on
/// virtio-gpu the `SURFACE_PAGE_FRAMES`-page run; on a firmware screen whatever covers it)
/// (DECISIONS §102), then one more slot for [`OUT_VA`]'s page. **[`MODE_DISPLAY`] only**
/// (milestone 108).
///
/// In [`MODE_WINDOW`] the surface, the output page and the control page arrive as spawn-time
/// mappings from `compositor_service` instead, which is why the `MAP` calls below are inside the
/// `MODE_DISPLAY` arm.
const SURFACE_FRAME: u64 = component::SURFACE;
const OUT_PAGE_FRAME: u64 = component::OUT;
const _: () = assert!(OUT_PAGE_FRAME == SURFACE_FRAME + 1);

/// Where the scanout goes. In [`MODE_DISPLAY`] this process holds the frames and picks the address;
/// in [`MODE_WINDOW`] the compositor's wiring maps it here.
///
/// The scanout run is up to 900 page frames (4 MiB from `SURFACE_VA`, DECISIONS §102 (a Frame
/// names a run of pages)), so
/// `OUT_VA` and `CTL_VA` sit clear of it; one inside it would be refused by `PageFrame::MAP` as
/// already mapped. The 2 MiB alignment keeps the run in as few page-table windows as possible
/// (`display_service::MAP_BUDGET_PAGES`'s comment has the arithmetic).
const SURFACE_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0060_0000,
    ))
    .start()
    .get();
/// The page an application writes the bytes of an `Operation::WRITE` into. The terminal contract's
/// "control by message, bulk by shared page" split (DECISIONS §10 (process model: capability-based, microkernel. Untyped memory deferred.)), the same one `moho_abi::file_system` makes.
const OUT_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0a00_0000,
    ))
    .start()
    .get();
/// The compositor's per-client control page. [`MODE_WINDOW`] only.
const CTL_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0a01_0000,
    ))
    .start()
    .get();

// SAFETY: the spawner of a [`MODE_WINDOW`] terminal (`compositor_service`) lists this window on
// the startup page and maps its page read/write before `_start` runs. Only that mode reads it.
static INPUT_RING: StartupWindow = unsafe { StartupWindow::new(TERMINAL_RING_KIND, PAGE_BYTES) };

/// Failure codes, in a `0xDEAD_...` word so a failure names its step rather than hanging.
// Provisional name: E_DIMENSIONS.
const E_DIMENSIONS: u64 = 0x01;
const E_GEOMETRY: u64 = 0x02;
const E_PRESENT: u64 = 0x03;
const E_HELLO: u64 = 0x04;
const E_MAGIC: u64 = 0x05;
const E_MODE: u64 = 0x06;
/// A frame this process holds would not map. [`MODE_DISPLAY`] only.
const E_SURFACE: u64 = 0x07;

/// **The grid lives in a `static`, not on the stack.** A user process here gets one 4 KiB page of
/// stack (`kernel/src/user.rs`, `USER_STACK_VA`), and a `Vt` is hundreds of KiB.
/// `video_terminal::Vt::new` is `const` precisely so this can be a `static`. It is `.data`, not
/// `.bss`: a blank cell is not zero bytes, so the grid's 177 pages are in the image file (a 900 KB
/// image, measured 2026-10-19 UTC).
static mut TERMINAL: video_terminal::Vt = video_terminal::Vt::new(1, 1);

/// The one terminal this process owns.
///
/// # Safety
/// This process has exactly one thread and cannot be given a second: it is built without its own
/// process, so nothing holds the `BIND` that adds a thread to it (milestone 812
/// (`std::thread::spawn` runs real threads in one address space)). So there is no second reference
/// and no aliasing question.
fn term() -> &'static mut video_terminal::Vt {
    // A raw pointer first, then one dereference: taking `&mut TERMINAL` directly is what
    // `static_mut_refs` exists to refuse, and it refuses it for a real reason (a second reference
    // would be undefined behaviour, not merely untidy).
    let p = &raw mut TERMINAL;
    // SAFETY: see above; single-threaded by construction, so `p` is the only route to it.
    unsafe { &mut *p }
}

fn rd32(va: u64) -> u32 {
    // SAFETY: inside a page the kernel mapped into this process at spawn.
    unsafe { core::ptr::read_volatile(va as *const u32) }
}

fn wr32(va: u64, v: u32) {
    // SAFETY: as above, and the page is writable.
    unsafe { core::ptr::write_volatile(va as *mut u32, v) }
}

fn out_byte(i: usize) -> u8 {
    // SAFETY: `i` is below FRAME_BYTES, inside the application's output page.
    unsafe { core::ptr::read_volatile((OUT_VA + i as u64) as *const u8) }
}

fn die(code: u64) -> ! {
    send(REPORT, 0xDEAD_0000_0000_0000 | code, 0, 0);
    user_mode_runtime::exit();
}

/// **Paint a rectangle of the surface** from the engine's picture.
///
/// `stride` is the surface's bytes per row, which differs between the two wirings (the scanout's in
/// [`MODE_DISPLAY`], the window's in [`MODE_WINDOW`]) and therefore follows from the width each
/// is told. Ordinarily only the damaged rectangle is passed: everything outside it is already
/// correct, and
/// repainting it would make the damage rectangle a decoration rather than a saving. The exception
/// is the first frame, which paints the whole surface; see [`Wiring::present`].
fn paint(
    surface: &MappedWindow,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    stride: u32,
) -> (u32, u32, u32, u32) {
    let t = term();
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let off = (y * stride) as u64 + (x * 4) as u64;
            // The rectangle is either the engine's damage or the whole surface this process asked
            // the geometry of, and `Vt::pixel` is defined outside its own grid (it is the default
            // background), which is what makes the second case safe as well as correct.
            surface.write_volatile::<u32>(off, t.pixel(x, y));
        }
    }
    (x0, y0, w, h)
}

/// **Move the picture up `px` pixel rows without rendering anything**: the pixel half of a scroll
/// (`video_terminal::Damage`'s invariant).
///
/// Re-rendering unchanged rows through `Vt::pixel` (a divide, a cell fetch, a glyph lookup and a
/// blend for each of the 1120x624 scanout's 698,880 pixels, at ~3.5x per store under TCG) would be
/// most of the `x86_64` swish leg's time (`nifeos/record:notes/benchmarks/icount-tick-scales.md`). So this moves
/// the bytes with one bounds-checked [`MappedWindow::copy_within`], not a checked access per word
/// (about 250 ms a scroll on riscv64 at opt-level 0). Packed rows (`w * 4 == stride`) move as one
/// block; a window narrower than its stride moves row by row.
fn scroll_surface(surface: &MappedWindow, stride: u32, w: u32, h: u32, px: u32) {
    let (stride, row, moved) = (stride as u64, w as u64 * 4, (h - px) as u64);
    let from = px as u64 * stride;
    if row == stride {
        surface.copy_within(from, 0, moved * stride);
        return;
    }
    // Destination rows run top-down and are always above their sources, so nothing is overwritten
    // before it is read.
    for y in 0..moved {
        surface.copy_within(from + y * stride, y * stride, row);
    }
}

/// A whole terminal's worth of state that the two wirings differ on. Small, and gathered here so the
/// serving loop below reads the same in both.
struct Wiring {
    mode: u64,
    stride: u32,
    /// [`MODE_WINDOW`]: damage this process has published but not seen composited yet, unioned so a
    /// second update before the compositor's next scan does not lose the first.
    pending: Option<video_terminal::CellRect>,
    /// Counts consecutive refused `COMMIT`s in [`MODE_WINDOW`], and resets when a `COMMIT` is
    /// acknowledged. The first refusal keeps the process running with its damage in `pending`; a
    /// second in a row exits with `E_PRESENT`.
    refused_commits: u8,
    seq: u32,
    /// The surface's size in pixels, which is **not** always a whole number of character cells.
    /// 128 is not a multiple of 7, so a full-scanout terminal owns 18 columns and leaves two
    /// pixels on the right that no cell covers. See [`Wiring::present`].
    surface: (u32, u32),
    /// The bounds-checked window onto the surface frames, sized to this wiring's own geometry
    /// (milestone 139 round 4; see the `SAFETY` comment where `_start` constructs it).
    window: MappedWindow,
    /// Has the whole surface been painted once? Until it has, the strip outside the grid holds
    /// whatever the frames held at boot.
    painted_all: bool,
}

impl Wiring {
    /// **Take every byte waiting in the input ring, feed each to the engine, and present once**, by
    /// the reader's rule of `moho_abi::compositor::input_ring`. `taken` is this process's consumed
    /// count. Only a [`MODE_WINDOW`] spawner lists the ring and binds the notification, so in the
    /// other mode this does nothing.
    fn take_input(&mut self, taken: &mut u32) {
        if self.mode != MODE_WINDOW {
            return;
        }
        let ring = INPUT_RING.virtual_address();
        let produced = rd32(ring + input_ring::PRODUCED_OFFSET_BYTES as u64);
        // PAIR: the release fence in `deliver` in nifeos/display:compositor_program/src/main.rs.
        fence(Ordering::Acquire);
        let (first, count) = input_ring::unread(*taken, produced);
        for k in 0..count {
            let at = ring + input_ring::byte_offset_bytes(first.wrapping_add(k)) as u64;
            // SAFETY: inside the ring page, which the kernel mapped read/write.
            let byte = unsafe { core::ptr::read_volatile(at as *const u8) };
            term().feed(&[byte]);
        }
        *taken = first.wrapping_add(count);
        // PAIR: the acquire fence in `deliver` in nifeos/display:compositor_program/src/main.rs.
        fence(Ordering::Release);
        wr32(ring + input_ring::CONSUMED_OFFSET_BYTES as u64, *taken);
        self.present();
    }

    /// **Put whatever changed on the screen.**
    ///
    /// `MODE_DISPLAY` calls rung one's `FLUSH(rect)` on the display endpoint; `MODE_WINDOW` writes
    /// the rectangle into its control page, bumps its sequence, and rings `COMMIT`. A scroll moves
    /// pixels with [`scroll_surface`] and renders only the reported rectangle, then hands onward
    /// the whole surface, because every row on the screen moved.
    ///
    /// In [`MODE_WINDOW`], a refused `COMMIT` keeps the process running with its damage in
    /// `pending`; a second in a row exits with `E_PRESENT`.
    fn present(&mut self) {
        let Some(damage) = term().take_damage() else {
            return;
        };
        // For the control page in [`MODE_WINDOW`], a scroll is whole-grid damage in the old
        // vocabulary: the compositor re-scans whatever rectangle is named, and after a move that
        // rectangle has to be everything.
        let cells = damage.repaint_rect(term().cols(), term().rows());
        // **The first frame paints the whole surface, not just the grid.** Pixels outside every
        // cell (two columns of them on a 128-pixel scanout) are never damaged, so they would keep
        // whatever the frame held at boot. The grid never writes there, so once is enough.
        let (x, y, w, h) = if !self.painted_all {
            self.painted_all = true;
            paint(
                &self.window,
                0,
                0,
                self.surface.0,
                self.surface.1,
                self.stride,
            )
        } else if damage.scrolled > 0 {
            scroll_surface(
                &self.window,
                self.stride,
                self.surface.0,
                self.surface.1,
                damage.scrolled * video_terminal::CELL_H,
            );
            let (x, y, w, h) = damage.rect.to_pixels();
            paint(&self.window, x, y, w, h, self.stride);
            // Every row on the screen moved, whatever was rendered.
            (0, 0, self.surface.0, self.surface.1)
        } else {
            let (x, y, w, h) = damage.rect.to_pixels();
            paint(&self.window, x, y, w, h, self.stride)
        };

        // The pixels must be visible to whoever reads them next: another address space, and through
        // it a device. A release fence is the portable way to say so (`dmb ish` on aarch64, `fence`
        // on RISC-V), and it belongs in this userspace program rather than in arch code (rule 1).
        //
        // PAIR: whichever of the two paths below runs. `MODE_DISPLAY` pairs with `barrier()` in
        // components/src/gpu_driver.rs, the same as the compositor's `flush`; `MODE_WINDOW` pairs with
        // `serve_frame` in nifeos/display:compositor_program/src/main.rs. Both are also ordered by the `call` each path
        // makes.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);

        if self.mode == MODE_DISPLAY {
            let Ok(rectangle) = Rectangle::new(x, y, w, h) else {
                die(E_PRESENT)
            };
            let (r0, r1) = call(PRESENT, graphics::flush(rectangle), 0);
            if graphics::acknowledged(r0, r1).is_err() {
                // The driver refuses a rectangle outside the surface rather than clamping it, so
                // this is our arithmetic being wrong. Fail loudly.
                die(E_PRESENT);
            }
            return;
        }

        // MODE_WINDOW. The compositor publishes the sequence it has composited, so damage that has
        // not been acknowledged is carried forward rather than overwritten.
        if rd32(CTL_VA + control_page::ACKNOWLEDGED_OFFSET_BYTES as u64) == self.seq {
            self.pending = None;
        }
        let d = match self.pending {
            Some(p) => p.union(cells),
            None => cells,
        };
        self.pending = Some(d);
        // The whole surface is published until a frame has been acknowledged, so a refused first
        // frame's strip outside the grid is published again; afterwards the published rectangle is
        // the damage.
        let (x, y, w, h) = if rd32(CTL_VA + control_page::ACKNOWLEDGED_OFFSET_BYTES as u64) == 0 {
            (0, 0, self.surface.0, self.surface.1)
        } else {
            d.to_pixels()
        };
        wr32(CTL_VA + control_page::DAMAGE_X_OFFSET_BYTES as u64, x);
        wr32(CTL_VA + control_page::DAMAGE_Y_OFFSET_BYTES as u64, y);
        wr32(CTL_VA + control_page::DAMAGE_WIDTH_OFFSET_BYTES as u64, w);
        wr32(CTL_VA + control_page::DAMAGE_HEIGHT_OFFSET_BYTES as u64, h);
        self.seq += 1;
        // The sequence must become visible after the pixels and the rectangle that describes them,
        // or the compositor could composite a frame we have not finished writing.
        //
        // PAIR: `serve_frame` in nifeos/display:compositor_program/src/main.rs, which milestone 43's audit found had no
        // fence (finding 7). The `COMMIT` below orders this against the frame it asks for. The
        // reader's fence is load-bearing for a *second* window committing while `serve_frame`
        // rescans every client's page; see the note in fixtures/src/window.rs and
        // nifeos/record:notes/memory-ordering.md.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        wr32(
            CTL_VA + control_page::SEQUENCE_OFFSET_BYTES as u64,
            self.seq,
        );
        if ring_doorbell(moho_abi::compositor::Operation::COMMIT) {
            self.refused_commits = 0;
        } else if self.refused_commits == 0 {
            self.refused_commits = 1;
        } else {
            die(E_PRESENT);
        }
    }
}

/// Ring the compositor's doorbell with `operation`, and say whether it was acknowledged.
/// [`MODE_WINDOW`] only.
fn ring_doorbell(operation: moho_abi::compositor::Operation) -> bool {
    let Ok(word_0) = bare(operation) else {
        return false;
    };
    let (r0, r1) = call(PRESENT, word_0, 0);
    acknowledged(r0, r1).is_ok()
}

/// **The handoff run, as this instance holds it** (milestone 23's `display_terminal` swap). It
/// comes from the machine's swap reserve, so it is never mapped at build: a supervisor sends it
/// with `Control::HANDOFF` (`video_terminal::component`'s module note has the exchange).
struct HandoffRun {
    /// A run is mapped at `HANDOFF_ADDRESS`. True from the message that brought it until the reserve it
    /// came from is destroyed, which unmaps it from under this flag: the supervisor sends a plain
    /// `Control::HANDOFF` only within the swap that sent the run, so the flag is never read stale.
    mapped: bool,
}

impl HandoffRun {
    /// The run, read or written whole: all `HANDOFF_PAGES` of it, not this build's
    /// `HANDOFF_BYTES`, because a predecessor's layout may run longer than this build's longest.
    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: called only while `mapped`, which means a run of `HANDOFF_PAGES` frames is
        // mapped read/write at `HANDOFF_ADDRESS` in this address space, mapped by `take` below from a
        // capability the supervisor sent. This process has one thread, and `&mut self` makes this
        // the only reference.
        unsafe {
            core::slice::from_raw_parts_mut(
                component::HANDOFF_ADDRESS as *mut u8,
                (video_terminal::handoff::HANDOFF_PAGES * moho_abi::layout::PAGE_BYTES) as usize,
            )
        }
    }

    /// Map the run a `Control::HANDOFF` carried, or keep the one already mapped. `false` when no run
    /// came and none is mapped, or it would not map.
    fn take(&mut self, delivered: Delivered) -> bool {
        match delivered {
            Delivered::Delegation(run) => {
                // The capability stays in its slot: an instance is handed at most two runs in its
                // life, the one it absorbs and the one it writes, and each goes stale when its
                // reserve is destroyed.
                self.mapped = user_mode_runtime::map_page_frame(
                    run,
                    component::HANDOFF_ADDRESS,
                    true,
                    BUDGET,
                );
                self.mapped
            }
            Delivered::Nothing => self.mapped,
            Delivered::Reply(_) => false,
        }
    }

    /// **Started with `START_ABSORB`: become the incumbent.** Before the first paint, so nothing
    /// of the blank grid ever reaches the screen. A refusal is said and this instance leaves; the
    /// supervisor collects it and resumes the incumbent.
    fn absorb(&mut self) {
        let req = receive_request(component::CONTROL);
        let verdict = if proto::Control::from(req.w0) == proto::Control::HANDOFF
            && self.take(req.delivered)
        {
            term().absorb_handoff(self.bytes())
        } else {
            Err(handoff::Refusal::NoBlob)
        };
        match verdict {
            Ok(()) => {
                send(
                    component::SUPERVISOR,
                    u64::from(proto::Note::ABSORBED),
                    0,
                    0,
                );
            }
            Err(refusal) => {
                // `moho_abi::terminal::Note::NOT_ABSORBED`'s codes: 0 no blob, 1 malformed (a grid
                // of another shape is one: its cells would land on the wrong rows), otherwise the
                // layout found.
                let code = match refusal {
                    handoff::Refusal::NoBlob => 0,
                    handoff::Refusal::Geometry | handoff::Refusal::Malformed => 1,
                    handoff::Refusal::Layout(l) => u64::from(l),
                };
                send(
                    component::SUPERVISOR,
                    u64::from(proto::Note::NOT_ABSORBED),
                    code,
                    0,
                );
                user_mode_runtime::exit();
            }
        }
    }

    /// **Quiesced: wait for the supervisor's word.** Write the blob when the run comes, go back to
    /// serving on `Control::RESUME`, leave on `Control::QUIT`. Anything else on the control endpoint is
    /// ignored: only the supervisor holds it.
    fn quiesced(&mut self) {
        loop {
            let req = receive_request(component::CONTROL);
            match proto::Control::from(req.w0) {
                proto::Control::HANDOFF => {
                    let written = if self.take(req.delivered) {
                        term().write_handoff(self.bytes())
                    } else {
                        None
                    };
                    let (note, len) = match written {
                        Some(len) => (proto::Note::WRITTEN, len as u64),
                        None => (proto::Note::NOT_WRITTEN, 0),
                    };
                    send(component::SUPERVISOR, u64::from(note), len, 0);
                }
                proto::Control::RESUME => return,
                proto::Control::QUIT => user_mode_runtime::exit(),
                _ => {}
            }
        }
    }
}

/// Map the surface (in [`MODE_DISPLAY`]) and learn its size from whoever owns the screen.
fn negotiate_geometry(mode: u64) -> Dimensions {
    // **The geometry is asked for, never assumed**, in both wirings. Rung one added `DIMENSIONS` for this
    // and rung two publishes a control page for it, and the reason is the same in both: the process
    // that owns the screen decides how big a surface is, and a client that guessed would paint the
    // wrong shape the first time anything changed.
    match mode {
        MODE_DISPLAY => {
            // The scanout and the application's output page are `PageFrame`s this process holds, and it
            // maps them itself out of its own budget (milestone 108 (the drivers move onto frame
            // capabilities)). Before the `DIMENSIONS` call, because a terminal with nowhere to paint
            // has no use for the geometry. One `MAP` call for the whole scanout run (DECISIONS §102),
            // not one per page.
            if !user_mode_runtime::map_page_frame(SURFACE_FRAME, SURFACE_VA, true, BUDGET) {
                die(E_SURFACE);
            }
            if !user_mode_runtime::map_page_frame(OUT_PAGE_FRAME, OUT_VA, true, BUDGET) {
                die(E_SURFACE);
            }
            let Ok(size_query) = graphics::bare(Operation::DIMENSIONS) else {
                die(E_DIMENSIONS)
            };
            let (r0, r1) = call(PRESENT, size_query, 0);
            let Ok(dimensions) = Dimensions::decode(r0, r1) else {
                die(E_DIMENSIONS)
            };
            // Four bytes a pixel and no padding, at the width `DIMENSIONS` answered: on virtio-gpu
            // that is `STRIDE` exactly, and on a firmware screen the driver's surface was
            // allocated at this width (2026-10-04, when it started filling the screen).
            dimensions
        }
        MODE_WINDOW => {
            // `HELLO` first: its reply cannot arrive until the compositor is serving the doorbell,
            // and the compositor publishes every control page before it starts serving. The
            // rendezvous is the synchronization, so nothing polls for a valid page.
            if !ring_doorbell(moho_abi::compositor::Operation::HELLO) {
                die(E_HELLO);
            }
            // SAFETY: the first 8 bytes of the control page the spawner mapped, so 8-byte aligned.
            let magic = unsafe {
                core::ptr::read_volatile(
                    (CTL_VA + control_page::MAGIC_OFFSET_BYTES as u64) as *const u64,
                )
            };
            if magic != u64::from_le_bytes(control_page::MAGIC) {
                die(E_MAGIC);
            }
            // PAIR: the release fence before the magic in `publish` (nifeos/display:compositor_program/src/main.rs).
            fence(Ordering::Acquire);
            let Ok(dimensions) = Dimensions::new(
                rd32(CTL_VA + control_page::WIDTH_OFFSET_BYTES as u64),
                rd32(CTL_VA + control_page::HEIGHT_OFFSET_BYTES as u64),
            ) else {
                die(E_GEOMETRY)
            };
            dimensions
        }
        _ => die(E_MODE),
    }
}

user_mode_runtime::program_entry!(start);

fn start(mode: u64, control: u64, start: u64) -> ! {
    // Under a supervisor it names the control endpoint's slot, which is fixed; a spawner that
    // supervises nothing passes `0`.
    let supervised = match control {
        0 => false,
        component::CONTROL => true,
        _ => die(E_MODE),
    };
    let dimensions = negotiate_geometry(mode);
    let (w, h) = (dimensions.width(), dimensions.height());
    // Rows are packed, so this is also the surface's stride. A side is at most 16,383 pixels, so
    // the cast loses nothing.
    let stride = dimensions.row_size_bytes() as u32;

    // A surface too small for one character has nothing to show and is refused. It does **not**
    // have to be a whole number of cells: a compositor window or a firmware screen can leave a
    // strip on the right or the bottom that no cell covers. `present` paints it once with the
    // background the engine says is there, which is why a partial cell is a defined picture
    // rather than a strip of whatever the frames held at boot.
    if w < video_terminal::CELL_W || h < video_terminal::CELL_H {
        die(E_GEOMETRY);
    }
    let (cols, rows) = (w / video_terminal::CELL_W, h / video_terminal::CELL_H);
    if cols as usize > video_terminal::MAXIMUM_COLUMNS
        || rows as usize > video_terminal::MAXIMUM_ROWS
        || cols as usize * rows as usize > video_terminal::MAXIMUM_CELLS
    {
        die(E_GEOMETRY);
    }
    // `reset_to`, not `*term() = Vt::new(cols, rows)` (milestone 142): `cols`/`rows` are runtime
    // values negotiated with the driver or the compositor, so `Vt::new` here would run as an
    // ordinary function call rather than being evaluated at compile time, and its return value (a
    // `Vt` is hundreds of KiB now, see `Vt`'s own doc) would need to exist somewhere at runtime.
    // This process gets one 4 KiB page of stack; `reset_to` mutates the existing `static` in place
    // instead, so no `Vt`-sized value is ever a stack local or a return value here.
    term().reset_to(cols, rows);
    // A replacement becomes its incumbent before it paints, so its first picture is the
    // incumbent's screen rendered from the absorbed state, not a blank one.
    let mut handoff = HandoffRun { mapped: false };
    if supervised && proto::StartFlags::from(start).contains(proto::StartFlags::ABSORB) {
        handoff.absorb();
    }

    // SAFETY: in MODE_DISPLAY this process mapped the whole surface run it was granted at
    // SURFACE_VA itself, above, and the kernel sized that run from the same geometry the driver
    // answers `DIMENSIONS` with: `SURFACE_PAGE_FRAMES` on virtio-gpu (where `stride * h` is
    // `SURFACE_BYTES`), `width * height * 4` rounded up on a firmware screen
    // (`display_service::start_screen_terminal`). The grid check above, with `stride` being `w`
    // packed pixels, bounds `stride * h` under 28 MB, far short of `OUT_VA`, in both
    // wirings, so even a driver or a control page that lied could only fault this process, never
    // write its output page. MODE_WINDOW's frames are mapped by the compositor's
    // `spawn_client_term` before `HELLO`'s reply arrived, sized to the same geometry (`w`,
    // `h`) this process just read off the control page it validated above (milestone 139 (drive
    // the unsafe count down), round 4).
    let window = unsafe { MappedWindow::new(SURFACE_VA, stride as u64 * h as u64) };

    let mut wiring = Wiring {
        mode,
        stride,
        pending: None,
        refused_commits: 0,
        seq: 0,
        surface: (w, h),
        window,
        painted_all: false,
    };
    // The blank grid is a *defined* picture (spaces on the default background), so presenting it
    // before anyone has written a byte means the screen a spawner sees is black rather than whatever
    // was in those frames. A fresh `Vt` reports its whole grid as damage for exactly this reason.
    wiring.present();
    send(
        REPORT,
        video_terminal::status::TERM_UP,
        cols as u64 | ((rows as u64) << 32),
        mode,
    );

    // This process's consumed count of the input ring.
    let mut taken = 0u32;
    loop {
        // The one wait point. An application's `Operation::WRITE` and an input driver's
        // `Operation::BYTES` both arrive here and are told apart by opcode, because there is no
        // wait-any to tell them apart by endpoint (DECISIONS §33). The bound notification ends the
        // same receive.
        //
        // A CALL's Reply, or nothing to answer (milestone 706 (a `CALL` server can tell a Reply
        // from a delegation)): a SEND_CAPABILITY is deleted rather than answered into.
        let req = match receive_capability_message(TERM) {
            Received::Message(message) => message,
            Received::Notification(_) => {
                wiring.take_input(&mut taken);
                continue;
            }
        };
        let (w0, w1) = (req.w0, req.w1);
        let reply_slot = req.delivered.into_reply();
        let mut r0: u64 = 0;
        // The supervisor's badge carries a quiesce and nothing else, and nothing else carries a
        // quiesce (`proto::Badge::SUPERVISOR`): a quiesce from an application would stop this
        // terminal until a supervisor that never asked said `Control::RESUME`. Other badges are
        // served as unbadged.
        //
        // A first word with a reserved bit set, an operation the contract does not define or a
        // count outside the operation's range is refused before either (`proto::Request::decode`),
        // so a later version can give the bits a meaning.
        let operation = match proto::Request::decode(w0) {
            Ok(proto::Request { operation, .. }) => operation,
            Err(refusal) => {
                if let Some(to) = reply_slot {
                    reply(to, refusal.code().word() as u64, 0);
                }
                continue;
            }
        };
        let from_supervisor = proto::Badge::from(req.badge) == proto::Badge::SUPERVISOR;
        if from_supervisor != (operation == proto::Operation::QUIESCE) {
            if let Some(to) = reply_slot {
                reply(to, Code::PermissionDenied.word() as u64, 0);
            }
            continue;
        }
        match operation {
            // The application half: print `len` bytes from the shared output page. The terminal
            // performs no newline translation, deliberately: `line_editor::expand_output` already put
            // `\r\n` on the wire for a Unix `\n`, and a second translation here would move the
            // carriage twice. The engine treats a bare `LF` as a line feed, which is what a VT does.
            proto::Operation::WRITE => {
                let n = proto::len(w0).min(4096);
                for i in 0..n {
                    let b = [out_byte(i)];
                    term().feed(&b);
                }
                r0 = n as u64;
                wiring.present();
            }
            // The driver half: one to eight raw wire bytes, packed little-endian in the second word.
            // Byte for byte the framing `input.rs` sends.
            proto::Operation::BYTES => {
                let n = proto::len(w0).min(8);
                for k in 0..n {
                    let b = [((w1 >> (8 * k)) & 0xff) as u8];
                    term().feed(&b);
                }
                wiring.present();
            }
            // A supervisor's quiesce (milestone 23). Every request queued ahead of it has been
            // served, and nothing is parked here to hand back, so the answer is immediate. From
            // here until `Control::RESUME` this instance reads only its control endpoint.
            proto::Operation::QUIESCE if supervised => {
                if let Some(to) = reply_slot {
                    reply(to, proto::QUIESCED, 0);
                }
                handoff.quiesced();
                continue;
            }
            // `Operation::READ_LINE` and `Operation::INTERRUPT_COUNT` are the line discipline's, and this component is not
            // one: it renders a stream and echoes keystrokes. A client that wants edited lines puts
            // `line_editor` in front of this and prints its echo through `Operation::WRITE`, which needs no new
            // protocol because `line_editor`'s echo is exactly a byte stream this engine parses (the
            // `video_terminal` crate's interoperability test proves that on the host). Recorded as a limit in
            // nifeos/record:notes/glyphs.md rather than half-implemented.
            // A request this component knows and does not carry answers `Unsupported`: a provisional
            // maintainer ruling of 2026-12-07, since no ruling names that cause.
            _ => r0 = Code::Unsupported.word() as u64,
        }
        if let Some(to) = reply_slot {
            reply(to, r0, 0);
        }
    }
}

user_mode_runtime::panic_handler!();
