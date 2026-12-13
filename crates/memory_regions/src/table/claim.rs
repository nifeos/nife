//! The claim: the exclusive right to reclaim one region.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::claim`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

use super::RegionKey;
#[cfg(doc)]
use super::RegionTable;

#[doc = include_str!("claim/destroy_claim.md")]
/// Name: provisional, minted 2026-09-24 (UTC) with the `table` module.
#[derive(Debug, PartialEq, Eq)]
#[must_use = "a claim that is dropped without being spent leaks the region's pages"]
pub struct DestroyClaim {
    pub(super) base_page: u64,
    pub(super) pages: u64,
    pub(super) parent: RegionKey,
    pub(super) is_root: bool,
}

impl DestroyClaim {
    /// Physical page number of the first page in the claimed run.
    #[must_use]
    pub fn base_page(&self) -> u64 {
        self.base_page
    }

    /// How many pages the claimed run holds.
    #[must_use]
    pub fn pages(&self) -> u64 {
        self.pages
    }

    /// **Whether these pages belong to the frame allocator.** `true` for a region created from it,
    /// so the caller frees the run; `false` for a split child, whose pages return to its parent via
    /// [`return_to_parent`](RegionTable::return_to_parent) and **never** to the allocator. That
    /// asymmetry is the no-double-free crux the crate root's Kani proof states.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.is_root
    }
}

/// What one [`remove_deepest_descendant`](RegionTable::remove_deepest_descendant) step did.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DescendantRemoval {
    /// One region below the root left the table.
    Removed,
    /// No live region is left below the root, so the root is ready for its claim.
    NoneLeft,
    /// The deepest region below the root holds a run in flight, or still counts a child whose
    /// claim has not been returned. Nothing moved; the caller retries later.
    Held,
}
