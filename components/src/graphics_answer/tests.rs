//! The drivers' reply to each request, on a surface of 640 by 480 pixels, with a `show` that
//! records each rectangle it is given.
//!
//! Name: provisional.

extern crate std;

use std::vec::Vec;

use moho_abi::OPERATION_SHIFT;
use moho_abi::graphics::{self, Dimensions, Operation, Rectangle};
use moho_abi::interfaces_note::InterfaceVersion;
use moho_abi::served_versions::ServedVersions;
use moho_abi::service_error::Code;

use super::answer;

fn surface() -> Dimensions {
    Dimensions::new(640, 480).unwrap()
}

/// The reply to one request and every rectangle `show` was given, where `show` returns `result`.
fn ask(word_0: u64, word_1: u64, result: Result<(), Code>) -> ((u64, u64), Vec<Rectangle>) {
    let mut shown = Vec::new();
    let reply = answer(word_0, word_1, surface(), |rectangle| {
        shown.push(rectangle);
        result
    });
    (reply, shown)
}

fn rectangle(x: u32, y: u32, width: u32, height: u32) -> Rectangle {
    Rectangle::new(x, y, width, height).unwrap()
}

/// The first word of a request with no argument.
fn bare(operation: Operation) -> u64 {
    graphics::bare(operation).unwrap()
}

#[test]
fn a_flush_inside_the_surface_is_shown_once_and_answered_with_zeros() {
    for inside in [rectangle(0, 0, 640, 480), rectangle(639, 479, 1, 1)] {
        let (reply, shown) = ask(graphics::flush(inside), 0, Ok(()));
        assert_eq!(reply, (0, 0));
        assert_eq!(shown, [inside]);
    }
}

#[test]
fn a_flush_that_leaves_the_surface_is_refused_and_nothing_is_shown() {
    let flush = u64::from(u8::from(Operation::FLUSH)) << OPERATION_SHIFT;
    // The empty rectangles are raw words, because `Rectangle::new` refuses them: a width of 1 sits
    // at bit 28 and a height of 1 at bit 42.
    let empty_width = flush | (1 << 42);
    let empty_height = flush | (1 << 28);
    for word_0 in [
        graphics::flush(rectangle(640, 0, 1, 1)),
        graphics::flush(rectangle(0, 480, 1, 1)),
        empty_width,
        empty_height,
    ] {
        let (reply, shown) = ask(word_0, 0, Ok(()));
        assert_eq!(reply, graphics::refusal(Code::InvalidInput), "{word_0:#x}");
        assert_eq!(shown, [], "{word_0:#x}");
    }
}

#[test]
fn a_flush_the_device_fails_gets_the_code_the_driver_gives() {
    let whole = rectangle(0, 0, 640, 480);
    let (reply, shown) = ask(graphics::flush(whole), 0, Err(Code::InputOutputError));
    assert_eq!(reply, graphics::refusal(Code::InputOutputError));
    assert_eq!(shown, [whole]);
}

#[test]
fn the_size_query_reads_back_as_the_surfaces_dimensions() {
    let (reply, shown) = ask(bare(Operation::DIMENSIONS), 0, Ok(()));
    assert_eq!(reply, (0, 640 | (480 << 32)));
    assert_eq!(Dimensions::decode(reply.0, reply.1), Ok(surface()));
    assert_eq!(shown, []);
}

#[test]
fn the_version_query_names_the_version_served() {
    let (reply, shown) = ask(bare(Operation::VERSION_QUERY), 0, Ok(()));
    assert_eq!(reply.1, 0);
    let served = ServedVersions::from_word(reply.0).unwrap();
    assert_eq!(
        served.current(),
        InterfaceVersion::from_word(graphics::VERSION)
    );
    assert_eq!(served.previous(), None);
    assert_eq!(shown, []);
}

#[test]
fn an_unknown_operation_is_refused_as_unknown() {
    let (reply, shown) = ask(3 << OPERATION_SHIFT, 0, Ok(()));
    assert_eq!(reply, graphics::refusal(Code::UnknownOperation));
    assert_eq!(shown, []);
}

#[test]
fn a_set_reserved_bit_is_refused_and_nothing_is_shown() {
    let size = bare(Operation::DIMENSIONS);
    let version = bare(Operation::VERSION_QUERY);
    let flush = graphics::flush(rectangle(0, 0, 640, 480));
    for (word_0, word_1) in [
        (version, 1),
        (size, 1),
        (flush, 1),
        (version | 1, 0),
        (size | 1, 0),
    ] {
        let (reply, shown) = ask(word_0, word_1, Ok(()));
        assert_eq!(reply, graphics::refusal(Code::InvalidInput), "{word_0:#x}");
        assert_eq!(shown, [], "{word_0:#x}");
    }
}
