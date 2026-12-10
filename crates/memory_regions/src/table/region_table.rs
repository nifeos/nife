//! The table of regions and every decision taken over it.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::region_table`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

use super::{
    CeilingReached, Ceilings, Counted, DescendantRemoval, DestroyClaim, NO_PARENT, ObjectKind,
    PageUse, Region, RegionKey, Spent,
};
use crate::{DestroyOutcome, coalesced_watermark, destroy_outcome, split_new_watermark};

/// **The untyped regions**, a generational table (`generational_table`) plus every decision
/// taken over it. Removing a region bumps its slot's generation, so every capability minted for it
/// stops resolving: that is what makes [`claim_for_destroy`](Self::claim_for_destroy) single-winner.
/// `N` bounds the regions live at once (the kernel picks 1,024, the loom harnesses 2 or 4).
///
/// # Examples
///
/// ```
/// use memory_regions::RegionTable;
///
/// let mut table = RegionTable::<8>::new();
///
/// let root = table.insert_root(0x1000, 16).expect("a free slot");
///
/// let child = table.split(root, 4).expect("budget and a slot");
/// assert!(table.claim_for_destroy(root).is_none(), "a parent with a live child refuses");
///
/// // Reclaim the child: it returns its pages to the parent, never to the allocator.
/// let claim = table.claim_for_destroy(child).expect("a childless, unpinned region");
/// assert!(!claim.is_root(), "a split child is not a root");
/// // ... the kernel revokes claim.base_page()..+claim.pages() here ...
/// table.return_to_parent(claim);
///
/// assert_eq!(table.usage(root), Some((0, 16)));
/// let claim = table.claim_for_destroy(root).expect("no children left");
/// assert!(claim.is_root(), "a created region frees to the allocator");
/// ```
///
/// Name: provisional, minted 2026-09-24 (UTC) with the `table` module.
pub struct RegionTable<const N: usize> {
    pub(super) table: generational_table::Table<Region, N>,
}

impl<const N: usize> Default for RegionTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> RegionTable<N> {
    /// An empty table.
    ///
    /// `const` so a kernel static can hold one behind its lock.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            table: generational_table::Table::new(),
        }
    }

    /// **How many regions are live right now**, roots and split children together.
    ///
    /// The kernel reads this under its lock after every insert, to keep the high-water mark the
    /// test suite's closing `regions:` line prints (`memory_region::MAXIMUM_REGIONS` has the
    /// ledger). An observer about the table rather than about any region, so it names nothing a
    /// caller could act on after the answer stopped being true, which is the argument
    /// a new `&self` method on this table owes.
    ///
    /// Name: provisional. It is
    /// `generational_table`'s own spelling of the same question.
    #[must_use]
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// Whether no region is live. The pair clippy asks of a public `len`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// **Record a region carved straight out of the frame allocator**, returning its generational
    /// name. `None` when every slot is live, in which case the caller still owns the pages and must
    /// give them back rather than leak them.
    ///
    /// `None` too, recording nothing, for a root of no pages or one whose end, `base_page + pages`,
    /// does not fit in a `u64`. Every region below a root lies inside it, so with these refused no
    /// page number or end the table computes can overflow.
    ///
    /// This is the table half of the kernel's `create`; the allocation itself is the kernel's,
    /// because a crate that can be model-checked cannot also own a physical allocator.
    ///
    /// Name: provisional, minted 2026-09-24 (UTC) with the `table` module.
    pub fn insert_root(&mut self, base_page: u64, pages: u64) -> Option<RegionKey> {
        self.insert_root_with_ceilings(base_page, pages, Ceilings::UNLIMITED)
    }

    /// [`insert_root`](Self::insert_root) for a root whose subtree lives under `ceilings`: no more
    /// than that many objects of each [`Counted`] kind live in it at once, and each region split
    /// below it gets a sixteenth of them.
    /// The share is integer division, so a root ceiling under sixteen gives every child zero of
    /// that kind: a root with a thread ceiling of 15 cannot delegate one thread to any child.
    ///
    /// Name: provisional.
    pub fn insert_root_with_ceilings(
        &mut self,
        base_page: u64,
        pages: u64,
        ceilings: Ceilings,
    ) -> Option<RegionKey> {
        if pages == 0 || base_page.checked_add(pages).is_none() {
            return None;
        }
        self.table
            .insert_with_key(|_| Region {
                base_page,
                pages,
                watermark: 0,
                retyped_to: 0,
                pinned: false,
                runs_in_flight: 0,
                closing: false,
                parent: NO_PARENT,
                children: 0,
                spent: Spent::default(),
                held: [0; ObjectKind::COUNT],
                ceilings,
                live: Ceilings::ZERO,
            })
            .ok()
    }

    /// Carve `pages` off `parent`'s unspent budget into a new child region and return the child's
    /// name: seL4's untyped-retype-into-untyped, so a spawner can give each child its own
    /// independently reclaimable region.
    ///
    /// `None` if the parent's name is dead, its budget cannot cover the carve (the proved
    /// [`split_new_watermark`] decides), the parent or an ancestor is at its [`Counted::Region`]
    /// ceiling or [closing](Self::close), or the table is full, and **a refusal moves nothing**: every check runs before
    /// the parent changes, and the child's slot is taken before the parent's watermark and child
    /// count move, so a split refused for a full table leaves the parent as it found it. The
    /// child's ceilings are fixed here, from its parent's.
    pub fn split(&mut self, parent: RegionKey, pages: u64) -> Option<RegionKey> {
        let r = self.table.get(parent)?;
        let new_watermark = split_new_watermark(r.pages, r.watermark, pages)?;
        let base_page = r.base_page + r.watermark;
        let ceilings = Ceilings::for_child_of(r);
        if !self.can_charge(parent, Counted::Region) {
            return None;
        }
        let child = self
            .table
            .insert_with_key(|_| Region {
                base_page,
                pages,
                watermark: 0,
                retyped_to: 0,
                pinned: false,
                runs_in_flight: 0,
                closing: false,
                parent,
                children: 0,
                spent: Spent::default(),
                held: [0; ObjectKind::COUNT],
                ceilings,
                live: Ceilings::ZERO,
            })
            .ok()?;
        // The insert filled a free slot and left every live one alone, so the parent still
        // resolves and the ceiling check above still holds.
        self.count_one_more(parent, Counted::Region);
        if let Some(r) = self.table.get_mut(parent) {
            r.watermark = new_watermark;
            r.children += 1;
            r.spent.children += pages;
        }
        Some(child)
    }

    /// **Count one more live `counted` against `name` and every ancestor, or refuse and count
    /// nothing** when any of them is at its ceiling: [`can_charge`](Self::can_charge) decides and
    /// [`count_one_more`](Self::count_one_more) commits, under one borrow, so a refusal moves no
    /// count.
    fn charge(&mut self, key: RegionKey, counted: Counted) -> bool {
        if !self.can_charge(key, counted) {
            return false;
        }
        self.count_one_more(key, counted);
        true
    }

    /// Whether `name` and every ancestor are under their `counted` ceilings and none is
    /// [closing](Self::close), so one more would fit. `false` for a dead name. The walk is bounded by the capacity, since a chain longer
    /// than the table would be a cycle, which the split protocol cannot build.
    fn can_charge(&self, key: RegionKey, counted: Counted) -> bool {
        let k = counted.index();
        let mut at = key;
        for _ in 0..N {
            let Some(r) = self.table.get(at) else {
                return false;
            };
            if r.closing || r.live.0[k] >= r.ceilings.0[k] {
                return false;
            }
            at = r.parent;
            if at == NO_PARENT {
                break;
            }
        }
        true
    }

    /// Count one more live `counted` against `name` and every ancestor, once
    /// [`can_charge`](Self::can_charge) has said each is under its ceiling.
    fn count_one_more(&mut self, key: RegionKey, counted: Counted) {
        let k = counted.index();
        let mut at = key;
        for _ in 0..N {
            let Some(r) = self.table.get_mut(at) else {
                break;
            };
            r.live.0[k] += 1;
            at = r.parent;
            if at == NO_PARENT {
                break;
            }
        }
    }

    /// Count one fewer live `counted` against `name` and every ancestor. A no-op on a dead name,
    /// whose counts left its ancestors when it was claimed.
    fn release(&mut self, key: RegionKey, counted: Counted) {
        let k = counted.index();
        let mut at = key;
        for _ in 0..N {
            let Some(r) = self.table.get_mut(at) else {
                break;
            };
            r.live.0[k] = r.live.0[k].saturating_sub(1);
            at = r.parent;
            if at == NO_PARENT {
                break;
            }
        }
    }

    /// **One object of `kind` retyped from `name` has left its kernel table**: a thread reaped, an
    /// address space dropped, or an insert refused after its page was retyped. Its subtree and
    /// every ancestor's count one fewer. The other kinds leave their tables only when their region
    /// is reclaimed, and [`claim_for_destroy`](Self::claim_for_destroy) gives their counts back.
    ///
    /// Returns `false`, and moves nothing, when `name` is live and holds no object of `kind` that
    /// has not already been released: a second release of one object, or a release with no
    /// retype before it. Such a release would otherwise take a count that another region of the
    /// subtree still holds, so an ancestor would report fewer live objects than it has and carve
    /// past its ceiling. Returns `true` on a dead name, a no-op: a claimed region's counts left
    /// its ancestors at the claim, so its objects owe nothing.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn release_object(&mut self, key: RegionKey, kind: ObjectKind) -> bool {
        let Some(r) = self.table.get_mut(key) else {
            return true;
        };
        let held = &mut r.held[kind as usize];
        if *held == 0 {
            return false;
        }
        *held -= 1;
        self.release(key, Counted::Object(kind));
        true
    }

    /// **The nearest region at or above `name` whose subtree is at its `counted` ceiling**, or
    /// `None` when none is (the refusal was the region's own budget) or the name is dead. An
    /// observer for the kernel's refusal line: it says nothing about whether a region is pinned,
    /// childless or claimable, so it cannot be the read half of a reclaim.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn ceiling_reached(&self, key: RegionKey, counted: Counted) -> Option<CeilingReached> {
        let k = counted.index();
        let mut at = key;
        for levels_up in 0..N as u32 {
            let r = self.table.get(at)?;
            if r.live.0[k] >= r.ceilings.0[k] {
                return Some(CeilingReached {
                    region: at,
                    levels_up,
                    live: r.live.0[k],
                    ceiling: r.ceilings.0[k],
                });
            }
            at = r.parent;
            if at == NO_PARENT {
                return None;
            }
        }
        None
    }

    /// `name`'s subtree's live `counted` objects and its ceiling for them, as `(live, ceiling)`,
    /// or `None` for a dead name. An observer, for [`ceiling_reached`](Self::ceiling_reached)'s
    /// reason.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn live_and_ceiling(&self, key: RegionKey, counted: Counted) -> Option<(u32, u32)> {
        let k = counted.index();
        self.table.get(key).map(|r| (r.live.0[k], r.ceilings.0[k]))
    }

    /// Whether this region has live children, so a claim on it will be refused. `false` for a dead
    /// name.
    #[must_use]
    pub fn has_children(&self, key: RegionKey) -> bool {
        self.table.get(key).is_some_and(|r| r.children > 0)
    }

    /// **Retype one page out of the region**, returning its physical page number. `None` when the
    /// region is exhausted or its name is dead: the *process* is out of budget, not the kernel.
    ///
    /// The caller zeroes the page. This cannot, and the split is the reason the kernel keeps the
    /// I/O: a crate loom can run has no direct map to write through.
    pub fn retype_page(&mut self, key: RegionKey) -> Option<u64> {
        self.retype_run(key, 1)
    }

    /// **Retype a run of `count` pages out of the region**, returning the first page's number. The
    /// pages are contiguous because the watermark is. `None`, with **nothing moved**, when the run
    /// does not fit, when `count` is zero (a run of no pages, refused as [`split`](Self::split)
    /// refuses a child of none), or when the name is dead.
    ///
    /// The caller zeroes the run, for [`retype_page`](RegionTable::retype_page)'s reason.
    pub fn retype_run(&mut self, key: RegionKey, count: u64) -> Option<u64> {
        let r = self.table.get_mut(key)?;
        let new = crate::retype_new_watermark(r.pages, r.watermark, count)?;
        let page = r.base_page.checked_add(r.watermark)?;
        let spent = new - r.watermark;
        r.watermark = new;
        r.retyped_to = new;
        r.spent.frames += spent;
        Some(page)
    }

    /// **Retype a run as [`retype_run`](Self::retype_run) does, and hold the region in the same
    /// borrow** until [`end_run_in_flight`](Self::end_run_in_flight). The carve and the hold
    /// share one borrow, so no claim can slip between them and free a run that is about to be
    /// named by a capability; a claim is refused while any run is in flight.
    ///
    /// `None`, with **nothing moved** (no page and no hold), for every refusal of
    /// [`retype_run`](Self::retype_run), and when the region already holds `u32::MAX` runs in
    /// flight. A caller that got `None` owes no end.
    ///
    /// ```
    /// let mut table = memory_regions::RegionTable::<4>::new();
    /// let r = table.insert_root(0x100, 4).unwrap();
    /// assert_eq!(table.retype_run_in_flight(r, 2), Some(0x100));
    /// assert!(table.claim_for_destroy(r).is_none(), "a run in flight holds the region");
    /// table.end_run_in_flight(r);
    /// assert!(table.claim_for_destroy(r).is_some());
    /// ```
    ///
    /// Name: provisional.
    pub fn retype_run_in_flight(&mut self, key: RegionKey, count: u64) -> Option<u64> {
        let in_flight = self.table.get(key)?.runs_in_flight.checked_add(1)?;
        let page = self.retype_run(key, count)?;
        self.table.get_mut(key)?.runs_in_flight = in_flight;
        Some(page)
    }

    /// **End one run in flight**, once a capability names it or the caller has given up on naming
    /// it. A no-op on a dead name or a region with none in flight, so an end never takes another
    /// caller's hold below zero.
    ///
    /// Name: provisional.
    pub fn end_run_in_flight(&mut self, key: RegionKey) {
        if let Some(r) = self.table.get_mut(key) {
            r.runs_in_flight = r.runs_in_flight.saturating_sub(1);
        }
    }

    /// Whether a run of this region is in flight, so a claim on it will be refused. `false` for a
    /// dead name.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn has_runs_in_flight(&self, key: RegionKey) -> bool {
        self.table.get(key).is_some_and(|r| r.runs_in_flight > 0)
    }

    /// **Retype one page for a kernel object, pinning the region in the same breath.** The pin and
    /// the carve happen in one borrow, so no claim can slip between them and reclaim a page that is
    /// about to hold an endpoint.
    ///
    /// `None` on an exhausted or dead region, or when the region or an ancestor is at its `kind`
    /// ceiling or [closing](Self::close), and **nothing moves** in those cases: no page, no pin and no count, so a caller
    /// that got no page owes no unpin and no [`release_object`](Self::release_object).
    ///
    /// `kind` is recorded for [`spent`](Self::spent) and counted against every subtree the region
    /// is in.
    pub fn retype_object_page(&mut self, key: RegionKey, kind: ObjectKind) -> Option<u64> {
        let r = self.table.get(key)?;
        if r.watermark >= r.pages {
            return None;
        }
        let page = r.base_page.checked_add(r.watermark)?;
        if !self.charge(key, Counted::Object(kind)) {
            return None;
        }
        let r = self.table.get_mut(key)?;
        r.pinned = true;
        r.watermark += 1;
        r.retyped_to = r.watermark;
        r.spent.objects[kind as usize] += 1;
        r.held[kind as usize] += 1;
        Some(page)
    }

    /// **Mark a region closing, the first step of every reclaim**, so that from this borrow on no
    /// [`retype_object_page`](Self::retype_object_page) and no [`split`](Self::split) lands in
    /// it or in any region below it. Without the mark, a holder of the region's name on another
    /// core could retype an object into it after the caller's reap had scanned the kernel's
    /// tables, and the [`unpin`](Self::unpin) before the claim would clear that live object's
    /// pin.
    ///
    /// `false`, marking nothing, for a dead name. Nothing clears the mark: a reclaim the caller
    /// cannot finish leaves the region closed, so a retry finds nothing new built in it.
    ///
    /// ```
    /// let mut table = memory_regions::RegionTable::<4>::new();
    /// let root = table.insert_root(0x100, 8).unwrap();
    /// let child = table.split(root, 4).unwrap();
    /// assert!(table.close(root));
    /// assert!(table.split(child, 1).is_none(), "a closing ancestor refuses a split below it");
    /// assert_eq!(table.retype_run(child, 1), Some(0x100), "a frame run is not refused");
    /// ```
    ///
    /// Name: provisional.
    pub fn close(&mut self, key: RegionKey) -> bool {
        let Some(r) = self.table.get_mut(key) else {
            return false;
        };
        r.closing = true;
        true
    }

    /// [`close`](Self::close) for a reclaim of the region alone: `Some(false)`, marking nothing,
    /// when it has live children, which such a reclaim refuses, so a refused call leaves the
    /// region open. The check and the mark share one borrow, so no split slips between them.
    /// `None` for a dead name.
    ///
    /// Name: provisional.
    pub fn close_childless(&mut self, key: RegionKey) -> Option<bool> {
        let r = self.table.get_mut(key)?;
        if r.children > 0 {
            return Some(false);
        }
        r.closing = true;
        Some(true)
    }

    /// Whether this region or a region above it is [closing](Self::close), so no object
    /// creation or split lands in it. `false` for a dead name. Test-only: an observer answering
    /// whether a region is closing is a read a caller could hold past its truth, and nothing
    /// outside the tests needs one (`can_charge` reads the mark inside the borrow that charges).
    ///
    /// Name: provisional.
    #[cfg(test)]
    #[cfg(not(loom))]
    #[must_use]
    pub(super) fn is_closing(&self, key: RegionKey) -> bool {
        let mut at = key;
        for _ in 0..N {
            let Some(r) = self.table.get(at) else {
                return false;
            };
            if r.closing {
                return true;
            }
            at = r.parent;
            if at == NO_PARENT {
                return false;
            }
        }
        false
    }

    /// **Remove the deepest live region below `root`**, one step of a subtree reclaim, after the
    /// caller has closed `root` and torn down every object in its span. The deepest descendant has
    /// no live child in the table, so the parent links of every region still below `root` stay
    /// intact for the next step. Its parent's child count drops in this borrow; no live count
    /// moves anywhere, because `root`'s counts already sum the whole subtree and its
    /// [`claim_for_destroy`](Self::claim_for_destroy) gives them all back in one ancestor walk.
    /// The removed region's pages lie in `root`'s run and go back with it.
    ///
    /// The removed region's pin is ignored, since the caller's reap tore its objects down and the
    /// closed `root` refused any new one. [`DescendantRemoval::Held`], removing nothing, when the
    /// deepest descendant holds a run in flight, or still counts a child that a concurrent claim
    /// took and has not yet returned: freeing the run under either would free pages a capability
    /// is about to name or a revoke is still reading. `None` for a dead `root`.
    ///
    /// Cost: one scan of the table, walking each entry's parent chain, per call.
    ///
    /// ```
    /// use memory_regions::{DescendantRemoval, RegionTable};
    ///
    /// let mut table = RegionTable::<8>::new();
    /// let root = table.insert_root(0x100, 16).unwrap();
    /// let child = table.split(root, 8).unwrap();
    /// let grandchild = table.split(child, 4).unwrap();
    /// assert!(table.close(root));
    /// assert_eq!(table.remove_deepest_descendant(root), Some(DescendantRemoval::Removed));
    /// assert!(table.usage(grandchild).is_none() && table.usage(child).is_some());
    /// assert_eq!(table.remove_deepest_descendant(root), Some(DescendantRemoval::Removed));
    /// assert_eq!(table.remove_deepest_descendant(root), Some(DescendantRemoval::NoneLeft));
    /// assert!(table.claim_for_destroy(root).is_some_and(|claim| claim.pages() == 16));
    /// ```
    ///
    /// Name: provisional.
    pub fn remove_deepest_descendant(&mut self, root: RegionKey) -> Option<DescendantRemoval> {
        self.table.get(root)?;
        let mut deepest: Option<(RegionKey, usize)> = None;
        for (key, _) in self.table.iter() {
            if let Some(depth) = self.depth_below(key, root)
                && deepest.is_none_or(|(_, d)| depth > d)
            {
                deepest = Some((key, depth));
            }
        }
        let Some((key, _)) = deepest else {
            return Some(DescendantRemoval::NoneLeft);
        };
        let r = self.table.get(key)?;
        if r.children > 0 || r.runs_in_flight > 0 {
            return Some(DescendantRemoval::Held);
        }
        let (parent, pages) = (r.parent, r.pages);
        self.table.remove(key);
        if let Some(p) = self.table.get_mut(parent) {
            p.children = p.children.saturating_sub(1);
            p.spent.children = p.spent.children.saturating_sub(pages);
        }
        Some(DescendantRemoval::Removed)
    }

    /// How many parent links lead from live region `n` up to `ancestor`, or `None` when `n` does
    /// not descend from it. Bounded by the capacity, for [`descends_from`](Self::descends_from)'s
    /// reason.
    fn depth_below(&self, n: RegionKey, ancestor: RegionKey) -> Option<usize> {
        let mut at = self.table.get(n).map_or(NO_PARENT, |r| r.parent);
        for depth in 1..=N {
            if at == NO_PARENT {
                return None;
            }
            if at == ancestor {
                return Some(depth);
            }
            at = self.table.get(at).map_or(NO_PARENT, |r| r.parent);
        }
        None
    }

    /// **Clear a region's object pin**, after its objects have been torn down. A no-op on a dead
    /// name.
    ///
    /// Deliberately separate from the claim, and the split is not cosmetic: tearing down a thread control block needs
    /// the scheduler lock, and the claim must never take it, because reclamation is reachable from
    /// an address space's `Drop`.
    pub fn unpin(&mut self, key: RegionKey) {
        if let Some(r) = self.table.get_mut(key) {
            r.pinned = false;
        }
    }

    /// `(watermark, pages)`: the watermark counts the pages spent on retypes and on live children, and
    /// `pages` is the region's size. `None` for a dead name.
    #[must_use]
    pub fn usage(&self, key: RegionKey) -> Option<(u64, u64)> {
        self.table.get(key).map(|r| (r.watermark, r.pages))
    }

    /// How many of the region's pages went to `on` or
    /// `None` for a dead name. An observer: no decision reads these counts, so a stale answer can
    /// print a wrong number and free nothing. `Frames` and each `Object` kind count the whole
    /// subtree (this region and every live region split from it, however deep); `Children` is this
    /// region's alone. After an out-of-order return the counts do not sum to the watermark: the
    /// child's pages leave `Children` and stay spent, the hole
    /// [`return_to_parent`](Self::return_to_parent) describes.
    ///
    /// Cost: for `Frames` and each `Object` kind the walk visits every slot and, for each, its
    /// ancestor chain, so it is O(N times depth); call it for a report, not on a hot path.
    #[must_use]
    pub fn spent(&self, key: RegionKey, on: PageUse) -> Option<u64> {
        let own = self.table.get(key)?;
        let count = |r: &Region| match on {
            PageUse::Frames => r.spent.frames,
            PageUse::Object(kind) => r.spent.objects[kind as usize],
            PageUse::Children => r.spent.children,
        };
        if on == PageUse::Children {
            return Some(count(own));
        }
        Some(
            self.table
                .iter()
                .filter(|&(n, _)| n == key || self.descends_from(n, key))
                .map(|(_, r)| count(r))
                .sum(),
        )
    }

    /// Whether live region `n` was split, directly or through its ancestors, from `ancestor`.
    /// Bounded by the capacity, because a parent chain longer than the table would be a cycle,
    /// which the split protocol cannot build.
    fn descends_from(&self, n: RegionKey, ancestor: RegionKey) -> bool {
        let mut at = self.table.get(n).map_or(NO_PARENT, |r| r.parent);
        for _ in 0..N {
            if at == NO_PARENT {
                return false;
            }
            if at == ancestor {
                return true;
            }
            at = self.table.get(at).map_or(NO_PARENT, |r| r.parent);
        }
        false
    }

    /// This region's physical span as `(base_page, pages)`, or `None` for a dead name. Object
    /// revocation needs it to find which kernel objects live inside the region.
    #[must_use]
    pub fn bounds(&self, key: RegionKey) -> Option<(u64, u64)> {
        self.table.get(key).map(|r| (r.base_page, r.pages))
    }

    /// Decide whether this region may be reclaimed, and claim it in the same borrow.
    ///
    /// `Some(claim)` transfers the exclusive right to reclaim the run, and the name is dead the
    /// instant this returns, so a second caller gets `None` whatever the interleaving. `None` means
    /// the name was already dead or the region refuses: a live object pins it, a run is in flight
    /// ([`retype_run_in_flight`](Self::retype_run_in_flight)), or a child still owns part of its
    /// run. Removing the slot before the caller's I/O also makes a retype on a region on
    /// its way back to the allocator fail.
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_regions::RegionTable;
    ///
    /// let mut table = RegionTable::<4>::new();
    /// let r = table.insert_root(0, 2).unwrap();
    /// assert!(table.claim_for_destroy(r).is_some());
    /// assert!(table.claim_for_destroy(r).is_none(), "the name stopped resolving at the first claim");
    /// ```
    ///
    /// Name: provisional, minted 2026-09-24 (UTC) with the `table` module.
    pub fn claim_for_destroy(&mut self, key: RegionKey) -> Option<DestroyClaim> {
        let r = self.table.get(key)?;
        let is_root = r.parent == NO_PARENT;
        // The refuse/root/child decision is the Kani-proved arithmetic in the crate root. The last-in-first-out
        // input is irrelevant to a refusal and to the root case, so a placeholder is honest here;
        // `return_to_parent` computes the real one against the parent's current watermark.
        // A run in flight holds the region as a pin does: its pages are about to be named.
        let held = r.pinned || r.runs_in_flight > 0;
        if destroy_outcome(held, r.children, is_root, false, r.pages) == DestroyOutcome::Refused {
            return None;
        }
        let claim = DestroyClaim {
            base_page: r.base_page,
            pages: r.pages,
            parent: r.parent,
            is_root,
        };
        // What it still counts leaves every ancestor in this borrow, and so does the region
        // itself. A claimable region counts no child that a claim of its own did not already give
        // back, so its region count is that of the descendants
        // [`remove_deepest_descendant`](Self::remove_deepest_descendant) took: none, unless a
        // subtree reclaim emptied it.
        let mut gone = r.live;
        let regions = &mut gone.0[Counted::Region.index()];
        *regions = regions.saturating_add(1);
        let mut at = r.parent;
        for _ in 0..N {
            let Some(a) = self.table.get_mut(at) else {
                break;
            };
            for (live, gone) in a.live.0.iter_mut().zip(gone.0) {
                *live = live.saturating_sub(gone);
            }
            at = a.parent;
        }
        // The generation bump. Every `MemoryRegion` capability for this region stops resolving here, and
        // that is what makes the claim single-winner rather than merely first.
        self.table.remove(key);
        Some(claim)
    }

    /// Give a claimed child's pages back to its parent's budget, after the caller has revoked every
    /// mapping in the run; a no-op for a root claim or a parent whose name has died. The last-in-first-out test
    /// and the un-bump share one borrow. The watermark then falls to the highest page still held
    /// ([`crate::coalesced_watermark`]) unless a claimed sibling is in flight, and the child count
    /// drops here rather than at the claim, so the parent cannot be reclaimed under this child's
    /// pages.
    ///
    /// Takes the claim by value, so one claim returns at most once: a second return would drop the
    /// parent's child count under a live sibling and let the parent be claimed over that sibling's
    /// pages.
    ///
    /// ```compile_fail,E0382
    /// let mut table = memory_regions::RegionTable::<4>::new();
    /// let root = table.insert_root(0x1000, 8).unwrap();
    /// let child = table.split(root, 2).unwrap();
    /// let claim = table.claim_for_destroy(child).unwrap();
    /// table.return_to_parent(claim);
    /// table.return_to_parent(claim);
    /// ```
    ///
    /// Cost: one scan of the table per return.
    ///
    /// # BUGS
    /// - A hole under a live child is not reused while that child lives.
    ///
    /// Name: provisional, minted 2026-09-24 (UTC) with the `table` module.
    pub fn return_to_parent(&mut self, claim: DestroyClaim) {
        if claim.is_root {
            return;
        }
        let Some(parent_base) = self.table.get(claim.parent).map(|p| p.base_page) else {
            return;
        };
        // What the parent still has out: how many of its children are live, and where the highest
        // one ends, in the parent's own page offsets. The returning child left the table at its
        // claim, so it is in neither figure. Offsets first, then lengths: a child lies inside its
        // parent, so neither sum can overflow, even for a parent ending at the last page number.
        let (live, live_to) = self
            .table
            .iter()
            .filter(|(_, r)| r.parent == claim.parent)
            .fold((0u32, 0u64), |(n, to), (_, r)| {
                (n + 1, to.max(r.base_page - parent_base + r.pages))
            });
        let Some(p) = self.table.get_mut(claim.parent) else {
            return;
        };
        let is_lifo_top = claim.base_page - p.base_page + claim.pages == p.watermark;
        if let DestroyOutcome::ReturnToParent { unbump } =
            destroy_outcome(false, 0, false, is_lifo_top, claim.pages)
        {
            p.watermark -= unbump;
        }
        p.children = p.children.saturating_sub(1);
        p.spent.children = p.spent.children.saturating_sub(claim.pages);
        p.watermark = coalesced_watermark(p.watermark, p.retyped_to, live_to, p.children == live);
    }
}
