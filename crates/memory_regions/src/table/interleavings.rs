//! Every interleaving of the region claim, and every reordering C11 permits within it. Run with
//! `--cfg loom`.
//!
//! The protocol is lock-based, so loom searches the interleaving of critical sections, not
//! memory orderings: the model assumes mutual exclusion and says nothing about whether
//! `InterruptSafeMutualExclusionLock` delivers it. The harnesses use `RegionTable<2>` or `<4>`, not the kernel's 256,
//! because the search is exponential in the interleavings and nothing in the protocol depends
//! on capacity. Every other input is the kernel's own source.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/split-memory-regions-table, for `table::interleavings`, a child of the
//! table module that the split of `table.rs` cut along its seams,
//! under §282 (when a file is split, the parent becomes an index).

use loom::sync::{Arc, Mutex};
use loom::thread;

use super::*;
use crate::{DestroyOutcome, destroy_outcome};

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
    fn destroy_with_the_gap(table: &Mutex<RegionTable<2>>, key: RegionKey, freed: &Mutex<usize>) {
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

/// **A split racing a subtree reclaim either lands before the close and is reclaimed with the
/// subtree, or is refused** (decision 0321). One thread closes the root, removes every region
/// below it and claims it; the other splits the root's child. No execution may leave a region
/// whose pages the root's claim handed back, and loom must reach both orders.
#[test]
fn a_split_racing_a_tree_reclaim_is_reclaimed_with_it_or_refused() {
    static SPLIT_LANDED: Reached = Reached::new();
    static SPLIT_REFUSED: Reached = Reached::new();

    loom::model(|| {
        let table = Arc::new(Mutex::new(RegionTable::<4>::new()));
        let (root, child) = {
            let mut t = table.lock().unwrap();
            let r = t.insert_root(0x5000, 8).unwrap();
            let c = t.split(r, 4).unwrap();
            (r, c)
        };

        let reclaim_thread = {
            let table = Arc::clone(&table);
            thread::spawn(move || {
                assert!(table.lock().unwrap().close(root));
                // The kernel revokes the subtree's objects here, lock released.
                thread::yield_now();
                loop {
                    let step = table.lock().unwrap().remove_deepest_descendant(root);
                    match step {
                        Some(DescendantRemoval::Removed) => {}
                        Some(DescendantRemoval::NoneLeft) => break,
                        other => {
                            panic!("nothing else holds the subtree, yet removal said {other:?}")
                        }
                    }
                }
                let claim = table.lock().unwrap().claim_for_destroy(root);
                assert!(
                    claim.is_some_and(|c| c.is_root()),
                    "the closed root must be claimable"
                );
            })
        };
        let split_thread = {
            let table = Arc::clone(&table);
            thread::spawn(move || table.lock().unwrap().split(child, 2).is_some())
        };
        reclaim_thread.join().unwrap();
        let landed = split_thread.join().unwrap();

        assert!(
            table.lock().unwrap().is_empty(),
            "a region outlived the subtree reclaim: it would name pages the root's claim freed"
        );
        if landed {
            SPLIT_LANDED.mark();
        } else {
            SPLIT_REFUSED.mark();
        }
    });

    SPLIT_LANDED.assert("an execution in which the split landed before the close");
    SPLIT_REFUSED.assert("an execution in which the split came after the close and was refused");
}

/// **A child claimed on its own while its root's subtree is reclaimed is taken by exactly one of
/// the two, and the root is never claimed while the child's pages are in flight** (decision 0321).
/// One thread reclaims the root's subtree; the other claims the child, yields as the kernel's
/// revoke does, and returns it.
#[test]
fn a_child_claim_racing_a_tree_reclaim_takes_the_child_exactly_once() {
    static TREE_RECLAIM_TOOK_IT: Reached = Reached::new();
    static CLAIM_TOOK_IT: Reached = Reached::new();
    static ROOT_REFUSED: Reached = Reached::new();

    loom::model(|| {
        // `.1` is "the child's own claim has returned its pages", written under the table's lock.
        let shared = Arc::new(Mutex::new((RegionTable::<4>::new(), false)));
        let (root, child) = {
            let mut g = shared.lock().unwrap();
            let r = g.0.insert_root(0x6000, 8).unwrap();
            let c = g.0.split(r, 4).unwrap();
            (r, c)
        };

        let reclaim_thread = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                assert!(shared.lock().unwrap().0.close(root));
                let mut removed = false;
                loop {
                    let step = shared.lock().unwrap().0.remove_deepest_descendant(root);
                    match step {
                        Some(DescendantRemoval::Removed) => removed = true,
                        Some(DescendantRemoval::NoneLeft) => break,
                        other => panic!("a childless child cannot hold its removal: {other:?}"),
                    }
                }
                let mut g = shared.lock().unwrap();
                let claimed = g.0.claim_for_destroy(root).is_some();
                if claimed {
                    assert!(
                        removed || g.1,
                        "the root was claimed while its child's pages were in flight"
                    );
                }
                (removed, claimed)
            })
        };
        let claim_thread = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                let claim = shared.lock().unwrap().0.claim_for_destroy(child);
                let Some(claim) = claim else { return false };
                // The kernel revokes the child's run here, lock released.
                thread::yield_now();
                let mut g = shared.lock().unwrap();
                g.0.return_to_parent(claim);
                g.1 = true;
                true
            })
        };
        let (removed, claimed) = reclaim_thread.join().unwrap();
        let child_claimed = claim_thread.join().unwrap();

        assert!(
            removed != child_claimed,
            "the child must be taken by exactly one of the two"
        );
        if removed {
            TREE_RECLAIM_TOOK_IT.mark();
        } else {
            CLAIM_TOOK_IT.mark();
        }
        if !claimed {
            ROOT_REFUSED.mark();
        }
    });

    TREE_RECLAIM_TOOK_IT.assert("an execution in which the subtree reclaim removed the child");
    CLAIM_TOOK_IT.assert("an execution in which the child's own claim took it");
    ROOT_REFUSED.assert("an execution in which the root was refused while the child was in flight");
}
