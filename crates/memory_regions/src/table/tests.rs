//! The ordinary host tests.
//!
//! Single-threaded: what each operation means, and that the refusals are refusals. The
//! *interleavings* are the loom module, which is a different question and a different tool.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::tests`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

use super::ceilings::{CHILD_SHARE_OF_ROOT, COUNTED_KINDS};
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

/// A closing region refuses every object creation and split in it and below it, and moves
/// nothing doing so, while a frame run still carves.
#[test]
fn a_closing_region_refuses_creation_below_it_and_moves_nothing() {
    let mut t = RegionTable::<8>::new();
    let root = t.insert_root(0x100, 16).unwrap();
    let child = t.split(root, 8).unwrap();
    let grandchild = t.split(child, 4).unwrap();
    assert!(t.close(child));
    for r in [child, grandchild] {
        assert!(t.is_closing(r));
        let state = |t: &RegionTable<8>| {
            (
                t.usage(r),
                t.has_children(r),
                t.live_and_ceiling(r, Counted::Region),
                t.live_and_ceiling(r, Counted::Object(ObjectKind::Rendezvous)),
                t.len(),
            )
        };
        let before = state(&t);
        assert_eq!(t.retype_object_page(r, ObjectKind::Rendezvous), None);
        assert_eq!(t.split(r, 1), None);
        assert_eq!(state(&t), before, "a refusal moved something");
    }
    assert!(!t.is_closing(root), "the mark does not reach upward");
    assert!(t.retype_object_page(root, ObjectKind::Rendezvous).is_some());
    assert!(t.retype_run(grandchild, 1).is_some(), "a frame run carves");
    assert!(
        !t.close(RegionKey::NEVER_MINTED),
        "a dead name closes nothing"
    );
}

/// `DESTROY`'s close leaves a region with children open, so a refused call changes nothing.
#[test]
fn a_childless_close_refuses_a_parent_and_marks_nothing() {
    let mut t = RegionTable::<4>::new();
    let root = t.insert_root(0x100, 8).unwrap();
    let child = t.split(root, 4).unwrap();
    assert_eq!(t.close_childless(root), Some(false));
    assert!(!t.is_closing(root));
    assert_eq!(t.close_childless(child), Some(true));
    assert!(t.is_closing(child));
    let claim = t.claim_for_destroy(child).unwrap();
    t.return_to_parent(claim);
    assert_eq!(t.close_childless(child), None, "a dead name");
}

/// A subtree reclaim gives every count it held back to the regions above it in one claim, and
/// leaves its parent with the whole run back and no child.
#[test]
fn a_reclaimed_whole_tree_gives_every_count_back_above_it() {
    let mut t = RegionTable::<8>::new();
    let top = t.insert_root(0x100, 32).unwrap();
    let job = t.split(top, 16).unwrap();
    let a = t.split(job, 4).unwrap();
    let b = t.split(job, 4).unwrap();
    let a1 = t.split(a, 2).unwrap();
    t.retype_object_page(a1, ObjectKind::Rendezvous).unwrap();
    t.retype_object_page(b, ObjectKind::Notification).unwrap();
    t.retype_object_page(job, ObjectKind::Timer).unwrap();
    assert!(t.close(job));
    let mut removed = 0;
    while t.remove_deepest_descendant(job) == Some(DescendantRemoval::Removed) {
        removed += 1;
        assert!(t.usage(top).is_some() && t.usage(job).is_some());
    }
    assert_eq!(removed, 3);
    for r in [a, b, a1] {
        assert_eq!(t.usage(r), None);
    }
    t.unpin(job);
    let claim = t.claim_for_destroy(job).unwrap();
    assert!(!claim.is_root());
    t.return_to_parent(claim);
    for counted in [
        Counted::Region,
        Counted::Object(ObjectKind::Rendezvous),
        Counted::Object(ObjectKind::Notification),
        Counted::Object(ObjectKind::Timer),
    ] {
        assert_eq!(
            t.live_and_ceiling(top, counted).unwrap().0,
            0,
            "{counted:?}"
        );
    }
    assert_eq!(t.usage(top), Some((0, 32)));
    assert!(!t.has_children(top));
}

/// A descendant with a run in flight, or one whose child a concurrent claim took and has not yet
/// returned, holds the subtree reclaim: freeing the run under either frees pages still in use.
#[test]
fn a_held_descendant_stops_the_tree_reclaim() {
    let mut t = RegionTable::<8>::new();
    let root = t.insert_root(0x100, 16).unwrap();
    let child = t.split(root, 8).unwrap();
    let grandchild = t.split(child, 4).unwrap();
    let pending = t.claim_for_destroy(grandchild).unwrap();
    assert!(t.close(root));
    assert_eq!(
        t.remove_deepest_descendant(root),
        Some(DescendantRemoval::Held),
        "the child still counts a child whose claim is out"
    );
    t.return_to_parent(pending);
    assert!(t.retype_run_in_flight(child, 1).is_some());
    assert_eq!(
        t.remove_deepest_descendant(root),
        Some(DescendantRemoval::Held)
    );
    t.end_run_in_flight(child);
    assert_eq!(
        t.remove_deepest_descendant(root),
        Some(DescendantRemoval::Removed)
    );
    assert_eq!(
        t.remove_deepest_descendant(RegionKey::NEVER_MINTED),
        None,
        "a dead root"
    );
}
