//! Capability revocation and untyped reclamation: the mapping log.
//!
//! Every mapping of an untyped-derived page is recorded with the capability it was made under, in
//! log pages retyped from the mapping space's own region. Reclamation (`memory_region::destroy`)
//! unmaps a page from every space, whoever mapped it; `PageFrame::REVOKE` unmaps only what the
//! revoked capability's derivation family mapped. The semantics are §13 (capability revocation and
//! untyped reclamation) and §132 (what `PageFrame::REVOKE` owes an overlapping run); the design is
//! nifeos/record:notes/mapping-log.md.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use crate::arch::mmu;
use crate::sync::{InterruptSafeGuard, InterruptSafeMutualExclusionLock, rank};

/// One recorded mapping: `va` in the owning space maps `phys`, under the capability whose run
/// starts at `object`. `phys == 0` is a tombstone (no real frame is 0). The run's base names a
/// capability and all its derivatives, because `Capability::derive` never changes the object; a mapping
/// made with no capability records the page itself (`object == phys`).
///
/// # BUGS
///
/// Two capabilities sharing a base but not a length are one object here, so a revoke of the shorter
/// unmaps the longer one's mappings of the pages they share. See nifeos/record:notes/mapping-log.md.
#[repr(C)]
#[derive(Clone, Copy)]
struct LogEntry {
    phys: PhysicalMemoryAddress,
    va: VirtualCpuAddress,
    /// The base address of the run named by the capability this mapping was made under, or
    /// [`TABLE`] for a page table rather than a mapping.
    object: u64,
}

/// The `object` of a record that is a page table, not a mapping: `(table, va, TABLE)`, the table's
/// own page and the address whose map built it. [`revoke_region`] cuts such a table out of the
/// space's walk before the region that paid for it goes back.
///
/// A real object is a page address, page aligned and at least `0x4000_0000`, so 1 can never be one.
/// Every reader of a record must ask [`LogEntry::is_table`]; a reader that forgot would treat a
/// table as a mapped page. See nifeos/record:notes/mapping-log.md.
///
/// Name: provisional.
const TABLE: u64 = 1;

impl LogEntry {
    /// A page-table record ([`TABLE`]) rather than a mapping. A tombstone is neither.
    fn is_table(&self) -> bool {
        self.phys.get() != 0 && self.object == TABLE
    }

    /// A mapping record: live, and not a table.
    fn is_mapping(&self) -> bool {
        self.phys.get() != 0 && self.object != TABLE
    }
}

/// How many entries fit a log page after its header: `16 + 24 * 170 == 4096`, which the `LogPage`
/// size assertion holds. `program_table::root_growth` counts the progenitor's growth margin in it,
/// so it is defined there.
///
/// A benchmark input: [`MappingHold::record_mapping`] scans the head page for a tombstone before it
/// appends, so recording a mapping costs time linear in this; `map_el0` is measured moving with it.
/// nifeos/record:notes/mapping-log.md has the measurements.
const LOG_ENTRIES: usize = program_table::root_growth::MAPPING_RECORDS_PER_PAGE as usize;

/// How many log pages `n` recorded mappings cost, for a caller sizing an address space's backing
/// region. Every mapping is recorded and the space's own region pays, so a caller that maps a large
/// window (a whole initial ramdisk) must budget for its records as well as its page tables.
pub fn log_pages_for(n: u64) -> u64 {
    n.div_ceil(LOG_ENTRIES as u64)
}

/// What authority a mapping was made under, which [`MappingHold::record_mapping`] requires (see
/// nifeos/record:design/decisions/0132-overlapping-page-frame-runs.md). An enum rather than a bare address so
/// every call site states the case: most mapping sites map a page no capability names.
///
/// Name: ratified 2026-08-27 (calef). Landed as `MappedUnder`; renamed to `PageMapSource` on
/// request, since "mapping" alone is overloaded across this tree (page mappings, capability
/// derivation, filesystem grants) and this tree already has an established, narrower term for
/// exactly this concept: `crates/pmap`, "page map." `Source` matches this tree's existing pattern
/// for a small enum naming where something came from (`grant_plan::Source`).
#[derive(Clone, Copy)]
pub enum PageMapSource {
    /// The capability whose object begins at this physical address, **and every capability derived
    /// from it**: `Capability::derive` narrows rights and never changes the object, so one address names
    /// the whole family. For a `PageFrame` run this is the run's base, not the page being mapped.
    ///
    /// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-6. Spelled out from
    /// `Cap` under the capability ruling of 2026-10-06 (UTC).
    Capability(u64),
    /// No capability names this page. `MemoryRegion::MAP` retypes and maps in one step, and the
    /// kernel's own loaders map pages straight into a space they are building; in both cases there
    /// is no derivation family for a revoke to be scoped to, so the page stands as its own object.
    NoCapability,
}

impl PageMapSource {
    /// The object address to file with the record: the run's base, or the mapped page itself when
    /// nothing names it.
    fn object(self, phys: u64) -> u64 {
        match self {
            PageMapSource::Capability(base) => base,
            PageMapSource::NoCapability => phys,
        }
    }
}

// Locks that guard struct fields in this file:
//     S    `SPACES`

/// A live address space, as revocation sees it: where its tables root, which region pays for its
/// records, its TLB tag, and its chain of log pages.
struct SpaceLog {
    root: PhysicalMemoryAddress, // [S]
    region: u64,                 // [S]
    /// The space's TLB tag, which [`revoke_region`] flushes after cutting a table out of it: a cut
    /// takes a whole span, and only a flush by tag reaches every page and every cached walk in it.
    asid: u16, // [S]
    log: chain::LogChain,        // [S]
}

impl SpaceLog {
    /// Tombstone every mapping record whose address lies in `[base, base + span)`: what hung
    /// beneath a table [`revoke_region`] has just cut, which no longer translates and must not go on
    /// being listed or revoked. Table records in the span are left alone: one that was beneath the
    /// cut is unreachable and its own region's destroy drops it, and one above it is still linked
    /// and still owed its own cut.
    fn forget_mappings_within(&mut self, base: VirtualCpuAddress, span: u64) {
        for (_, page) in self.log.pages_mut() {
            for e in page.used_mut() {
                if e.is_mapping() && e.va >= base && e.va.get() - base.get() < span {
                    e.phys = PhysicalMemoryAddress::new(0);
                }
            }
        }
    }
}

/// A space's chain of log pages, and the one place in the kernel that turns a physical address into
/// a log page. Names provisional.
///
/// - The lock is held by a borrow: every walk takes `&mut LogChain`, and a `LogChain` lives only in
///   a [`SpaceLog`] inside `SPACES`, from [`register_space`] until [`forget_root`], so a mutable
///   borrow of one is a borrow of the held registry.
/// - Membership is held by privacy: `head`, a page's `next` and [`chain::Pages`]' cursor are
///   private, and [`chain::LogChain::grow`], their only writer, links only a page `retype_page` has
///   just handed this log. A caller-chosen address (`LIST`'s cursor) must be found on the chain by
///   walking.
mod chain {
    use super::{LOG_ENTRIES, LogEntry, PhysicalMemoryAddress, mmu};

    /// One page of mapping records, retyped from the owning space's region. Exactly one frame.
    #[repr(C)]
    pub(super) struct LogPage {
        /// Physical address of the next (older) log page in this space's chain; 0 ends it.
        /// Private: [`LogChain::grow`] is its only writer.
        next: PhysicalMemoryAddress,
        /// High-water mark of entries ever written here. Slots below it may be tombstones.
        pub(super) used: u64,
        pub(super) entries: [LogEntry; LOG_ENTRIES],
    }

    const _: () = assert!(size_of::<LogPage>() == page_frames::FRAME_BYTES as usize);

    impl LogPage {
        /// Every slot this page has ever written, tombstones included. A slice rather than an
        /// iterator chained across pages, because a `flat_map` over the chain is measurably slower
        /// on `map_el0` and `spawn_el0` (nifeos/record:notes/mapping-log.md).
        pub(super) fn used_mut(&mut self) -> &mut [LogEntry] {
            let used = (self.used as usize).min(LOG_ENTRIES);
            &mut self.entries[..used]
        }
    }

    /// The newest log page's physical address; 0 until the first record needs one. Not `Clone`.
    pub(super) struct LogChain {
        head: PhysicalMemoryAddress,
    }

    impl LogChain {
        /// A chain with no pages, for a space that has recorded nothing yet.
        pub(super) const EMPTY: Self = Self {
            head: PhysicalMemoryAddress::new(0),
        };

        /// This chain's pages, newest first, each with its physical address.
        pub(super) fn pages_mut(&mut self) -> Pages<'_> {
            Pages {
                next: self.head,
                _chain: core::marker::PhantomData,
            }
        }

        /// Link a fresh page from `region` as the new head, holding `entry`, and return its
        /// physical address. `None` when the region is spent: the caller refuses the mapping, and
        /// the process pays for its own limit.
        ///
        /// The only writer of `head` and of any page's `next`: every address on the chain is a page
        /// `retype_page` handed this log, and the chain is acyclic because a page is prepended
        /// once.
        ///
        /// Runs under the `SPACES` borrow this chain lives in; takes `MEMORY_REGION` to retype.
        pub(super) fn grow(
            &mut self,
            region: u64,
            entry: LogEntry,
        ) -> Option<PhysicalMemoryAddress> {
            let fresh = crate::memory_region::retype_page(region)?;
            let older = self.head;
            self.head = fresh;
            // Retyped zeroed, so `used` and `next` start at 0 and the walk stops at the fresh page.
            let Some((_, page)) = self.pages_mut().next() else {
                unreachable!("the head was set to a nonzero frame one line up");
            };
            page.next = older;
            page.entries[0] = entry;
            page.used = 1;
            Some(fresh)
        }
    }

    /// One walk of a chain, from [`LogChain::pages_mut`].
    pub(super) struct Pages<'a> {
        next: PhysicalMemoryAddress,
        _chain: core::marker::PhantomData<&'a mut LogChain>,
    }

    impl<'a> Iterator for Pages<'a> {
        type Item = (PhysicalMemoryAddress, &'a mut LogPage);

        fn next(&mut self) -> Option<Self::Item> {
            let phys = self.next;
            if phys.get() == 0 {
                return None;
            }
            // SAFETY: `phys` is `head` or a `next` read from a page on this chain, and only
            // `LogChain::grow` writes either, always with a page `retype_page` just handed this
            // log exclusively; the direct map names every RAM page. The `&mut LogChain` this walk
            // borrows is a borrow of the held `SPACES` registry, so no other walk of this chain
            // runs at once. Each page is yielded at most once (the chain is acyclic: pages are only
            // ever prepended fresh), so no two `&mut` this walk yields alias, and `next` is read
            // here before the page is handed out, so a caller cannot redirect the walk.
            let page = unsafe { &mut *(mmu::phys_to_virt(phys).get() as *mut LogPage) };
            self.next = page.next;
            Some((phys, page))
        }
    }
}

/// The most concurrently-live address spaces the registry can track: every user thread has one
/// (bounded by [`crate::sched::MAXIMUM_THREADS`]), plus 32 for the tests' bare `AddressSpace`s.
/// `user::MAXIMUM_USER_SPACES` is sized to it. The ASID allocator hands out 255 numbers, so a
/// full table is not reachable by spaces that hold an ASID; `address_space_id` has the
/// limit.
pub(crate) const MAXIMUM_SPACES: usize = crate::sched::MAXIMUM_THREADS + 32;

/// The registry of live address spaces: the fixed index that finds each space's log, whose records
/// live in the spaces' own regions.
static SPACES: InterruptSafeMutualExclusionLock<Registry> =
    InterruptSafeMutualExclusionLock::new(rank::MAPPINGS, Registry::new());

/// The registry array plus one past its highest live slot, so a walk costs the occupied prefix
/// rather than [`MAXIMUM_SPACES`], which grows with `sched::MAXIMUM_THREADS` (nifeos/record:notes/mapping-log.md
/// has the measurement). `claim` is first-fit, so `top` stays near the live count, and every slot
/// at or above `top` is `None`, which makes a bounded walk identical to a full one.
struct Registry {
    spaces: [Option<SpaceLog>; MAXIMUM_SPACES], // [S]
    top: usize,                                 // [S]
}

impl Registry {
    const fn new() -> Self {
        Self {
            spaces: [const { None }; MAXIMUM_SPACES],
            top: 0,
        }
    }

    /// Every live space. The `flatten` still skips holes; the bound is what stops the walk from
    /// visiting slots that have never been occupied at all. Mutable only, because every walk of a
    /// space's log goes through `&mut` ([`chain::LogChain::pages_mut`]), readers included.
    fn live_mut(&mut self) -> impl Iterator<Item = &mut SpaceLog> + '_ {
        self.spaces[..self.top].iter_mut().flatten()
    }

    /// Take the first free slot, growing the bound if it is past the end of the occupied prefix.
    /// `false` (and nothing stored) when the registry is full, which is `register_space`'s own
    /// "the caller should fail creation" answer.
    fn claim(&mut self, log: SpaceLog) -> bool {
        let Some(slot) = self.spaces.iter().position(|s| s.is_none()) else {
            return false;
        };
        self.spaces[slot] = Some(log);
        if slot >= self.top {
            self.top = slot + 1;
        }
        true
    }

    /// Drop every entry naming `root` and bring the bound back down over whatever emptiness that
    /// left at the top. The downward walk stops at the first live slot and can only step over a
    /// slot that was filled and freed, so it is amortized O(1).
    fn release(&mut self, root: PhysicalMemoryAddress) {
        for slot in self.spaces[..self.top].iter_mut() {
            if slot.as_ref().is_some_and(|s| s.root == root) {
                *slot = None;
            }
        }
        // Bounded by the array's length so a prover sees the bound; the `break` keeps it amortized
        // O(1).
        let mut top = self.top;
        for _ in 0..MAXIMUM_SPACES {
            if top == 0 || self.spaces[top - 1].is_some() {
                break;
            }
            top -= 1;
        }
        self.top = top;
    }
}

/// Enter a newly created address space into the registry, with the TLB tag it runs under. `false`
/// (and the caller should fail creation) if the registry is full.
///
/// Takes `SPACES` (`rank::MAPPINGS`).
pub(crate) fn register_space(root: PhysicalMemoryAddress, region: u64, asid: u16) -> bool {
    let mut spaces = SPACES.lock();
    spaces.claim(SpaceLog {
        root,
        region,
        asid,
        log: chain::LogChain::EMPTY,
    })
}

/// Forget an address space. `AddressSpace::drop` calls this before its region is destroyed: a stale
/// entry would send a later revoke walking page tables and log pages that belong to someone else.
/// The log pages need no cleanup; they come back with the region.
///
/// Takes `SPACES` (`rank::MAPPINGS`).
pub(crate) fn forget_root(root: PhysicalMemoryAddress) {
    let mut spaces = SPACES.lock();
    spaces.release(root);
}

/// Where [`MappingHold::record_mapping`] filed one record: the log page and the slot in it. The
/// leaf goes in after the record, and a leaf that fails hands this to
/// [`MappingHold::forget_recorded`], which tombstones exactly that slot. Not `Clone`, so one record
/// is taken back at most once.
///
/// Name: provisional, minted 2026-10-31 (UTC) by lane
/// milestone/969-no-frame-is-writable-and-executable-in-one-space.
#[must_use = "a leaf that fails to go in must hand its record back to `forget_recorded`"]
pub(crate) struct Recorded {
    page: PhysicalMemoryAddress,
    index: usize,
}

/// The mapping registry, held: the one critical section a mapping is read, made and recorded in
/// (name provisional). A capability's frame is mapped and recorded under the hold its capability
/// was read under ([`MappingHold::current_capability`]); a sweep deletes capabilities before it takes this
/// registry, so it either precedes the read (`NoSuchSlot`) or its unmap pass finds the record. See
/// nifeos/record:notes/mapping-log.md.
///
/// # BUGS
///
/// A caller can still read with `sched::current_capability` outside a hold and map with it.
pub struct MappingHold {
    spaces: InterruptSafeGuard<'static, Registry>,
}

/// Take the mapping registry. See [`MappingHold`]: hold it from the frame read through the record.
///
/// Takes `SPACES` (`rank::MAPPINGS`) until the hold drops.
pub(crate) fn hold() -> MappingHold {
    MappingHold {
        spaces: SPACES.lock(),
    }
}

impl MappingHold {
    /// Read the running thread's capability at `slot` under this hold: the read a mapping must be
    /// made from.
    ///
    /// Runs with `SPACES` held; takes the running thread's `CAPABILITY_TABLE` lock beneath it.
    ///
    /// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
    /// `current_capability` under the capability ruling of 2026-10-06 (UTC).
    pub fn current_capability(
        &self,
        slot: u64,
    ) -> Result<crate::capability_object::Capability, crate::capability_object::Error> {
        crate::sched::current_capability(slot)
    }

    /// Record that the space rooted at `root` is about to map `phys` at `va` with `flags` under
    /// `under`, paid for by that space's own region, and refuse the mapping if it would leave the
    /// page writable through one mapping and executable through another in that space (claim 11).
    /// `under` has no default, so a caller must say which capability made the mapping
    /// ([`PageMapSource`]).
    ///
    /// Every user mapping files here before its leaf goes in, as [`Self::retype_table`] does for
    /// tables, and hands the [`Recorded`] back to [`Self::forget_recorded`] if the leaf then fails.
    /// So no path installs a recorded leaf without the check, and no other core can fetch through a
    /// leaf the check would have refused.
    ///
    /// Returns `MapError::WritableAndExecutable` when the space already maps `phys` with flags that
    /// make the pair with `flags` (`Flags::makes_writable_executable_pair`), and
    /// `MapError::OutOfPageFrames` if the space is unknown or its budget is exhausted. Nothing is
    /// filed on either refusal. See nifeos/record:notes/mapping-log.md, "No frame is writable and executable in one
    /// space".
    ///
    /// Runs with `SPACES` held; may take `MEMORY_REGION` to retype a log page.
    pub(crate) fn record_mapping(
        &mut self,
        phys: PhysicalMemoryAddress,
        root: PhysicalMemoryAddress,
        va: VirtualCpuAddress,
        flags: page_tables::Flags,
        under: PageMapSource,
    ) -> Result<Recorded, page_tables::MapError> {
        let object = under.object(phys.get());
        // The enum stops a caller swapping the two arguments; this catches a wrongly computed base,
        // which would scope the record to a family it does not belong to.
        debug_assert!(
            object <= phys.get() && (phys.get() - object).is_multiple_of(page_frames::FRAME_BYTES),
            "a mapping of {:#x} recorded under an object at {object:#x}: not a page of that run",
            phys.get(),
        );
        if self.would_make_writable_executable_pair(root, phys, flags) {
            return Err(page_tables::MapError::WritableAndExecutable);
        }
        self.file(root, LogEntry { phys, va, object })
            .ok_or(page_tables::MapError::OutOfPageFrames)
    }

    /// Whether the space rooted at `root` already maps `phys` with flags that, beside `flags`, make
    /// the page writable through one mapping and executable through another. A read-only, never
    /// executable `flags` cannot complete the pair, so it skips the scan.
    ///
    /// The log stores no permissions, so each record of `phys` is checked against its leaf
    /// (`mmu::translate_at`). A record whose leaf is gone or names another page is not a mapping
    /// of `phys` and does not refuse.
    ///
    /// Runs with `SPACES` held.
    fn would_make_writable_executable_pair(
        &mut self,
        root: PhysicalMemoryAddress,
        phys: PhysicalMemoryAddress,
        flags: page_tables::Flags,
    ) -> bool {
        if !flags.is_writable() && !flags.is_user_executable() && !flags.is_kernel_executable() {
            return false;
        }
        let Some(space) = self.spaces.live_mut().find(|s| s.root == root) else {
            return false;
        };
        for (_, page) in space.log.pages_mut() {
            for e in page.used_mut() {
                if !e.is_mapping() || e.phys != phys {
                    continue;
                }
                if let Some((leaf_phys, leaf_flags)) = mmu::translate_at(root, e.va.get())
                    && leaf_phys == phys
                    && leaf_flags.makes_writable_executable_pair(flags)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Take back one record [`Self::record_mapping`] filed, because the leaf it was filed for did
    /// not go in. Exactly that slot, not the first record that matches: a space can already hold a
    /// record of the same page at the same address under another capability, and the leaf that
    /// failed with `AlreadyMapped` is that record's. Silent when the space is gone.
    ///
    /// Runs with `SPACES` held.
    pub(crate) fn forget_recorded(&mut self, root: PhysicalMemoryAddress, recorded: Recorded) {
        let Some(space) = self.spaces.live_mut().find(|s| s.root == root) else {
            return;
        };
        for (page_phys, page) in space.log.pages_mut() {
            if page_phys == recorded.page {
                page.entries[recorded.index].phys = PhysicalMemoryAddress::new(0); // tombstone, exactly as a revoke leaves it
                return;
            }
        }
    }

    /// Retype a page table out of `region` for the space rooted at `root`, and record it as a
    /// [`TABLE`] before the mapper links it. Name provisional.
    ///
    /// Recording before linking, both under this hold, means [`revoke_region`]'s cut pass runs
    /// either before the retype (the region is claimed and the retype fails) or after the link (and
    /// the record finds it). `None` when the region is spent or the space cannot afford the record;
    /// in the second case the retyped page stays spent until the region is destroyed.
    ///
    /// Runs with `SPACES` held; takes `MEMORY_REGION` to retype.
    pub(crate) fn retype_table(
        &mut self,
        region: u64,
        root: PhysicalMemoryAddress,
        va: VirtualCpuAddress,
    ) -> Option<PhysicalMemoryAddress> {
        let table = crate::memory_region::retype_page(region)?;
        self.file(
            root,
            LogEntry {
                phys: table,
                va,
                object: TABLE,
            },
        )
        .map(|_| table)
    }

    /// File `entry` in `root`'s log, paid for by that space's own region: an existing free slot, or
    /// a fresh log page retyped from the region. Returns where it went, or `None` if the space is
    /// unknown or its budget is exhausted.
    ///
    /// Runs with `SPACES` held; may take `MEMORY_REGION`.
    fn file(&mut self, root: PhysicalMemoryAddress, entry: LogEntry) -> Option<Recorded> {
        let space = self.spaces.live_mut().find(|s| s.root == root)?;

        for (page_phys, page) in space.log.pages_mut() {
            if let Some(index) = page.used_mut().iter().position(|e| e.phys.get() == 0) {
                page.entries[index] = entry;
                return Some(Recorded {
                    page: page_phys,
                    index,
                });
            }
            let used = page.used as usize;
            if used < LOG_ENTRIES {
                page.entries[used] = entry;
                page.used += 1;
                return Some(Recorded {
                    page: page_phys,
                    index: used,
                });
            }
        }

        let page = space.log.grow(space.region, entry)?;
        Some(Recorded { page, index: 0 })
    }

    /// Undo one [`Self::record_mapping`]: tombstone the record that `root` maps `phys` at `va`, and
    /// no other. A rollback of a half-finished `PageFrame::MAP` uses this rather than
    /// [`unmap_everywhere`], which would pull a shared frame out of every peer's space. Silent when
    /// the space or the record is unknown: there is nothing left to undo.
    ///
    /// Runs with `SPACES` held.
    pub(crate) fn forget_mapping(
        &mut self,
        phys: PhysicalMemoryAddress,
        root: PhysicalMemoryAddress,
        va: VirtualCpuAddress,
    ) {
        let Some(space) = self.spaces.live_mut().find(|s| s.root == root) else {
            return;
        };
        for (_, page) in space.log.pages_mut() {
            for e in page.used_mut() {
                if e.is_mapping() && e.phys == phys && e.va == va {
                    e.phys = PhysicalMemoryAddress::new(0); // tombstone: reusable by the next record, exactly as a revoke leaves it
                    return;
                }
            }
        }
    }

    /// Tombstone the record that `root` maps a page at `va`, for `AddressSpace::UNMAP`, and return
    /// the page it named; `None` if no record does. Keyed by address, because the caller may hold
    /// no capability for the page (nifeos/record:design/decisions/0162-giving-up-a-mapping.md). Required: a stale
    /// record would let a revoke of the old frame unmap a new frame at `va`
    /// (`kernel::user::unmap_tests::an_unmapped_va_remapped_to_another_frame_survives_the_old_frames_revoke`).
    /// A table record at `va` stays (`nifeos/record:notes/unmap.md`'s `BUGS`).
    ///
    /// Runs with `SPACES` held.
    pub(crate) fn forget_mapping_at(
        &mut self,
        root: PhysicalMemoryAddress,
        va: VirtualCpuAddress,
    ) -> Option<PhysicalMemoryAddress> {
        let space = self.spaces.live_mut().find(|s| s.root == root)?;
        for (_, page) in space.log.pages_mut() {
            for e in page.used_mut() {
                if e.is_mapping() && e.va == va {
                    let phys = e.phys;
                    e.phys = PhysicalMemoryAddress::new(0); // tombstone, exactly as a revoke leaves it
                    return Some(phys);
                }
            }
        }
        None
    }
}

/// **The first page `root`'s space maps at or above `cursor`, reading at most `budget` page-table
/// entries**, for `moho_abi::address_space::LIST` (nifeos/record:design/decisions/0114-aspace-enumerate.md):
/// `arch::mmu::next_mapped_at`, run while this space's log is found under `SPACES`. `None` when
/// no live space has `root` (a teardown raced the call), which the system call layer answers as
/// `DONE`. See nifeos/record:notes/mapping-log.md.
///
/// Takes `SPACES` across the lookup and the walk. The space's tables stay live only while `SPACES`
/// is held: `AddressSpace::drop` forgets the root under it before the region that holds them goes
/// back, and [`revoke_region`] cuts a table out under it before that table's region goes back. So a
/// caller never walks the tables itself, after this returns (`crates/mapping_log_listing` models
/// the rule).
///
/// Name: provisional, minted 2026-12-10 (UTC) by milestone/1248-list-cursor-is-a-user-address.
pub fn next_mapped_page(
    root: PhysicalMemoryAddress,
    cursor: VirtualCpuAddress,
    budget: usize,
) -> Option<Result<page_tables::NextMapped, page_tables::MapError>> {
    let mut spaces = SPACES.lock();
    spaces.live_mut().find(|s| s.root == root)?;
    Some(mmu::next_mapped_at(root, cursor, budget))
}

/// **Does `root`'s log hold a mapping record for `va`?** For tests, which tell a page the tables
/// map from a page the log records.
///
/// Takes `SPACES`.
///
/// Name: provisional, minted 2026-12-10 (UTC) by milestone/1248-list-cursor-is-a-user-address.
#[cfg(any(test, feature = "system_tests"))]
pub fn records_mapping_at(root: PhysicalMemoryAddress, va: VirtualCpuAddress) -> bool {
    let mut spaces = SPACES.lock();
    let Some(space) = spaces.live_mut().find(|s| s.root == root) else {
        return false;
    };
    space
        .log
        .pages_mut()
        .any(|(_, page)| page.used_mut().iter().any(|e| e.is_mapping() && e.va == va))
}

/// **Does `root`'s log hold any record?** `None` when no live space has `root`. For tests, which
/// tell a space with mappings on record from an empty one, and from a root the registry forgot.
///
/// Takes `SPACES`.
///
/// Name: provisional, minted 2026-12-10 (UTC) by milestone/1248-list-cursor-is-a-user-address.
#[cfg(feature = "system_tests")]
pub fn has_mapping_records(root: PhysicalMemoryAddress) -> Option<bool> {
    let mut spaces = SPACES.lock();
    let space = spaces.live_mut().find(|s| s.root == root)?;
    Some(
        space
            .log
            .pages_mut()
            .any(|(_, page)| page.used_mut().iter().any(|e| e.is_mapping())),
    )
}

/// **Call `each` with every page `root`'s tables map, in rising address order**, through
/// [`next_mapped_page`] a budget at a time, as `LIST` would. For tests. Nothing when no live space
/// has `root`.
///
/// Name: provisional, minted 2026-12-10 (UTC) by milestone/1248-list-cursor-is-a-user-address.
#[cfg(feature = "system_tests")]
pub fn for_each_mapped_page(root: PhysicalMemoryAddress, mut each: impl FnMut(u64)) {
    let mut cursor = 0;
    loop {
        match next_mapped_page(root, VirtualCpuAddress::new(cursor), 512) {
            Some(Ok(page_tables::NextMapped::Page {
                virtual_address, ..
            })) => {
                each(virtual_address.get());
                cursor = virtual_address.get() + page_tables::PAGE_SIZE;
            }
            Some(Ok(page_tables::NextMapped::Gap { resume })) => cursor = resume.get(),
            _ => return,
        }
    }
}

/// **Hand `paid` each page table `root`'s space built for an address in `vas`**: the table page of
/// every [`TABLE`] record in that space's log whose building address lies in `vas`. Nothing for a
/// space this log does not know. For tests: the system tests tell a builder's one-time scratch
/// tables from a page a cleanup path kept.
///
/// Name: provisional.
///
/// Takes `SPACES` and calls `paid` under it, so `paid` takes no lock.
#[cfg(any(test, feature = "system_tests"))]
pub fn tables_built_within(
    root: PhysicalMemoryAddress,
    vas: core::ops::Range<VirtualCpuAddress>,
    mut paid: impl FnMut(u64),
) {
    let mut spaces = SPACES.lock();
    let Some(space) = spaces.live_mut().find(|s| s.root == root) else {
        return;
    };
    for (_, page) in space.log.pages_mut() {
        for e in page.used_mut() {
            if e.is_table() && vas.contains(&e.va) {
                paid(e.phys.get());
            }
        }
    }
}

/// Unmap `phys` from every address space whose log records it, except `spare`'s (`None` spares
/// none), tombstoning the records. Object-blind on purpose: its callers are reclamation
/// ([`revoke_region`]), where any surviving mapping is a use-after-free, and the device take-back
/// ([`revoke_device_from_others`]), which scopes by holder. Capability scope is
/// [`unmap_under_object`].
///
/// Takes `SPACES`; the unmaps and their TLB invalidation run under it.
fn unmap_everywhere(phys: u64, spare: Option<PhysicalMemoryAddress>) {
    unmap_matching(phys, spare, None);
}

/// Unmap `phys` only from the mappings made under the capability whose run begins at `object` and
/// its derivatives, leaving every other holder's mapping of the page alone: `PageFrame::REVOKE`'s
/// unmap half (nifeos/record:design/decisions/0132-overlapping-page-frame-runs.md).
///
/// Takes `SPACES`; the unmaps and their TLB invalidation run under it.
fn unmap_under_object(phys: u64, object: u64) {
    unmap_matching(phys, None, Some(object));
}

/// The body both sweeps share: unmap `phys` from every recorded mapping except those in `spare`'s
/// space and, when `object` is `Some`, those made under a different capability. One body keeps the
/// locking, the tombstoning and the TLB invalidation the same for both.
///
/// Takes `SPACES`; the unmaps and their TLB invalidation run under it.
fn unmap_matching(phys: u64, spare: Option<PhysicalMemoryAddress>, object: Option<u64>) {
    let mut spaces = SPACES.lock();
    for space in spaces.live_mut() {
        let root = space.root;
        if Some(root) == spare {
            continue;
        }
        for (_, page) in space.log.pages_mut() {
            for e in page.used_mut() {
                if e.is_mapping() && e.phys.get() == phys && object.is_none_or(|o| e.object == o) {
                    mmu::unmap_user_at(root, e.va);
                    e.phys = PhysicalMemoryAddress::new(0); // tombstone: reusable by the next record
                }
            }
        }
    }
}

/// Revoke a single-page frame: [`revoke_page_frame_run`] with a count of 1. Only an exact
/// `PageFrame(phys, 1)` capability is deleted, so a longer run containing `phys` survives, and only
/// mappings made under that capability are unmapped. Reclamation uses [`revoke_region`] instead.
/// Test-only outside an `initial_ramdisk` build; kept as the one-page primitive the revocation
/// tests drive.
///
/// Takes `IPC_TABLES` (each `CAPABILITY_TABLE` beneath it) for the capability pass and releases
/// it, then `SPACES` for the one page's unmap.
#[cfg_attr(
    not(all(any(test, feature = "system_tests"), initial_ramdisk)),
    allow(dead_code)
)]
pub fn revoke_page_frame(phys: PhysicalMemoryAddress) {
    let revoked = revoke_page_frame_run(phys.get(), 1, None);
    debug_assert!(
        revoked.is_ok(),
        "a revoke with no authority to check refused"
    );
}

/// Revoke a run of `count` frames, `PageFrame::REVOKE`'s body: delete every capability naming
/// exactly `(phys, count)`, then unmap each page from the mappings made under that run
/// (nifeos/record:design/decisions/0132-overlapping-page-frame-runs.md).
///
/// # BUGS
///
/// - An overlapping capability keeps its authority and its own mappings (§132's option B, refused).
/// - A device keeps its DMA window: a revoke does not narrow `virtual_io::register` (§132's question
///   3).
///
/// nifeos/record:notes/mapping-log.md has both.
///
/// `authority` is the invoker's capability, for the system call; with one, the capability pass
/// refuses `NotPermitted` and nothing is deleted or unmapped once that capability is gone
/// ([`crate::sched::RevokeAuthority`]). `None` is a kernel-internal revoke.
///
/// Takes `IPC_TABLES` (each `CAPABILITY_TABLE` beneath it) for the capability pass and
/// releases it, then `SPACES` once per page for the unmap pass.
pub(crate) fn revoke_page_frame_run(
    phys: u64,
    count: u64,
    authority: Option<crate::sched::RevokeAuthority>,
) -> Result<(), moho_abi::Error> {
    crate::sched::delete_page_frame_capabilities(phys, count, authority)?;
    for k in 0..count {
        unmap_under_object(phys + k * page_frames::FRAME_BYTES, phys);
    }
    Ok(())
}

/// Take a device's register window back from everyone else: delete every `DeviceFrame` capability
/// that overlaps the run of `count` pages at `phys`, except the invoker's, then unmap each page of
/// the run from every space except the invoker's. Afterwards exactly one process can reach those
/// registers. Scoped by holder and by overlap rather than by capability, so a second capability to
/// any page of the window does not survive (milestone 23 (a capability-routed component OS with
/// live replacement); nifeos/record:notes/mapping-log.md).
///
/// # BUGS
///
/// - A deleted capability whose run reaches past this one keeps its mappings of the pages outside
///   this run. No two capabilities the kernel mints overlap, and no method mints a `DeviceFrame`,
///   so nothing builds that case today.
///
/// `authority` is the invoker's capability, for the system call; with one, the capability pass
/// refuses `NotPermitted` and nothing is deleted or unmapped once that capability is gone
/// ([`crate::sched::RevokeAuthority`]). `None` is a kernel-internal take-back.
///
/// Takes `IPC_TABLES` for the capability pass and releases it, then `SPACES` once per
/// page.
pub fn revoke_device_from_others(
    phys: u64,
    count: core::num::NonZeroU64,
    authority: Option<crate::sched::RevokeAuthority>,
) -> Result<(), moho_abi::Error> {
    crate::sched::delete_device_frame_capabilities_from_others(phys, count, authority)?;
    // The invoker is the current thread, so its space is the one installed in TTBR0 (satp, CR3).
    let spare = Some(mmu::current_user_root());
    for k in 0..count.get() {
        unmap_everywhere(phys + k * page_frames::FRAME_BYTES, spare);
    }
    Ok(())
}

/// Take an x86 port range back from every other thread: `PortRange::REVOKE`'s body, and the port
/// analogue of [`revoke_device_from_others`]. A port has no page to unmap, so this is capability
/// deletion and forgetting the cached grant; the TSS reset that follows makes the revoked holder
/// fault on its next `in`/`out`. `x86_64` only. `authority` is as for
/// [`revoke_device_from_others`].
#[cfg(target_arch = "x86_64")]
pub fn revoke_port_range_from_others(
    base: u16,
    count: u16,
    authority: Option<crate::sched::RevokeAuthority>,
) -> Result<(), moho_abi::Error> {
    crate::sched::delete_port_range_capabilities_from_others(base, count, authority)
}

/// Take an x86 port range back from everyone, the invoker included, for the kernel's port tests.
/// Test-only, like [`revoke_page_frame`]. `x86_64` only.
#[cfg(target_arch = "x86_64")]
#[cfg_attr(
    not(all(any(test, feature = "system_tests"), initial_ramdisk)),
    allow(dead_code)
)]
pub fn revoke_port_range(base: u16, count: u16) {
    crate::sched::delete_port_range_capabilities(base, count);
}

/// Revoke every page in `[base, base + size)` before `memory_region::destroy` returns them: delete
/// every overlapping `PageFrame` capability, unmap every recorded page in range, and cut out each
/// page table the region paid for ([`TABLE`]). See nifeos/record:notes/mapping-log.md.
///
/// # BUGS
///
/// - A space's root is a page table too, and nothing here cuts it; a scratch test drove it once on
///   aarch64 (milestone 765 (a destroyed region cannot free the root a running thread walks)).
///
/// Takes `IPC_TABLES` for the capability pass and releases it, then `SPACES` for each scan
/// and cut. The caller holds neither, nor `MEMORY_REGION`.
pub fn revoke_region(base: u64, size: u64) {
    crate::sched::delete_page_frame_capabilities_overlapping(base, size);
    // One scan finds either kind of record, so the common case costs one pass over the logs. Order
    // between kinds does not matter: a leaf under a table cut first is tombstoned with the cut, and
    // an unmap through a cut table finds nothing and tombstones anyway.
    loop {
        let spaces = &mut *SPACES.lock();
        let mut table = None;
        for space in spaces.live_mut() {
            let (root, asid) = (space.root, space.asid);
            let log = &mut space.log;
            mmu::unmap_user_pages(root, asid, |unmap| {
                for (_, page) in log.pages_mut() {
                    for e in page.used_mut() {
                        if e.phys.get() < base || e.phys.get() >= base + size {
                            continue;
                        }
                        if !e.is_table() {
                            unmap(e.va);
                            e.phys = PhysicalMemoryAddress::new(0);
                        } else if table.is_none() {
                            table = Some((root, asid, e.va, e.phys.get()));
                            e.phys = PhysicalMemoryAddress::new(0);
                        }
                    }
                }
            });
            if table.is_some() {
                break;
            }
        }
        let Some((root, asid, va, table)) = table else {
            break;
        };
        // Cut under the registry, so no `MAP` is halfway down this walk.
        if let Some((cut, span)) = mmu::cut_user_table(root, va, table, asid)
            && let Some(space) = spaces.live_mut().find(|s| s.root == root)
        {
            space.forget_mappings_within(cut, span);
        }
    }
}

#[cfg(test)]
mod tests {
    use page_tables::Flags;

    use super::*;
    use crate::capability_object::{
        INTERFACE_RIGHTS, page_frame_run_capability, page_frame_run_len,
    };
    use crate::user::AddressSpace;

    /// `N` consecutive pages out of one region. A region is a contiguous span and `retype_page`
    /// bumps through it, so this holds; it is asserted rather than assumed because the run tests
    /// below are meaningless if it ever stops holding.
    fn consecutive<const N: usize>(region: u64) -> [u64; N] {
        let mut pages = [0u64; N];
        for (k, page) in pages.iter_mut().enumerate() {
            *page = crate::memory_region::retype_page(region)
                .unwrap_or_else(|| panic!("region ran out at page {k} of {N}"))
                .get();
        }
        for k in 1..N {
            assert_eq!(
                pages[k],
                pages[k - 1] + page_frames::FRAME_BYTES,
                "a region stopped retyping contiguously at page {k}; a PageFrame run has no \
                 meaning without that",
            );
        }
        pages
    }

    /// A multi-page `REVOKE` unmaps every page of the run in every space and deletes the capability
    /// that named it (nifeos/record:design/decisions/0102-frame-names-a-run.md). Two spaces hold different pages
    /// of one three-page run, so a wrong loop bound in either direction fails.
    #[test_case]
    fn revoking_a_run_unmaps_every_page_of_it_everywhere() {
        let mut a = AddressSpace::new(2).expect("no space A");
        let mut b = AddressSpace::new(2).expect("no space B");
        let region = crate::memory_region::create(4).expect("no region");
        let run = consecutive::<3>(region);

        let (va_a, va_b) = (0x40_0000u64, 0x80_0000u64);
        for (k, phys) in run[..2].iter().enumerate() {
            let va = va_a + k as u64 * page_frames::FRAME_BYTES;
            a.map_physical(
                VirtualCpuAddress::new(va),
                PhysicalMemoryAddress::new(*phys),
                Flags::user_data(),
                PageMapSource::Capability(run[0]),
            )
            .expect("map A");
        }
        b.map_physical(
            VirtualCpuAddress::new(va_b),
            PhysicalMemoryAddress::new(run[2]),
            Flags::user_read_only_data(),
            PageMapSource::Capability(run[0]),
        )
        .expect("map B");

        let slot = crate::sched::grant(page_frame_run_capability(
            PhysicalMemoryAddress::new(run[0]),
            page_frame_run_len(3),
            INTERFACE_RIGHTS,
        ))
        .expect("grant the run");

        revoke_page_frame_run(run[0], 3, None).expect("an unchecked revoke refused");

        for k in 0..2u64 {
            assert!(
                mmu::translate_at(a.root(), va_a + k * page_frames::FRAME_BYTES).is_none(),
                "page {k} of the run survived the revoke in A",
            );
        }
        assert!(
            mmu::translate_at(b.root(), va_b).is_none(),
            "the run's last page survived the revoke in B",
        );
        assert!(
            crate::sched::current_capability(slot).is_err(),
            "REVOKE left the capability that named the run in the revoker's own table",
        );

        crate::memory_region::destroy(region);
    }

    /// `REVOKE` takes back what was mapped under the capability invoked, and nothing else
    /// (nifeos/record:design/decisions/0132-overlapping-page-frame-runs.md, option C). A driver holds
    /// `PageFrame(run[0], 4)` and a client `PageFrame(run[1], 3)`, the display wiring shrunk to
    /// four pages; both map the same physical page. The client's revoke must leave the driver's
    /// mapping and capability alone.
    #[test_case]
    fn revoking_one_run_leaves_an_overlapping_capability_and_its_mappings_alone() {
        let mut driver = AddressSpace::new(2).expect("no driver space");
        let mut client = AddressSpace::new(2).expect("no client space");
        let region = crate::memory_region::create(8).expect("no region");
        let run = consecutive::<4>(region);

        // `INTERFACE_RIGHTS` carries the `GRANT` `PageFrame::REVOKE` requires, which no run
        // capability in the shipping tree has; minting it here is what makes this path reachable.
        let window = crate::sched::grant(page_frame_run_capability(
            PhysicalMemoryAddress::new(run[0]),
            page_frame_run_len(4),
            INTERFACE_RIGHTS,
        ))
        .expect("grant the whole window");
        let surface = crate::sched::grant(page_frame_run_capability(
            PhysicalMemoryAddress::new(run[1]),
            page_frame_run_len(3),
            INTERFACE_RIGHTS,
        ))
        .expect("grant the inner surface");

        let (va_driver, va_client) = (0x40_0000u64, 0x80_0000u64);
        driver
            .map_physical(
                VirtualCpuAddress::new(va_driver),
                PhysicalMemoryAddress::new(run[1]),
                Flags::user_data(),
                PageMapSource::Capability(run[0]),
            )
            .expect("map driver");
        client
            .map_physical(
                VirtualCpuAddress::new(va_client),
                PhysicalMemoryAddress::new(run[1]),
                Flags::user_data(),
                PageMapSource::Capability(run[1]),
            )
            .expect("map client");

        // The client hands its surface back.
        revoke_page_frame_run(run[1], 3, None).expect("an unchecked revoke refused");

        assert!(
            mmu::translate_at(client.root(), va_client).is_none(),
            "the revoked capability's own mapping survived the revoke",
        );
        assert!(
            mmu::translate_at(driver.root(), va_driver).is_some(),
            "revoking one capability unmapped a page another capability had mapped: the \
             space-blind unmap §132 replaced",
        );
        assert!(
            crate::sched::current_capability(surface).is_err(),
            "REVOKE left the capability that named the revoked run in the revoker's own table",
        );
        assert!(
            crate::sched::current_capability(window).is_ok(),
            "revoking a run deleted an overlapping capability nobody revoked: §132 option B, \
             refused because a three-page holder must not be able to delete a four-page one",
        );

        crate::memory_region::destroy(region);
    }

    /// A device take-back is scoped by holder, not by capability: two holders map one page under
    /// different objects, and the take-back must still unmap the one it does not spare. Drives
    /// `unmap_everywhere`, because `revoke_device_from_others` reads its spare from the running
    /// space; the swap suite's `LOG_REVOKE_ENFORCED` covers the whole function end to end.
    #[test_case]
    fn a_device_take_back_ignores_the_object_and_spares_one_holder() {
        let mut keeper = AddressSpace::new(2).expect("no keeper space");
        let mut loser = AddressSpace::new(2).expect("no loser space");
        let region = crate::memory_region::create(4).expect("no region");
        let run = consecutive::<2>(region);
        let shared = run[1];

        let (va_keeper, va_loser) = (0x40_0000u64, 0x80_0000u64);
        keeper
            .map_physical(
                VirtualCpuAddress::new(va_keeper),
                PhysicalMemoryAddress::new(shared),
                Flags::user_data(),
                PageMapSource::Capability(run[0]),
            )
            .expect("map keeper");
        loser
            .map_physical(
                VirtualCpuAddress::new(va_loser),
                PhysicalMemoryAddress::new(shared),
                Flags::user_data(),
                PageMapSource::Capability(shared),
            )
            .expect("map loser");

        unmap_everywhere(shared, Some(keeper.root()));

        assert!(
            mmu::translate_at(keeper.root(), va_keeper).is_some(),
            "the take-back unmapped the invoker's own mapping: §41's asymmetry is the point",
        );
        assert!(
            mmu::translate_at(loser.root(), va_loser).is_none(),
            "a holder that recorded its mapping under a different object survived the take-back: \
             the device now has two owners",
        );

        crate::memory_region::destroy(region);
    }

    /// Destroying a region deletes every capability naming its pages: a run capability, which no
    /// exact-object sweep matches, and a single page that was never mapped, which no log-driven
    /// sweep finds. Either surviving would name memory the allocator hands out again.
    #[test_case]
    fn destroying_a_region_deletes_every_capability_naming_it() {
        let mut space = AddressSpace::new(2).expect("no space");
        let region = crate::memory_region::create(4).expect("no region");
        let run = consecutive::<3>(region);
        let unmapped = crate::memory_region::retype_page(region).expect("retype 3");

        let va = 0x40_0000u64;
        space
            .map_physical(
                VirtualCpuAddress::new(va),
                PhysicalMemoryAddress::new(run[0]),
                Flags::user_data(),
                PageMapSource::Capability(run[0]),
            )
            .expect("map");

        let run_slot = crate::sched::grant(page_frame_run_capability(
            PhysicalMemoryAddress::new(run[0]),
            page_frame_run_len(3),
            INTERFACE_RIGHTS,
        ))
        .expect("grant the run");
        let lone_slot = crate::sched::grant(crate::capability_object::page_frame_capability(
            unmapped,
            INTERFACE_RIGHTS,
        ))
        .expect("grant the unmapped page");

        crate::memory_region::destroy(region);

        assert!(
            crate::sched::current_capability(run_slot).is_err(),
            "a run capability outlived the reclamation of the pages it names: §13's use-after-free",
        );
        assert!(
            crate::sched::current_capability(lone_slot).is_err(),
            "a capability to a never-mapped page outlived its region: the mapping log cannot see it",
        );
        assert!(
            mmu::translate_at(space.root(), va).is_none(),
            "destroy reclaimed a page a live address space still maps",
        );
    }

    /// Revocation unmaps a shared page from every address space that held it: two spaces map one
    /// page, and after `revoke_page_frame` neither does.
    #[test_case]
    fn revoke_unmaps_a_shared_page_from_every_address_space() {
        let mut a = AddressSpace::new(2).expect("no space A");
        let mut b = AddressSpace::new(2).expect("no space B");
        let shared = crate::memory::alloc()
            .expect("no frame")
            .physical_address()
            .get();
        let (va_a, va_b) = (0x40_0000u64, 0x80_0000u64);

        a.map_physical(
            VirtualCpuAddress::new(va_a),
            PhysicalMemoryAddress::new(shared),
            Flags::user_data(),
            PageMapSource::NoCapability,
        )
        .expect("map A");
        b.map_physical(
            VirtualCpuAddress::new(va_b),
            PhysicalMemoryAddress::new(shared),
            Flags::user_read_only_data(),
            PageMapSource::NoCapability,
        )
        .expect("map B");

        assert!(
            mmu::translate_at(a.root(), va_a).is_some(),
            "A does not map the page"
        );
        assert!(
            mmu::translate_at(b.root(), va_b).is_some(),
            "B does not map the page"
        );

        revoke_page_frame(PhysicalMemoryAddress::new(shared));

        assert!(
            mmu::translate_at(a.root(), va_a).is_none(),
            "A still maps the revoked page"
        );
        assert!(
            mmu::translate_at(b.root(), va_b).is_none(),
            "B still maps the revoked page"
        );

        let shared = PhysicalMemoryAddress::new(shared);
        crate::memory::free(page_frames::PageFrame::from_physical_address(shared));
    }

    /// Releasing the highest live space brings the registry's bound back down to one past the
    /// highest space still live, as [`Registry`] promises, so walks stop costing slots that are
    /// gone. The entries are bare: their roots are not page addresses and their logs are empty,
    /// which no walk of a log follows. A release that never lowered the bound would still list the
    /// same spaces, only more slowly, so the bound itself is what is checked.
    #[test_case]
    fn releasing_the_highest_space_lowers_the_bound() {
        const FIRST_ROOT: u64 = 0xdead_0000_0000;
        let mut registered = 0;
        // First-fit fills any hole below the bound first; keep entering bare spaces until one
        // lands at the top, which at most the holes plus one take.
        let top_root = loop {
            let root = PhysicalMemoryAddress::new(FIRST_ROOT + registered * 0x1000);
            assert!(register_space(root, 0, 0), "the registry is full");
            registered += 1;
            let spaces = SPACES.lock();
            if spaces.spaces[spaces.top - 1]
                .as_ref()
                .is_some_and(|s| s.root == root)
            {
                break root;
            }
        };
        forget_root(top_root);
        {
            let spaces = SPACES.lock();
            assert!(
                spaces.top == 0 || spaces.spaces[spaces.top - 1].is_some(),
                "the bound stayed at {} after its highest space left",
                spaces.top
            );
        }
        for n in 0..registered {
            forget_root(PhysicalMemoryAddress::new(FIRST_ROOT + n * 0x1000));
        }
    }

    /// [`MappingHold::forget_mapping`] tombstones the one record it names and no other: one space
    /// maps a page at two addresses, the second record is forgotten (as a failed run-map's
    /// rollback does), and a revoke of the page still finds and unmaps the first. A forget keyed on
    /// the wrong address would drop the first record and leave that mapping past the revoke.
    #[test_case]
    fn forgetting_one_mapping_keeps_the_record_of_another() {
        let mut space = AddressSpace::new(2).expect("no space");
        let page = crate::memory::alloc()
            .expect("no frame")
            .physical_address()
            .get();
        let (kept, forgotten) = (0x40_0000u64, 0x80_0000u64);
        for va in [kept, forgotten] {
            space
                .map_physical(
                    VirtualCpuAddress::new(va),
                    PhysicalMemoryAddress::new(page),
                    Flags::user_data(),
                    PageMapSource::NoCapability,
                )
                .expect("map the page");
        }

        hold().forget_mapping(
            PhysicalMemoryAddress::new(page),
            space.root(),
            VirtualCpuAddress::new(forgotten),
        );
        revoke_page_frame(PhysicalMemoryAddress::new(page));

        assert!(
            mmu::translate_at(space.root(), kept).is_none(),
            "forgetting one mapping dropped the record of another, so the revoke missed it",
        );
        assert!(
            mmu::translate_at(space.root(), forgotten).is_some(),
            "the forgotten record was still found by the revoke",
        );

        mmu::unmap_user_at(space.root(), VirtualCpuAddress::new(forgotten));
        let page = PhysicalMemoryAddress::new(page);
        crate::memory::free(page_frames::PageFrame::from_physical_address(page));
    }

    /// A mapping executable by the kernel alone still completes a writable-and-executable pair: a
    /// page the space maps writable is refused at a second address as `kernel_code`, exactly as it
    /// is as `user_code`. The shortcut that skips the scan is for flags that can complete no pair,
    /// and kernel-executable flags can.
    #[test_case]
    fn a_kernel_executable_alias_of_a_writable_page_is_refused() {
        let mut space = AddressSpace::new(2).expect("no space");
        let page = crate::memory::alloc()
            .expect("no frame")
            .physical_address()
            .get();
        let (writable, alias) = (0x40_0000u64, 0x80_0000u64);
        space
            .map_physical(
                VirtualCpuAddress::new(writable),
                PhysicalMemoryAddress::new(page),
                Flags::user_data(),
                PageMapSource::NoCapability,
            )
            .expect("map the page writable");
        assert_eq!(
            space.map_physical(
                VirtualCpuAddress::new(alias),
                PhysicalMemoryAddress::new(page),
                Flags::kernel_code(),
                PageMapSource::NoCapability
            ),
            Err(page_tables::MapError::WritableAndExecutable),
            "a kernel-executable alias of a writable page was not refused as the pair",
        );
        assert!(
            mmu::translate_at(space.root(), alias).is_none(),
            "the refused alias was mapped"
        );

        revoke_page_frame(PhysicalMemoryAddress::new(page));
        let page = PhysicalMemoryAddress::new(page);
        crate::memory::free(page_frames::PageFrame::from_physical_address(page));
    }

    /// Destroying a region unmaps its pages, then reclaims them: the mapping is gone and the
    /// region's frames come back to the allocator.
    #[test_case]
    fn destroy_unmaps_a_region_before_reclaiming_it() {
        let mut space = AddressSpace::new(2).expect("no space");
        let region = crate::memory_region::create(4).expect("no region");
        let phys = crate::memory_region::retype_page(region).expect("retype");
        let va = 0x40_0000u64;
        space
            .map_physical(
                VirtualCpuAddress::new(va),
                phys,
                Flags::user_data(),
                PageMapSource::NoCapability,
            )
            .expect("map");
        assert!(
            mmu::translate_at(space.root(), va).is_some(),
            "the page was not mapped"
        );

        let free_before = crate::memory::stats().unwrap().free_frames();
        crate::memory_region::destroy(region);
        let free_after = crate::memory::stats().unwrap().free_frames();

        assert!(
            mmu::translate_at(space.root(), va).is_none(),
            "destroy reclaimed a page a live address space still maps: the tripwire's use-after-free",
        );
        assert_eq!(
            free_after,
            free_before + 4,
            "destroy did not return the region's 4 frames to the allocator",
        );
    }

    /// A mapping that cannot be recorded cannot exist: a space with a tiny region maps until its
    /// budget is gone, and the failing map returns `Err` rather than leaving a mapping revocation
    /// would miss.
    #[test_case]
    fn an_exhausted_budget_refuses_the_record_not_the_safety() {
        let mut space = AddressSpace::new(0).expect("no space");
        let shared = crate::memory::alloc()
            .expect("no frame")
            .physical_address()
            .get();

        // A 0-content space has about 15 spendable pages, and 4096 mappings need 25 log pages at
        // `LOG_ENTRIES` (170) a page, plus about 8 table pages, so the budget runs out mid-loop. An
        // exhausted region refuses a table page or a log page, and the `Err` does not say which.
        let mut refused = false;
        for i in 0..4096u64 {
            let va = 0x40_0000 + i * page_frames::FRAME_BYTES;
            if space
                .map_physical(
                    VirtualCpuAddress::new(va),
                    PhysicalMemoryAddress::new(shared),
                    Flags::user_read_only_data(),
                    PageMapSource::NoCapability,
                )
                .is_err()
            {
                refused = true;
                break;
            }
        }
        assert!(
            refused,
            "2048 mappings recorded out of a {}-page region: records are not being paid for",
            crate::memory_region::usage(0).map(|(_, p)| p).unwrap_or(0),
        );

        let shared = PhysicalMemoryAddress::new(shared);
        crate::memory::free(page_frames::PageFrame::from_physical_address(shared));
    }

    /// `tables_built_within` reports the tables of the space it is asked about, for addresses in the
    /// range it is asked about, and no other. Two spaces each hold one table record, from one payer.
    /// The tables are never linked, so the spaces go before the region that paid.
    ///
    /// Name: provisional.
    #[test_case]
    fn the_tables_reported_are_the_asked_space_and_range() {
        let a = AddressSpace::new(2).expect("no space a");
        let b = AddressSpace::new(2).expect("no space b");
        let payer = crate::memory_region::create(4).expect("no region");
        let (va_a, va_b) = (0x40_0000u64, 0x80_0000u64);
        let table_a = hold()
            .retype_table(payer, a.root(), VirtualCpuAddress::new(va_a))
            .expect("no table for a");
        let table_b = hold()
            .retype_table(payer, b.root(), VirtualCpuAddress::new(va_b))
            .expect("no table for b");
        let reported = |root, vas: core::ops::Range<u64>| {
            let (mut count, mut last) = (0, 0);
            tables_built_within(
                root,
                VirtualCpuAddress::new(vas.start)..VirtualCpuAddress::new(vas.end),
                |table| {
                    count += 1;
                    last = table;
                },
            );
            (count, last)
        };
        let all = 0..va_b + page_frames::FRAME_BYTES;
        assert_eq!(reported(a.root(), all.clone()), (1, table_a.get()));
        assert_eq!(reported(b.root(), all), (1, table_b.get()));
        assert_eq!(
            reported(a.root(), va_a + page_frames::FRAME_BYTES..va_b),
            (0, 0),
            "a range without the address reported a table"
        );
        drop((a, b));
        crate::memory_region::destroy(payer);
    }

    /// **A listing shows every page, however many records the log holds**: a space with more
    /// mappings than one log page holds lists every one exactly once, in rising address order. The
    /// listing reads the tables, so a record past the first log page is no different from one on
    /// it, and this holds the walk to that.
    #[test_case]
    fn a_listing_crosses_a_full_log_page() {
        const MAPPINGS: u64 = LOG_ENTRIES as u64 + 30;
        let mut space = AddressSpace::new(8).expect("no space");
        let count = |root| {
            let (mut cursor, mut listed) = (0, 0u64);
            loop {
                match next_mapped_page(root, VirtualCpuAddress::new(cursor), 512)
                    .expect("the space is live")
                {
                    Ok(page_tables::NextMapped::Page {
                        virtual_address, ..
                    }) => {
                        assert!(virtual_address.get() >= cursor, "the listing went back");
                        listed += 1;
                        cursor = virtual_address.get() + page_frames::FRAME_BYTES;
                    }
                    Ok(page_tables::NextMapped::Gap { resume }) => cursor = resume.get(),
                    Ok(page_tables::NextMapped::End) => return listed,
                    Err(e) => panic!("the listing refused its own cursor {cursor:#x}: {e}"),
                }
            }
        };
        // A new space already maps its current-CPU page; the aliases are counted past it.
        let before = count(space.root());
        let shared = crate::memory::alloc()
            .expect("no frame")
            .physical_address()
            .get();
        for i in 0..MAPPINGS {
            space
                .map_physical(
                    VirtualCpuAddress::new(0x40_0000 + i * page_frames::FRAME_BYTES),
                    PhysicalMemoryAddress::new(shared),
                    Flags::user_read_only_data(),
                    PageMapSource::NoCapability,
                )
                .expect("map an alias");
        }

        assert_eq!(
            count(space.root()),
            before + MAPPINGS,
            "the listing missed mappings past a full log page"
        );

        revoke_page_frame(PhysicalMemoryAddress::new(shared));
        let shared = PhysicalMemoryAddress::new(shared);
        crate::memory::free(page_frames::PageFrame::from_physical_address(shared));
    }
}
