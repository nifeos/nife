//! Kani proofs of the supervision decisions in `region_reaping`: a reap is authorized by the
//! supervision relationship alone, a refusal about a stranger discloses nothing, and the survey and
//! the reap are scoped by one predicate. Each holds for every pair of rendezvous names and every
//! liveness. nifeos/record:notes/kernel-proofs.md says what a proof over the kernel crate can and cannot say.

use super::*;

/// **A reap is authorized by the supervision relationship, and by nothing else**. For
/// every pair of rendezvous names and every liveness, `Permitted` implies the thread's recorded
/// fault rendezvous *is* the rendezvous being invoked and the thread is dead, so no
/// unsupervised thread, other supervisor's child or stale name is reapable. The proof pins the
/// gate; `reap_decision` taking and returning no `Capability` pins the absence of a grant.
/// Falsification: replayable `kernel/falsifications/sched.region_reaping.verification.reap_is_permitted_only_to_the_supervising_rendezvous.patch`
#[kani::proof]
fn reap_is_permitted_only_to_the_supervising_rendezvous() {
    let invoked: RendezvousId = kani::any();
    let supervising_rendezvous: Option<RendezvousId> =
        if kani::any() { Some(kani::any()) } else { None };
    let dead: bool = kani::any();

    match reap_decision(supervising_rendezvous, invoked, dead) {
        Reap::Permitted => {
            assert_eq!(
                supervising_rendezvous,
                Some(invoked),
                "reaped through the wrong rendezvous"
            );
            assert!(dead, "reaped a live thread");
        }
        // A live child is refused as such only when it really is ours; otherwise the answer
        // must disclose nothing, which is the next harness.
        Reap::StillAlive => {
            assert_eq!(supervising_rendezvous, Some(invoked));
            assert!(!dead);
        }
        Reap::NotSupervised => assert_ne!(supervising_rendezvous, Some(invoked)),
    }
}

/// **The refusal for a thread you do not supervise does not depend on the thread.** For any two
/// liveness values, a tid whose fault rendezvous is not the invoked one answers identically, so a
/// supervisor cannot use `REAP` to learn whether some other supervisor's child (or a recycled
/// tid) is alive. The two facts are distinguishable only *inside* the relationship.
/// Falsification: replayable `kernel/falsifications/sched.region_reaping.verification.a_stranger_reveals_nothing_about_its_liveness.patch`
#[kani::proof]
fn a_stranger_reveals_nothing_about_its_liveness() {
    let invoked: RendezvousId = kani::any();
    let supervising_rendezvous: Option<RendezvousId> =
        if kani::any() { Some(kani::any()) } else { None };
    kani::assume(supervising_rendezvous != Some(invoked));

    assert_eq!(
        reap_decision(supervising_rendezvous, invoked, true),
        reap_decision(supervising_rendezvous, invoked, false),
    );
    assert_eq!(
        reap_decision(supervising_rendezvous, invoked, true),
        Reap::NotSupervised
    );
}

/// **A survey shows a thread only to the rendezvous that supervises it.** For
/// every pair of rendezvous names, inclusion holds exactly when the recorded fault rendezvous
/// is the invoked one. Both directions matter: a stranger is never shown, and every member is,
/// so a monitor missing an entry can conclude the thread is gone rather than hidden.
/// Falsification: replayable `kernel/falsifications/sched.region_reaping.verification.a_survey_shows_exactly_the_endpoints_own_children.patch`
#[kani::proof]
fn a_survey_shows_exactly_the_endpoints_own_children() {
    let invoked: RendezvousId = kani::any();
    let supervising_rendezvous: Option<RendezvousId> =
        if kani::any() { Some(kani::any()) } else { None };

    assert_eq!(
        survey_includes(supervising_rendezvous, invoked),
        supervising_rendezvous == Some(invoked)
    );
}

/// **Seeing and collecting are scoped by the same relationship.** For every
/// input, a thread is in the survey exactly when a reap of it would get past the supervision
/// check, whatever its liveness. So the domain `ps` reports and the domain a supervisor may
/// reap from cannot diverge, which is the property that lets one predicate answer both.
/// Falsification: replayable `kernel/falsifications/sched.region_reaping.verification.the_view_and_the_reap_have_the_same_scope.patch`
#[kani::proof]
fn the_view_and_the_reap_have_the_same_scope() {
    let invoked: RendezvousId = kani::any();
    let supervising_rendezvous: Option<RendezvousId> =
        if kani::any() { Some(kani::any()) } else { None };
    let dead: bool = kani::any();

    assert_eq!(
        survey_includes(supervising_rendezvous, invoked),
        reap_decision(supervising_rendezvous, invoked, dead) != Reap::NotSupervised,
    );
}

/// An arbitrary run state.
fn any_state() -> State {
    match kani::any::<u8>() % 6 {
        0 => State::Embryo,
        1 => State::Ready,
        2 => State::Running,
        3 => State::Blocked,
        4 => State::Finished,
        _ => State::Dead,
    }
}

/// **A REAP that refuses changes nothing.** A collecting reclaim refuses in one place only, its
/// first check, [`collect_takes`] over every thread it would touch, which reads the tables and
/// writes nothing. For a region of up to three threads in arbitrary states (each a resident or a
/// member elsewhere, standing or not, killed or not, its wake pending or not): when the check takes every one, no later phase refuses one and no phase
/// ends one that could still run. A resident's verdict is `Reap`, or `FinishInPlace` on a thread
/// already killed; a member elsewhere is a corpse, an embryo, or a parked thread already killed
/// that `process::reap_region` finishes, so `process::member_outside` finds nothing. So a pass that
/// gets past the check succeeds, and every refusal of a REAP comes before its first mutation.
/// Falsification: replayable `kernel/falsifications/sched.region_reaping.verification.a_reap_that_refuses_changes_nothing.patch`
#[kani::proof]
#[kani::unwind(4)]
fn a_reap_that_refuses_changes_nothing() {
    let count: usize = kani::any();
    kani::assume(count <= 3);
    let mut taken = true;
    let mut later_refusal = false;
    let mut ended_alive = false;
    for _ in 0..count {
        let state = any_state();
        let standing: bool = kani::any();
        let killed: bool = kani::any();
        let wake_pending: bool = kani::any();
        let resident: bool = kani::any();
        taken &= collect_takes(state, standing, killed, wake_pending, resident);
        let alive =
            matches!(state, State::Ready | State::Running) || (state == State::Blocked && !killed);
        if resident {
            // The finish and refuse phases' rule.
            match region_reap_verdict(state, standing) {
                RegionReap::Reap => {}
                RegionReap::FinishInPlace => ended_alive |= alive,
                RegionReap::RefuseAndArm | RegionReap::RefuseStanding => later_refusal = true,
            }
        } else {
            // `process::reap_region` finishes a parked killed member with no wake pending; what is
            // left that is not an embryo or a corpse, `process::member_outside` refuses.
            let finished_there = state == State::Blocked && killed && !standing && !wake_pending;
            let corpse = matches!(state, State::Dead | State::Finished) && !standing;
            let detached = state == State::Embryo;
            if !(finished_there || corpse || detached) {
                later_refusal = true;
            }
        }
    }
    if taken {
        assert!(
            !later_refusal,
            "a phase after the check refused, after mutating"
        );
        assert!(!ended_alive, "a REAP ended a thread that could still run");
    }
}

/// **A refused REAP leaves the region open.** A supervised reap closes the corpse's region, a mark
/// that nothing clears, so it must close only on the path that can no longer refuse.
/// [`closes_after_checks`] orders the thread table's read ([`collect_refuses`]) before the region's
/// own checks and close (`memory_region::close_if_idle`, which marks nothing when it refuses). For
/// every answer of the read and of the region's checks: when the reap refuses, the region was not
/// closed and the read was the only thing that ran besides a refusing close; when it goes on, the
/// region is closed.
/// Falsification: replayable `kernel/falsifications/sched.region_reaping.verification.a_refused_reap_leaves_the_region_open.patch`
#[kani::proof]
fn a_refused_reap_leaves_the_region_open() {
    let threads_refuse: bool = kani::any();
    let region_idle: bool = kani::any();
    let mut closed = false;
    let proceeds = closes_after_checks(
        || threads_refuse,
        || {
            // `close_if_idle`: the mark only when the region's checks pass.
            if region_idle {
                closed = true;
            }
            region_idle
        },
    );
    if proceeds {
        assert!(closed, "a reap went on with its region open");
    } else {
        assert!(!closed, "a refused REAP closed its region");
    }
}
