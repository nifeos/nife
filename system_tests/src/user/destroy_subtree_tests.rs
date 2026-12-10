//! **Whether `MemoryRegion::DESTROY_SUBTREE` gives back a budget its holder split from**, through
//! the real dispatcher (decision 0321 (reclaiming a whole region subtree)).
//!
//! `memory_grant_reclaim_tests` shows the gap: a job that splits its grant and exits leaves a
//! sub-region nobody names, and `DESTROY` of the grant refuses for good. These tests make the same
//! shape and take it back with one method: a split two levels deep comes back whole, a caller
//! without `WRITE` is refused and closes nothing, and a process still running below the root
//! refuses the call once and is reclaimed by a retry.
//!
//! Name: provisional, minted 2026-12-10 (UTC) by lane/memory-region-destroy-subtree, for the module
//! and the file.

use moho_abi::Error;

use super::wait_for;
use crate::arch::exceptions::TrapFrame;
use crate::capability_object::{
    Rights, memory_region_capability, memory_region_capability_rights,
    memory_region_lending_capability,
};
use crate::sched;
use crate::system_call::invoke;

/// A one-instruction runaway, as `memory_grant_reclaim_tests` has it: the process a job built in
/// its sub-region and left running.
#[cfg(target_arch = "aarch64")]
const SPIN_STUB: &[u32] = &[0x1400_0000]; // b .
#[cfg(target_arch = "riscv64")]
const SPIN_STUB: &[u32] = &[0x0000_006F]; // j .  (jal x0, 0)
#[cfg(target_arch = "x86_64")]
const SPIN_STUB: &[u32] = super::x86_programs::SPIN;

/// The stand-in for the holder's budget: two grants' worth.
const HOLDER_PAGES: u64 = 64;

/// The grant the holder gives a job.
const GRANT_PAGES: u64 = 32;

/// The budget the job splits off its grant, big enough to build a process in as
/// `memory_grant_reclaim_tests` does, and the one split again below that.
const SUB_PAGES: u64 = 16;
const SUB_SUB_PAGES: u64 = 2;

/// `invoke(slot, method, a0)` through the real dispatcher.
fn call(slot: u64, method: u64, a0: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, 0, 0)
}

/// The pages of `region` spent and not given back.
fn spent(region: u64) -> u64 {
    crate::memory_region::usage(region)
        .expect("the region exists")
        .0
}

/// **A grant split two levels deep comes back whole with one `DESTROY_SUBTREE`.**
///
/// The job splits a budget off its `SPEND_ONLY` grant through the dispatcher, splits that again,
/// and exits, deleting its slots. The holder's `DESTROY_SUBTREE` answers `0`; both regions below
/// the grant are gone, and the holder's budget has every page back.
///
/// Falsification: replayable `system_tests/falsifications/user.destroy_subtree_tests.a_grant_split_twice_comes_back_whole.patch`.
/// The patch drops the dispatch arm, so the method answers `WrongObject`.
#[test_case]
fn a_grant_split_twice_comes_back_whole() {
    let holder = crate::memory_region::create(HOLDER_PAGES).expect("no holder budget");
    let grant = crate::memory_region::split(holder, GRANT_PAGES).expect("no grant");

    let job = sched::grant(memory_region_capability(grant)).expect("grant the job its budget");
    let sub_slot = call(job, moho_abi::memory_region::SPLIT, SUB_PAGES)
        .expect("a SPEND_ONLY grant refused SPLIT, which asks for WRITE alone")
        as u64;
    let crate::capability_object::Object::MemoryRegion(sub) = *sched::current_capability(sub_slot)
        .expect("the split's slot")
        .object()
    else {
        panic!("SPLIT filed something other than a region");
    };
    let sub_sub = crate::memory_region::split(sub, SUB_SUB_PAGES).expect("the second split");
    let _ = sched::delete_current_capability(sub_slot);
    let _ = sched::delete_current_capability(job);

    let holder_slot =
        sched::grant(memory_region_lending_capability(grant)).expect("the holder's copy");
    assert_eq!(
        call(holder_slot, moho_abi::memory_region::DESTROY_SUBTREE, 0),
        Ok(0),
        "DESTROY_SUBTREE refused a grant whose job left only regions behind (refusal {:?})",
        sched::last_reclaim_refusal(),
    );
    for (name, region) in [
        ("grant", grant),
        ("sub-region", sub),
        ("sub-sub-region", sub_sub),
    ] {
        assert!(
            crate::memory_region::region_bounds(region).is_none(),
            "the {name} outlived DESTROY_SUBTREE",
        );
    }
    assert_eq!(
        spent(holder),
        0,
        "the holder's budget did not come back whole"
    );
    let _ = sched::delete_current_capability(holder_slot);
    sched::reclaim_region(holder).expect("the holder's budget");
}

/// **Without `WRITE`, `DESTROY_SUBTREE` is refused and closes nothing.**
///
/// A copy of the grant with every right but `WRITE` is refused `NotPermitted`, and the grant is
/// left open: a split from it still lands, which a closed region refuses.
///
/// Falsification: replayable `system_tests/falsifications/user.destroy_subtree_tests.destroy_subtree_without_write_is_refused_and_closes_nothing.patch`.
/// The patch drops the arm's `WRITE` check.
#[test_case]
fn destroy_subtree_without_write_is_refused_and_closes_nothing() {
    let holder = crate::memory_region::create(HOLDER_PAGES).expect("no holder budget");
    let grant = crate::memory_region::split(holder, GRANT_PAGES).expect("no grant");
    let _child = crate::memory_region::split(grant, SUB_PAGES).expect("the grant's child");

    let no_write = Rights::from_bits_truncate(
        crate::capability_object::INTERFACE_RIGHTS.bits() & !Rights::WRITE.bits(),
    );
    let reader = sched::grant(memory_region_capability_rights(grant, no_write))
        .expect("a copy without WRITE");
    assert_eq!(
        call(reader, moho_abi::memory_region::DESTROY_SUBTREE, 0),
        Err(Error::NotPermitted),
        "DESTROY_SUBTREE answered a caller without WRITE",
    );
    assert!(
        crate::memory_region::region_bounds(grant).is_some(),
        "a refused DESTROY_SUBTREE took the grant",
    );
    let later = crate::memory_region::split(grant, SUB_SUB_PAGES);
    assert!(
        later.is_ok(),
        "a refused DESTROY_SUBTREE closed the grant: a split now answers {later:?}",
    );

    let _ = sched::delete_current_capability(reader);
    sched::reclaim_subtree(grant).expect("the grant and its children");
    sched::reclaim_region(holder).expect("the holder's budget");
}

/// **A process running below the root refuses `DESTROY_SUBTREE` once; a retry reclaims it all.**
///
/// The job builds a process in a region it split from its grant and exits with it running. The
/// holder's first `DESTROY_SUBTREE` arms that process's kill and answers `WrongState`; the retry,
/// once the kill lands, answers `0` and the holder's budget comes back whole.
///
/// Falsification: replayable `system_tests/falsifications/user.destroy_subtree_tests.a_running_process_below_the_root_refuses_once_then_is_reclaimed.patch`.
/// The patch makes the arm answer `0` whatever the reclaim says.
#[test_case]
fn a_running_process_below_the_root_refuses_once_then_is_reclaimed() {
    let holder = crate::memory_region::create(HOLDER_PAGES).expect("no holder budget");
    let grant = crate::memory_region::split(holder, GRANT_PAGES).expect("no grant");
    let sub = crate::memory_region::split(grant, SUB_PAGES).expect("the job's sub-region");
    let _tid = super::supervision_tests::build_child_with(sub, SPIN_STUB, &[], None);
    // Let it reach user mode, so the teardown meets a running thread rather than an embryo.
    for _ in 0..8 {
        sched::yield_now();
    }

    let holder_slot =
        sched::grant(memory_region_lending_capability(grant)).expect("the holder's copy");
    assert_eq!(
        call(holder_slot, moho_abi::memory_region::DESTROY_SUBTREE, 0),
        Err(Error::WrongState),
        "the first DESTROY_SUBTREE reclaimed a subtree a running thread occupies",
    );
    assert!(
        matches!(
            sched::last_reclaim_refusal(),
            Some(sched::ReclaimRefusal::Resident { .. })
        ),
        "refused for {:?}, not for the running process",
        sched::last_reclaim_refusal(),
    );
    assert!(
        spent(holder) >= GRANT_PAGES,
        "the holder's budget got the grant back although DESTROY_SUBTREE refused it",
    );

    // The kill lands on another core's tick, so the retry waits as `force_kill_tests` does.
    assert!(
        wait_for(|| call(holder_slot, moho_abi::memory_region::DESTROY_SUBTREE, 0) == Ok(0)),
        "a retried DESTROY_SUBTREE never reclaimed the subtree once its process was killed",
    );
    assert!(
        crate::memory_region::region_bounds(sub).is_none(),
        "the sub-region outlived DESTROY_SUBTREE",
    );
    assert_eq!(
        spent(holder),
        0,
        "the holder's budget did not come back whole"
    );
    let _ = sched::delete_current_capability(holder_slot);
    sched::reclaim_region(holder).expect("the holder's budget");
}
