//! The region table, and the claim that makes reclamation single-winner. The crate root's
//! arithmetic is what one caller decides; this module is what happens when two callers hold a name
//! for one region, which the loom harnesses model and Kani does not.
//! [`RegionTable::claim_for_destroy`] decides and removes in one `&mut self` call, so two callers
//! cannot both pass the check, and the [`DestroyClaim`] it mints is the only right to reclaim the
//! run. Everything is in page units, `base_page` included; the kernel multiplies.
//!
//! Name: provisional, for `RegionTable`, `DestroyClaim`, `insert_root`, `claim_for_destroy` and
//! `return_to_parent`. Nouns, as the tree's naming rule asks; `RegionTable` takes its shape from the crate's name, `memory_regions`.

use generational_table::Key;

use crate::{DestroyOutcome, coalesced_watermark, destroy_outcome, split_new_watermark};

#[cfg(kani)]
mod verification;
#[cfg(kani)]
pub(crate) use verification::RegionSnapshot;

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
    base_page: u64,
    pages: u64,
    /// Pages handed out so far. A bump pointer, and the whole of the allocator.
    watermark: u64,
    /// **How far this region's own retypes reached**: the watermark just after the highest page
    /// retyped straight out of this region rather than carved into a child. Bump-only. It is the
    /// floor [`return_to_parent`](RegionTable::return_to_parent) may lower the watermark to, since
    /// a page under it may hold an object or a mapping and is never handed out twice. Name:
    /// provisional.
    retyped_to: u64,
    /// **A kernel object lives in this region**: a page here was retyped into an endpoint, an
    /// address space or a thread control block, so a claim is refused until the caller has torn the
    /// objects down and called [`unpin`](RegionTable::unpin).
    pinned: bool,
    /// **How many frame runs are carved from this region and not yet named by a capability**: a
    /// [`retype_run_in_flight`](RegionTable::retype_run_in_flight) the caller has not yet ended
    /// with [`end_run_in_flight`](RegionTable::end_run_in_flight). A claim is refused while it is
    /// above zero, so no run is freed between its carve and the capability that names it. A count
    /// rather than a bool, because two callers may each hold a run of one region, and kept apart
    /// from `pinned`, which the reclaim clears wholesale once it has reaped the objects. Name:
    /// provisional.
    runs_in_flight: u32,
    /// The region this one was split out of, or [`NO_PARENT`].
    parent: RegionKey,
    /// **How many live children were split off this region.** A count rather than a bool, so a
    /// parent becomes reclaimable again once its last child returns, which is what stops a split
    /// parent being committed for its whole lifetime.
    children: u32,
    /// **What the watermark was spent on**, one count per [`ObjectKind`] plus plain frames, and
    /// the pages currently carved into live children (`free`'s "yours" line and `slabtop` per object type). Pure bookkeeping beside the watermark: no decision in
    /// this module reads it, so it cannot become the read half of a claim.
    spent: Spent,
    /// **The most live objects of each [`Counted`] kind this region's subtree may hold at once.**
    /// Fixed when the region is made: a root's comes from its creator, a split child's from its
    /// parent ([`Ceilings::for_child_of`]), so nothing below a region can raise it.
    ceilings: Ceilings,
    /// **How many objects of each [`Counted`] kind are live in this region's subtree right now**:
    /// those retyped from this region or from any live region split below it, and for
    /// [`Counted::Region`] the live regions below it. Never above `ceilings`, kind by kind.
    live: Ceilings,
    /// **How many objects of each [`ObjectKind`] retyped straight from this region are still in
    /// their kernel tables**: this region's own share of `live`, without its children's. What
    /// [`release_object`](RegionTable::release_object) checks, so a second release of one object
    /// is refused instead of taking a count that belongs to another region of the subtree. Name:
    /// provisional.
    held: [u32; ObjectKind::COUNT],
}

/// The per-use counts behind [`RegionTable::spent`]. Bump-only like the watermark, except
/// `children`, which falls when a child's pages come back.
#[derive(Clone, Copy, Default)]
struct Spent {
    frames: u64,
    objects: [u64; ObjectKind::COUNT],
    children: u64,
}

/// **Which kind of kernel object a page was retyped into**, so the region can say afterwards what
/// its pages were spent on.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ObjectKind {
    /// An inter-process communication rendezvous (`moho_abi::object_type::RENDEZVOUS`).
    Rendezvous,
    /// An address space's root table (`moho_abi::object_type::ADDRESS_SPACE`).
    AddressSpace,
    /// A thread control block (`moho_abi::object_type::THREAD_CONTROL_BLOCK`).
    Thread,
    /// A page of the kernel's own object pool (the kernel's pool), whose contents change kind as
    /// pages are recycled, so no finer count would stay true.
    KernelPool,
    /// A notification object (`moho_abi::object_type::NOTIFICATION`). Counted, and not yet reported by any
    /// `moho_abi::usage` record: the ratified records predate this object kind (see that module's BUGS).
    Notification,
    /// A timer object (`moho_abi::object_type::TIMER`), counted and unreported for the same reason.
    Timer,
    /// A process (`moho_abi::object_type::PROCESS`), counted and unreported for the same reason.
    Process,
}

impl ObjectKind {
    /// Every kind, in [`Ceilings`] order. A new kind is one more entry here and its variant; the
    /// counts and the proofs follow this list.
    ///
    /// Name: provisional.
    pub const ALL: [ObjectKind; 7] = [
        ObjectKind::Rendezvous,
        ObjectKind::AddressSpace,
        ObjectKind::Thread,
        ObjectKind::KernelPool,
        ObjectKind::Notification,
        ObjectKind::Timer,
        ObjectKind::Process,
    ];
    const COUNT: usize = Self::ALL.len();
}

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
const COUNTED_KINDS: usize = ObjectKind::COUNT + 1;

impl Counted {
    const fn index(self) -> usize {
        match self {
            Counted::Object(kind) => kind as usize,
            Counted::Region => ObjectKind::COUNT,
        }
    }
}

/// **A split child may hold this fraction of its root's ceiling, kind by kind**: one sixteenth. A
/// fraction of the root rather than of the parent, so a chain of splits does not shrink a deep job
/// to nothing, and the nesting still bounds every subtree by its ancestors' live counts.
const CHILD_SHARE_OF_ROOT: u32 = 16;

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
pub struct Ceilings([u32; COUNTED_KINDS]);

impl Ceilings {
    /// No ceiling on any kind: what [`RegionTable::insert_root`] gives a root.
    ///
    /// Name: provisional.
    pub const UNLIMITED: Ceilings = Ceilings([u32::MAX; COUNTED_KINDS]);

    const ZERO: Ceilings = Ceilings([0; COUNTED_KINDS]);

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
    fn for_child_of(parent: &Region) -> Ceilings {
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
    base_page: u64,
    pages: u64,
    parent: RegionKey,
    is_root: bool,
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
    table: generational_table::Table<Region, N>,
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
    /// ceiling, or the table is full, and **a refusal moves nothing**: every check runs before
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

    /// Whether `name` and every ancestor are under their `counted` ceilings, so one more would
    /// fit. `false` for a dead name. The walk is bounded by the capacity, since a chain longer
    /// than the table would be a cycle, which the split protocol cannot build.
    fn can_charge(&self, key: RegionKey, counted: Counted) -> bool {
        let k = counted.index();
        let mut at = key;
        for _ in 0..N {
            let Some(r) = self.table.get(at) else {
                return false;
            };
            if r.live.0[k] >= r.ceilings.0[k] {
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
    /// ceiling, and **nothing moves** in those cases: no page, no pin and no count, so a caller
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
        // A claimable region has no children, so its subtree is itself: what it still counts, and
        // the region itself, leave every ancestor in this borrow.
        let mut gone = r.live;
        gone.0[Counted::Region.index()] = 1;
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

// --- The ordinary host tests -------------------------------------------------------------------
//
// Single-threaded: what each operation means, and that the refusals are refusals. The
// *interleavings* are the loom module below, which is a different question and a different tool.
#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn a_claim_kills_the_name_so_a_second_caller_gets_nothing() {
        let mut t = RegionTable::<4>::new();
        let r = t.insert_root(0x100, 8).unwrap();
        assert!(t.claim_for_destroy(r).is_some());
        assert!(t.claim_for_destroy(r).is_none());
        assert_eq!(t.bounds(r), None, "the name is dead, not merely claimed");
    }

    /// `len` and `is_empty` are what the region table prints as its peak: they must
    /// follow the live count up through inserts and splits and back down through claims.
    #[test]
    fn len_and_is_empty_follow_the_live_regions() {
        let mut t = RegionTable::<4>::new();
        assert_eq!((t.len(), t.is_empty()), (0, true));
        let root = t.insert_root(0, 16).unwrap();
        assert_eq!((t.len(), t.is_empty()), (1, false));
        let child = t.split(root, 4).unwrap();
        assert_eq!((t.len(), t.is_empty()), (2, false));
        let claim = t.claim_for_destroy(child).unwrap();
        t.return_to_parent(claim);
        assert_eq!((t.len(), t.is_empty()), (1, false));
        assert!(t.claim_for_destroy(root).is_some());
        assert_eq!((t.len(), t.is_empty()), (0, true));
    }

    /// Returning the top child after a hole below it lets the parent's watermark fall to the highest
    /// child still live, measured in the parent's own page offsets: the parent sits at a non-zero
    /// base so a child's end taken from the wrong origin is a different number.
    #[test]
    fn the_watermark_falls_to_the_highest_live_child_after_a_hole() {
        let mut t = RegionTable::<8>::new();
        let root = t.insert_root(0x100, 16).unwrap();
        let a = t.split(root, 4).unwrap();
        let b = t.split(root, 4).unwrap();
        let c = t.split(root, 4).unwrap();
        assert_eq!(t.usage(root), Some((12, 16)));

        let cb = t.claim_for_destroy(b).unwrap();
        t.return_to_parent(cb);
        assert_eq!(
            t.usage(root),
            Some((12, 16)),
            "a hole under `c` keeps the mark"
        );

        let cc = t.claim_for_destroy(c).unwrap();
        t.return_to_parent(cc);
        assert_eq!(
            t.usage(root),
            Some((4, 16)),
            "down to the end of `a`, not to 8"
        );
        assert!(t.bounds(a).is_some());
    }

    #[test]
    fn a_pinned_region_refuses_and_stays_alive() {
        let mut t = RegionTable::<4>::new();
        let r = t.insert_root(0x100, 8).unwrap();
        assert_eq!(t.retype_object_page(r, ObjectKind::Rendezvous), Some(0x100));
        assert!(t.claim_for_destroy(r).is_none(), "an object pins it");
        assert_eq!(t.bounds(r), Some((0x100, 8)), "a refusal must not remove");
        t.unpin(r);
        assert!(t.claim_for_destroy(r).is_some());
    }

    /// A run in flight refuses the claim until its last holder ends it, and an end on a region
    /// with none in flight takes no other caller's hold.
    #[test]
    fn a_run_in_flight_refuses_until_its_last_holder_ends_it() {
        let mut t = RegionTable::<4>::new();
        let r = t.insert_root(0x100, 8).unwrap();
        t.end_run_in_flight(r); // none in flight: must not wrap
        assert!(!t.has_runs_in_flight(r));
        assert_eq!(t.retype_run_in_flight(r, 2), Some(0x100));
        assert_eq!(t.retype_run_in_flight(r, 1), Some(0x102));
        assert!(t.has_runs_in_flight(r));
        assert_eq!(
            t.usage(r),
            Some((3, 8)),
            "a held run is carved like any other"
        );
        assert!(t.claim_for_destroy(r).is_none(), "two runs in flight");
        assert_eq!(t.bounds(r), Some((0x100, 8)), "a refusal must not remove");
        t.end_run_in_flight(r);
        assert!(t.has_runs_in_flight(r));
        assert!(t.claim_for_destroy(r).is_none(), "one run still in flight");
        t.end_run_in_flight(r);
        assert!(!t.has_runs_in_flight(r));
        assert!(t.claim_for_destroy(r).is_some());
        assert!(!t.has_runs_in_flight(r), "a dead name holds nothing");
        t.end_run_in_flight(r); // a dead name: a no-op
    }

    /// A refused carve takes no hold, so its caller owes no end; and the unpin that a reclaim
    /// makes after reaping objects leaves a run in flight held.
    #[test]
    fn a_refused_carve_holds_nothing_and_an_unpin_keeps_the_hold() {
        let mut t = RegionTable::<4>::new();
        let r = t.insert_root(0, 2).unwrap();
        assert_eq!(t.retype_run_in_flight(r, 3), None);
        assert_eq!(t.retype_run_in_flight(r, 0), None);
        assert!(!t.has_runs_in_flight(r), "a refused carve must not hold");
        assert_eq!(t.retype_run_in_flight(r, 1), Some(0));
        t.unpin(r);
        assert!(t.claim_for_destroy(r).is_none(), "the unpin is not the end");
    }

    #[test]
    fn a_parent_refuses_until_its_last_child_returns() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(0, 16).unwrap();
        let a = t.split(root, 4).unwrap();
        let b = t.split(root, 4).unwrap();
        assert!(t.claim_for_destroy(root).is_none());

        // `b` sits at the top, so it un-bumps; `a` does not, so it leaves a hole.
        let cb = t.claim_for_destroy(b).unwrap();
        t.return_to_parent(cb);
        assert_eq!(t.usage(root), Some((4, 16)));
        assert!(t.claim_for_destroy(root).is_none(), "`a` is still live");

        let ca = t.claim_for_destroy(a).unwrap();
        t.return_to_parent(ca);
        assert_eq!(
            t.usage(root),
            Some((0, 16)),
            "the last return closes the hole"
        );
        assert!(t.claim_for_destroy(root).is_some());
    }

    #[test]
    fn spending_is_counted_by_use_and_a_hole_shows_as_the_difference() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(0, 16).unwrap();
        t.retype_page(root).unwrap();
        t.retype_object_page(root, ObjectKind::Thread).unwrap();
        t.retype_object_page(root, ObjectKind::Thread).unwrap();
        t.retype_object_page(root, ObjectKind::AddressSpace)
            .unwrap();
        t.unpin(root);
        let a = t.split(root, 4).unwrap();
        let _b = t.split(root, 2).unwrap();
        let used = |on| t.spent(root, on).unwrap();
        assert_eq!(used(PageUse::Frames), 1);
        assert_eq!(used(PageUse::Object(ObjectKind::Thread)), 2);
        assert_eq!(used(PageUse::Object(ObjectKind::AddressSpace)), 1);
        assert_eq!(used(PageUse::Object(ObjectKind::Rendezvous)), 0);
        assert_eq!(used(PageUse::Children), 6);
        assert_eq!(
            t.usage(root),
            Some((10, 16)),
            "every page is one of the above"
        );

        // `a` is below `_b`, so its return leaves a hole: out of `Children`, still spent.
        let ca = t.claim_for_destroy(a).unwrap();
        t.return_to_parent(ca);
        assert_eq!(t.spent(root, PageUse::Children), Some(2));
        assert_eq!(t.usage(root), Some((10, 16)));
        assert_eq!(
            t.spent(a, PageUse::Frames),
            None,
            "a dead name answers nothing"
        );
    }

    #[test]
    fn object_counts_reach_through_every_live_descendant_and_children_do_not() {
        let mut t = RegionTable::<8>::new();
        let budget = t.insert_root(0, 64).unwrap();
        let job = t.split(budget, 16).unwrap();
        let grandchild = t.split(job, 4).unwrap();
        t.retype_object_page(job, ObjectKind::Thread).unwrap();
        t.retype_object_page(grandchild, ObjectKind::Thread)
            .unwrap();
        t.retype_page(grandchild).unwrap();
        let unrelated = t.insert_root(0x1000, 8).unwrap();
        t.retype_object_page(unrelated, ObjectKind::Thread).unwrap();

        let thread = PageUse::Object(ObjectKind::Thread);
        assert_eq!(
            t.spent(budget, thread),
            Some(2),
            "job and grandchild, not the stranger"
        );
        assert_eq!(t.spent(budget, PageUse::Frames), Some(1));
        assert_eq!(
            t.spent(budget, PageUse::Children),
            Some(16),
            "direct children only"
        );
        assert_eq!(t.spent(job, thread), Some(2));
        assert_eq!(t.spent(grandchild, thread), Some(1));
    }

    #[test]
    fn a_child_freed_out_of_order_leaves_a_hole() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(0, 16).unwrap();
        let a = t.split(root, 4).unwrap();
        let _b = t.split(root, 4).unwrap();
        let ca = t.claim_for_destroy(a).unwrap();
        assert!(!ca.is_root());
        t.return_to_parent(ca);
        assert_eq!(
            t.usage(root),
            Some((8, 16)),
            "an out-of-order return un-bumps nothing"
        );
    }

    /// The job pool's leak, in miniature: a pipeline's writer ends before its reader, so its region
    /// comes back out of order. Before 2026-10-03 the watermark stopped at 4 here for good, and the
    /// progenitor's pool lost a job's pages to every pipeline a session ran.
    #[test]
    fn a_hole_closes_when_the_child_above_it_returns() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(0, 16).unwrap();
        let a = t.split(root, 4).unwrap();
        let b = t.split(root, 4).unwrap();
        let ca = t.claim_for_destroy(a).unwrap();
        t.return_to_parent(ca);
        assert_eq!(t.usage(root), Some((8, 16)), "`b` is live above the hole");
        let cb = t.claim_for_destroy(b).unwrap();
        t.return_to_parent(cb);
        assert_eq!(
            t.usage(root),
            Some((0, 16)),
            "nothing above the hole is held"
        );
        assert_eq!(
            t.split(root, 16).map(|_| ()),
            Some(()),
            "the whole budget again"
        );
    }

    /// A sibling claimed and not yet returned is invisible to the scan, so it must hold the
    /// watermark where the last-in-first-out rule leaves it: its pages may still be mapped until the caller's
    /// revoke finishes, and a split that handed them out now would be the use-after-free.
    #[test]
    fn an_in_flight_sibling_holds_the_watermark_until_it_returns() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(0, 16).unwrap();
        let a = t.split(root, 4).unwrap();
        let b = t.split(root, 4).unwrap();
        let c = t.split(root, 4).unwrap();
        let cb = t.claim_for_destroy(b).unwrap(); // in flight: out of the table, not yet returned
        let ca = t.claim_for_destroy(a).unwrap();
        t.return_to_parent(ca);
        let cc = t.claim_for_destroy(c).unwrap();
        t.return_to_parent(cc);
        assert_eq!(
            t.usage(root),
            Some((8, 16)),
            "`b`'s run, [4, 8), stays spent"
        );
        t.return_to_parent(cb);
        assert_eq!(
            t.usage(root),
            Some((0, 16)),
            "and the last return reclaims `a`'s hole too"
        );
    }

    /// A page the parent retyped for itself is never reclaimed with the children's holes.
    #[test]
    fn a_hole_closes_down_to_the_parents_own_retypes_and_no_further() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(0, 16).unwrap();
        let a = t.split(root, 4).unwrap();
        assert_eq!(
            t.retype_page(root),
            Some(4),
            "the parent's own page, above `a`"
        );
        let b = t.split(root, 4).unwrap();
        let ca = t.claim_for_destroy(a).unwrap();
        t.return_to_parent(ca);
        let cb = t.claim_for_destroy(b).unwrap();
        t.return_to_parent(cb);
        assert_eq!(
            t.usage(root),
            Some((5, 16)),
            "the retyped page stays under the watermark"
        );
    }

    #[test]
    fn a_root_claim_frees_to_the_allocator_and_a_child_never_does() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(0x200, 8).unwrap();
        let child = t.split(root, 2).unwrap();
        let cc = t.claim_for_destroy(child).unwrap();
        assert!(!cc.is_root(), "a split child is never a root");
        assert_eq!((cc.base_page(), cc.pages()), (0x200, 2));
        t.return_to_parent(cc);
        let cr = t.claim_for_destroy(root).unwrap();
        assert!(cr.is_root());
        assert_eq!((cr.base_page(), cr.pages()), (0x200, 8));
    }

    #[test]
    fn retype_spends_the_budget_and_then_refuses() {
        let mut t = RegionTable::<4>::new();
        let r = t.insert_root(7, 2).unwrap();
        assert_eq!(t.retype_page(r), Some(7));
        assert_eq!(t.retype_page(r), Some(8));
        assert_eq!(t.retype_page(r), None, "exhausted, not an error");
        assert_eq!(t.usage(r), Some((2, 2)));
    }

    /// **A run is contiguous, a run of no pages is refused, and a run that does not fit moves
    /// nothing.** The last is the one a caller relies on: a refused retype of three pages must
    /// leave the two that remain retypable, one page at a time or as a run.
    #[test]
    fn a_refused_run_moves_nothing_and_zero_is_refused() {
        let mut t = RegionTable::<4>::new();
        let r = t.insert_root(100, 6).unwrap();
        assert_eq!(t.retype_run(r, 0), None, "a run of no pages is refused");
        assert_eq!(t.usage(r), Some((0, 6)), "and moves nothing");
        assert_eq!(t.retype_run(r, 1), Some(100));
        assert_eq!(t.usage(r), Some((1, 6)));
        assert_eq!(
            t.retype_run(r, 3),
            Some(101),
            "a run starts at the watermark"
        );
        assert_eq!(t.usage(r), Some((4, 6)), "and advances it by the whole run");
        assert_eq!(t.retype_run(r, 3), None, "three pages do not fit in two");
        assert_eq!(
            t.usage(r),
            Some((4, 6)),
            "a refused run moved the watermark"
        );
        assert_eq!(
            t.retype_run(r, u64::MAX),
            None,
            "a wrapping count is refused"
        );
        assert_eq!(t.usage(r), Some((4, 6)));
        assert_eq!(
            t.retype_run(r, 2),
            Some(104),
            "the two that remain are still a run"
        );
        assert_eq!(t.retype_page(r), None);
    }

    #[test]
    fn an_exhausted_region_pins_nothing() {
        let mut t = RegionTable::<4>::new();
        let r = t.insert_root(0, 1).unwrap();
        assert_eq!(t.retype_page(r), Some(0));
        assert_eq!(t.retype_object_page(r, ObjectKind::Rendezvous), None);
        assert!(
            t.claim_for_destroy(r).is_some(),
            "a failed object retype must not leave the region pinned"
        );
    }

    /// **The claim gate's question, asked directly.** `claim_for_destroy` consults the `children`
    /// count through `destroy_outcome` rather than through this accessor, so every test above
    /// exercises the *refusal* without ever calling `has_children`; the only call one made was on a
    /// dead name, where `get` returns `None` and the predicate inside is never evaluated. A mutation
    /// run found all four of its mutants alive on that, including the
    /// whole function replaced by `false`. The kernel asks this before it offers to destroy, so a
    /// constant answer is a region reported childless while a child still holds pages inside it.
    #[test]
    fn has_children_answers_for_the_living_the_childless_and_the_dead() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(0, 16).unwrap();
        assert!(!t.has_children(root), "a fresh root has split nothing off");

        let child = t.split(root, 4).unwrap();
        assert!(t.has_children(root));
        assert!(!t.has_children(child), "a leaf is not its own parent");

        let c = t.claim_for_destroy(child).unwrap();
        t.return_to_parent(c);
        assert!(!t.has_children(root), "the last return empties the count");
        assert!(!t.has_children(child), "and a dead name has no children");
    }

    /// **The object retype carves the same run `retype_page` does**, and until 2026-09-19 nothing
    /// said so: the tests above call it once, at watermark zero, where `base_page + watermark` and
    /// `base_page - watermark` agree and a watermark that never advances is invisible. Milestone
    /// 326's run found both. A page handed out twice is two kernel objects on one frame.
    #[test]
    fn the_object_retype_walks_the_region_one_page_at_a_time() {
        let mut t = RegionTable::<4>::new();
        let r = t.insert_root(0x40, 3).unwrap();
        assert_eq!(t.retype_object_page(r, ObjectKind::Rendezvous), Some(0x40));
        assert_eq!(t.retype_object_page(r, ObjectKind::Rendezvous), Some(0x41));
        assert_eq!(t.usage(r), Some((2, 3)));
        // And it shares one budget with the plain retype rather than keeping its own.
        assert_eq!(t.retype_page(r), Some(0x42));
        assert_eq!(
            t.retype_object_page(r, ObjectKind::Rendezvous),
            None,
            "exhausted, not an error"
        );
    }

    #[test]
    fn a_root_of_no_pages_or_past_the_last_page_number_is_refused() {
        let mut t = RegionTable::<4>::new();
        assert_eq!(t.insert_root(0x40, 0), None, "a root of no pages");
        assert_eq!(
            t.insert_root(u64::MAX, 4),
            None,
            "its end does not fit in a u64"
        );
        assert_eq!(
            t.insert_root(u64::MAX - 3, 4),
            None,
            "its end is 2^64, one past u64::MAX"
        );
        assert!(t.is_empty(), "a refused root records nothing");

        let top = t.insert_root(u64::MAX - 4, 4).unwrap();
        assert_eq!(t.retype_page(top), Some(u64::MAX - 4));
        assert_eq!(t.retype_run(top, 2), Some(u64::MAX - 3));
        assert_eq!(
            t.retype_object_page(top, ObjectKind::Rendezvous),
            Some(u64::MAX - 1)
        );
        assert_eq!(t.retype_page(top), None, "exhausted, not a panic");
    }

    #[test]
    fn a_child_at_the_top_of_the_page_number_space_returns_to_its_parent() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root(u64::MAX - 8, 8).unwrap();
        let low = t.split(root, 4).unwrap();
        let high = t.split(root, 4).unwrap();
        assert_eq!(t.bounds(high), Some((u64::MAX - 4, 4)));

        let claim = t.claim_for_destroy(high).unwrap();
        t.return_to_parent(claim);
        assert_eq!(
            t.usage(root),
            Some((4, 8)),
            "the top child gave its pages back"
        );
        let claim = t.claim_for_destroy(low).unwrap();
        t.return_to_parent(claim);
        assert_eq!(t.usage(root), Some((0, 8)));
    }

    #[test]
    fn a_full_table_refuses_rather_than_overwriting() {
        let mut t = RegionTable::<2>::new();
        assert!(t.insert_root(0, 1).is_some());
        assert!(t.insert_root(1, 1).is_some());
        assert!(t.insert_root(2, 1).is_none(), "no slot left");
    }

    #[test]
    fn a_dead_name_is_inert_everywhere() {
        let mut t = RegionTable::<2>::new();
        let r = t.insert_root(0, 4).unwrap();
        let claim = t.claim_for_destroy(r).unwrap();
        assert!(claim.is_root());
        assert_eq!(t.retype_page(r), None);
        assert_eq!(t.retype_object_page(r, ObjectKind::Rendezvous), None);
        assert_eq!(t.split(r, 1), None);
        assert!(!t.has_children(r));
        assert_eq!(t.usage(r), None);
        t.unpin(r); // must not panic
    }

    // --- Subtree ceilings ----------------------------------------------------------------------

    const THREAD: Counted = Counted::Object(ObjectKind::Thread);
    const RENDEZVOUS: Counted = Counted::Object(ObjectKind::Rendezvous);

    fn every(most: u32) -> Ceilings {
        Ceilings([most; COUNTED_KINDS])
    }

    #[test]
    fn a_retype_refused_at_a_ceiling_moves_no_page_pin_or_count() {
        let mut t = RegionTable::<4>::new();
        let root = t.insert_root_with_ceilings(0, 100, every(3)).unwrap();
        for _ in 0..3 {
            t.retype_object_page(root, ObjectKind::Thread).unwrap();
        }
        t.unpin(root);
        assert_eq!(t.retype_object_page(root, ObjectKind::Thread), None);
        assert_eq!(t.usage(root), Some((3, 100)), "no page spent");
        assert_eq!(
            t.live_and_ceiling(root, THREAD),
            Some((3, 3)),
            "no count moved"
        );
        assert!(
            t.claim_for_destroy(root).is_some(),
            "and no pin: the refusal left the region claimable"
        );
    }

    #[test]
    fn each_kind_has_its_own_ceiling() {
        let mut t = RegionTable::<4>::new();
        let root = t
            .insert_root_with_ceilings(0, 100, Ceilings::UNLIMITED.with(THREAD, 1))
            .unwrap();
        t.retype_object_page(root, ObjectKind::Thread).unwrap();
        assert_eq!(t.retype_object_page(root, ObjectKind::Thread), None);
        assert!(t.retype_object_page(root, ObjectKind::Rendezvous).is_some());
        assert!(t.retype_object_page(root, ObjectKind::Timer).is_some());
    }

    #[test]
    fn a_split_child_gets_a_sixteenth_of_its_roots_ceilings_at_every_depth() {
        let mut t = RegionTable::<8>::new();
        let root = t.insert_root_with_ceilings(0, 1000, every(160)).unwrap();
        let child = t.split(root, 500).unwrap();
        let grandchild = t.split(child, 10).unwrap();
        let great = t.split(grandchild, 1).unwrap();
        for r in [child, grandchild, great] {
            assert_eq!(t.live_and_ceiling(r, THREAD), Some((0, 10)));
        }
        let unlimited = t.insert_root(2000, 10).unwrap();
        let below = t.split(unlimited, 1).unwrap();
        assert_eq!(
            t.live_and_ceiling(below, THREAD),
            Some((0, u32::MAX / CHILD_SHARE_OF_ROOT))
        );
    }

    #[test]
    fn sibling_trees_together_never_pass_their_parents_ceiling() {
        let mut t = RegionTable::<64>::new();
        let root = t.insert_root_with_ceilings(0, 10_000, every(48)).unwrap();
        let mut made = 0;
        for _ in 0..20 {
            let Some(c) = t.split(root, 100) else { break };
            while t.retype_object_page(c, ObjectKind::Thread).is_some() {
                made += 1;
            }
        }
        assert_eq!(made, 48, "three a child, until the root's 48");
        assert_eq!(t.live_and_ceiling(root, THREAD), Some((48, 48)));
    }

    #[test]
    fn a_reclaimed_region_tree_gives_back_every_count_it_held() {
        let mut t = RegionTable::<8>::new();
        let root = t.insert_root_with_ceilings(0, 1000, every(64)).unwrap();
        let job = t.split(root, 500).unwrap();
        let inner = t.split(job, 100).unwrap();
        t.retype_object_page(inner, ObjectKind::Rendezvous).unwrap();
        t.retype_object_page(inner, ObjectKind::Thread).unwrap();
        t.retype_object_page(job, ObjectKind::Process).unwrap();
        assert!(t.release_object(inner, ObjectKind::Thread)); // reaped before the reclaim
        assert_eq!(t.live_and_ceiling(root, RENDEZVOUS), Some((1, 64)));
        assert_eq!(t.live_and_ceiling(root, Counted::Region), Some((2, 64)));
        assert_eq!(t.live_and_ceiling(job, Counted::Region), Some((1, 4)));

        for r in [inner, job] {
            t.unpin(r);
            let claim = t.claim_for_destroy(r).unwrap();
            t.return_to_parent(claim);
        }
        for k in 0..COUNTED_KINDS {
            assert_eq!(t.table.get(root).unwrap().live.0[k], 0, "kind {k}");
        }
        assert!(t.release_object(inner, ObjectKind::Rendezvous)); // a dead name: inert
        assert_eq!(t.live_and_ceiling(root, RENDEZVOUS), Some((0, 64)));
    }

    #[test]
    fn a_released_object_gives_its_count_back_to_its_region_and_every_ancestor() {
        let mut t = RegionTable::<8>::new();
        let root = t.insert_root_with_ceilings(0, 1000, every(32)).unwrap();
        let job = t.split(root, 500).unwrap();
        let inner = t.split(job, 100).unwrap();
        for _ in 0..2 {
            t.retype_object_page(inner, ObjectKind::Thread).unwrap();
        }
        assert_eq!(
            t.retype_object_page(inner, ObjectKind::Thread),
            None,
            "the inner region is at its ceiling of 32 / 16"
        );

        assert!(t.release_object(inner, ObjectKind::Thread));
        assert_eq!(t.live_and_ceiling(inner, THREAD), Some((1, 2)));
        assert_eq!(t.live_and_ceiling(job, THREAD), Some((1, 2)));
        assert_eq!(t.live_and_ceiling(root, THREAD), Some((1, 32)));
        assert!(
            t.retype_object_page(inner, ObjectKind::Thread).is_some(),
            "the released place is free to use again"
        );
    }

    #[test]
    fn a_second_release_of_one_object_is_refused_and_moves_nothing() {
        let mut t = RegionTable::<8>::new();
        let root = t.insert_root_with_ceilings(0, 1000, every(64)).unwrap();
        let job = t.split(root, 500).unwrap();
        let inner = t.split(job, 100).unwrap();
        t.retype_object_page(job, ObjectKind::Thread).unwrap();
        t.retype_object_page(inner, ObjectKind::Thread).unwrap();
        assert_eq!(t.live_and_ceiling(root, THREAD), Some((2, 64)));

        assert!(t.release_object(job, ObjectKind::Thread));
        assert!(
            !t.release_object(job, ObjectKind::Thread),
            "the job's one thread has already been released"
        );
        assert_eq!(t.live_and_ceiling(job, THREAD), Some((1, 4)));
        assert_eq!(
            t.live_and_ceiling(root, THREAD),
            Some((1, 64)),
            "the inner region's thread still counts against the root"
        );
        assert!(
            !t.release_object(root, ObjectKind::Thread),
            "the root retyped no thread itself"
        );
        assert_eq!(t.live_and_ceiling(root, THREAD), Some((1, 64)));
        assert!(t.release_object(inner, ObjectKind::Thread));
        assert_eq!(t.live_and_ceiling(root, THREAD), Some((0, 64)));
    }

    #[test]
    fn a_split_refused_at_the_region_ceiling_moves_nothing() {
        let mut t = RegionTable::<64>::new();
        let root = t
            .insert_root_with_ceilings(0, 1000, Ceilings::UNLIMITED.with(Counted::Region, 32))
            .unwrap();
        let job = t.split(root, 100).unwrap();
        for _ in 0..2 {
            t.split(job, 1).unwrap();
        }
        assert_eq!(
            t.split(job, 1),
            None,
            "two below the job, its ceiling of 32 / 16"
        );
        assert_eq!(t.usage(job), Some((2, 100)), "no page carved");
        assert_eq!(t.live_and_ceiling(job, Counted::Region), Some((2, 2)));
        assert_eq!(t.live_and_ceiling(root, Counted::Region), Some((3, 32)));
        assert!(
            t.split(root, 1).is_some(),
            "a sibling of the job still splits"
        );
    }

    /// **A split refused for a full table moves nothing**: the parent's watermark, child count,
    /// spending and region counts stay as they were, so once its one real child returns the
    /// parent is whole and reclaimable. A refusal that moved the parent first would leave a child
    /// count no child could ever bring back down.
    #[test]
    fn a_split_refused_for_a_full_table_leaves_the_parent_unchanged() {
        let mut t = RegionTable::<2>::new();
        let root = t.insert_root(0x1000, 8).unwrap();
        let child = t.split(root, 2).unwrap(); // the second and last slot
        let before = (
            t.usage(root),
            t.spent(root, PageUse::Children),
            t.live_and_ceiling(root, Counted::Region),
        );
        assert_eq!(t.split(root, 2), None, "no free slot");
        assert_eq!(
            (
                t.usage(root),
                t.spent(root, PageUse::Children),
                t.live_and_ceiling(root, Counted::Region),
            ),
            before,
            "watermark, spending and region count unmoved"
        );
        assert_eq!(t.usage(root), Some((2, 8)));
        let claim = t.claim_for_destroy(child).unwrap();
        t.return_to_parent(claim);
        assert!(!t.has_children(root), "no child count without a child");
        assert_eq!(t.usage(root), Some((0, 8)), "the budget whole again");
        assert!(
            t.claim_for_destroy(root).is_some(),
            "and the parent reclaimable"
        );
    }

    #[test]
    fn the_nearest_ancestor_at_its_ceiling_is_the_one_named() {
        let mut t = RegionTable::<8>::new();
        let root = t
            .insert_root_with_ceilings(0, 1000, Ceilings::UNLIMITED.with(THREAD, 32))
            .unwrap();
        let job = t.split(root, 500).unwrap();
        let inner = t.split(job, 100).unwrap();
        assert_eq!(t.ceiling_reached(inner, THREAD), None);
        let dead = {
            let spare = t.split(root, 10).unwrap();
            let claim = t.claim_for_destroy(spare).unwrap();
            t.return_to_parent(claim);
            spare
        };
        assert_eq!(
            t.ceiling_reached(dead, THREAD),
            None,
            "a dead name reaches nothing"
        );
        t.retype_object_page(inner, ObjectKind::Thread).unwrap();
        t.retype_object_page(job, ObjectKind::Thread).unwrap();
        assert_eq!(
            t.ceiling_reached(inner, THREAD),
            Some(CeilingReached {
                region: job,
                levels_up: 1,
                live: 2,
                ceiling: 2
            }),
            "the inner region holds one of its two; the job, both of its"
        );
        assert_eq!(t.retype_object_page(inner, ObjectKind::Thread), None);
        assert_eq!(
            t.ceiling_reached(job, THREAD),
            Some(CeilingReached {
                region: job,
                levels_up: 0,
                live: 2,
                ceiling: 2
            }),
            "the region itself at its ceiling is zero levels up"
        );
    }
}

// --- The loom model ----------------------------------------------------------------------------
#[cfg(all(test, loom))]
mod interleavings {
    //! Every interleaving of the region claim, and every reordering C11 permits within it. Run with
    //! `--cfg loom`.
    //!
    //! The protocol is lock-based, so loom searches the interleaving of critical sections, not
    //! memory orderings: the model assumes mutual exclusion and says nothing about whether
    //! `InterruptSafeMutualExclusionLock` delivers it. The harnesses use `RegionTable<2>` or `<4>`, not the kernel's 256,
    //! because the search is exponential in the interleavings and nothing in the protocol depends
    //! on capacity. Every other input is the kernel's own source.

    use loom::sync::{Arc, Mutex};
    use loom::thread;

    use super::*;

    /// **Non-vacuity, which a model checker needs for exactly the reason a solver does.**
    ///
    /// A harness whose interesting branch is never reached passes without checking anything, and
    /// reports success while doing it. Kani's answer is `kani::cover!`; loom has no equivalent, so
    /// these count reachability across the model's executions and the harness asserts on the count
    /// afterwards. The flag is a *real* atomic, deliberately: it lives outside the model and
    /// accumulates across every execution loom runs, where a loom atomic would be reset by each.
    ///
    /// A harness that cannot reach a state it claims to cover proves nothing, so each
    /// harness marks the states it must see and fails if one was never reached.
    struct Reached(core::sync::atomic::AtomicBool);

    impl Reached {
        const fn new() -> Self {
            Self(core::sync::atomic::AtomicBool::new(false))
        }
        fn mark(&self) {
            self.0.store(true, core::sync::atomic::Ordering::Relaxed);
        }
        fn assert(&self, what: &str) {
            assert!(
                self.0.load(core::sync::atomic::Ordering::Relaxed),
                "vacuous harness: no execution ever reached {what}, so nothing was checked"
            );
        }
    }

    /// **The spending observer never sees a child's pages half returned** (`MemoryRegion::USAGE`). One thread reclaims a child and returns its pages;
    /// the other asks the parent what is carved into children. Every execution must read the whole
    /// child or none of it, and loom must be seen reaching both answers.
    #[test]
    fn a_spending_read_racing_a_return_sees_all_of_a_child_or_none() {
        static SAW_BEFORE: Reached = Reached::new();
        static SAW_AFTER: Reached = Reached::new();

        loom::model(|| {
            let table = Arc::new(Mutex::new(RegionTable::<4>::new()));
            let (parent, child) = {
                let mut t = table.lock().unwrap();
                let parent = t.insert_root(0, 8).unwrap();
                (parent, t.split(parent, 3).unwrap())
            };
            let reclaimer = {
                let table = Arc::clone(&table);
                thread::spawn(move || {
                    let claim = table.lock().unwrap().claim_for_destroy(child).unwrap();
                    // The kernel's revoke runs here, with the lock released.
                    table.lock().unwrap().return_to_parent(claim);
                })
            };
            let seen = table.lock().unwrap().spent(parent, PageUse::Children);
            reclaimer.join().unwrap();
            match seen {
                Some(3) => SAW_BEFORE.mark(),
                Some(0) => SAW_AFTER.mark(),
                other => panic!("a read saw part of a child: {other:?}"),
            }
        });
        SAW_BEFORE.assert("a read before the return");
        SAW_AFTER.assert("a read after the return");
    }

    /// **The property the whole reclamation path rests on: two callers, one winner.**
    ///
    /// The kernel reaches `destroy` for one region by two routes that can run concurrently on two
    /// cores, an owner's `MemoryRegion::DESTROY` and a supervisor's `rendezvous::REAP`. Each thread here
    /// takes the lock, claims, and (if it won) runs the free loop, counting the run. Loom fails the
    /// model on any execution where the count reaches two.
    ///
    /// The two `Reached` flags are what make it non-vacuous: they assert that loom really explored
    /// both winners, rather than running one order twice.
    #[test]
    fn two_destroyers_race_and_exactly_one_reclaims() {
        static FIRST_WON: Reached = Reached::new();
        static SECOND_WON: Reached = Reached::new();

        loom::model(|| {
            let table = Arc::new(Mutex::new(RegionTable::<2>::new()));
            let key = table.lock().unwrap().insert_root(0x1000, 4).unwrap();
            // Stands in for the frame allocator: how many times the free loop ran over this run,
            // and which thread ran it. Two is the double free, in the units the bug report used.
            let freed = Arc::new(Mutex::new(Vec::<usize>::new()));

            let handles: Vec<_> = (0..2usize)
                .map(|who| {
                    let table = Arc::clone(&table);
                    let freed = Arc::clone(&freed);
                    thread::spawn(move || {
                        let claim = table.lock().unwrap().claim_for_destroy(key);
                        if let Some(claim) = claim {
                            assert!(claim.is_root(), "a created region frees to the allocator");
                            assert_eq!((claim.base_page(), claim.pages()), (0x1000, 4));
                            // The kernel revokes and frees HERE, with the lock released. That
                            // release is what the pre-claim protocol could not survive.
                            freed.lock().unwrap().push(who);
                        }
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }

            let freed = freed.lock().unwrap();
            assert_eq!(
                freed.len(),
                1,
                "exactly one caller may free a region's pages, and this execution had {}",
                freed.len()
            );
            match freed[0] {
                0 => FIRST_WON.mark(),
                _ => SECOND_WON.mark(),
            }
        });

        FIRST_WON.assert("an execution in which the first destroyer won");
        SECOND_WON.assert("an execution in which the second destroyer won");
    }

    /// The falsification witness: the pre-claim protocol, and loom finding its double free.
    ///
    /// A model that cannot fail proves nothing so
    /// the broken protocol lives here permanently, written against this module's private internals
    /// in the shape the kernel's destroy had before the claim: check under the lock, release it,
    /// revoke, free every page, and remove the slot last. The assertion is inverted on purpose:
    /// this harness passes only when loom finds an execution in which both callers free the same
    /// run.
    #[test]
    fn the_pre_fix_protocol_double_frees_and_this_model_finds_it() {
        static DOUBLE_FREE: Reached = Reached::new();

        /// The kernel's destroy as it stood before the claim. Kept in the test module rather
        /// than in the crate's API so that nothing outside a loom run can call it.
        fn destroy_with_the_gap(
            table: &Mutex<RegionTable<2>>,
            key: RegionKey,
            freed: &Mutex<usize>,
        ) {
            // 1. Decide under the lock.
            let captured = {
                let guard = table.lock().unwrap();
                let Some(r) = guard.table.get(key) else {
                    return;
                };
                let is_root = r.parent == NO_PARENT;
                if destroy_outcome(r.pinned, r.children, is_root, false, r.pages)
                    == DestroyOutcome::Refused
                {
                    return;
                }
                (r.base_page, r.pages)
            };
            // 2. Release the lock and revoke every mapping in the run. This is the gap.
            thread::yield_now();
            // 3. Free every page, whether or not anyone else already did.
            let _ = captured;
            *freed.lock().unwrap() += 1;
            // 4. And only now remove the slot, far too late to have decided anything.
            table.lock().unwrap().table.remove(key);
        }

        loom::model(|| {
            let table = Arc::new(Mutex::new(RegionTable::<2>::new()));
            let key = table.lock().unwrap().insert_root(0x1000, 4).unwrap();
            let freed = Arc::new(Mutex::new(0usize));

            let handles: Vec<_> = (0..2)
                .map(|_| {
                    let table = Arc::clone(&table);
                    let freed = Arc::clone(&freed);
                    thread::spawn(move || destroy_with_the_gap(&table, key, &freed))
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }

            let freed = *freed.lock().unwrap();
            assert!(freed >= 1, "somebody must reclaim the region");
            if freed == 2 {
                DOUBLE_FREE.mark();
            }
        });

        DOUBLE_FREE.assert(
            "an execution in which both callers freed the same run, \
             which is the bug the claim fixed and this model must be able to see",
        );
    }

    /// **A retype never hands out a page the reclaim is about to free.**
    ///
    /// The other half of why the slot comes out first. Before the fix, the removal happened after
    /// the free loop, so a `retype_page` landing in the gap resolved the name and returned a page
    /// that was already on its way back to the allocator. Claiming and removing in one borrow makes
    /// the two outcomes exclusive: whichever wins, the loser gets `None`.
    #[test]
    fn a_retype_never_hands_out_a_page_the_reclaim_is_about_to_free() {
        static RETYPE_WON: Reached = Reached::new();
        static CLAIM_WON: Reached = Reached::new();

        loom::model(|| {
            let table = Arc::new(Mutex::new(RegionTable::<2>::new()));
            let key = table.lock().unwrap().insert_root(0x2000, 4).unwrap();
            let outcome = Arc::new(Mutex::new((None::<u64>, false)));

            let retyper = {
                let table = Arc::clone(&table);
                let outcome = Arc::clone(&outcome);
                thread::spawn(move || {
                    let page = table.lock().unwrap().retype_page(key);
                    outcome.lock().unwrap().0 = page;
                })
            };
            let destroyer = {
                let table = Arc::clone(&table);
                let outcome = Arc::clone(&outcome);
                thread::spawn(move || {
                    let claim = table.lock().unwrap().claim_for_destroy(key);
                    if let Some(claim) = claim {
                        assert_eq!(claim.pages(), 4);
                        outcome.lock().unwrap().1 = true;
                    }
                })
            };
            retyper.join().unwrap();
            destroyer.join().unwrap();

            let (page, claimed) = *outcome.lock().unwrap();
            // The claim is unconditional here (nothing pins the region and it has no children), so
            // the only question is which side of the removal the retype landed on.
            assert!(claimed, "an unpinned childless region must be reclaimable");
            match page {
                Some(p) => {
                    assert_eq!(p, 0x2000, "the retype ran first, on a live region");
                    RETYPE_WON.mark();
                }
                None => CLAIM_WON.mark(),
            }
        });

        RETYPE_WON.assert("an execution in which the retype ran before the claim");
        CLAIM_WON.assert("an execution in which the claim killed the name first");
    }

    /// **A split never carves from a region another caller has claimed.**
    ///
    /// The same exclusion one level along, and it matters more than the retype case because a child
    /// that outlived its parent's reclamation would hold a name for pages already back in the
    /// allocator. Exactly one of the two can succeed.
    #[test]
    fn a_split_and_a_claim_on_one_parent_cannot_both_succeed() {
        static SPLIT_WON: Reached = Reached::new();
        static CLAIM_WON: Reached = Reached::new();

        loom::model(|| {
            let table = Arc::new(Mutex::new(RegionTable::<4>::new()));
            let parent = table.lock().unwrap().insert_root(0x3000, 8).unwrap();
            let outcome = Arc::new(Mutex::new((None::<RegionKey>, false)));

            let splitter = {
                let table = Arc::clone(&table);
                let outcome = Arc::clone(&outcome);
                thread::spawn(move || {
                    let child = table.lock().unwrap().split(parent, 2);
                    outcome.lock().unwrap().0 = child;
                })
            };
            let destroyer = {
                let table = Arc::clone(&table);
                let outcome = Arc::clone(&outcome);
                thread::spawn(move || {
                    let claim = table.lock().unwrap().claim_for_destroy(parent);
                    if let Some(claim) = claim {
                        assert!(claim.is_root());
                        outcome.lock().unwrap().1 = true;
                    }
                })
            };
            splitter.join().unwrap();
            destroyer.join().unwrap();

            let (child, claimed) = *outcome.lock().unwrap();
            assert!(
                !(child.is_some() && claimed),
                "a claimed parent must not also have been carved: the child would name freed pages"
            );
            if child.is_some() {
                SPLIT_WON.mark();
            }
            if claimed {
                CLAIM_WON.mark();
            }
        });

        SPLIT_WON.assert("an execution in which the split ran first and the claim was refused");
        CLAIM_WON.assert("an execution in which the claim ran first and the split found no parent");
    }

    /// **A parent is never reclaimed while a child's pages are still in flight.**
    ///
    /// The child's slot comes out at its claim, but the parent's child count drops only in
    /// `return_to_parent`, after the caller has revoked the run. Those two facts together are what
    /// keep the parent refusing across the whole window in which the child's pages are neither the
    /// child's nor yet the parent's.
    ///
    /// The flag lives under the same lock as the table on purpose. A separate lock would let the
    /// parent's claim land between the return and the flag's store, and the harness would be
    /// checking its own bookkeeping rather than the protocol.
    #[test]
    fn a_parent_is_never_reclaimed_while_its_child_is_returning() {
        static PARENT_LOST: Reached = Reached::new();
        static PARENT_WON: Reached = Reached::new();

        loom::model(|| {
            // `.1` is "the child has finished returning its pages", written under the table's lock.
            let shared = Arc::new(Mutex::new((RegionTable::<4>::new(), false)));
            let (parent, child) = {
                let mut guard = shared.lock().unwrap();
                let p = guard.0.insert_root(0x4000, 8).unwrap();
                let c = guard.0.split(p, 4).unwrap();
                (p, c)
            };

            let reaper = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    let claim = shared.lock().unwrap().0.claim_for_destroy(child).unwrap();
                    // The kernel revokes the child's run here, lock released.
                    thread::yield_now();
                    let mut guard = shared.lock().unwrap();
                    guard.0.return_to_parent(claim);
                    guard.1 = true;
                })
            };
            let owner = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    let mut guard = shared.lock().unwrap();
                    if guard.0.claim_for_destroy(parent).is_some() {
                        assert!(
                            guard.1,
                            "the parent was reclaimed while its child's pages were in flight"
                        );
                        true
                    } else {
                        false
                    }
                })
            };
            reaper.join().unwrap();
            if owner.join().unwrap() {
                PARENT_WON.mark();
            } else {
                PARENT_LOST.mark();
            }
        });

        PARENT_LOST.assert("an execution in which the parent's claim was refused");
        PARENT_WON.assert("an execution in which the parent's claim ran after the child returned");
    }
}
