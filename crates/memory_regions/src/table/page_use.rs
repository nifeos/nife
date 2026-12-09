//! The lines of a region's spending report.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::page_use`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

use super::ObjectKind;
#[cfg(doc)]
use super::RegionTable;

/// **One line of a region's spending, as [`RegionTable::spent`] reports it.**
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageUse {
    /// Plain pages: mapped memory, page tables, image pages and revocation records.
    Frames,
    /// Pages retyped into one kind of kernel object.
    Object(ObjectKind),
    /// Pages carved off into children that are still live.
    Children,
}
