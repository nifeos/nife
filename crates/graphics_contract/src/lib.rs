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

// ================================================================================================
// The surface: geometry and pixel format.
// ================================================================================================

/// The surface's width in pixels: 80 columns of `glyph_atlas`'s 14-pixel cell. Not square, so a
/// stride bug, a transposition or an x/y swap shows as a size or content mismatch. See
/// `nifeos/record:notes/framebuffer-contract/surface-geometry.md`.
pub const WIDTH: u32 = 1120;
/// The surface's height in pixels: 24 rows of `glyph_atlas`'s 26-pixel cell. Not equal to
/// [`WIDTH`], for the reason given there. See `nifeos/record:notes/framebuffer-contract/surface-geometry.md`.
pub const HEIGHT: u32 = 624;

/// Bytes per pixel. One 32-bit word, in the format [`FORMAT`] names.
pub const BYTES_PER_PIXEL: u32 = 4;

/// Bytes per row. No padding: a virtio-gpu 2D resource is tightly packed, so the stride is exactly
/// the row's pixels. Named anyway, because every framebuffer bug in history has been a stride bug
/// and the name is where the assumption becomes visible.
pub const STRIDE: u32 = WIDTH * BYTES_PER_PIXEL;

/// The surface's size in bytes.
pub const SURFACE_BYTES: u32 = STRIDE * HEIGHT;

/// The surface's size in 4 KiB frames, rounded up (`div_ceil`): at 1120x624 that is 683, with 2 KiB
/// of the last frame past [`SURFACE_BYTES`] mapped but never addressed (see [`WIDTH`]). The
/// kernel maps exactly this many contiguous frames into both the driver and the client, and it is
/// what makes the framebuffer's memory story a *grant* rather than a special case: those frames sit
/// inside the driver's registered DMA region, so the same validator and the same IOMMU domain that
/// confine a disk's descriptors confine the GPU's pixel reads. See `nifeos/record:notes/framebuffer-contract.md`,
/// "The memory story".
pub const SURFACE_PAGE_FRAMES: u32 = SURFACE_BYTES.div_ceil(4096);

/// `VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM`, the virtio-gpu 2D format code for this surface.
///
/// Byte 0 is blue, byte 1 green, byte 2 red, byte 3 ignored, which on a little-endian machine reads
/// as the `u32` `0x00RRGGBB`. Both ISAs we target are little-endian here, so a client builds that
/// word directly and a single-byte store order never enters the picture.
pub const FORMAT: u32 = 2;

/// The number of pixels in the surface.
pub const PIXELS: usize = (WIDTH as usize) * (HEIGHT as usize);

// The one fact about the geometry that must hold at build time, not at test time: QEMU refuses a
// scanout smaller than 16 in either dimension, and getting that wrong is a device refusal rather
// than a wrong answer.
const _: () = assert!(
    WIDTH >= 16 && HEIGHT >= 16,
    "QEMU refuses a scanout smaller than 16 in either dimension",
);
// SURFACE_BYTES does not fill whole frames (see WIDTH) and need not: SURFACE_PAGE_FRAMES rounds
// up, and every consumer bounds-checks against SURFACE_BYTES, so the last frame's tail is
// unreachable. The run capability over the surface names those 2,048 bytes too: padding inside the
// same DMA allocation, not a disclosure. See `nifeos/record:notes/frames.md`'s BUGS.

/// The byte offset of pixel `(x, y)` from the start of the surface.
pub const fn offset_of(x: u32, y: u32) -> usize {
    (y * STRIDE + x * BYTES_PER_PIXEL) as usize
}

// ================================================================================================
// The digest.
// ================================================================================================

/// **A position-sensitive digest of the whole surface**, FNV-1a over the pixel words in row-major
/// order, so the same pixels in a different order give a different digest. `read(i)` yields pixel
/// `i`: a closure, because callers read through a mapped page with volatile loads or compute from
/// a function of the index, and neither is a `&[u32]`. Not a cryptographic hash, which nothing here
/// needs.
pub fn checksum(mut read: impl FnMut(usize) -> u32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325; // FNV-1a 64-bit offset basis
    for i in 0..PIXELS {
        let w = read(i);
        for b in w.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3); // FNV-1a 64-bit prime
        }
    }
    h
}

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

// ================================================================================================
// What each process reports to whoever spawned it.
// ================================================================================================

/// The driver's status messages. They go to a report endpoint the spawner holds, not to the client:
/// neither process is anyone's supervisor, and the kernel-side test is the one party that gets to
/// compare the two accounts.
pub mod status {
    /// The driver's first message: `send(REPORT, UP, width | height << 32, scanouts)`. The device is
    /// enumerated, the resource is created and backed, and the scanout is set. A spawner that never
    /// sees this knows bring-up, not drawing, is what failed.
    pub const UP: u64 = 0xD15_0001;

    /// The driver's message after it serves its first flush: `send(REPORT, FLUSHED, digest, pixels)`,
    /// where `digest` is [`super::checksum`] over the bytes the driver handed the device, a second
    /// account of the surface from another address space. It is status, not part of the client
    /// contract. **The spawner cannot ignore it**: it is a blocking `SEND` from the serving loop,
    /// so until somebody receives it the driver serves no second flush. See
    /// `nifeos/record:notes/framebuffer-contract.md`'s BUGS.
    pub const FLUSHED: u64 = 0xD15_0002;

    /// The escape attempt's result: `send(REPORT, BACKING, response, 0)`, where `response` is the
    /// device's reply code to a `RESOURCE_ATTACH_BACKING` naming memory outside the driver's grant.
    ///
    /// This is the one hazard a GPU adds that a disk and a NIC do not have. A virtio-gpu's backing
    /// addresses travel in a *device-level command payload*, not in a virtqueue descriptor, so the
    /// transport's shadow-ring validator never sees them: it bounds the descriptor that carries the
    /// command, and the addresses inside that command are opaque to it. The IOMMU is what bounds
    /// them, and this reports whether it did. See `nifeos/record:notes/framebuffer-contract.md`.
    pub const BACKING: u64 = 0xD15_0004;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The geometry is self-consistent, and [`SURFACE_PAGE_FRAMES`] is enough frames to hold the
    /// whole surface. A mismatch here would be a contract two processes read differently.
    #[test]
    fn the_geometry_agrees_with_itself() {
        // 1120x624 is not an exact multiple of 4096 bytes (2,795,520 / 4096 is 682.5), so
        // SURFACE_PAGE_FRAMES rounds up rather than landing on it exactly.
        assert_eq!(STRIDE, 4480);
        assert_eq!(SURFACE_BYTES, 4480 * 624);
        assert_eq!(SURFACE_PAGE_FRAMES, 683);
        assert_eq!(
            SURFACE_PAGE_FRAMES as u64 * 4096,
            SURFACE_BYTES as u64 + 2048,
            "the last frame should have exactly the padding WIDTH's doc comment names"
        );
        assert_eq!(PIXELS, 698_880);
        assert_eq!(
            offset_of(0, 1),
            STRIDE as usize,
            "row 1 starts one stride in"
        );
        assert_eq!(offset_of(WIDTH - 1, HEIGHT - 1) + 4, SURFACE_BYTES as usize);
        assert_ne!(WIDTH, HEIGHT, "a square surface hides transposition bugs");
    }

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

    /// FNV-1a's xor is what lets a bit CLEAR change the digest; an or there only accumulates set
    /// bits and collides exactly where it matters. Two surfaces differing in one low bit of one
    /// pixel must digest differently.
    #[test]
    #[cfg_attr(
        miri,
        ignore = "digests every pixel of the 1120x624 surface, about twenty minutes under Miri; no unsafe here"
    )]
    fn the_checksum_sees_a_one_bit_change() {
        let word = |i: usize| i as u32;
        let a = checksum(word);
        let b = checksum(|i| if i == 0 { word(0) ^ 1 } else { word(i) });
        assert_ne!(a, b);
        let shifted = checksum(|i| word(i + 1));
        assert_ne!(a, shifted, "the same words shifted by one index matched");
    }

    /// The refusal errno is the wire contract's negative-is-an-error convention; a deleted minus
    /// sign turns every refusal into a success code of 22.
    #[test]
    fn the_refusal_is_negative() {
        assert_eq!(EINVAL, -22);
    }
}
