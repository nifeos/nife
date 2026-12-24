//! **The display surface the kernel and a graphics driver agree on**: its size, its pixel format,
//! the digest over its pixels, and the words the driver reports to whoever spawned it. The kernel
//! that maps the surface, the driver that owns the device, and the tests that check the picture
//! link this module, so each number is written once.
//!
//! The size, the digest and the status words are not part of the interface a client speaks: a client
//! asks the driver for the size. The bytes per pixel and the pixel's layout are, in
//! [`moho_abi::graphics`], and this module takes the bytes per pixel from there.
//!
//! Name: provisional, minted 2026-12-24 (UTC) by lane/5220-display-surface.

/// The surface's width in pixels: 80 columns of `glyph_atlas`'s 14-pixel cell. Not square, so a
/// stride bug, a transposition or an x/y swap shows as a size or content mismatch. See
/// `nifeos/record:notes/framebuffer-contract/surface-geometry.md`.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const WIDTH: u32 = 1120;
/// The surface's height in pixels: 24 rows of `glyph_atlas`'s 26-pixel cell. Not equal to
/// [`WIDTH`], for the reason given there. See
/// `nifeos/record:notes/framebuffer-contract/surface-geometry.md`.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const HEIGHT: u32 = 624;

/// Bytes per pixel. One 32-bit word, in the format [`FORMAT`] names.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const BYTES_PER_PIXEL: u32 = moho_abi::graphics::BYTES_PER_PIXEL as u32;

/// Bytes per row. No padding: a virtio-gpu 2D resource is tightly packed, so the stride is exactly
/// the row's pixels. Named anyway, because every framebuffer bug in history has been a stride bug
/// and the name is where the assumption becomes visible.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const STRIDE: u32 = WIDTH * BYTES_PER_PIXEL;

/// The surface's size in bytes.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const SURFACE_BYTES: u32 = STRIDE * HEIGHT;

/// The surface's size in 4 KiB frames, rounded up (`div_ceil`): at 1120x624 that is 683, with 2 KiB
/// of the last frame past [`SURFACE_BYTES`] mapped but never addressed (see [`WIDTH`]). The
/// kernel maps exactly this many contiguous frames into both the driver and the client, and it is
/// what makes the framebuffer's memory story a *grant* rather than a special case: those frames sit
/// inside the driver's registered DMA region, so the same validator and the same IOMMU domain that
/// confine a disk's descriptors confine the GPU's pixel reads. See
/// `nifeos/record:notes/framebuffer-contract.md`, "The memory story".
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const SURFACE_PAGE_FRAMES: u32 = SURFACE_BYTES.div_ceil(4096);

/// `VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM`, the virtio-gpu 2D format code for this surface.
///
/// Byte 0 is blue, byte 1 green, byte 2 red, byte 3 ignored, which on a little-endian machine reads
/// as the `u32` `0x00RRGGBB`. nife runs every architecture little-endian, so a client builds that
/// word directly and a single-byte store order never enters the picture.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const FORMAT: u32 = 2;

/// The number of pixels in the surface.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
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
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const fn offset_of(x: u32, y: u32) -> usize {
    (y * STRIDE + x * BYTES_PER_PIXEL) as usize
}

/// **A position-sensitive digest of the whole surface**, the 64-bit Fowler-Noll-Vo (FNV) hash,
/// variant 1a, over the pixel words in row-major order, so the same pixels in a different order
/// give a different digest. `read(i)` yields pixel `i`: a closure, because callers read through a
/// mapped page with volatile loads or compute from a function of the index, and neither is a
/// `&[u32]`. Not a cryptographic hash, which nothing here needs.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub fn checksum(mut read: impl FnMut(usize) -> u32) -> u64 {
    let mut digest: u64 = 0xcbf2_9ce4_8422_2325; // FNV-1a 64-bit offset basis
    for i in 0..PIXELS {
        let word = read(i);
        for byte in word.to_le_bytes() {
            digest ^= byte as u64;
            digest = digest.wrapping_mul(0x100_0000_01b3); // FNV-1a 64-bit prime
        }
    }
    digest
}

/// The driver's status messages. They go to a report endpoint the spawner holds, not to the client:
/// neither process is anyone's supervisor, and the kernel-side test is the one party that gets to
/// compare the two accounts.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub mod status {
    /// The driver's first message: `send(REPORT, UP, width | height << 32, scanouts)`. The device
    /// is enumerated, the resource is created and backed, and the scanout is set. A spawner that
    /// never sees this knows bring-up, not drawing, is what failed.
    ///
    /// Name: provisional, moved unchanged from `graphics_contract`.
    pub const UP: u64 = 0xD15_0001;

    /// The driver's message after it serves its first flush:
    /// `send(REPORT, FLUSHED, digest, pixels)`, where `digest` is [`super::checksum`] over the
    /// bytes the driver handed the device, a second account of the surface from another address
    /// space. It is status, not part of the client contract. **The spawner cannot ignore it**: it
    /// is a blocking `SEND` from the serving loop, so until somebody receives it the driver serves
    /// no second flush. See `nifeos/record:notes/framebuffer-contract.md`'s BUGS.
    ///
    /// Name: provisional, moved unchanged from `graphics_contract`.
    pub const FLUSHED: u64 = 0xD15_0002;

    /// The escape attempt's result: `send(REPORT, BACKING, response, 0)`, where `response` is the
    /// device's reply code to a `RESOURCE_ATTACH_BACKING` naming memory outside the driver's grant.
    ///
    /// This is the one hazard a GPU adds that a disk and a NIC do not have. A virtio-gpu's backing
    /// addresses travel in a *device-level command payload*, not in a virtqueue descriptor, so the
    /// transport's shadow-ring validator never sees them: it bounds the descriptor that carries the
    /// command, and the addresses inside that command are opaque to it. The IOMMU is what bounds
    /// them, and this reports whether it did. See `nifeos/record:notes/framebuffer-contract.md`.
    ///
    /// Name: provisional, moved unchanged from `graphics_contract`.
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

    /// FNV-1a's xor is what lets a cleared bit change the digest; an or there only accumulates set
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
}
