//! The subtree ceilings: what a region's subtree may hold, and the refusal that names the region at its ceiling.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::ceilings`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

#[cfg(doc)]
use super::RegionTable;
use super::{NO_PARENT, ObjectKind, Region, RegionKey};

/// **What a subtree ceiling counts**: the live kernel objects of one kind, or the live regions
/// split below a region.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Counted {
    /// Kernel objects of one kind, each holding a slot in that kind's kernel table.
    Object(ObjectKind),
    /// Regions split below this one, each holding a slot in the region table.
    Region,
}

/// How many kinds [`Ceilings`] holds a count for: every [`ObjectKind`] and [`Counted::Region`].
pub(super) const COUNTED_KINDS: usize = ObjectKind::COUNT + 1;

impl Counted {
    pub(super) const fn index(self) -> usize {
        match self {
            Counted::Object(kind) => kind as usize,
            Counted::Region => ObjectKind::COUNT,
        }
    }
}

/// **A split child may hold this fraction of its root's ceiling, kind by kind**: one sixteenth. A
/// fraction of the root rather than of the parent, so a chain of splits does not shrink a deep job
/// to nothing, and the nesting still bounds every subtree by its ancestors' live counts.
pub(super) const CHILD_SHARE_OF_ROOT: u32 = 16;

/// **One count per [`Counted`] kind**: the ceilings a region's subtree lives under, or (inside the
/// table) the live counts beside them.
///
/// Name: provisional.
///
/// # Examples
///
/// ```
/// use memory_regions::{Ceilings, Counted, ObjectKind};
///
/// let ceilings = Ceilings::UNLIMITED.with(Counted::Object(ObjectKind::Thread), 32);
/// assert_eq!(ceilings.get(Counted::Object(ObjectKind::Thread)), 32);
/// assert_eq!(ceilings.get(Counted::Region), u32::MAX);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ceilings(pub(super) [u32; COUNTED_KINDS]);

impl Ceilings {
    /// No ceiling on any kind: what [`RegionTable::insert_root`] gives a root.
    ///
    /// Name: provisional.
    pub const UNLIMITED: Ceilings = Ceilings([u32::MAX; COUNTED_KINDS]);

    pub(super) const ZERO: Ceilings = Ceilings([0; COUNTED_KINDS]);

    /// These ceilings with `counted`'s set to `most`.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn with(self, counted: Counted, most: u32) -> Ceilings {
        let mut counts = self.0;
        counts[counted.index()] = most;
        Ceilings(counts)
    }

    /// The count for `counted`.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn get(self, counted: Counted) -> u32 {
        self.0[counted.index()]
    }

    /// **The ceilings a region split from `parent` lives under**: the lower of the parent's own
    /// and [`CHILD_SHARE_OF_ROOT`] of the root's, kind by kind. Every split region of one tree
    /// therefore has the same ceilings, which is why a split reads only its parent's. Integer
    /// division: a root ceiling under the share (sixteen) gives every child zero of that kind.
    pub(super) fn for_child_of(parent: &Region) -> Ceilings {
        if parent.parent != NO_PARENT {
            return parent.ceilings;
        }
        let mut counts = parent.ceilings.0;
        for count in &mut counts {
            *count /= CHILD_SHARE_OF_ROOT;
        }
        Ceilings(counts)
    }
}

/// **The nearest region whose subtree is at its ceiling**, as
/// [`RegionTable::ceiling_reached`] reports it after a refusal.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CeilingReached {
    /// The region at its ceiling: the refused one or an ancestor.
    pub region: RegionKey,
    /// How many ancestors above the refused region it sits; `0` for the region itself.
    pub levels_up: u32,
    /// Its subtree's live count, equal to `ceiling`.
    pub live: u32,
    /// Its ceiling for the refused kind.
    pub ceiling: u32,
}
