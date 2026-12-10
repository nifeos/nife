//! The region itself, its name and the per-use counts it keeps.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::region`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

use generational_table::Key;

#[cfg(doc)]
use super::RegionTable;
use super::{Ceilings, ObjectKind};

/// **The name of a region in a [`RegionTable`]**, a generational name that carries its table's
/// entry type. It crosses a system call boundary as a plain word through `to_bits` and `from_bits`.
/// A name that has been claimed stops resolving, and a name minted by another kind of table does
/// not type-check here.
///
/// Name: provisional.
pub type RegionKey = Key<Region>;

/// A region's parent field naming no parent: this region came from the frame allocator rather than from
/// a [`split`](RegionTable::split), so it is a **root** and its pages go back to the allocator.
///
/// This is `generational_table`'s `NEVER_MINTED` name, which the dependency documents as never
/// minted for any entry of any table, so it cannot collide with a real region.
pub const NO_PARENT: RegionKey = Key::<Region>::NEVER_MINTED;

/// **One untyped region**: a run of physical pages, and how far into it the table has retyped.
///
/// Callers never hold one. It is the type a [`RegionKey`] names, so a name from this table cannot
/// be handed to any other generational table, and every field is private: a caller that could read
/// them could rebuild the check-then-release-then-remove shape by hand, and the whole value of the
/// claim is that it cannot.
///
/// Name: provisional.
#[derive(Clone, Copy)]
pub struct Region {
    /// Physical page number of the first page. Page units, not bytes: see the module docs.
    pub(super) base_page: u64,
    pub(super) pages: u64,
    /// Pages handed out so far. A bump pointer, and the whole of the allocator.
    pub(super) watermark: u64,
    /// **How far this region's own retypes reached**: the watermark just after the highest page
    /// retyped straight out of this region rather than carved into a child. Bump-only. It is the
    /// floor [`return_to_parent`](RegionTable::return_to_parent) may lower the watermark to, since
    /// a page under it may hold an object or a mapping and is never handed out twice. Name:
    /// provisional.
    pub(super) retyped_to: u64,
    /// **A kernel object lives in this region**: a page here was retyped into an endpoint, an
    /// address space or a thread control block, so a claim is refused until the caller has torn the
    /// objects down and called [`unpin`](RegionTable::unpin).
    pub(super) pinned: bool,
    /// **How many frame runs are carved from this region and not yet named by a capability**: a
    /// [`retype_run_in_flight`](RegionTable::retype_run_in_flight) the caller has not yet ended
    /// with [`end_run_in_flight`](RegionTable::end_run_in_flight). A claim is refused while it is
    /// above zero, so no run is freed between its carve and the capability that names it. A count
    /// rather than a bool, because two callers may each hold a run of one region, and kept apart
    /// from `pinned`, which the reclaim clears wholesale once it has reaped the objects. Name:
    /// provisional.
    pub(super) runs_in_flight: u32,
    /// **A reclaim of this region has begun**: [`close`](RegionTable::close) set it, and nothing
    /// clears it, since the region leaves the table at its claim. While it is set no object
    /// creation and no split lands in this region or in any region below it, because each walks
    /// its ancestors in the same borrow that carves the page. Frame runs are not refused: the
    /// claim kills every name before the revoke. Name: provisional.
    pub(super) closing: bool,
    /// The region this one was split out of, or [`NO_PARENT`].
    pub(super) parent: RegionKey,
    /// **How many live children were split off this region.** A count rather than a bool, so a
    /// parent becomes reclaimable again once its last child returns, which is what stops a split
    /// parent being committed for its whole lifetime.
    pub(super) children: u32,
    /// **What the watermark was spent on**, one count per [`ObjectKind`] plus plain frames, and
    /// the pages currently carved into live children (`free`'s "yours" line and `slabtop` per object type). Pure bookkeeping beside the watermark: no decision in
    /// this module reads it, so it cannot become the read half of a claim.
    pub(super) spent: Spent,
    /// **The most live objects of each [`Counted`] kind this region's subtree may hold at once.**
    /// Fixed when the region is made: a root's comes from its creator, a split child's from its
    /// parent ([`Ceilings::for_child_of`]), so nothing below a region can raise it.
    pub(super) ceilings: Ceilings,
    /// **How many objects of each [`Counted`] kind are live in this region's subtree right now**:
    /// those retyped from this region or from any live region split below it, and for
    /// [`Counted::Region`] the live regions below it. Never above `ceilings`, kind by kind.
    pub(super) live: Ceilings,
    /// **How many objects of each [`ObjectKind`] retyped straight from this region are still in
    /// their kernel tables**: this region's own share of `live`, without its children's. What
    /// [`release_object`](RegionTable::release_object) checks, so a second release of one object
    /// is refused instead of taking a count that belongs to another region of the subtree. Name:
    /// provisional.
    pub(super) held: [u32; ObjectKind::COUNT],
}

/// The per-use counts behind [`RegionTable::spent`]. Bump-only like the watermark, except
/// `children`, which falls when a child's pages come back.
#[derive(Clone, Copy, Default)]
pub(super) struct Spent {
    pub(super) frames: u64,
    pub(super) objects: [u64; ObjectKind::COUNT],
    pub(super) children: u64,
}
