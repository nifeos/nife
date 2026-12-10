//! The claim: the exclusive right to reclaim one region.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::claim`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

use super::RegionKey;
#[cfg(doc)]
use super::RegionTable;

/// The exclusive right to reclaim one region. Minted only by
/// [`claim_for_destroy`](RegionTable::claim_for_destroy), which removes the region's table slot in
/// the same borrow, so at most one can exist for a region. Not `Copy` and not `Clone`: duplicating
/// a claim would duplicate the right to free the run.
///
/// A claim dropped without being spent leaks the region's pages quietly: `#[must_use]` catches an
/// unused result and nothing else, and the crate cannot see a drop. The caller spends every claim
/// it mints, by [`return_to_parent`](RegionTable::return_to_parent) for a child, which consumes
/// it, or by handing the run back to the allocator for a root. The crate does not panic on a
/// dropped claim, because a panic there would turn a caller's leak into a crash.
///
/// # The two doctests below are a gate
///
/// `#[derive(Clone)]` or a `pub` field would hand the kernel back a right to free pages the table
/// no longer knows it gave out. The repository's lint pins this module's public items; these pin field
/// visibility and the missing traits, each by its error code, since a bare `compile_fail` passes
/// on any failure, a typo included. Private fields: a caller cannot build its own claim. A claim
/// cannot be duplicated: two claims for one region is two callers in the free loop.
///
/// ```compile_fail,E0451
/// let claim = memory_regions::DestroyClaim { base_page: 0, pages: 4, parent: memory_regions::NO_PARENT, is_root: true };
/// let _ = claim.pages();
/// ```
///
/// ```compile_fail,E0599
/// let mut table = memory_regions::RegionTable::<2>::new();
/// let name = table.insert_root(0x1000, 4).unwrap();
/// let claim = table.claim_for_destroy(name).unwrap();
/// let second = claim.clone();
/// let _ = (claim.pages(), second.pages());
/// ```
///
/// ```
/// let mut table = memory_regions::RegionTable::<2>::new();
/// let name = table.insert_root(0x1000, 4).unwrap();
/// let claim = table.claim_for_destroy(name).unwrap();
/// assert_eq!(claim.pages(), 4);
/// assert!(claim.is_root());
/// ```
///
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
