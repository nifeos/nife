//! **The framebuffer contract** (`nifeos/record:notes/framebuffer-contract.md`): one definition for the GPU driver
//! (`components/src/gpu_driver.rs`, which owns the virtio-gpu device), the client that draws
//! (`fixtures/src/painter.rs`, which owns no device), and the kernel-side test that checks the
//! result. Control is by message and pixels by shared frame (§10 (process model:
//! capability-based)): a client `CALL`s the driver with an opcode and a rectangle, and writes
//! pixels into a surface mapped into both spaces at spawn. The driver alone holds the device, its
//! interrupt, its rings and the DMA region, so a hostile client can draw nonsense and nothing else.
//!
//! Name: ratified 2026-08-23 (calef), renamed from `gfx_proto` to spell out the abbreviation;
//! `_contract` per calef's 2026-10-18 ruling.

#![no_std]

// The surface and the driver's status words are `driver_process_contract`'s. Each user still names
// them here, until it names that crate instead.
pub use driver_process_contract::display::{
    BYTES_PER_PIXEL, FORMAT, HEIGHT, PIXELS, STRIDE, SURFACE_BYTES, SURFACE_PAGE_FRAMES, WIDTH,
    checksum, offset_of, status,
};

// ================================================================================================
// The display IPC: what a client may ask the driver for.
// ================================================================================================

/// Where a request packs its opcode: bits 63:56 of the first `CALL` word, the same position
/// `moho_abi::file_system` and `moho_abi::terminal` use, so all three contracts read alike.
pub const OPERATION_SHIFT: u32 = 56;

/// Build a request's first word from an opcode and a 56-bit operand.
pub const fn req(operation: u64, operand: u64) -> u64 {
    (operation << OPERATION_SHIFT) | (operand & ((1 << OPERATION_SHIFT) - 1))
}

/// The opcode of a request word.
pub const fn operation(w0: u64) -> u64 {
    w0 >> OPERATION_SHIFT
}

/// The operand of a request word.
pub const fn operand(w0: u64) -> u64 {
    w0 & ((1 << OPERATION_SHIFT) - 1)
}

/// The client's requests.
pub mod display {
    /// `CALL(req(INFO, 0), 0)` -> `(0, width | height << 32)`. Ask the surface's geometry rather
    /// than assuming it. The constants in this crate are the compile-time contract; this is the
    /// runtime one, and it is what lets rung two hand a client a surface whose size the client did
    /// not choose.
    pub const INFO: u64 = 1;

    /// `CALL(req(FLUSH, 0), rect)` -> `(0, 0)`, or a negative errno.
    ///
    /// "The pixels in this rectangle of my surface changed; get them onto the screen." The driver
    /// does the two device commands that means (`TRANSFER_TO_HOST_2D` to copy the guest bytes into
    /// the host resource, then `RESOURCE_FLUSH` to put that resource on the scanout) and replies when
    /// the device has completed them. `rect` is [`super::rect`]-packed; an empty or out-of-surface
    /// rectangle is refused rather than clamped, because a clamp hides a client's coordinate bug.
    pub const FLUSH: u64 = 2;
}

/// Pack a damage rectangle into one 56-bit word: `x`, `y`, `w`, `h`, 14 bits each. 14 bits caps a
/// coordinate at 16383, which is past any scanout this rung will drive and keeps the whole rectangle
/// in the operand field so a flush is one message with no shared-memory preamble.
pub const fn rect(x: u32, y: u32, w: u32, h: u32) -> u64 {
    ((x as u64) & 0x3fff)
        | (((y as u64) & 0x3fff) << 14)
        | (((w as u64) & 0x3fff) << 28)
        | (((h as u64) & 0x3fff) << 42)
}

/// Unpack a rectangle packed by [`rect`], as `(x, y, w, h)`.
pub const fn unrect(v: u64) -> (u32, u32, u32, u32) {
    (
        (v & 0x3fff) as u32,
        ((v >> 14) & 0x3fff) as u32,
        ((v >> 28) & 0x3fff) as u32,
        ((v >> 42) & 0x3fff) as u32,
    )
}

/// Is this rectangle wholly inside the surface, and not empty? The driver checks every incoming
/// flush against this before it touches the device.
///
/// # Examples
///
/// A rectangle that leaves the surface is refused, not clamped: a clamp would absorb a client's
/// coordinate bug.
///
/// ```
/// use graphics_contract::{HEIGHT, WIDTH, rect, rect_in_surface, unrect};
///
/// let w = rect(4, 8, 16, 32);
/// assert_eq!(unrect(w), (4, 8, 16, 32));
/// assert!(rect_in_surface(4, 8, 16, 32));
///
/// assert!(!rect_in_surface(0, 0, WIDTH + 1, HEIGHT)); // one pixel too wide
/// assert!(!rect_in_surface(0, 0, WIDTH, 0)); // empty is not a flush
/// ```
pub const fn rect_in_surface(x: u32, y: u32, w: u32, h: u32) -> bool {
    w > 0 && h > 0 && x + w <= WIDTH && y + h <= HEIGHT
}

/// The errno a refused request replies with (`-EINVAL`), the same negative-is-an-error convention
/// `moho_abi::file_system` sets.
pub const EINVAL: i64 = -22;

#[cfg(test)]
mod tests {
    use super::*;

    /// The request packing round-trips, and the rectangle guard refuses what it should. The driver
    /// refuses rather than clamps, so these are the cases that must come back false.
    #[test]
    fn requests_and_rectangles_round_trip() {
        let w0 = req(display::FLUSH, rect(3, 5, 120, 50));
        assert_eq!(operation(w0), display::FLUSH);
        assert_eq!(unrect(operand(w0)), (3, 5, 120, 50));

        assert!(
            rect_in_surface(0, 0, WIDTH, HEIGHT),
            "the whole surface is legal"
        );
        assert!(
            !rect_in_surface(0, 0, 0, 10),
            "an empty rectangle is refused"
        );
        assert!(
            !rect_in_surface(0, 0, WIDTH, 0),
            "a zero-height rectangle is refused"
        );
        assert!(
            !rect_in_surface(1, 0, WIDTH, HEIGHT),
            "a rectangle past the right edge"
        );
        assert!(
            !rect_in_surface(0, 1, WIDTH, HEIGHT),
            "a rectangle past the bottom edge"
        );
        assert!(
            !rect_in_surface(WIDTH, 0, 1, 1),
            "a rectangle starting off the surface"
        );
    }

    /// The refusal errno is the wire contract's negative-is-an-error convention; a deleted minus
    /// sign turns every refusal into a success code of 22.
    #[test]
    fn the_refusal_is_negative() {
        assert_eq!(EINVAL, -22);
    }
}
