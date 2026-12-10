//! The `simple-framebuffer` reader against device trees: the node the boot script of milestone 157 (real display output on the board)
//! writes, the two placements and cell widths a loader may use, and each way a present node is
//! refused. The trees are `tests/fixtures/simple-framebuffer-*.dts`, compiled beside them.

use device_tree_blob::DeviceTreeBlob;
use machine_discovery::framebuffer::{Framebuffer, PixelOrder};
use machine_discovery::simple_frame_buffer::{Found, Refusal, discover};

fn read(blob: &'static [u8]) -> Result<Option<Found>, Refusal> {
    discover(&DeviceTreeBlob::from_bytes(blob).expect("fixture tree"))
}

/// The boot script's node, over the two-cell tree radon's U-Boot hands over. The reserved range is
/// `reg`'s size and is larger than the screen's span: the allocator must be kept off all of it.
#[test]
fn the_boot_scripts_node_reads_as_the_screen_and_a_larger_reservation() {
    let found = read(include_bytes!("fixtures/simple-framebuffer-uboot.dtb"))
        .expect("usable")
        .expect("present");
    assert_eq!(
        found.screen,
        Framebuffer {
            base: 0xfe00_0000,
            width: 1920,
            height: 1080,
            stride: 7680,
            order: PixelOrder::Bgrx,
        }
    );
    assert_eq!(found.screen.span(), Some(7680 * 1080));
    assert_eq!(found.reserved, (0xfe00_0000, 0x1fa_4000));
}

/// Cell widths come from the tree: one-cell addresses under `/chosen`, with no `status` property.
/// A reader that assumed two cells would read a 3 GiB address out of this one.
#[test]
fn one_cell_addresses_and_a_node_under_chosen_decode_with_the_roots_widths() {
    let found = read(include_bytes!("fixtures/simple-framebuffer-chosen.dtb"))
        .expect("usable")
        .expect("present");
    assert_eq!(found.screen.base, 0x3e00_0000);
    assert_eq!(found.screen.order, PixelOrder::Rgbx);
    assert_eq!(found.reserved, (0x3e00_0000, 0x7e9000));
}

/// Trees with no framebuffer node, and one whose node is disabled, are not errors: they are
/// machines with no handed-over screen. Radon's U-Boot control tree today is the first.
#[test]
fn no_node_and_a_disabled_node_are_no_screen_not_a_refusal() {
    for blob in [
        &include_bytes!("fixtures/visionfive2-uboot-control.dtb")[..],
        include_bytes!("fixtures/qemu-riscv64-virt.dtb"),
        include_bytes!("fixtures/simple-framebuffer-disabled.dtb"),
    ] {
        assert_eq!(read(blob), Ok(None));
    }
}

/// A node that is present and wrong is refused with the reason, so the boot line can tell a
/// machine with no screen from one whose screen was turned away.
#[test]
fn a_present_node_that_cannot_be_painted_is_refused_by_reason() {
    assert_eq!(
        read(include_bytes!("fixtures/simple-framebuffer-short.dtb")),
        Err(Refusal::TooSmall)
    );
    assert_eq!(
        read(include_bytes!("fixtures/simple-framebuffer-bad-format.dtb")),
        Err(Refusal::Format)
    );
    assert_eq!(
        read(include_bytes!(
            "fixtures/simple-framebuffer-narrow-stride.dtb"
        )),
        Err(Refusal::Geometry)
    );
    assert_eq!(
        read(include_bytes!(
            "fixtures/simple-framebuffer-two-regions.dtb"
        )),
        Err(Refusal::Register)
    );
}
