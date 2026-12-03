//! Kani proofs of which answers a parked caller accepts (milestone 371 (a reply capability that
//! names a call)). Each holds for every call identity and every wait a thread can be in.
//! nifeos/record:notes/kernel-proofs.md says what a proof over the kernel crate can and cannot say.
//!
//! Name: provisional (milestone 371's lane, 2026-12-03 UTC).

use super::*;

/// Any wait a thread can be in, with any rendezvous named, or none.
fn any_wait() -> Option<Wait> {
    let ep: RendezvousId = kani::any();
    let choice: u8 = kani::any();
    match choice {
        0 => Some(Wait::Rendezvous(ep, WaitRole::Reply)),
        1 => Some(Wait::Rendezvous(ep, WaitRole::Sender)),
        2 => Some(Wait::Rendezvous(ep, WaitRole::Receiver)),
        3 => Some(Wait::Notification(kani::any())),
        4 => Some(Wait::Resume),
        _ => None,
    }
}

/// **A `Reply` answers the call it was minted for and no later one.** For every starting identity,
/// the call that mints a `Reply` accepts it while parked; the answer that ends the call makes it
/// stale; and every later `CALL`, to any rendezvous, refuses it. The caller advances here where
/// `ipc_call_badged` and `ipc_reply` advance it.
///
/// Four later calls are run, which is a bound. Past it the claim rests on `wrapping_add` not
/// returning to an earlier value in fewer than 2^64 steps.
///
/// Falsification: replayable `kernel/falsifications/sched.rendezvous.verification.a_reply_answers_its_own_call_and_no_later_one.patch`
#[kani::proof]
#[kani::unwind(6)]
fn a_reply_answers_its_own_call_and_no_later_one() {
    let mut caller: CallId = kani::any();

    let minted = caller.advance();
    let parked = Some(Wait::Rendezvous(kani::any(), WaitRole::Reply));
    assert!(
        is_answered_by(parked, caller, minted),
        "a call refuses the Reply minted for it"
    );

    caller.advance();
    assert!(
        !is_answered_by(parked, caller, minted),
        "an answered call accepts a second answer"
    );

    for _ in 0..4 {
        caller.advance();
        assert!(
            !is_answered_by(any_wait(), caller, minted),
            "a later call accepts an earlier call's Reply"
        );
        caller.advance();
    }
}

/// **Only a thread parked awaiting a reply is answered**, whatever identity is presented: a thread
/// parked as a receiver or a sender is still linked on a wait queue, and waking it would link it
/// twice.
///
/// Falsification: replayable `kernel/falsifications/sched.rendezvous.verification.only_a_thread_awaiting_a_reply_is_answered.patch`
#[kani::proof]
fn only_a_thread_awaiting_a_reply_is_answered() {
    let wait = any_wait();
    let awaited: CallId = kani::any();
    let presented: CallId = kani::any();
    if is_answered_by(wait, awaited, presented) {
        assert!(
            matches!(wait, Some(Wait::Rendezvous(_, WaitRole::Reply))),
            "a thread that awaits no reply was answered"
        );
        assert_eq!(awaited, presented, "a Reply for another call was accepted");
    }
}
