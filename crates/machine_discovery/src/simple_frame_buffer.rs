//! **The screen a boot stage left running, as its device tree describes it**: a node whose
//! `compatible` is `simple-framebuffer` (Linux's `simple-framebuffer` binding, Documentation/
//! devicetree/bindings/display/simple-framebuffer.yaml). Milestone 157 (real display output on the
//! board): U-Boot lights the High-Definition Multimedia Interface (HDMI) port and leaves the pixels in RAM, and a node like this is how it
//! tells the next stage where.
//!
//! The command-line spelling of the same answer is [`crate::framebuffer`]; this is the device-tree
//! spelling, read into the same [`Framebuffer`] so everything after the read is one code path.
//! Nothing here touches a display controller: the node's presence is the claim that one has been
//! programmed, and the trust in that claim is the boot chain's, as it is for the `screen=` token.
//!
//! Name: provisional. Considered: a function in `framebuffer` (that module is the token's, and
//! grows a device-tree dependency this crate's other readers keep in their own modules); `uboot_framebuffer`
//! (the binding is not U-Boot's, and any loader may write the node); `simple_framebuffer`, the
//! binding's own spelling (the template's abbreviations gate, whose baseline only shrinks, does not
//! take `framebuffer` as one word, so this spells it `frame_buffer`).

//! # BUGS
//!
//! - Only the first node whose `compatible` lists `simple-framebuffer` is read, so a disabled node
//!   ahead of an enabled one hides it. U-Boot writes one node; a second loader stage that wrote two
//!   would need a walk over `DeviceTreeBlob::nodes`.
//! - Nothing here knows whether the display controller's direct memory access (DMA) reads the CPU's caches. The kernel
//!   paints through its cacheable direct map; on a controller that does not snoop, the picture
//!   needs a cache flush after each paint (riscv64's `Zicbom` has one) or an uncached mapping.
//!   The DC8200's behavior on the JH7110 is unmeasured, which is what the bench recipe in
//!   `nifeos/nife`'s milestone 157 pull request asks the operator to look at.

use device_tree_blob::{DeviceTreeBlob, Region};

use crate::framebuffer::{Framebuffer, PixelOrder};
use crate::root_register_regions;

/// The `compatible` entry the node is found by.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/157-uboot-framebuffer-handoff.
pub const COMPATIBLE: &[u8] = b"simple-framebuffer";

/// What a `simple-framebuffer` node says: the screen, and the whole range the node reserves.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/157-uboot-framebuffer-handoff.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Found {
    /// The screen, in the form every painter takes.
    pub screen: Framebuffer,
    /// Physical start and size of the node's `reg`: what the loader set aside, which the frame
    /// allocator must not hand out. At least [`Framebuffer::span`] bytes, which [`discover`]
    /// checks, and possibly more.
    pub reserved: (u64, u64),
}

/// Why a node was present and still not usable. A node that is absent or says `status = "disabled"`
/// is not a refusal: that is a machine with no handed-over screen, and [`discover`] answers `None`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/157-uboot-framebuffer-handoff.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The tree itself could not be walked.
    Tree,
    /// No `reg`, or one that is not exactly one (address, size) pair.
    Register,
    /// `width`, `height` or `stride` is missing, is not one 32-bit cell, or describes no pixels.
    Geometry,
    /// `format` is missing or names a layout this kernel does not paint.
    Format,
    /// `reg` is smaller than `stride * height`: painting the screen would write outside what the
    /// loader reserved.
    TooSmall,
}

/// **The 32-bit-per-pixel layout a `format` string names**, or `None` for any other.
///
/// The binding spells a layout by its channels from the most significant bit of the little-endian
/// word down, so `a8r8g8b8` is the word `0xAARRGGBB`, whose bytes in memory are B, G, R, A:
/// [`PixelOrder::Bgrx`]. The alpha and padding byte is never read, so `a8` and `x8` agree. Only
/// the four spellings that are 32 bits wide and byte-aligned in those two orders are taken; a
/// 16-bit or 30-bit format is refused rather than painted wrongly.
///
/// Name: provisional.
#[must_use]
pub fn pixel_order(format: &[u8]) -> Option<PixelOrder> {
    match format.strip_suffix(&[0]).unwrap_or(format) {
        b"a8r8g8b8" | b"x8r8g8b8" => Some(PixelOrder::Bgrx),
        b"a8b8g8r8" | b"x8b8g8r8" => Some(PixelOrder::Rgbx),
        _ => None,
    }
}

/// One 32-bit cell property, big-endian, exactly four bytes.
fn cell(value: Option<&[u8]>) -> Option<u32> {
    Some(u32::from_be_bytes(value?.try_into().ok()?))
}

/// **The simple-framebuffer a loader left in the tree**, or `None` when there is none or the node
/// is disabled. The first node whose `compatible` lists [`COMPATIBLE`] is the one read.
///
/// The `reg` is decoded with the parent's `#address-cells` and `#size-cells`, as for any node, so
/// the same reader serves U-Boot's root-level `framebuffer@...` and Linux's `/chosen` placement.
///
/// # Errors
///
/// A [`Refusal`] when a node is present and unusable. The kernel then keeps its UART-only console
/// and says why on the boot line, which is the difference between "no screen" and "a screen that
/// was refused".
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/157-uboot-framebuffer-handoff.
pub fn discover(device_tree: &DeviceTreeBlob<'_>) -> Result<Option<Found>, Refusal> {
    let property = |name: &[u8]| {
        device_tree
            .node_property_compatible(COMPATIBLE, name)
            .map_err(|_| Refusal::Tree)
    };
    // Reading `compatible` back is the presence test: the lookups below answer `None` for an
    // absent node and for an absent property alike.
    if property(b"compatible")?.is_none() {
        return Ok(None);
    }
    // A missing `status` means okay (Devicetree Specification, section 2.3.4).
    if let Some(status) = property(b"status")?
        && !matches!(status, b"okay\0" | b"ok\0")
    {
        return Ok(None);
    }
    // Two slots, so a `reg` of two pairs is seen as two and refused rather than truncated.
    let mut register = [Region::new(0, 0); 2];
    let count = match root_register_regions::of_compatible(device_tree, COMPATIBLE, &mut register)
        .map_err(|_| Refusal::Register)?
    {
        Some((_, count)) => count,
        None => 0,
    };
    if count != 1 {
        return Err(Refusal::Register);
    }
    let range = register[0];

    let geometry = |name: &[u8]| cell(property(name).ok().flatten()).ok_or(Refusal::Geometry);
    let screen = Framebuffer {
        base: range.start(),
        width: geometry(b"width")?,
        height: geometry(b"height")?,
        stride: geometry(b"stride")?,
        order: property(b"format")?
            .and_then(pixel_order)
            .ok_or(Refusal::Format)?,
    };
    let span = screen.span().ok_or(Refusal::Geometry)? as u64;
    if range.size_bytes() < span {
        return Err(Refusal::TooSmall);
    }
    Ok(Some(Found {
        screen,
        reserved: (range.start(), range.size_bytes()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_taken_by_memory_order_and_only_at_32_bits() {
        assert_eq!(pixel_order(b"a8r8g8b8\0"), Some(PixelOrder::Bgrx));
        assert_eq!(pixel_order(b"x8r8g8b8\0"), Some(PixelOrder::Bgrx));
        assert_eq!(pixel_order(b"a8b8g8r8\0"), Some(PixelOrder::Rgbx));
        assert_eq!(pixel_order(b"x8b8g8r8"), Some(PixelOrder::Rgbx));
        for refused in [&b"r5g6b5\0"[..], b"r8g8b8\0", b"x2r10g10b10\0", b"\0", b""] {
            assert_eq!(pixel_order(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn a_cell_is_exactly_four_bytes() {
        assert_eq!(cell(Some(&[0, 0, 7, 0x80])), Some(0x780));
        assert_eq!(cell(Some(&[0, 0, 7])), None);
        assert_eq!(cell(Some(&[0, 0, 0, 0, 1])), None);
        assert_eq!(cell(None), None);
    }
}
