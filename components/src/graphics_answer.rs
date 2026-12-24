//! **A display driver's reply to one request**, on the wire `moho_abi::graphics` defines: the
//! dispatch `gpu_driver` and `framebuffer_driver` run for each call, kept here so host tests drive
//! it. How pixels reach the screen is each driver's.
//!
//! Name: provisional. Considered `display_answer` (the interface calls itself the graphics
//! interface) and `graphics_dispatch` (the neighbor module says `answer`).

use moho_abi::graphics::{self, Dimensions, Rectangle, Request};
use moho_abi::served_versions::ServedVersions;
use moho_abi::service_error::Code;

/// **Answer one request on the wire**: the reply's two words. `dimensions` is the size of the
/// surface the driver serves, and `show` gives the pixels of one rectangle to the screen. `show`
/// is called only for a flush whose rectangle lies inside the surface, and its refusal is the
/// reply's. A request the wire refuses, and a flush that leaves the surface, call nothing.
///
/// Name: provisional. Considered `serve` (the drivers' loops serve; this only answers one
/// request).
pub fn answer(
    word_0: u64,
    word_1: u64,
    dimensions: Dimensions,
    show: impl FnOnce(Rectangle) -> Result<(), Code>,
) -> (u64, u64) {
    let request = match Request::decode(word_0, word_1) {
        Ok(request) => request,
        Err(error) => return graphics::refusal(error.code()),
    };
    match request {
        Request::VersionQuery => (ServedVersions::current_only(graphics::VERSION).word(), 0),
        Request::Dimensions => dimensions.words(),
        Request::Flush { rectangle, .. } => {
            if !dimensions.contains(rectangle) {
                return graphics::refusal(Code::InvalidInput);
            }
            match show(rectangle) {
                Ok(()) => (0, 0),
                Err(code) => graphics::refusal(code),
            }
        }
        // An operation a later version of the module adds, which no driver serves yet.
        _ => graphics::refusal(Code::UnknownOperation),
    }
}

#[cfg(all(test, not(target_os = "none")))]
mod tests;
