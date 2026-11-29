//! **Memory regions**: retype a page of one into an object, split one off, destroy one.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

use user_mode_runtime::{
    destroy_memory_region, retype_into_kernel_object, retype_into_page_frame, split_memory_region,
};

/// Retype one page of `memory_region` into a kernel object of `object_type` (`moho_abi::object_type`),
/// returning the capability slot it landed in.
///
/// Name: ratified 2026-11-11 (UTC). It pairs with `user_mode_runtime::retype_into_kernel_object`,
/// as [`retype_into_page_frame_from`] pairs with `retype_into_page_frame`. Refused
/// `retype_obj_from` (abbreviates "object").
pub fn retype_into_kernel_object_from(memory_region: u64, object_type: u64) -> Result<u64, ()> {
    let r = retype_into_kernel_object(memory_region, object_type);
    if r < 0 { Err(()) } else { Ok(r as u64) }
}

/// Retype one page of `memory_region` into a plain `PageFrame` capability, unmapped, returning the
/// slot it landed in.
///
/// Name: ratified 2026-11-11 (UTC). It pairs with `user_mode_runtime::retype_into_page_frame`.
/// Refused `retype_page_frame_from` (does not say "into", as its pair does).
pub fn retype_into_page_frame_from(memory_region: u64) -> Result<u64, ()> {
    let r = retype_into_page_frame(memory_region);
    if r < 0 { Err(()) } else { Ok(r as u64) }
}

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// Carve `pages` off `ut` into a new child untyped we hold in full: the region a single `DESTROY`
/// reclaims. `Err` carries the negated error code, which is how the dropped-authority proof reports
/// *why* a retype from a deleted budget failed.
pub fn memory_region_split(ut: u64, pages: u64) -> Result<u64, i64> {
    let r = split_memory_region(ut, pages);
    if r < 0 { Err(r) } else { Ok(r as u64) }
}

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// §16 object revocation: reclaim a region and every object retyped from it, by its **owner**. The
/// stronger of the two reaps, because `WRITE` on a region is also what builds a process out of it,
/// and the only one that can tear down a *live* thread (§16's amendment arms the kill). A supervisor
/// collecting a dead child wants `user_mode_runtime::reap_thread` instead (§32 (a supervisor may collect a corpse without being able to build one)).
pub fn memory_region_destroy(ut: u64) -> bool {
    destroy_memory_region(ut) == 0
}
