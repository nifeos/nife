//! **The test picture** that `painter` puts on the display: a function of the coordinates, so a blank,
//! stale, shifted or transposed surface has another digest than the right one. The program paints it
//! (`fixtures/src/painter.rs`), the kernel test expects its digest
//! (`system_tests/src/user/display_tests.rs`) and the host compares QEMU's screendump against it
//! (`xtask/src/scanout.rs`). It is test data and not a message, so it is apart from the contract the
//! driver and its client speak.
//!
//! Name: provisional. The program that paints the picture is `painter`, and test data that several
//! programs share is already `socket_fixture`, `byte_sink_fixture` and `file_system_fixture`.
//! Considered and refused: `test_picture` (does not say whose), `scanout_fixture` (the display
//! terminal and the compositor put other pictures on the same scanout), and a module of `fixtures`
//! (that package is `no_main` guest programs, and `xtask` on the host needs the function).

#![no_std]

use driver_process_contract::display::{PIXELS, WIDTH, checksum};

/// **The pixel at `(x, y)`: a function of the coordinates, not a fill.** Each channel is a
/// different coordinate-dependent function: red rises with `x` five times faster than with `y`,
/// green with `y` and half as fast with `x`, and blue is `x xor 2y` times an odd number. No value
/// repeats along a row or a column, so [`checksum`] catches a shifted, mirrored, transposed,
/// truncated or stale buffer. See `nifeos/record:notes/framebuffer-contract.md`, "What the test proves".
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const fn pixel(x: u32, y: u32) -> u32 {
    let r = (x.wrapping_mul(5).wrapping_add(y)) & 0xff;
    let g = (y.wrapping_mul(3).wrapping_add(x >> 1)) & 0xff;
    let b = ((x ^ (y << 1)).wrapping_mul(37)) & 0xff;
    (r << 16) | (g << 8) | b
}

/// The pixel at linear index `i` (row-major), the same value [`pixel`] gives for that coordinate.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const fn pixel_at(i: usize) -> u32 {
    let x = (i % WIDTH as usize) as u32;
    let y = (i / WIDTH as usize) as u32;
    pixel(x, y)
}

/// The digest [`checksum`] gives for a surface holding exactly the pattern. The kernel test computes
/// this independently of any process, so a driver or client that reports a digest is reporting
/// against a value neither of them produced.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
///
/// # Examples
///
/// The pattern exists to make real failures visible: a buffer shifted by one pixel, which a
/// checksum over a solid fill could never see.
///
/// ```
/// use driver_process_contract::display::checksum;
/// use painter_fixture::{expected_checksum, first_mismatch, pixel_at};
/// # // Each whole-surface digest takes minutes under Miri, which skips the example.
/// # if cfg!(miri) { return; }
///
/// // A client that painted the surface correctly. `checksum`/`first_mismatch` read through a
/// // closure rather than a materialized buffer, which is not just convenient here: at 1120x624
/// // a `[u32; PIXELS]` array is 2.7 MiB, too large for a doctest's default stack to hold
/// // comfortably even once, let alone the two this example used to keep side by side.
/// assert_eq!(checksum(pixel_at), expected_checksum());
/// assert_eq!(first_mismatch(pixel_at), None);
///
/// // The same pixels, off by one: a stride bug, or a driver that transferred from the wrong offset.
/// let shifted = |i| pixel_at(i + 1);
/// assert_ne!(checksum(shifted), expected_checksum());
/// assert_eq!(first_mismatch(shifted), Some(0)); // and it names where
///
/// // A device that ignored the transfer entirely.
/// assert_ne!(checksum(|_| 0), expected_checksum());
/// ```
pub fn expected_checksum() -> u64 {
    checksum(pixel_at)
}

/// The linear index of the first pixel that is not the pattern, or `None` if every one matches.
/// Reported by the client so a failure names a coordinate instead of only disagreeing on a digest.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub fn first_mismatch(mut read: impl FnMut(usize) -> u32) -> Option<usize> {
    (0..PIXELS).find(|&i| read(i) != pixel_at(i))
}

/// What [`first_mismatch`] reports on the wire when there was none. `PIXELS` is out of range for a
/// real index, so it cannot be confused with pixel 0.
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const NO_MISMATCH: u64 = PIXELS as u64;

/// The client's verdict: `send(REPORT, PAINTED, digest, first_mismatch)`, where `digest` is
/// [`checksum`] over the surface as the client reads it back after the flush, and
/// `first_mismatch` is a pixel index or [`NO_MISMATCH`].
///
/// Name: provisional, moved unchanged from `graphics_contract`.
pub const PAINTED: u64 = 0xD15_0003;

#[cfg(test)]
mod tests {
    use driver_process_contract::display::{HEIGHT, SURFACE_BYTES, offset_of};

    use super::*;
    extern crate std;
    use std::vec;

    /// **The pattern is not a fill, and it is not symmetric.** These are the properties the pixel
    /// test leans on, so they are asserted rather than assumed: a bug cannot produce this buffer by
    /// accident, and a transposed or shifted buffer cannot match it.
    #[test]
    fn the_pattern_cannot_be_produced_by_accident() {
        // Not constant: no channel is the same everywhere.
        let first = pixel(0, 0);
        assert!(
            (0..PIXELS).any(|i| pixel_at(i) != first),
            "the pattern is a solid fill",
        );

        // Not symmetric in x and y, so a transposition is wrong nearly everywhere.
        let transposed_matches = (0..HEIGHT)
            .flat_map(|y| (0..HEIGHT).map(move |x| (x, y)))
            .filter(|&(x, y)| pixel(x, y) == pixel(y, x))
            .count();
        assert!(
            transposed_matches < (HEIGHT * HEIGHT / 8) as usize,
            "the pattern is close to symmetric: a transposed surface would still mostly match",
        );

        // Distinct along a row and along a column, so a one-pixel shift changes the value.
        for x in 0..WIDTH - 1 {
            assert_ne!(pixel(x, 7), pixel(x + 1, 7), "row 7 repeats at x={x}");
        }
        for y in 0..HEIGHT - 1 {
            assert_ne!(pixel(9, y), pixel(9, y + 1), "column 9 repeats at y={y}");
        }

        // The X byte of B8G8R8X8 is left zero, so a device that reads it sees a defined value.
        assert_eq!(pixel(31, 17) >> 24, 0, "the unused byte should be zero");
    }

    /// The checksum catches the four ways a framebuffer goes wrong that a length check does not:
    /// blank, stale, shifted, and one wrong pixel.
    #[test]
    #[cfg_attr(
        miri,
        ignore = "digests every pixel of the 1120x624 surface, about twenty minutes under Miri; no unsafe here"
    )]
    fn the_checksum_catches_a_wrong_surface() {
        let good = expected_checksum();

        let blank = checksum(|_| 0);
        assert_ne!(good, blank, "a zeroed surface matched the pattern");

        let fill = checksum(|_| pixel(0, 0));
        assert_ne!(good, fill, "a solid fill matched the pattern");

        // Shifted by one pixel: every byte is a real pattern byte, in the wrong place.
        let shifted = checksum(|i| pixel_at((i + 1) % PIXELS));
        assert_ne!(good, shifted, "a surface shifted by one pixel matched");

        // Shifted by one whole row, the classic stride bug.
        let row = checksum(|i| pixel_at((i + WIDTH as usize) % PIXELS));
        assert_ne!(good, row, "a surface shifted by one row matched");

        // Exactly one pixel wrong, in the middle.
        let one = checksum(|i| if i == PIXELS / 2 { 0 } else { pixel_at(i) });
        assert_ne!(good, one, "a surface with one wrong pixel matched");
    }

    /// `first_mismatch` finds the pixel a digest can only disagree about, and says nothing when the
    /// surface is right.
    #[test]
    fn first_mismatch_names_the_pixel() {
        assert_eq!(first_mismatch(pixel_at), None);
        assert_eq!(
            first_mismatch(|i| if i == 4242 { 1 } else { pixel_at(i) }),
            Some(4242)
        );
        assert_eq!(
            NO_MISMATCH, PIXELS as u64,
            "the sentinel must not be an index"
        );
    }

    /// A surface built the way the client builds it (write every pixel through a byte buffer, read it
    /// back as words) digests to the expected value. This is the round trip the two userspace
    /// programs make, done on the host where a failure is a millisecond instead of a QEMU boot.
    #[test]
    #[cfg_attr(
        miri,
        ignore = "digests every pixel of the 1120x624 surface, about twenty minutes under Miri; no unsafe here"
    )]
    fn a_byte_buffer_painted_with_the_pattern_digests_correctly() {
        let mut bytes = vec![0u8; SURFACE_BYTES as usize];
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let o = offset_of(x, y);
                bytes[o..o + 4].copy_from_slice(&pixel(x, y).to_le_bytes());
            }
        }
        let digest = checksum(|i| {
            let o = i * 4;
            u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]])
        });
        assert_eq!(digest, expected_checksum());
    }

    /// Milestone 85: the pattern's whole point is that a wrong buffer is wrong at almost every
    /// pixel, but no test pinned a single pixel's value, so every `&` in the channel math could
    /// become `|` and every shift could reverse with the checksum happily agreeing with itself.
    /// Five hand-computed values, chosen so each operator's mutation changes at least one:
    /// (0,0) is the zero anchor, (1,0) and (0,1) isolate the red and green shifts, (7,3) makes
    /// the xor visible (7 xor 6 is 1), and (300,200) overflows every channel so the masks bite.
    #[test]
    fn the_pattern_is_the_pattern() {
        assert_eq!(pixel(0, 0), 0x00_0000);
        assert_eq!(pixel(1, 0), 0x05_0025);
        assert_eq!(pixel(0, 1), 0x01_034A);
        assert_eq!(pixel(7, 3), 0x26_0C25);
        assert_eq!(pixel(300, 200), 0xA4_EE2C);
        assert_eq!(pixel_at(WIDTH as usize + 1), pixel(1, 1));
    }
}
