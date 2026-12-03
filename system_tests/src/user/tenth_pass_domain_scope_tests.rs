//! **A supervisor's domain is closed under churn, and a stranger with every supervising right
//! reads no liveness through it** (a tenth outsider pass at the confinement claim, claims 6, 7, 8
//! and 9).
//!
//! Passes 8 and 9 drove the wrong endpoint and the wrong rights; the angles here are the ones
//! their `BUGS` sections leave open. A stranger holding `READ | ENUMERATE` (every right a
//! supervisor needs) reaps a *live* foreign child, a *dead* foreign child and a made-up tid, and
//! all three refusals are the same word, while the owning endpoint on the same live child says
//! `StillAlive`: the liveness fact crosses the domain line in one direction only. A survey walk
//! that outlives a mid-walk kill still names exactly its own domain, corpse included.
//!
//! Name: provisional (this pass's lane, 2026-10-27 UTC), for the module, the file and each
//! function. Cross-ISA: the reap decision, the survey walk and the death message are portable
//! scheduler code; the child stubs are per-architecture, one instruction each (DECISIONS §19
//! (architectural parity is a tenet)).
//!
//! Attacks rows: 6, 7, 8, 9

use abi::Error;

use crate::arch::exceptions::TrapFrame;
// The `cap` module and these names still carry their pre-sweep spelling
// (design/naming/capability-spelling-worklist.md renames them when the tree is quiet); aliased here so
// this file spells `capability` out everywhere a reader looks (calef, 2026-10-06).
use crate::cap::{Rights, rendezvous_cap as rendezvous_capability};
use crate::sched;
use crate::syscall::invoke;

/// A spinner, so a supervised child stays alive until the test kills it. The same per-ISA one
/// instruction `force_kill_tests` uses.
#[cfg(target_arch = "aarch64")]
const SPIN_STUB: &[u32] = &[0x1400_0000]; // b .
#[cfg(target_arch = "riscv64")]
const SPIN_STUB: &[u32] = &[0x0000_006F]; // j .  (jal x0, 0)
#[cfg(target_arch = "x86_64")]
const SPIN_STUB: &[u32] = crate::user::x86_programs::SPIN;

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0, 0, 0]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// One `SURVEY` step: `(next cursor, tid, record word)`. The walk writes the tid and the record
/// into the frame's second and third argument registers, which the plain `call` helper drops.
fn survey_step(slot: u64, cursor: u64, record: u64) -> Result<(u64, u64, u64), Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0, 0, 0]);
    let next = invoke(&mut frame, slot, abi::rendezvous::SURVEY, cursor, record, 0)?;
    Ok((next as u64, frame.arg(1), frame.arg(2)))
}

fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    let deadline = crate::arch::timer::now() + 2 * crate::arch::timer::frequency();
    while crate::arch::timer::now() < deadline {
        if done() {
            return true;
        }
        sched::yield_now();
    }
    done()
}

/// A supervised child running `stub` under `fault`, in its own 16-page region, so a `REAP`
/// through the owning endpoint returns the whole region.
fn supervised_child(stub: &[u32], fault: sched::RendezvousId) -> (u64, u64) {
    let region = crate::memory_region::create(16).expect("no region for the child");
    let tid = super::supervised_child::spawn(
        region,
        stub,
        &[],
        Some(super::supervised_child::supervision_endpoint(fault)),
    )
    .expect("could not build the supervised child");
    (tid, region)
}

/// Wait for a child's death message to be queued on its fault endpoint, then drain it, so the
/// endpoint is empty for what follows.
fn collect_death(fault: sched::RendezvousId, tid: u64) {
    assert!(
        wait_for(|| sched::corpse_fault_msg(tid).is_some()),
        "the child's death message never arrived on its fault endpoint",
    );
    let msg = sched::ipc_receive(fault);
    assert_eq!(msg[1], tid, "a different child's death was delivered");
}

/// **A stranger holding every supervising right reaps nothing and learns no liveness** (claims 6
/// and 7): the same `NotSupervised` word for a live foreign child, a dead foreign child and a
/// made-up tid, while the owning endpoint calls the same live child `StillAlive` and reaps the
/// same corpse.
///
/// Pass 9's wrong-endpoint attack drove a foreign endpoint at one live child; the liveness
/// contrast (a live stranger reading exactly what a dead stranger and a nonexistent tid read) is
/// the half of claim 7 its `BUGS` leaves to reasoning.
///
/// Falsification: unfalsified. Written by the tenth outsider pass's reviewer.
#[test_case]
fn a_stranger_with_every_right_reads_no_liveness_and_reaps_nothing() {
    let endpoint_region = crate::memory_region::create(4).expect("no endpoint region");
    let own = sched::create_rendezvous_from(endpoint_region).expect("no owning rendezvous");
    let foreign = sched::create_rendezvous_from(endpoint_region).expect("no foreign rendezvous");

    // Three foreign-side targets: the foreign domain's live child and corpse, and the owning
    // domain's corpse.
    let (foreign_live, foreign_live_region) = supervised_child(SPIN_STUB, foreign);
    let (foreign_dead, _) = supervised_child(super::supervised_child::FAULT_STUB, foreign);
    let (own_dead, _) = supervised_child(super::supervised_child::FAULT_STUB, own);
    collect_death(foreign, foreign_dead);
    collect_death(own, own_dead);

    // The stranger's capability: every right a supervisor needs, on an endpoint that supervises
    // only `own_dead`. Every target it is aimed at below is the foreign domain's, so
    // `NotSupervised` is the only answer any of them can honestly get.
    let stranger = sched::grant(rendezvous_capability(
        own,
        Rights::READ.union(Rights::ENUMERATE),
    ))
    .expect("grant the stranger's capability");
    // The foreign domain's owner, for the contrast on the same children.
    let owner = sched::grant(rendezvous_capability(foreign, Rights::READ))
        .expect("grant the owner's capability");
    let owner_of_own = sched::grant(rendezvous_capability(own, Rights::READ))
        .expect("grant the owning endpoint's capability");

    // The three refusals must be one word (claim 7): liveness is the owner's fact, not the
    // stranger's, and a made-up tid must not read differently from a real one.
    let live = call(stranger, abi::rendezvous::REAP, foreign_live, 0, 0);
    let dead = call(stranger, abi::rendezvous::REAP, foreign_dead, 0, 0);
    let invented = call(stranger, abi::rendezvous::REAP, 0xE0E0_E0E0, 0, 0);
    assert_eq!(
        live,
        Err(Error::NotSupervised),
        "the stranger reaped a live foreign child (claim 6)",
    );
    assert_eq!(
        dead,
        Err(Error::NotSupervised),
        "the stranger reaped a foreign corpse it does not supervise (claim 6)",
    );
    assert_eq!(
        invented,
        Err(Error::NotSupervised),
        "a made-up tid was answered differently from a real one (claim 7)",
    );
    assert_eq!(
        live, dead,
        "a live foreign child and a dead one read differently through a stranger (claim 7)",
    );
    assert_eq!(
        dead, invented,
        "a real foreign tid and a made-up one read differently through a stranger (claim 7)",
    );

    // The owner, on the same live child, does learn liveness: `StillAlive`, not `NotSupervised`.
    // That asymmetry is claim 7 seen from the owning side.
    assert_eq!(
        call(owner, abi::rendezvous::REAP, foreign_live, 0, 0),
        Err(Error::StillAlive),
        "the owning endpoint could not tell its own live child from a foreign corpse",
    );

    // And the owning endpoints reap their own corpses: the positive controls.
    assert_eq!(
        call(owner, abi::rendezvous::REAP, foreign_dead, 0, 0),
        Ok(0),
        "the owning endpoint could not reap its own corpse (claim 6's positive control)",
    );
    assert_eq!(
        call(owner_of_own, abi::rendezvous::REAP, own_dead, 0, 0),
        Ok(0),
        "the owning endpoint could not reap the corpse it was granted",
    );

    // Teardown: the spinner never yields, so its region is force-reclaimed the way `DESTROY`
    // tears a runaway down (the kill is armed and the retry reclaims); the two corpses' regions
    // came back with their reaps above, which is what those `Ok(0)`s were.
    assert!(
        wait_for(|| sched::reclaim_region(foreign_live_region).is_ok()),
        "the live spinner's region never came back",
    );
    crate::memory_region::destroy(endpoint_region);
}

/// **A survey walk names exactly its own domain, survives a mid-walk kill, and its membership is
/// exactly what `REAP` may act on** (claims 8 and 9).
///
/// The walk is incremental across `SURVEY` calls, so a domain member dying between two steps is
/// a state change under the walk's feet: the walk must still end `DONE`, still name only its own
/// domain (the corpse included, now reading `DEAD`), and every name it returned must be one the
/// same endpoint may reap while a stranger's endpoint may not.
///
/// Falsification: unfalsified. Written by the tenth outsider pass's reviewer.
#[test_case]
fn a_survey_walk_survives_mid_walk_churn_and_names_no_stranger() {
    let endpoint_region = crate::memory_region::create(4).expect("no endpoint region");
    let own = sched::create_rendezvous_from(endpoint_region).expect("no owning rendezvous");
    let foreign = sched::create_rendezvous_from(endpoint_region).expect("no foreign rendezvous");

    let (first, first_region) = supervised_child(SPIN_STUB, own);
    let (outsider, outsider_region) = supervised_child(SPIN_STUB, foreign);

    let viewer = sched::grant(rendezvous_capability(own, Rights::ENUMERATE))
        .expect("grant the viewer's capability");
    let owner = sched::grant(rendezvous_capability(own, Rights::READ))
        .expect("grant the owner's capability");
    let stranger = sched::grant(rendezvous_capability(
        foreign,
        Rights::READ.union(Rights::ENUMERATE),
    ))
    .expect("grant the stranger's capability");

    // One step of the walk over a one-member domain, then the domain grows and shrinks under
    // the open walk: a second child is born after the first step and dies on its own fault,
    // which is real churn (a spinner would never honor an armed kill inside a bounded wait).
    let (next, first_tid, _) = survey_step(viewer, 0, abi::survey::record::STATE)
        .expect("the first SURVEY step refused the owning viewer");
    assert_eq!(
        first_tid, first,
        "the walk's first name was not the domain's one member at step time",
    );
    assert!(
        next != abi::survey::DONE,
        "the domain answered empty with a live child in it",
    );
    let (second, _) = supervised_child(super::supervised_child::FAULT_STUB, own);
    assert!(
        wait_for(|| sched::corpse_fault_msg(second).is_some()),
        "the mid-walk child never died, so the churn half of the test never ran",
    );

    // Finish the walk with the cursor the first step handed back, under the churn. The walk's
    // terminating step answers `DONE` with a zero tid, so it is not a member.
    let mut members = [first_tid, 0, 0, 0];
    let mut count = 1usize;
    let mut cursor = next;
    let mut second_state = 0;
    while cursor != abi::survey::DONE {
        let (next, tid, word) = survey_step(viewer, cursor, abi::survey::record::STATE)
            .expect("a SURVEY step refused after mid-walk churn");
        if next == abi::survey::DONE {
            break;
        }
        assert!(
            count < members.len(),
            "the walk returned more entries than the domain has members"
        );
        if tid == second {
            second_state = word;
        }
        members[count] = tid;
        count += 1;
        cursor = next;
    }
    let members = &members[..count];
    assert!(
        members.contains(&first) && members.contains(&second),
        "the walk did not name both its own domain's children (corpse included): {members:?}",
    );
    assert!(
        !members.contains(&outsider),
        "the walk named a child supervised by another endpoint (claim 8)",
    );
    assert_eq!(count, 2, "the walk named extra members: {members:?}");
    assert_eq!(
        second_state,
        abi::survey::DEAD,
        "a dead-unreaped child did not read DEAD in its own domain's walk",
    );

    // Claim 9, empirically: every name this endpoint's walk returned is one it may reap (Ok, or
    // StillAlive while the member lives), and none is one a stranger's endpoint may touch.
    for &tid in members {
        let as_owner = call(owner, abi::rendezvous::REAP, tid, 0, 0);
        let as_stranger = call(stranger, abi::rendezvous::REAP, tid, 0, 0);
        assert!(
            matches!(as_owner, Ok(0) | Err(Error::StillAlive)),
            "a member of the view was outside the reap's scope: the view and the reap differ \
             (claim 9), got {as_owner:?} for {tid}",
        );
        assert_eq!(
            as_stranger,
            Err(Error::NotSupervised),
            "a member of one domain's view was reapable through a stranger's endpoint (claim 9)",
        );
    }

    // Teardown: the corpse's region came back with the reap inside the loop above (its `Ok(0)`);
    // the two spinners never yield, so their regions are force-reclaimed the way `DESTROY` takes
    // a runaway down.
    for region in [first_region, outsider_region] {
        assert!(
            wait_for(|| sched::reclaim_region(region).is_ok()),
            "a spinner's region never came back",
        );
    }
    crate::memory_region::destroy(endpoint_region);
}
