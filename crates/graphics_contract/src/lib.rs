//! **The framebuffer contract** (`nifeos/record:notes/framebuffer-contract.md`): the display's
//! messages are `moho_abi::graphics`'s; its surface, digest and status words are
//! `driver_process_contract::display`'s; this crate names the second for the users that have not
//! moved yet.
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
