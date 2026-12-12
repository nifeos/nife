//! The crate's host tests.
//!
//! Every node in these tests is minted once, through [`token`], on an [`Owned`] node declared
//! before its `Rendezvous`, which meets the two obligations [`test_node`] states.

use super::*;

/// The counts a rendezvous reports, written out in the order the old tuple used.
fn counts(
    queued_senders: usize,
    queued_receivers: usize,
    pending_signals: u32,
) -> RendezvousCounts {
    RendezvousCounts {
        queued_senders,
        queued_receivers,
        pending_signals,
    }
}

use test_node::{N, Owned, node, token};

/// **Two verdicts are equal when they decided the same thing about the same nodes**, and a
/// verdict about other nodes, or of another kind, is not. Every node here has one token, so a
/// verdict can share its nodes only with itself.
#[test]
fn a_verdict_equals_itself_and_no_other() {
    {
        let mut n: Vec<Owned> = (0..6).map(|_| node()).collect();
        let mut t = n.iter_mut().map(token);
        let mut next = || t.next().unwrap();
        let sends = [
            SendVerdict::Rendezvous(next(), next()),
            SendVerdict::Rendezvous(next(), next()),
            SendVerdict::Refused(next()),
            SendVerdict::Refused(next()),
            SendVerdict::Blocked,
        ];
        for (i, x) in sends.iter().enumerate() {
            for (j, y) in sends.iter().enumerate() {
                assert_eq!(x == y, i == j, "sends {i} and {j}");
            }
        }
    }
    let mut n: Vec<Owned> = (0..6).map(|_| node()).collect();
    let mut t = n.iter_mut().map(token);
    let mut next = || t.next().unwrap();
    let receives = [
        ReceiveVerdict::Signal(next()),
        ReceiveVerdict::Signal(next()),
        ReceiveVerdict::FromSender(next(), next()),
        ReceiveVerdict::FromSender(next(), next()),
        ReceiveVerdict::Blocked,
    ];
    for (i, x) in receives.iter().enumerate() {
        for (j, y) in receives.iter().enumerate() {
            assert_eq!(x == y, i == j, "receives {i} and {j}");
        }
    }
}

/// The rendezvous, both orderings: whoever arrives first waits, the second completes the pair
/// and gets the first: the very node, by identity, not a name to look up.
#[test]
fn sender_first_then_receiver_rendezvous() {
    let (mut s, mut r) = (node(), node());
    let (sp, rp) = (NonNull::from(&mut *s), NonNull::from(&mut *r));
    let (st, rt) = (token(&mut s), token(&mut r));
    let mut e: Rendezvous<N> = Rendezvous::new();

    assert_eq!(e.send(st), SendVerdict::Blocked); // nobody waiting: park the sender
    match e.receive(rt) {
        // receiver collects it, and keeps its own token
        ReceiveVerdict::FromSender(got, back) => assert!(got == sp && back == rp),
        other => panic!("{other:?}"),
    }
    assert!(e.one_queue_invariant_holds());
}

/// **A driver waiting on its interrupt is handed the interrupt and nothing else** (DECISIONS
/// §101, ruling B). The driver parks first, which is the case that matters: without the refusal
/// a sender would rendezvous with it and it would wake holding the sender's words.
#[test]
fn a_driver_waiting_on_its_interrupt_is_not_handed_a_send() {
    let (mut driver, mut forger) = (node(), node());
    let (dp, fp) = (NonNull::from(&mut *driver), NonNull::from(&mut *forger));
    let (dt, ft) = (token(&mut driver), token(&mut forger));
    let mut e: Rendezvous<N> = Rendezvous::new();
    e.bind_to_interrupt(|_| panic!("nobody was queued"));

    assert_eq!(e.receive(dt), ReceiveVerdict::Blocked);
    match e.send(ft) {
        SendVerdict::Refused(back) => assert!(back == fp, "the forger keeps its own token"),
        other => panic!("{other:?}"),
    }
    // Still parked, still the only waiter, and the interrupt still reaches it.
    assert_eq!(e.debug_counts(), counts(0, 1, 0));
    assert!(e.signal().is_some_and(|t| t == dp));
    assert!(e.is_idle());
}

/// **Binding refuses the senders already parked, so a receive there never collects one.** Two
/// senders queue before the bind; the bind hands both back in order, and the driver's receive
/// that follows blocks for the interrupt instead of waking with a sender's words.
#[test]
fn binding_refuses_the_senders_already_parked() {
    let (mut first, mut second, mut driver) = (node(), node(), node());
    let first_at = NonNull::from(&mut *first);
    let second_at = NonNull::from(&mut *second);
    let driver_at = NonNull::from(&mut *driver);
    let (first, second, driver) = (token(&mut first), token(&mut second), token(&mut driver));
    let mut e: Rendezvous<N> = Rendezvous::new();
    assert_eq!(e.send(first), SendVerdict::Blocked);
    assert_eq!(e.send(second), SendVerdict::Blocked);

    let mut refused = Vec::new();
    e.bind_to_interrupt(|t| refused.push(t.as_non_null()));
    assert_eq!(
        refused,
        [first_at, second_at],
        "every parked sender, oldest first"
    );
    assert_eq!(e.debug_counts(), counts(0, 0, 0));

    assert_eq!(e.receive(driver), ReceiveVerdict::Blocked);
    assert!(e.signal().is_some_and(|t| t == driver_at));
    assert!(e.is_idle());
}

#[test]
fn receiver_first_then_sender_rendezvous() {
    let (mut s, mut r) = (node(), node());
    let (sp, rp) = (NonNull::from(&mut *s), NonNull::from(&mut *r));
    let (st, rt) = (token(&mut s), token(&mut r));
    let mut e: Rendezvous<N> = Rendezvous::new();

    assert_eq!(e.receive(rt), ReceiveVerdict::Blocked);
    match e.send(st) {
        // sender meets the waiter
        SendVerdict::Rendezvous(got, back) => assert!(got == rp && back == sp),
        other => panic!("{other:?}"),
    }
}

/// Two senders queue in FIFO order; two receivers drain them in the same order.
#[test]
fn senders_queue_in_arrival_order() {
    let (mut a, mut b, mut r) = (node(), node(), node());
    let (ap, bp) = (NonNull::from(&mut *a), NonNull::from(&mut *b));
    let (at, bt, rt) = (token(&mut a), token(&mut b), token(&mut r));
    let mut e: Rendezvous<N> = Rendezvous::new();

    assert_eq!(e.send(at), SendVerdict::Blocked);
    assert_eq!(e.send(bt), SendVerdict::Blocked);
    // The receiver's token comes back from each collect, and is what the next receive takes:
    // that it was never queued is now a fact the second call cannot be written without.
    let ReceiveVerdict::FromSender(first, rt) = e.receive(rt) else {
        panic!("no sender collected")
    };
    assert!(first == ap);
    let ReceiveVerdict::FromSender(second, _) = e.receive(rt) else {
        panic!("no sender collected")
    };
    assert!(second == bp);
}

/// A signal with nobody waiting is counted; the next receives drain it, then block.
#[test]
fn a_signal_to_an_empty_rendezvous_is_counted_then_drained() {
    let mut r = node();
    let rt = token(&mut r);
    let mut e: Rendezvous<N> = Rendezvous::new();

    assert!(e.signal().is_none()); // counted
    assert!(e.signal().is_none());
    let ReceiveVerdict::Signal(rt) = e.receive(rt) else {
        panic!("the first counted signal was not drained")
    };
    let ReceiveVerdict::Signal(rt) = e.receive(rt) else {
        panic!("the second counted signal was not drained")
    };
    assert_eq!(e.receive(rt), ReceiveVerdict::Blocked);
}

/// The rendezvous-destroy contract (object revocation): `drain_waiters` hands back every parked
/// thread exactly once, in queue order, and leaves the rendezvous idle. The kernel's `revoke`
/// wakes each one with an error; if a waiter were skipped it would sleep forever on a dead
/// rendezvous, and if one were handed back twice it would be double-queued on a run queue.
#[test]
fn drain_hands_back_every_waiter_and_leaves_the_rendezvous_idle() {
    let (mut a, mut b, mut r) = (node(), node(), node());
    let (ap, bp, rp) = (
        NonNull::from(&mut *a),
        NonNull::from(&mut *b),
        NonNull::from(&mut *r),
    );
    let (at, bt, rt) = (token(&mut a), token(&mut b), token(&mut r));
    // Via `default()`: the kernel retypes rendezvous pages through it, not through `new()`.
    let mut e: Rendezvous<N> = Rendezvous::default();

    assert_eq!(e.send(at), SendVerdict::Blocked);
    assert_eq!(e.send(bt), SendVerdict::Blocked);
    assert!(!e.is_idle(), "parked senders hold the rendezvous live");

    let mut drained = Vec::new();
    e.drain_waiters(|w| drained.push(w.as_non_null()));
    assert_eq!(drained, [ap, bp]);
    assert!(e.is_idle());

    // The other queue drains through the same path: a receiver can be parked too.
    assert_eq!(e.receive(rt), ReceiveVerdict::Blocked);
    drained.clear();
    e.drain_waiters(|w| drained.push(w.as_non_null()));
    assert_eq!(drained, [rp]);
    assert!(e.is_idle());
}

/// Pending signals do not hold an rendezvous live: `is_idle` counts blocked threads, not
/// counters. An rendezvous whose only state is undelivered signals is safe to destroy (a
/// signal holds no thread, so nobody is left sleeping), and revocation relies on that.
#[test]
fn pending_signals_do_not_make_an_rendezvous_busy() {
    let mut e: Rendezvous<N> = Rendezvous::new();
    assert!(e.signal().is_none());
    assert!(e.signal().is_none());
    assert!(e.is_idle());
}

/// **The pending count saturates and never wraps**: a signal arriving at the largest count leaves
/// it there (wrapping to zero would lose every counted signal), and a receive still drains one.
#[test]
fn the_pending_count_saturates_and_a_receive_still_drains_one() {
    let mut e: Rendezvous<N> = Rendezvous::new();
    e.pending = u32::MAX;
    assert!(e.signal().is_none());
    assert_eq!(e.debug_counts(), counts(0, 0, u32::MAX));
    let mut driver = node();
    let ReceiveVerdict::Signal(back) = e.receive(token(&mut driver)) else {
        panic!("a pending signal was not drained");
    };
    assert_eq!(e.debug_counts(), counts(0, 0, u32::MAX - 1));
    drop(back);
}

/// **A queued sender can be taken back out of the middle**, which is what reaping a corpse
/// needs (DECISIONS §32, and §16's `DESTROY` before it): a supervised thread that died with
/// nobody receiving is parked here with its death message, and freeing it while it is still
/// linked would leave the next `receive` following a dangling pointer. The survivors keep FIFO
/// order, the length drops by exactly one, the removal hands back the victim's token, and
/// removing something that is not queued reports `None` and changes nothing.
#[test]
fn a_queued_sender_can_be_removed_from_the_middle() {
    let (mut a, mut b, mut c, mut r) = (node(), node(), node(), node());
    let (ap, bp, cp) = (
        NonNull::from(&mut *a),
        NonNull::from(&mut *b),
        NonNull::from(&mut *c),
    );
    let rt = token(&mut r);
    let mut e: Rendezvous<N> = Rendezvous::new();

    for t in [token(&mut a), token(&mut b), token(&mut c)] {
        assert_eq!(e.send(t), SendVerdict::Blocked);
    }
    assert!(e.remove_sender(bp).is_some_and(|t| t == bp), "b was queued");
    assert_eq!(
        e.debug_counts().queued_senders,
        2,
        "exactly one sender left the queue"
    );
    let ReceiveVerdict::FromSender(first, rt) = e.receive(rt) else {
        panic!("a was not collected")
    };
    assert!(first == ap);
    let ReceiveVerdict::FromSender(second, rt) = e.receive(rt) else {
        panic!("c was not collected")
    };
    assert!(second == cp);
    assert_eq!(e.receive(rt), ReceiveVerdict::Blocked);

    // Not queued (already collected, the ordinary case): a no-op that says so.
    let mut e2: Rendezvous<N> = Rendezvous::new();
    assert!(e2.remove_sender(ap).is_none());
    assert!(e2.is_idle());
}

/// Removing the *only* queued sender leaves the rendezvous idle rather than a queue with a stale
/// tail: the classic drained-to-empty bug, which matters here because the single-corpse case is
/// the common one.
#[test]
fn removing_the_only_sender_leaves_the_rendezvous_idle() {
    let (mut a, mut r) = (node(), node());
    let ap = NonNull::from(&mut *a);
    let (at, rt) = (token(&mut a), token(&mut r));
    let mut e: Rendezvous<N> = Rendezvous::new();

    assert_eq!(e.send(at), SendVerdict::Blocked);
    assert!(e.remove_sender(ap).is_some());
    assert!(e.is_idle(), "the rendezvous still holds a sender");
    assert_eq!(e.receive(rt), ReceiveVerdict::Blocked);
    // And it can be used again afterwards: push, pop, no ghost.
    assert!(e.one_queue_invariant_holds());
}

/// **A queued receiver can be taken back out of the middle**, which is what milestone 133's
/// completed reclaim needs: a server parked in `RECEIVE` on somebody else's rendezvous is linked
/// here, and `MemoryRegion::DESTROY` on the region holding its TCB frees the page that link
/// points into. The survivors keep FIFO order, the count drops by exactly one, and removing
/// something that is not queued reports `None` and changes nothing.
#[test]
fn a_queued_receiver_can_be_removed_from_the_middle() {
    let (mut a, mut b, mut c, mut sdr) = (node(), node(), node(), node());
    let (ap, bp, cp) = (
        NonNull::from(&mut *a),
        NonNull::from(&mut *b),
        NonNull::from(&mut *c),
    );
    let st = token(&mut sdr);
    let mut e: Rendezvous<N> = Rendezvous::new();

    let mut a_again = None;
    for t in [token(&mut a), token(&mut b), token(&mut c)] {
        assert_eq!(e.receive(t), ReceiveVerdict::Blocked);
    }
    assert!(
        e.remove_receiver(bp).is_some_and(|t| t == bp),
        "b was queued"
    );
    assert_eq!(
        e.debug_counts().queued_receivers,
        2,
        "exactly one receiver left the queue"
    );
    let SendVerdict::Rendezvous(first, st) = e.send(st) else {
        panic!("a was not met")
    };
    assert!(first == ap);
    a_again.replace(first);
    let SendVerdict::Rendezvous(second, _) = e.send(st) else {
        panic!("c was not met")
    };
    assert!(second == cp);

    // Not queued: a no-op that says so, and it does not reach into the *sender* queue either.
    let mut e2: Rendezvous<N> = Rendezvous::new();
    assert_eq!(e2.send(a_again.take().unwrap()), SendVerdict::Blocked);
    assert!(
        e2.remove_receiver(ap).is_none(),
        "a queued sender is not a receiver"
    );
    assert_eq!(
        e2.debug_counts().queued_senders,
        1,
        "the sender queue was left alone"
    );
}

/// **A receiver the caller knows is queued leaves without a walk.** The kernel unlinks a thread
/// bound to a notification from the receiver queue it parked on, under the global IPC lock and,
/// on the interrupt path, with interrupts masked, so the unlink must not cost a walk past every
/// receiver queued ahead of it. `remove_receiver_unchecked` of the last of 1,000 receivers
/// reaches no more links than of the last of 2, where the checked `remove_receiver` reaches one
/// per receiver ahead. The survivors keep their order and the tag returns to `Nobody` after the
/// last.
#[test]
fn a_known_receiver_leaves_without_a_walk() {
    use test_node::LINKS_REACHED;

    /// Queue `count` receivers, then take the last off with `remove`, counting the links the
    /// removal reaches. Returns that count and the rendezvous with the survivors.
    fn reached(
        nodes: &mut [Owned],
        remove: impl FnOnce(&mut Rendezvous<N>, NonNull<N>) -> Option<Unqueued<N>>,
    ) -> (usize, Rendezvous<N>) {
        let mut e: Rendezvous<N> = Rendezvous::new();
        let last = NonNull::from(&mut **nodes.last_mut().unwrap());
        for n in nodes.iter_mut() {
            assert_eq!(e.receive(token(n)), ReceiveVerdict::Blocked);
        }
        LINKS_REACHED.set(0);
        let found = remove(&mut e, last);
        let links = LINKS_REACHED.get();
        assert!(
            found.is_some_and(|t| t == last),
            "the last receiver was queued"
        );
        (links, e)
    }
    // SAFETY: `reached` queued the victim on this rendezvous's receiver queue, and nothing took
    // it off before the call.
    let unchecked = |e: &mut Rendezvous<N>, v| unsafe { e.remove_receiver_unchecked(v) };

    let mut two: Vec<Owned> = (0..2).map(|_| node()).collect();
    let (short, e) = reached(&mut two, unchecked);
    assert_eq!(e.debug_counts(), counts(0, 1, 0));
    let mut many: Vec<Owned> = (0..1000).map(|_| node()).collect();
    let (long, mut e) = reached(&mut many, unchecked);
    assert_eq!(
        short, long,
        "the unchecked removal reached more links behind a longer queue"
    );
    assert!(long <= 8, "the unchecked removal reached {long} links");
    assert_eq!(e.debug_counts(), counts(0, 999, 0));
    // The survivors leave in the order they came.
    for n in &mut many[..999] {
        let p = NonNull::from(&mut **n);
        // SAFETY: `n` is still queued here: only the last receiver has left.
        assert!(unsafe { e.remove_receiver_unchecked(p) }.is_some_and(|t| t == p));
    }
    assert!(
        e.is_idle(),
        "the tag did not return to Nobody after the last receiver"
    );

    let mut checked: Vec<Owned> = (0..1000).map(|_| node()).collect();
    let (walked, _e) = reached(&mut checked, |e, v| e.remove_receiver(v));
    assert!(
        walked >= 999,
        "the checked removal reached only {walked} links"
    );
}

/// Removing the *only* queued receiver leaves the rendezvous idle rather than a queue with a
/// stale tail, the same drained-to-empty check `remove_sender` carries. A lone blocked server
/// is the common shape of the thread milestone 133 ends.
#[test]
fn removing_the_only_receiver_leaves_the_rendezvous_idle() {
    let (mut a, mut sdr) = (node(), node());
    let ap = NonNull::from(&mut *a);
    let (at, st) = (token(&mut a), token(&mut sdr));
    let mut e: Rendezvous<N> = Rendezvous::new();

    assert_eq!(e.receive(at), ReceiveVerdict::Blocked);
    assert!(e.remove_receiver(ap).is_some());
    assert!(e.is_idle(), "the rendezvous still holds a receiver");
    assert_eq!(e.send(st), SendVerdict::Blocked);
    assert!(e.one_queue_invariant_holds());
}

/// A signal with a receiver waiting hands it back directly and counts nothing.
#[test]
fn a_signal_wakes_a_waiting_receiver() {
    let mut r = node();
    let rp = NonNull::from(&mut *r);
    let rt = token(&mut r);
    let mut e: Rendezvous<N> = Rendezvous::new();

    assert_eq!(e.receive(rt), ReceiveVerdict::Blocked);
    assert!(e.signal().is_some_and(|t| t == rp)); // the waiter, dequeued
    assert!(e.one_queue_invariant_holds());
}

/// The manual `PartialEq` and `Debug` impls answer for themselves. Every use above compares
/// equal values, so an eq stuck at `true` passed (milestone 85); different variants must
/// disagree, and the rendering is the string a hang dump prints.
#[test]
fn verdict_variants_are_distinct_and_print_their_names() {
    let mut n: Vec<Owned> = (0..6).map(|_| node()).collect();
    let [s1, s2, s3, s4, s5, t1] = [0, 1, 2, 3, 4, 5].map(|i| token(&mut n[i]));
    assert_ne!(SendVerdict::<N>::Blocked, SendVerdict::Rendezvous(s1, s2));
    assert_ne!(ReceiveVerdict::Signal(s3), ReceiveVerdict::Blocked);
    let from = ReceiveVerdict::FromSender(s4, t1);
    assert!(format!("{from:?}").starts_with("FromSender"));
    assert_ne!(from, ReceiveVerdict::Signal(s5));
    assert_eq!(format!("{:?}", SendVerdict::<N>::Blocked), "Blocked");
    assert_eq!(format!("{:?}", ReceiveVerdict::<N>::Blocked), "Blocked");
}

/// A rendezvous starts as an ordinary one, and binding it to an interrupt is visible and stays.
#[test]
fn binding_to_an_interrupt_is_visible_and_one_way() {
    let mut e: Rendezvous<N> = Rendezvous::new();
    assert!(!e.is_bound_to_interrupt());
    e.bind_to_interrupt(|_| panic!("nobody was queued"));
    assert!(e.is_bound_to_interrupt());
    e.bind_to_interrupt(|_| panic!("nobody was queued"));
    assert!(e.is_bound_to_interrupt(), "binding twice does not undo it");
}

/// Three queues and their tag, the arrival counter, and the count with the flag: nine words on a
/// 64-bit target. The kernel gives each rendezvous a page of its own, so the four words the second
/// sender queue and the counter added cost no memory there.
#[test]
#[cfg(target_pointer_width = "64")]
fn a_rendezvous_is_nine_words() {
    assert_eq!(core::mem::size_of::<Rendezvous<N>>(), 9 * 8);
}

/// **A tag that names an empty queue breaks the invariant**, and the check says so. The public
/// operations never leave this state, so the test builds it by hand: the check is what the
/// harnesses lean on, and a check that always answers yes would prove nothing.
#[test]
fn a_tag_naming_an_empty_queue_breaks_the_invariant() {
    let mut e: Rendezvous<N> = Rendezvous::new();
    assert!(e.one_queue_invariant_holds());
    e.waiting = rendezvous::Waiting::Senders(rendezvous::Senders::new());
    assert!(!e.one_queue_invariant_holds());
    e.waiting = rendezvous::Waiting::Receivers(Queue::new());
    assert!(!e.one_queue_invariant_holds());
}

/// **`next_sender` names the sender the next `receive` collects, and collects nothing itself.**
/// It is `None` with nobody queued, the head of the queue (not the newest) while senders wait, and
/// `None` while a counted signal comes first, because that receive drains the signal instead.
#[test]
fn next_sender_names_what_the_next_receive_collects() {
    let (mut a, mut b, mut r) = (node(), node(), node());
    let (first_sender, second_sender) = (NonNull::from(&mut *a), NonNull::from(&mut *b));
    let (first_token, second_token, receiver_token) = (token(&mut a), token(&mut b), token(&mut r));
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();

    assert!(
        rendezvous.next_sender().is_none(),
        "an empty rendezvous has no next sender"
    );
    assert_eq!(rendezvous.send(first_token), SendVerdict::Blocked);
    assert_eq!(rendezvous.send(second_token), SendVerdict::Blocked);
    assert!(
        rendezvous.next_sender() == Some(first_sender),
        "the head of the queue, not the newest"
    );
    assert!(
        rendezvous.next_sender() == Some(first_sender),
        "looking collects nothing"
    );

    assert!(rendezvous.signal().is_none()); // counted: no receiver waits
    assert!(
        rendezvous.next_sender().is_none(),
        "a pending signal comes before every sender"
    );
    let ReceiveVerdict::Signal(receiver_token) = rendezvous.receive(receiver_token) else {
        panic!("the pending signal was not drained first")
    };

    assert!(rendezvous.next_sender() == Some(first_sender));
    let ReceiveVerdict::FromSender(first, receiver_token) = rendezvous.receive(receiver_token)
    else {
        panic!("no sender collected")
    };
    assert!(first == first_sender);
    assert!(rendezvous.next_sender() == Some(second_sender));
    let ReceiveVerdict::FromSender(second, _) = rendezvous.receive(receiver_token) else {
        panic!("no sender collected")
    };
    assert!(second == second_sender);
    assert!(rendezvous.next_sender().is_none());
}

/// Collect the sender a `receive` takes, or panic.
fn collect(rendezvous: &mut Rendezvous<N>, receiver: Unqueued<N>) -> (NonNull<N>, Unqueued<N>) {
    let ReceiveVerdict::FromSender(sender, receiver) = rendezvous.receive(receiver) else {
        panic!("no sender collected")
    };
    (sender.as_non_null(), receiver)
}

/// Collect the sender a `receive_slot_free` takes, or panic.
fn collect_slot_free(
    rendezvous: &mut Rendezvous<N>,
    receiver: Unqueued<N>,
) -> (NonNull<N>, Unqueued<N>) {
    let Ok(ReceiveVerdict::FromSender(sender, receiver)) = rendezvous.receive_slot_free(receiver)
    else {
        panic!("no slot-free sender collected")
    };
    (sender.as_non_null(), receiver)
}

/// **A receive with room for anything takes senders in the order they arrived**, across both
/// sender queues: the two queues change nothing while the receiver's table has a free slot.
#[test]
fn a_receive_takes_senders_in_arrival_order_across_both_queues() {
    let mut n: Vec<Owned> = (0..5).map(|_| node()).collect();
    let pointers: Vec<NonNull<N>> = n.iter_mut().map(|n| NonNull::from(&mut **n)).collect();
    let mut tokens: Vec<Unqueued<N>> = n.iter_mut().map(token).collect();
    let mut receiver = tokens.pop().unwrap();
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();
    let mut tokens = tokens.into_iter();
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(rendezvous.debug_counts(), counts(4, 0, 0));
    for expected in &pointers[..4] {
        assert!(rendezvous.next_sender() == Some(*expected));
        let sender;
        (sender, receiver) = collect(&mut rendezvous, receiver);
        assert!(
            sender == *expected,
            "a receive overtook a sender that arrived first"
        );
    }
    assert!(rendezvous.is_idle());
}

/// **A receive with no free slot overtakes every sender that needs one.** It takes the slot-free
/// senders in their own arrival order, and the senders that need a slot keep their place: once the
/// receiver has room again, a plain receive takes them first-come, each exactly once.
#[test]
fn a_slot_free_receive_overtakes_the_senders_that_need_a_slot() {
    let mut n: Vec<Owned> = (0..5).map(|_| node()).collect();
    let p: Vec<NonNull<N>> = n.iter_mut().map(|n| NonNull::from(&mut **n)).collect();
    let mut tokens: Vec<Unqueued<N>> = n.iter_mut().map(token).collect();
    let mut receiver = tokens.pop().unwrap();
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();
    let mut tokens = tokens.into_iter();
    // p[0] and p[2] need a slot (a CALL, a sent capability); p[1] and p[3] do not.
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );

    assert!(rendezvous.next_sender() == Some(p[0]));
    assert!(rendezvous.next_sender_is_waiting_for_slot());
    let sender;
    (sender, receiver) = collect_slot_free(&mut rendezvous, receiver);
    assert!(sender == p[1], "the oldest slot-free sender overtakes");
    assert!(
        rendezvous.next_sender() == Some(p[0]),
        "the refused sender keeps its place"
    );
    let sender;
    (sender, receiver) = collect_slot_free(&mut rendezvous, receiver);
    assert!(sender == p[3]);
    let Err(back) = rendezvous.receive_slot_free(receiver) else {
        panic!("only senders that need a slot wait, so the receive is refused")
    };
    receiver = back;
    assert_eq!(
        rendezvous.debug_counts(),
        counts(2, 0, 0),
        "the refusal moved nobody"
    );

    let sender;
    (sender, receiver) = collect(&mut rendezvous, receiver);
    assert!(
        sender == p[0],
        "with room again, the refused sender comes first"
    );
    let (sender, _) = collect(&mut rendezvous, receiver);
    assert!(sender == p[2]);
    assert!(
        rendezvous.is_idle(),
        "every sender was delivered exactly once"
    );
}

/// **`next_sender_is_waiting_for_slot` is true only when the next receive would collect a sender
/// that needs a slot.** It is false with nobody waiting, false while the oldest sender is
/// slot-free, and false while a counted signal comes first, even with a slot-needing sender next
/// in line behind it: that receive drains the signal and files nothing.
#[test]
fn the_next_sender_waits_for_a_slot_only_when_a_receive_would_collect_it() {
    let (mut a, mut b, mut r) = (node(), node(), node());
    let (a_token, b_token, r_token) = (token(&mut a), token(&mut b), token(&mut r));
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();

    assert!(
        !rendezvous.next_sender_is_waiting_for_slot(),
        "nobody waits"
    );
    assert_eq!(rendezvous.send(a_token), SendVerdict::Blocked);
    assert_eq!(rendezvous.send_needing_slot(b_token), SendVerdict::Blocked);
    assert!(
        !rendezvous.next_sender_is_waiting_for_slot(),
        "the oldest sender is slot-free"
    );
    let (_, r_token) = collect(&mut rendezvous, r_token);
    assert!(
        rendezvous.next_sender_is_waiting_for_slot(),
        "the only sender left needs a slot"
    );
    assert!(rendezvous.signal().is_none()); // counted: no receiver waits
    assert!(
        !rendezvous.next_sender_is_waiting_for_slot(),
        "a pending signal comes before the sender that needs a slot"
    );
    let ReceiveVerdict::Signal(r_token) = rendezvous.receive(r_token) else {
        panic!("the pending signal was not drained first")
    };
    assert!(rendezvous.next_sender_is_waiting_for_slot());
    let _ = collect(&mut rendezvous, r_token);
    assert!(
        !rendezvous.next_sender_is_waiting_for_slot(),
        "nobody waits again"
    );
    assert!(rendezvous.is_idle());
}

/// **A slot-free receive is refused only when senders wait and every one of them needs a slot.**
/// Nobody waiting parks the receiver, as a plain receive does, and a pending signal is still
/// drained first, past senders that need a slot.
#[test]
fn a_slot_free_receive_is_refused_only_when_every_sender_needs_a_slot() {
    let (mut a, mut r) = (node(), node());
    let (a_token, r_token) = (token(&mut a), token(&mut r));
    let receiver_pointer = r_token.as_non_null();
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();

    assert_eq!(rendezvous.send_needing_slot(a_token), SendVerdict::Blocked);
    assert!(rendezvous.signal().is_none()); // counted: no receiver waits
    let Ok(ReceiveVerdict::Signal(r_token)) = rendezvous.receive_slot_free(r_token) else {
        panic!("a pending signal is drained first")
    };
    let Err(r_token) = rendezvous.receive_slot_free(r_token) else {
        panic!("the only sender needs a slot")
    };
    assert!(
        r_token.as_non_null() == receiver_pointer,
        "the receiver's own token comes back"
    );
    let ReceiveVerdict::FromSender(a_token, r_token) = rendezvous.receive(r_token) else {
        panic!("a plain receive takes the sender")
    };
    drop(a_token);
    assert_eq!(
        rendezvous.receive_slot_free(r_token),
        Ok(ReceiveVerdict::Blocked)
    );
    assert_eq!(
        rendezvous.debug_counts(),
        counts(0, 1, 0),
        "nobody waited, so it parked"
    );
}

/// **A sender that needs a slot meets a waiting receiver as a plain sender does, and a bound
/// rendezvous refuses it.** The second queue matters only to a sender that queues.
#[test]
fn a_sender_that_needs_a_slot_meets_a_receiver_and_is_refused_when_bound() {
    let (mut a, mut b, mut r) = (node(), node(), node());
    let (a_token, b_token, r_token) = (token(&mut a), token(&mut b), token(&mut r));
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();
    assert_eq!(rendezvous.receive(r_token), ReceiveVerdict::Blocked);
    let SendVerdict::Rendezvous(_, _) = rendezvous.send_needing_slot(a_token) else {
        panic!("a waiting receiver takes the sender at once")
    };
    rendezvous.bind_to_interrupt(|_| panic!("nobody was queued"));
    let SendVerdict::Refused(_) = rendezvous.send_needing_slot(b_token) else {
        panic!("a bound rendezvous refuses every sender")
    };
}

/// **`remove_sender` finds a sender in either queue, and the rest keep their order; a drain
/// hands senders over in arrival order.**
#[test]
fn removing_and_draining_reach_both_sender_queues() {
    let mut n: Vec<Owned> = (0..4).map(|_| node()).collect();
    let p: Vec<NonNull<N>> = n.iter_mut().map(|n| NonNull::from(&mut **n)).collect();
    let mut tokens = n.iter_mut().map(token).collect::<Vec<_>>().into_iter();
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert!(
        rendezvous.remove_sender(p[1]).is_some(),
        "found in the slot-needing queue"
    );
    assert!(
        rendezvous.remove_sender(p[2]).is_some(),
        "found in the slot-free queue"
    );
    assert!(rendezvous.remove_sender(p[2]).is_none(), "removed once");
    let mut drained = Vec::new();
    rendezvous.drain_waiters(|w| drained.push(w.as_non_null()));
    assert!(drained == [p[0], p[3]]);
    assert!(rendezvous.is_idle());
}

/// **Arrival order survives the counter wrapping**, because stamps compare by their wrapping
/// difference.
#[test]
fn arrival_order_survives_the_counter_wrapping() {
    let mut n: Vec<Owned> = (0..4).map(|_| node()).collect();
    let p: Vec<NonNull<N>> = n.iter_mut().map(|n| NonNull::from(&mut **n)).collect();
    let mut tokens: Vec<Unqueued<N>> = n.iter_mut().map(token).collect();
    let mut receiver = tokens.pop().unwrap();
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();
    rendezvous.arrivals = u64::MAX;
    let mut tokens = tokens.into_iter();
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    for expected in &p[..3] {
        let sender;
        (sender, receiver) = collect(&mut rendezvous, receiver);
        assert!(sender == *expected, "the wrap reordered arrivals");
    }
}

/// **Choosing a sender walks no queue.** A slot-free receive behind a thousand senders that need a
/// slot reaches the same few links as one behind a single such sender: the cost the brief bounds,
/// since the choice is made under the kernel's IPC lock.
#[test]
fn a_slot_free_receive_walks_no_queue() {
    fn links_reached_by_one_overtake(waiting: usize) -> usize {
        let mut n: Vec<Owned> = (0..waiting + 2).map(|_| node()).collect();
        let mut tokens: Vec<Unqueued<N>> = n.iter_mut().map(token).collect();
        let receiver = tokens.pop().unwrap();
        let plain = tokens.pop().unwrap();
        let mut rendezvous: Rendezvous<N> = Rendezvous::new();
        for t in tokens {
            assert_eq!(rendezvous.send_needing_slot(t), SendVerdict::Blocked);
        }
        assert_eq!(rendezvous.send(plain), SendVerdict::Blocked);
        let before = test_node::LINKS_REACHED.get();
        let _ = collect_slot_free(&mut rendezvous, receiver);
        let reached = test_node::LINKS_REACHED.get() - before;
        rendezvous.drain_waiters(drop);
        reached
    }
    assert_eq!(
        links_reached_by_one_overtake(1),
        links_reached_by_one_overtake(1000)
    );
}

/// **A sender whose capability was revoked while it waited joins the slot-free queue at the place
/// its arrival gives it**, so a full receiver takes it in order, and a sender that was not in the
/// slot-needing queue is left alone.
#[test]
fn a_sender_that_no_longer_needs_a_slot_keeps_its_arrival_order() {
    let mut n: Vec<Owned> = (0..5).map(|_| node()).collect();
    let p: Vec<NonNull<N>> = n.iter_mut().map(|n| NonNull::from(&mut **n)).collect();
    let mut tokens: Vec<Unqueued<N>> = n.iter_mut().map(token).collect();
    let mut receiver = tokens.pop().unwrap();
    let mut rendezvous: Rendezvous<N> = Rendezvous::new();
    let mut tokens = tokens.into_iter();
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send_needing_slot(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert_eq!(
        rendezvous.send(tokens.next().unwrap()),
        SendVerdict::Blocked
    );
    assert!(
        !rendezvous.sender_no_longer_needs_slot(p[0]),
        "already slot-free"
    );
    assert!(rendezvous.sender_no_longer_needs_slot(p[1]));
    assert!(!rendezvous.sender_no_longer_needs_slot(p[1]), "moved once");
    for expected in [p[0], p[1], p[3]] {
        let sender;
        (sender, receiver) = collect_slot_free(&mut rendezvous, receiver);
        assert!(
            sender == expected,
            "the moved sender lost its arrival order"
        );
    }
    assert!(
        rendezvous.receive_slot_free(receiver).is_err(),
        "only p[2] waits, and needs a slot"
    );
}

/// **A full receiver's choice costs no walk.** A receive into a full table collects the oldest
/// sender that needs no slot, past every sender still waiting for one, under the kernel's global
/// IPC lock; so it must reach no more links behind 1,000 waiting senders than behind 2. The same
/// holds for the refusal when only slot-needing senders wait, and for a receive with room.
#[test]
fn a_full_receiver_reaches_no_more_links_behind_a_longer_queue() {
    use test_node::LINKS_REACHED;

    /// Queue `count` senders that need a slot and then one that needs none, and count the links
    /// each of three receives reaches: the slot-free receive that overtakes them, the refusal
    /// once only slot-needing senders are left, and a receive with room.
    fn reached(count: usize) -> [usize; 3] {
        let mut nodes: Vec<Owned> = (0..count + 2).map(|_| node()).collect();
        let mut tokens = nodes.iter_mut().map(token).collect::<Vec<_>>().into_iter();
        let mut e: Rendezvous<N> = Rendezvous::new();
        for _ in 0..count {
            assert_eq!(
                e.send_needing_slot(tokens.next().unwrap()),
                SendVerdict::Blocked
            );
        }
        let plain = tokens.next().unwrap();
        let plain_node = plain.as_non_null();
        assert_eq!(e.send(plain), SendVerdict::Blocked);
        let receiver = tokens.next().unwrap();

        LINKS_REACHED.set(0);
        let (sender, receiver) = collect_slot_free(&mut e, receiver);
        let overtake = LINKS_REACHED.get();
        assert_eq!(
            sender, plain_node,
            "the slot-free sender was overtaken by nobody"
        );

        LINKS_REACHED.set(0);
        let Err(receiver) = e.receive_slot_free(receiver) else {
            panic!("a full receiver was not refused while every sender needs a slot")
        };
        let refusal = LINKS_REACHED.get();

        LINKS_REACHED.set(0);
        let ReceiveVerdict::FromSender(_, _) = e.receive(receiver) else {
            panic!("a receive with room collected nobody")
        };
        [overtake, refusal, LINKS_REACHED.get()]
    }

    assert_eq!(
        reached(2),
        reached(1000),
        "a receive reached more links behind a longer sender queue"
    );
}
