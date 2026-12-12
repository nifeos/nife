use rendezvous::{Senders, Waiting};
use test_node::{N, mint};

use super::*;

/// Put `e` into an arbitrary valid state: nobody waiting, or one sender or one receiver queued
/// under its tag, a symbolic pending count and a symbolic interrupt binding. A queued sender is in
/// either sender queue with a symbolic stamp, and the arrival counter is symbolic too, so every
/// stamp a later sender takes is covered, wrapped or not. A token that is not queued is dropped,
/// which strands its node and nothing else. A binding paired with a queued sender cannot arise,
/// because `bind_to_interrupt` empties the sender queues; seeding it anyway only widens what each
/// harness covers.
fn seed(e: &mut Rendezvous<N>, sender: Unqueued<N>, receiver: Unqueued<N>) {
    e.pending = kani::any();
    e.bound_to_interrupt = kani::any();
    e.arrivals = kani::any();
    e.waiting = match kani::any::<u8>() {
        0 => {
            // SAFETY: `sender` is a fresh local's token (the module note), on no queue yet.
            unsafe { *N::arrival(sender.as_non_null()).as_ptr() = kani::any() };
            let mut senders = Senders::new();
            if kani::any() {
                senders.needing_slot.push_back(sender);
            } else {
                senders.slot_free.push_back(sender);
            }
            Waiting::Senders(senders)
        }
        1 => {
            let mut queue = Queue::new();
            queue.push_back(receiver);
            Waiting::Receivers(queue)
        }
        _ => Waiting::Nobody,
    };
}

/// Whether `e`'s only queued sender, as `seed` leaves it, waits in the slot-needing queue.
fn the_seeded_sender_needs_a_slot(e: &Rendezvous<N>) -> bool {
    matches!(&e.waiting, Waiting::Senders(senders) if !senders.needing_slot.is_empty())
}

/// **A send preserves the one-queue invariant**: a tag that names a queue names one with a
/// thread on it, after a rendezvous that took the last receiver as much as after a block.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.send_preserves_the_invariant.patch`
#[kani::proof]
fn send_preserves_the_invariant() {
    let (mut s, mut r, mut me) = (N::new(), N::new(), N::new());
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: three distinct fresh locals declared before `e`, each minted once (module note).
    let (s, r, me) = unsafe { (mint(&raw mut s), mint(&raw mut r), mint(&raw mut me)) };
    seed(&mut e, s, r);
    let _ = e.send(me);
    assert!(e.one_queue_invariant_holds());
}

/// **A receive preserves the one-queue invariant**, the mirror of
/// `send_preserves_the_invariant`: collecting the last sender returns the tag to `Nobody`.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.receive_preserves_the_invariant.patch`
#[kani::proof]
fn receive_preserves_the_invariant() {
    let (mut s, mut r, mut me) = (N::new(), N::new(), N::new());
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: as in `send_preserves_the_invariant` above.
    let (s, r, me) = unsafe { (mint(&raw mut s), mint(&raw mut r), mint(&raw mut me)) };
    seed(&mut e, s, r);
    let _ = e.receive(me);
    assert!(e.one_queue_invariant_holds());
}

/// **A signal preserves the one-queue invariant**, and it does not panic on any count. `signal`
/// takes no node, so no slip in it can enqueue anything; what it can get wrong is the count. With
/// `seed`'s symbolic `pending`, a plain `pending + 1` overflows at `u32::MAX` and Kani's overflow
/// check turns this harness red, which is why the count saturates.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.signal_preserves_the_invariant.patch`
#[kani::proof]
fn signal_preserves_the_invariant() {
    let (mut s, mut r) = (N::new(), N::new());
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: two distinct fresh locals declared before `e`, each minted once.
    let (s, r) = unsafe { (mint(&raw mut s), mint(&raw mut r)) };
    seed(&mut e, s, r);
    let _ = e.signal();
    assert!(e.one_queue_invariant_holds());
}

/// **A rendezvous bound to an interrupt never hands a receiver a sender's words.** From every
/// seeded state, binding refuses the parked sender (exactly that one, if `seed` queued it), and
/// after any one further send, signal or receive, a receive is never [`ReceiveVerdict::FromSender`].
/// `unwind(3)` is sound for `removing_a_waiter_preserves_the_invariant`'s reason: `seed` queues at
/// most one waiter, and Kani checks the unwinding assertion.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.a_bound_rendezvous_never_yields_a_sender.patch`
#[kani::proof]
#[kani::unwind(3)]
fn a_bound_rendezvous_never_yields_a_sender() {
    let (mut s, mut r, mut other, mut me) = (N::new(), N::new(), N::new(), N::new());
    // Each local's place, taken once by `&raw mut`; the locals are not named again.
    let (s, r, other, me) = (&raw mut s, &raw mut r, &raw mut other, &raw mut me);
    let sender_pointer = NonNull::new(s).unwrap();
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: four distinct fresh locals declared before `e`, each minted once from its place.
    // `sender_pointer` is only ever compared.
    let (s, r, other, me) = unsafe { (mint(s), mint(r), mint(other), mint(me)) };
    seed(&mut e, s, r);

    let sender_was_queued = e.debug_counts().queued_senders > 0;
    let mut refused = 0usize;
    e.bind_to_interrupt(|t| {
        assert!(
            t == sender_pointer,
            "refused a thread nobody queued as a sender"
        );
        refused += 1;
    });
    assert_eq!(refused, usize::from(sender_was_queued));
    assert!(e.one_queue_invariant_holds());

    // One symbolic step between the bind and the receive: a send (refused), a signal, a receive.
    match kani::any::<u8>() {
        0 => {
            assert!(matches!(e.send(other), SendVerdict::Refused(_)));
        }
        1 => {
            let _ = e.signal();
        }
        2 => {
            let _ = e.receive(other);
        }
        _ => {}
    }
    assert!(!matches!(e.receive(me), ReceiveVerdict::FromSender(..)));
}

/// **A send rendezvouses exactly when a receiver was waiting**, and with exactly *that*
/// receiver, else blocks. On a rendezvous bound to an interrupt (§101 (notification objects)), the
/// send is refused and changes nothing; removing the refusal turns both `!bound` assertions red.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.send_rendezvous_iff_a_receiver_waited.patch`
#[kani::proof]
fn send_rendezvous_iff_a_receiver_waited() {
    let (mut s, mut r, mut me) = (N::new(), N::new(), N::new());
    // Each local's place, taken once by `&raw mut`; the locals are not named again.
    let (s, r, me) = (&raw mut s, &raw mut r, &raw mut me);
    let receiver_ptr = NonNull::new(r).unwrap();
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: three distinct fresh locals declared before `e`, each minted once from its place.
    // `receiver_ptr` is only ever compared, never dereferenced.
    let (s, r, me) = unsafe { (mint(s), mint(r), mint(me)) };
    seed(&mut e, s, r);

    let had_receiver = e.debug_counts().queued_receivers > 0;
    let bound = e.bound_to_interrupt;
    let before = e.debug_counts();
    match e.send(me) {
        SendVerdict::Rendezvous(got, _) => {
            assert!(had_receiver && !bound);
            assert!(
                got == receiver_ptr,
                "rendezvoused with a thread nobody queued"
            );
        }
        SendVerdict::Blocked => {
            assert!(!had_receiver && !bound);
        }
        // Refused, and nothing touched: not the waiting driver popped, not the sender parked
        // where the driver's next receive would find it, not the pending interrupt count.
        SendVerdict::Refused(_) => {
            assert!(bound);
            assert_eq!(e.debug_counts(), before);
        }
    }
}

/// **A caller's token comes back exactly when its node did not join a queue, and it is the
/// caller's own.** For both operations over every seeded state, the verdict that holds no token
/// for the caller is the one that grew the caller's queue, and every other verdict hands back the
/// caller's token. The kernel files that token on the running thread's TCB (`sched::hold_token`).
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.a_token_comes_back_exactly_when_its_node_did_not_queue.patch`
#[kani::proof]
fn a_token_comes_back_exactly_when_its_node_did_not_queue() {
    let (mut s, mut r, mut me) = (N::new(), N::new(), N::new());
    // Each local's place, taken once by `&raw mut`; the locals are not named again.
    let (s, r, me) = (&raw mut s, &raw mut r, &raw mut me);
    let me_ptr = NonNull::new(me).unwrap();
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: three distinct fresh locals declared before `e`, each minted once from its place.
    // `me_ptr` is only ever compared.
    let (s, r, me) = unsafe { (mint(s), mint(r), mint(me)) };
    seed(&mut e, s, r);
    let RendezvousCounts {
        queued_senders: senders,
        queued_receivers: receivers,
        ..
    } = e.debug_counts();

    if kani::any() {
        match e.send(me) {
            SendVerdict::Blocked => assert_eq!(e.debug_counts().queued_senders, senders + 1),
            SendVerdict::Rendezvous(_, back) | SendVerdict::Refused(back) => {
                assert!(back == me_ptr, "handed back somebody else's token");
                assert_eq!(e.debug_counts().queued_senders, senders);
            }
        }
    } else {
        match e.receive(me) {
            ReceiveVerdict::Blocked => assert_eq!(e.debug_counts().queued_receivers, receivers + 1),
            ReceiveVerdict::Signal(back) | ReceiveVerdict::FromSender(_, back) => {
                assert!(back == me_ptr, "handed back somebody else's token");
                assert_eq!(e.debug_counts().queued_receivers, receivers);
            }
        }
    }
}

/// **Taking a waiter back off a queue preserves the one-queue invariant**, for either side and
/// whether or not the victim was there, and a hit returns the victim's token.
///
/// The miss matters most: the kernel asks both removes on every victim, and a walk over a queue
/// the victim is not on must leave it exactly as it was. `unwind(3)` is sound because `seed` queues at
/// most one waiter and Kani checks the unwinding assertion. See
/// `notes/inter-process-communication.md` ("The rendezvous harnesses").
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.removing_a_waiter_preserves_the_invariant.patch`
#[kani::proof]
#[kani::unwind(3)]
fn removing_a_waiter_preserves_the_invariant() {
    let (mut s, mut r, mut stranger) = (N::new(), N::new(), N::new());
    // Each local's place, taken once by `&raw mut`; the locals are not named again.
    let (s, r, stranger) = (&raw mut s, &raw mut r, &raw mut stranger);
    let (sender_ptr, receiver_ptr) = (NonNull::new(s).unwrap(), NonNull::new(r).unwrap());
    let stranger_ptr = NonNull::new(stranger).unwrap();
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: two distinct fresh locals declared before `e`, each minted once from its place. The
    // three pointers above are only ever compared.
    let (s, r) = unsafe { (mint(s), mint(r)) };
    seed(&mut e, s, r);

    // A symbolic victim: one of the two nodes `seed` may have queued, or a third that is on no
    // queue at all, which is the miss the kernel takes on every call.
    let victim = match kani::any::<u8>() {
        0 => sender_ptr,
        1 => receiver_ptr,
        _ => stranger_ptr,
    };
    let found = if kani::any() {
        e.remove_sender(victim)
    } else {
        e.remove_receiver(victim)
    };
    assert!(e.one_queue_invariant_holds());
    // A remove that reports a hit really took the victim out: `seed` queues at most one waiter,
    // so a hit leaves the rendezvous idle.
    assert!(found.is_none() || e.is_idle());
    assert!(found.is_none_or(|t| t == victim));
}

/// **A pending signal is taken before a queued sender.** A receive drains a counted signal
/// first, so an async signal delivered with nobody waiting is never lost behind a later
/// synchronous sender.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.receive_drains_a_pending_signal_first.patch`
#[kani::proof]
fn receive_drains_a_pending_signal_first() {
    let (mut s, mut r, mut me) = (N::new(), N::new(), N::new());
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: three distinct fresh locals declared before `e`, each minted once.
    let (s, r, me) = unsafe { (mint(&raw mut s), mint(&raw mut r), mint(&raw mut me)) };
    seed(&mut e, s, r);
    if e.pending > 0 {
        let outcome = e.receive(me);
        assert!(matches!(outcome, ReceiveVerdict::Signal(_)));
    }
}

/// **A collected sender is forgotten by the rendezvous**: the rendezvous half of the one-shot
/// Reply of §12 (Call/Reply IPC). After a receive collects a sender, no queue names it and no
/// later receive can produce it again, so the Reply capability is the only name for the caller.
/// One waiter covers the general case, because the decision depends only on whether a queue is
/// empty. Separately, a blocked thread cannot run, so it cannot queue itself a second time.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.a_collected_sender_is_forgotten.patch`
#[kani::proof]
fn a_collected_sender_is_forgotten() {
    let (mut s, mut r, mut me, mut me2) = (N::new(), N::new(), N::new(), N::new());
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: four distinct fresh locals declared before `e`, each minted once. `me2` exists so
    // the second receive does not need `me`'s token back from the first.
    let (s, r, me, me2) = unsafe {
        (
            mint(&raw mut s),
            mint(&raw mut r),
            mint(&raw mut me),
            mint(&raw mut me2),
        )
    };
    seed(&mut e, s, r);
    if matches!(e.receive(me), ReceiveVerdict::FromSender(..)) {
        assert!(e.is_idle());
        assert!(!matches!(e.receive(me2), ReceiveVerdict::FromSender(..)));
    }
}

/// **What a receive would collect is what it collects**: from every seeded state,
/// [`Rendezvous::next_sender`] names the sender the next [`Rendezvous::receive`] returns as
/// [`ReceiveVerdict::FromSender`], and `None` exactly when that receive returns anything else. A
/// receiver that files the named sender's capability before receiving relies on this, so the
/// capability it filed belongs to the sender it then collects.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.next_sender_is_the_sender_a_receive_collects.patch`
#[kani::proof]
fn next_sender_is_the_sender_a_receive_collects() {
    let (mut s, mut r, mut me) = (N::new(), N::new(), N::new());
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: three distinct fresh locals declared before `e`, each minted once (module note).
    let (s, r, me) = unsafe { (mint(&raw mut s), mint(&raw mut r), mint(&raw mut me)) };
    seed(&mut e, s, r);
    let peeked = e.next_sender();
    match e.receive(me) {
        ReceiveVerdict::FromSender(sender, _) => assert!(peeked.is_some_and(|p| sender == p)),
        _ => assert!(peeked.is_none()),
    }
}

/// **A slot-free receive preserves the one-queue invariant**: neither the overtake nor the refusal
/// leaves a tag naming an empty queue, or a receiver queued while a sender waits.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.receive_slot_free_preserves_the_invariant.patch`
#[kani::proof]
fn receive_slot_free_preserves_the_invariant() {
    let (mut s, mut r, mut me) = (N::new(), N::new(), N::new());
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: three distinct fresh locals declared before `e`, each minted once (module note).
    let (s, r, me) = unsafe { (mint(&raw mut s), mint(&raw mut r), mint(&raw mut me)) };
    seed(&mut e, s, r);
    let _ = e.receive_slot_free(me);
    assert!(e.one_queue_invariant_holds());
}

/// **A slot-free receive never collects a sender that needs a slot, and is refused exactly when
/// one does and nothing else could be taken**: no pending signal and no slot-free sender. The
/// refusal changes nothing and hands the receiver its own token back, so the kernel can answer
/// `TableFull` with the refused sender still queued, untouched, where it was.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.a_slot_free_receive_takes_no_sender_that_needs_a_slot.patch`
#[kani::proof]
fn a_slot_free_receive_takes_no_sender_that_needs_a_slot() {
    let (mut s, mut r, mut me) = (N::new(), N::new(), N::new());
    // Each local's place, taken once by `&raw mut`; the locals are not named again.
    let (s, r, me) = (&raw mut s, &raw mut r, &raw mut me);
    let (sender_pointer, me_pointer) = (NonNull::new(s).unwrap(), NonNull::new(me).unwrap());
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: three distinct fresh locals declared before `e`, each minted once from its place.
    // The two pointers above are only ever compared.
    let (s, r, me) = unsafe { (mint(s), mint(r), mint(me)) };
    seed(&mut e, s, r);

    let needs_slot = the_seeded_sender_needs_a_slot(&e);
    let (before, pending) = (e.debug_counts(), e.pending);
    match e.receive_slot_free(me) {
        Ok(ReceiveVerdict::FromSender(sender, _)) => {
            assert!(sender == sender_pointer && !needs_slot && pending == 0);
        }
        Ok(ReceiveVerdict::Signal(_)) => assert!(pending > 0),
        Ok(ReceiveVerdict::Blocked) => assert!(pending == 0 && before.queued_senders == 0),
        Err(back) => {
            assert!(
                needs_slot && pending == 0,
                "refused with something it could take"
            );
            assert!(back == me_pointer, "handed back somebody else's token");
            assert_eq!(e.debug_counts(), before);
            assert!(
                e.next_sender() == Some(sender_pointer),
                "the refused sender moved"
            );
        }
    }
}

/// **A receive takes the sender that arrived first, and a slot-free receive the slot-free one**,
/// with one sender in each queue in either order and the arrival counter anywhere, wrapped or not.
/// `next_sender` names the same sender a plain receive collects.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.a_receive_takes_the_sender_that_arrived_first.patch`
#[kani::proof]
fn a_receive_takes_the_sender_that_arrived_first() {
    let (mut free, mut needing, mut me) = (N::new(), N::new(), N::new());
    // Each local's place, taken once by `&raw mut`; the locals are not named again.
    let (free, needing, me) = (&raw mut free, &raw mut needing, &raw mut me);
    let (free_pointer, needing_pointer) =
        (NonNull::new(free).unwrap(), NonNull::new(needing).unwrap());
    let mut e: Rendezvous<N> = Rendezvous::new();
    e.arrivals = kani::any();
    // SAFETY: three distinct fresh locals declared before `e`, each minted once from its place.
    // The two pointers above are only ever compared.
    let (free, needing, me) = unsafe { (mint(free), mint(needing), mint(me)) };
    let free_first: bool = kani::any();
    if free_first {
        assert!(e.send(free) == SendVerdict::Blocked);
        assert!(e.send_needing_slot(needing) == SendVerdict::Blocked);
    } else {
        assert!(e.send_needing_slot(needing) == SendVerdict::Blocked);
        assert!(e.send(free) == SendVerdict::Blocked);
    }
    let first = if free_first {
        free_pointer
    } else {
        needing_pointer
    };
    assert!(e.next_sender() == Some(first));
    assert!(e.next_sender_is_waiting_for_slot() == !free_first);
    if kani::any() {
        let ReceiveVerdict::FromSender(sender, _) = e.receive(me) else {
            panic!("two senders wait")
        };
        assert!(sender == first);
    } else {
        let Ok(ReceiveVerdict::FromSender(sender, _)) = e.receive_slot_free(me) else {
            panic!("a slot-free sender waits")
        };
        assert!(sender == free_pointer);
        assert!(
            e.next_sender() == Some(needing_pointer),
            "the overtaken sender kept its place"
        );
    }
}

/// **Moving a sender to the slot-free queue preserves the one-queue invariant, moves exactly a
/// sender that waited in the slot-needing queue, and changes no one's turn**: the sender a receive
/// would take is the same before and after. `unwind(3)` is sound for
/// `removing_a_waiter_preserves_the_invariant`'s reason.
/// Falsification: replayable `crates/inter_process_communication/falsifications/verification.a_sender_moved_to_the_slot_free_queue_keeps_its_turn.patch`
#[kani::proof]
#[kani::unwind(3)]
fn a_sender_moved_to_the_slot_free_queue_keeps_its_turn() {
    let (mut s, mut r, mut stranger) = (N::new(), N::new(), N::new());
    // Each local's place, taken once by `&raw mut`; the locals are not named again.
    let (s, r, stranger) = (&raw mut s, &raw mut r, &raw mut stranger);
    let (sender_pointer, receiver_pointer) = (NonNull::new(s).unwrap(), NonNull::new(r).unwrap());
    let stranger_pointer = NonNull::new(stranger).unwrap();
    let mut e: Rendezvous<N> = Rendezvous::new();
    // SAFETY: two distinct fresh locals declared before `e`, each minted once from its place. The
    // three pointers above are only ever compared.
    let (s, r) = unsafe { (mint(s), mint(r)) };
    seed(&mut e, s, r);

    let victim = match kani::any::<u8>() {
        0 => sender_pointer,
        1 => receiver_pointer,
        _ => stranger_pointer,
    };
    let needed_slot = the_seeded_sender_needs_a_slot(&e);
    let (before, next) = (e.debug_counts(), e.next_sender());
    let moved = e.sender_no_longer_needs_slot(victim);
    assert!(e.one_queue_invariant_holds());
    assert_eq!(moved, needed_slot && victim == sender_pointer);
    assert_eq!(e.debug_counts(), before);
    assert!(e.next_sender() == next, "the move changed whose turn it is");
    assert!(!the_seeded_sender_needs_a_slot(&e) || !moved);
}
