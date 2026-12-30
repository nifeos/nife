//! Tests for rendezvous: blocking send and receive, call and reply, the reply capability, and what
//! a revoked or reclaimed rendezvous does to the threads parked on it. See
//! nifeos/record:notes/scheduler/rendezvous.md.
//!
//! Name: provisional (milestone 840's lane, 2026-10-11 UTC).

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use memory_address_kinds::PhysicalMemoryAddress;

use crate::sched::tests::{spin_until, wait_for};

/// **A thread blocked on a rendezvous wakes with an error when the rendezvous is revoked.**
/// Revocation drains the wait queue, marks each waiter aborted and wakes it: the reclaim succeeds,
/// and the woken thread's blocking IPC reports the rendezvous gone (`take_ipc_aborted`) instead of
/// returning a message it never received.
#[test_case]
fn a_blocked_waiter_wakes_with_an_error_when_its_rendezvous_is_revoked() {
    static ABORTED: AtomicBool = AtomicBool::new(false);
    static WOKE: AtomicBool = AtomicBool::new(false);
    ABORTED.store(false, Ordering::SeqCst);
    WOKE.store(false, Ordering::SeqCst);

    let region = crate::memory_region::create(2).expect("region");
    let ep = crate::sched::create_rendezvous_from(region).expect("rendezvous from region");

    // A thread that blocks receiving on the rendezvous, then records whether it was aborted.
    crate::sched::spawn(move || {
        let _ = crate::sched::ipc_receive(ep);
        ABORTED.store(crate::sched::take_ipc_aborted(), Ordering::SeqCst);
        WOKE.store(true, Ordering::SeqCst);
    })
    .expect("spawn a waiter");

    // The waiter must be queued on the rendezvous before the reclaim, or there is nothing to
    // wake. Waited on, not yielded for: the waiter is on another core.
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_receivers(ep) == 1),
        "the waiter never blocked on the rendezvous, so the reclaim had nothing to wake",
    );

    // Reclaiming the rendezvous's region now succeeds: the waiter is woken with an error, not left
    // to strand the reclaim.
    crate::sched::reclaim_region(region)
        .expect("reclaim wakes the blocked waiter rather than refusing");

    // Clock-bounded, not yield-bounded: see `wait_for`. Since §28 the waiter is on another
    // core, so this core's fifty yields can elapse before it has been scheduled at all.
    assert!(
        wait_for(|| WOKE.load(Ordering::SeqCst)),
        "the revoked waiter never woke"
    );
    assert!(
        ABORTED.load(Ordering::SeqCst),
        "the woken waiter did not see its IPC aborted",
    );
}

/// How many threads are parked awaiting a reply through `ep`. The rendezvous itself cannot say: a
/// `CALL` caller whose request was taken is linked on no queue, so only `wait_on` records it.
fn reply_parked_callers(ep: super::RendezvousId) -> usize {
    let guard = super::IPC_TABLES.lock();
    let Some(sched) = guard.as_ref() else {
        return 0;
    };
    sched
        .threads
        .iter_from(0)
        .filter(|(_, t)| {
            matches!(t.handshake.wait_on, Some(super::Wait::Rendezvous(on, super::WaitRole::Reply)) if on == ep)
        })
        .count()
}

/// How many live `Reply` capabilities anywhere in the machine still name `caller`: the sweep's
/// own assertion. `outgoing_capability` counts too, because a caller that met no
/// server rides its own reply capability there awaiting a `RECEIVE_CAPABILITY` hand-off, and a live one
/// left in that slot is the same forgery one step earlier.
fn outstanding_reply_capabilities(caller: super::ThreadId) -> usize {
    let guard = super::IPC_TABLES.lock();
    let Some(sched) = guard.as_ref() else {
        return 0;
    };
    let names_caller = |object: &crate::capability_object::Object| matches!(*object, crate::capability_object::Object::Reply(named, _) if named == caller);
    let mut found = 0;
    for (_, t) in sched.threads.iter_from(0) {
        let table = sched.threads.capabilities(t.id).unwrap().lock();
        found += table
            .iter()
            .filter(|(_, c)| names_caller(c.object()))
            .count();
        drop(table);
        if matches!(t.outgoing_capability, Some(c) if names_caller(c.object())) {
            found += 1;
        }
    }
    found
}

/// **A caller whose rendezvous is torn down mid-`CALL` returns `Gone` rather than blocking for
/// the life of the machine**, and the stale reply capability the server held is gone before the
/// caller can run again.
///
/// The server has collected the request, so the caller is on no wait queue; that one collected
/// message is the difference from the revoked-waiter test. The second assertion matters most: a
/// woken caller with a live Reply still naming it could be answered in its next conversation.
/// `current_capability` is the lookup `moho_abi::reply::REPLY` makes, so a capability gone here cannot reply.
#[test_case]
fn a_reply_parked_caller_wakes_with_an_error_when_its_rendezvous_is_reclaimed() {
    static COLLECTED: AtomicBool = AtomicBool::new(false);
    static RELEASE: AtomicBool = AtomicBool::new(false);
    static HELD_BEFORE: AtomicBool = AtomicBool::new(false);
    static HELD_AFTER: AtomicBool = AtomicBool::new(true);
    static CHECKED: AtomicBool = AtomicBool::new(false);
    static WOKE: AtomicBool = AtomicBool::new(false);
    static ABORTED: AtomicBool = AtomicBool::new(false);
    static CALLER: AtomicU64 = AtomicU64::new(0);

    let region = crate::memory_region::create(2).expect("region");
    let ep = crate::sched::create_rendezvous_from(region).expect("rendezvous from region");

    // The server: collect the request, keep the one-shot Reply, and never answer. It stays
    // alive on purpose, so the only thing that can free the caller is the rendezvous going
    // away; a server that returned here would depart, which is the *other* trigger and the
    // next test's subject.
    crate::sched::spawn(move || {
        let m = crate::sched::inter_process_communication_receive_capability(ep);
        let slot = m[1];
        HELD_BEFORE.store(
            crate::sched::current_capability(slot).is_ok(),
            Ordering::SeqCst,
        );
        COLLECTED.store(true, Ordering::SeqCst);
        while !RELEASE.load(Ordering::SeqCst) {
            crate::sched::yield_now();
        }
        HELD_AFTER.store(
            crate::sched::current_capability(slot).is_ok(),
            Ordering::SeqCst,
        );
        CHECKED.store(true, Ordering::SeqCst);
    })
    .expect("spawn a server");

    crate::sched::spawn(move || {
        CALLER.store(super::current_thread_id(), Ordering::SeqCst);
        let _ = crate::sched::ipc_call(ep, [1, 2]);
        ABORTED.store(crate::sched::take_ipc_aborted(), Ordering::SeqCst);
        WOKE.store(true, Ordering::SeqCst);
    })
    .expect("spawn a caller");

    // Clock-bounded, never yield-counted: since DECISIONS §28 both threads are on other cores.
    // Both conditions matter. `COLLECTED` says the request was *taken*, which is what puts the
    // caller off every wait queue and is the whole premise; `reply_parked_callers` says it is
    // parked awaiting the reply that will never come.
    assert!(
        wait_for(|| COLLECTED.load(Ordering::SeqCst) && reply_parked_callers(ep) == 1),
        "the server never collected a request from a reply-parked caller",
    );
    assert!(
        HELD_BEFORE.load(Ordering::SeqCst),
        "the server was never handed a reply capability, so this test proves nothing",
    );

    crate::sched::reclaim_region(region)
        .expect("reclaim frees the reply-parked caller rather than refusing");

    assert!(
        wait_for(|| WOKE.load(Ordering::SeqCst)),
        "the stranded caller never woke: this is the defect milestone 254 fixes",
    );
    assert!(
        ABORTED.load(Ordering::SeqCst),
        "the freed caller did not see its CALL aborted, so it returns a reply it never got",
    );
    assert_eq!(
        outstanding_reply_capabilities(CALLER.load(Ordering::SeqCst)),
        0,
        "a Reply capability still names the freed caller: the next CALL can be forged",
    );

    RELEASE.store(true, Ordering::SeqCst);
    assert!(
        wait_for(|| CHECKED.load(Ordering::SeqCst)),
        "the server never re-checked its reply capability",
    );
    assert!(
        !HELD_AFTER.load(Ordering::SeqCst),
        "the server kept a live reply capability naming a caller that has moved on",
    );
}

/// **A server that dies frees the callers it will never answer**, which is
/// QNX Neutrino's headline behaviour: *"if the server thread fails, exits, or disappears, the
/// client thread becomes READY, with `MsgSend()` indicating an error"*. The trigger here is
/// `depart` rather than the rendezvous teardown above, and the rendezvous outlives the server,
/// so nothing else in the kernel is even looking at the caller.
///
/// The reply capability dies with the table it lived in, so the sweep has nothing left to
/// delete by the time the thread is gone; `outstanding_reply_capabilities` asserts that
/// directly rather than assuming it, because the ordering (sweep, then wake) is what makes the
/// claim true and an ordering is exactly the sort of thing a refactor loses.
#[test_case]
fn a_server_that_exits_frees_the_caller_it_never_answered() {
    static COLLECTED: AtomicBool = AtomicBool::new(false);
    static HELD: AtomicBool = AtomicBool::new(false);
    static WOKE: AtomicBool = AtomicBool::new(false);
    static ABORTED: AtomicBool = AtomicBool::new(false);
    static CALLER: AtomicU64 = AtomicU64::new(0);

    let region = crate::memory_region::create(2).expect("region");
    let ep = crate::sched::create_rendezvous_from(region).expect("rendezvous from region");

    // Collect the request, confirm the reply capability is live, and then simply return: the
    // server exits holding it, which is the case the survey found this kernel alone in
    // stranding.
    crate::sched::spawn(move || {
        let m = crate::sched::inter_process_communication_receive_capability(ep);
        HELD.store(
            crate::sched::current_capability(m[1]).is_ok(),
            Ordering::SeqCst,
        );
        COLLECTED.store(true, Ordering::SeqCst);
    })
    .expect("spawn a server");

    crate::sched::spawn(move || {
        CALLER.store(super::current_thread_id(), Ordering::SeqCst);
        let _ = crate::sched::ipc_call(ep, [3, 4]);
        ABORTED.store(crate::sched::take_ipc_aborted(), Ordering::SeqCst);
        WOKE.store(true, Ordering::SeqCst);
    })
    .expect("spawn a caller");

    assert!(
        wait_for(|| COLLECTED.load(Ordering::SeqCst)),
        "the server never collected the request",
    );
    assert!(
        HELD.load(Ordering::SeqCst),
        "the server was never handed a reply capability, so this test proves nothing",
    );
    assert!(
        wait_for(|| WOKE.load(Ordering::SeqCst)),
        "the caller was still parked after its server exited",
    );
    assert!(
        ABORTED.load(Ordering::SeqCst),
        "the freed caller did not see its CALL aborted",
    );
    assert_eq!(
        outstanding_reply_capabilities(CALLER.load(Ordering::SeqCst)),
        0,
        "a Reply capability outlived the caller's CALL",
    );

    // The rendezvous outlived its server, which is the point of this case; put its region back.
    assert!(
        wait_for(|| crate::sched::reclaim_region(region).is_ok()),
        "the rendezvous's region never came back",
    );
}

/// **A wake with nothing delivered must not complete a parked receiver's `RECEIVE`.** A `Blocked`
/// IPC thread becomes `Ready` only by the hand that completed its rendezvous (message staged,
/// signal counted, or abort flagged). An undelivered wake is refused, the receiver stays parked
/// and linked on the wait queue, and a real sender still reaches it afterwards. See
/// nifeos/record:notes/scheduler/undelivered-wake-gate.md.
#[test_case]
fn a_wake_without_delivery_cannot_complete_a_parked_receive() {
    static GOT: AtomicU64 = AtomicU64::new(u64::MAX);
    static DONE: AtomicBool = AtomicBool::new(false);
    GOT.store(u64::MAX, Ordering::SeqCst);
    DONE.store(false, Ordering::SeqCst);

    let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
    let ep = crate::sched::create_rendezvous_from(region).expect("no rendezvous from region");
    let tid = crate::sched::spawn(move || {
        let m = crate::sched::ipc_receive(ep);
        GOT.store(m[0], Ordering::SeqCst);
        DONE.store(true, Ordering::SeqCst);
    })
    .expect("spawn receiver");

    // Queued on the rendezvous, not "probably scheduled by now".
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_receivers(ep) == 1),
        "the receiver never parked on the rendezvous"
    );

    // The injection: the real wake path, nothing delivered.
    crate::sched::wake_without_delivery(tid);

    // The receiver must stay parked. Held for half a second of yields rather than one look,
    // because the spurious completion needs the receiver to be scheduled first.
    let deadline = crate::arch::timer::now() + crate::arch::timer::frequency() / 2;
    while crate::arch::timer::now() < deadline {
        assert!(
            !DONE.load(Ordering::SeqCst),
            "a wake with nothing delivered completed the receive (it returned {:#x})",
            GOT.load(Ordering::SeqCst),
        );
        crate::sched::yield_now();
    }
    assert_eq!(
        crate::sched::rendezvous_waiting_receivers(ep),
        1,
        "the undelivered wake took the receiver off the rendezvous"
    );

    // And the rendezvous still works: a real sender completes the same receive with its message.
    crate::sched::ipc_send(ep, [81, 0, 0]);
    assert!(
        wait_for(|| DONE.load(Ordering::SeqCst)),
        "the real message never arrived after the refused wake"
    );
    assert_eq!(
        GOT.load(Ordering::SeqCst),
        81,
        "the receive completed with something other than the real message"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(tid)),
        "the receiver never exited",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A reply only wakes a caller that awaits one.** A `Reply` capability names a tid, not a wait
/// state; delivered to a thread parked as an ordinary receiver, it would clobber the mailbox and
/// wake the thread messageless while its TCB is still linked on the wait queue. The test above's
/// strand, through the one wake site addressed by tid.
#[test_case]
fn a_reply_to_a_thread_parked_as_a_receiver_is_dropped() {
    static GOT: AtomicU64 = AtomicU64::new(u64::MAX);
    static DONE: AtomicBool = AtomicBool::new(false);
    GOT.store(u64::MAX, Ordering::SeqCst);
    DONE.store(false, Ordering::SeqCst);

    let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
    let ep = crate::sched::create_rendezvous_from(region).expect("no rendezvous from region");
    let tid = crate::sched::spawn(move || {
        let m = crate::sched::ipc_receive(ep);
        GOT.store(m[0], Ordering::SeqCst);
        DONE.store(true, Ordering::SeqCst);
    })
    .expect("spawn receiver");

    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_receivers(ep) == 1),
        "the receiver never parked on the rendezvous"
    );

    // A reply aimed at a thread that is not awaiting a reply: dropped, like a reply to a
    // dead caller.
    crate::sched::answer_without_reply(tid, crate::thread::CallId::FIRST, [0xDEAD, 0]);

    let deadline = crate::arch::timer::now() + crate::arch::timer::frequency() / 2;
    while crate::arch::timer::now() < deadline {
        assert!(
            !DONE.load(Ordering::SeqCst),
            "a stray reply completed a receiver's receive (it returned {:#x})",
            GOT.load(Ordering::SeqCst),
        );
        crate::sched::yield_now();
    }

    // The mailbox was not clobbered and the rendezvous still works.
    crate::sched::ipc_send(ep, [81, 0, 0]);
    assert!(
        wait_for(|| DONE.load(Ordering::SeqCst)),
        "the real message never arrived after the dropped reply"
    );
    assert_eq!(
        GOT.load(Ordering::SeqCst),
        81,
        "the receive completed with the stray reply's words, not the real message"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(tid)),
        "the receiver never exited",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **The rendezvous, receiver-first.** A thread blocks on an empty rendezvous, and stays
/// blocked, and a *later* sender is what frees it: carrying the message.
#[test_case]
fn a_receiver_blocks_until_a_sender_arrives() {
    static GOT: AtomicU64 = AtomicU64::new(0);
    static RECEIVED: AtomicBool = AtomicBool::new(false);

    let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous from region");

    let tid = super::spawn(move || {
        let msg = super::ipc_receive(ep); // nobody is sending yet: this BLOCKS
        GOT.store(msg[0], Ordering::SeqCst);
        RECEIVED.store(true, Ordering::SeqCst);
    })
    .expect("spawn failed");

    // Let the receiver run and block. It must NOT have received anything: there is no sender.
    for _ in 0..50 {
        super::yield_now();
    }
    assert!(
        !RECEIVED.load(Ordering::SeqCst),
        "a receiver returned from an rendezvous nobody had sent to",
    );

    // Now send. This should hand the receiver its message and wake it.
    super::ipc_send(ep, [0xABCD, 0, 0]);

    // Clock-bounded, not yield-bounded: see `wait_for`.
    assert!(
        wait_for(|| RECEIVED.load(Ordering::SeqCst)),
        "the receiver never woke"
    );
    assert_eq!(
        GOT.load(Ordering::SeqCst),
        0xABCD,
        "wrong message delivered"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(tid)),
        "the receiver never exited",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **The rendezvous, sender-first.** The other order: a sender blocks on an rendezvous with no
/// receiver, and a later receiver collects the parked message and wakes it.
#[test_case]
fn a_sender_blocks_until_a_receiver_arrives() {
    static SENT_RETURNED: AtomicBool = AtomicBool::new(false);

    let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous from region");

    let tid = super::spawn(move || {
        super::ipc_send(ep, [0x1234, 0x5678, 0x9abc]); // nobody receiving yet: BLOCKS
        SENT_RETURNED.store(true, Ordering::SeqCst);
    })
    .expect("spawn failed");

    for _ in 0..50 {
        super::yield_now();
    }
    assert!(
        !SENT_RETURNED.load(Ordering::SeqCst),
        "a send returned before anyone received it",
    );

    let msg = super::ipc_receive(ep); // collects the parked message, wakes the sender
    // Five words now (the top two are the fault path's, DECISIONS §26); an ordinary send fills
    // the first three and leaves the rest zero.
    assert_eq!(
        msg,
        [0x1234, 0x5678, 0x9abc, 0, 0],
        "wrong message received"
    );

    // Clock-bounded, not yield-bounded: see `wait_for`.
    assert!(
        wait_for(|| SENT_RETURNED.load(Ordering::SeqCst)),
        "the sender never woke after its message was taken",
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(tid)),
        "the sender never exited",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A request and a reply, over two endpoints.** The shape milestone 8's console server
/// will have: a client sends a request and blocks for the answer; a server loops on the
/// request rendezvous, does the work, and replies on the reply rendezvous.
///
/// All three message words survive the round trip, which is what proves the receiver's
/// `x1`/`x2` handling and the mailbox are correct end to end.
#[test_case]
fn a_request_gets_a_reply() {
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicBool = AtomicBool::new(false);

    let region = crate::memory_region::create(2).expect("no region for two test rendezvous");
    let req = super::create_rendezvous_from(region).expect("no rendezvous from region");
    let rep = super::create_rendezvous_from(region).expect("no rendezvous from region");

    // The server: receive n on `req`, send n + 1 back on `rep`.
    let server = super::spawn(move || {
        let m = super::ipc_receive(req);
        super::ipc_send(rep, [m[0] + 1, m[1], m[2]]);
    })
    .expect("spawn failed");

    // The client.
    let client = super::spawn(move || {
        super::ipc_send(req, [41, 0, 0]);
        let answer = super::ipc_receive(rep);
        ANSWER.store(answer[0], Ordering::SeqCst);
        DONE.store(true, Ordering::SeqCst);
    })
    .expect("spawn failed");

    assert!(
        spin_until(|| DONE.load(Ordering::SeqCst)),
        "the request/reply never completed"
    );
    assert_eq!(
        ANSWER.load(Ordering::SeqCst),
        42,
        "the server computed the wrong answer"
    );
    assert!(
        wait_for(
            || !crate::sched::is_thread_present(server) && !crate::sched::is_thread_present(client)
        ),
        "the request/reply test's own threads had not finished when it returned",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **Milestone 19a: an rendezvous retyped from a region carries IPC, and pins its region.**
/// The kernel-level half of the granular-construction story: `create_rendezvous_from` carves a
/// page, the rendezvous lives in it, rendezvous works over it exactly as over a kernel-wired
/// rendezvous, and `memory_region::destroy` refuses the now-pinned region, because freeing the page
/// under a live rendezvous would dangle every queued thread. The refusal is measured, not
/// assumed: the allocator's free count must not move.
#[test_case]
fn a_retyped_rendezvous_carries_ipc_and_pins_its_region() {
    use core::sync::atomic::{AtomicU64, Ordering};
    static GOT: AtomicU64 = AtomicU64::new(0);

    let region = crate::memory_region::create(2).expect("no region");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous from region");
    let kernel_ep = super::create_rendezvous();
    assert_ne!(ep, kernel_ep, "registry names collide");

    super::spawn(move || {
        GOT.store(super::ipc_receive(ep)[0], Ordering::SeqCst);
    })
    .expect("spawn failed");
    super::ipc_send(ep, [0x2A, 0, 0]);
    spin_until(|| GOT.load(Ordering::SeqCst) != 0);
    assert_eq!(
        GOT.load(Ordering::SeqCst),
        0x2A,
        "no rendezvous over the retyped rendezvous"
    );

    let free_before = crate::memory::stats().unwrap().free_frames();
    crate::memory_region::destroy(region);
    assert_eq!(
        crate::memory::stats().unwrap().free_frames(),
        free_before,
        "destroy reclaimed a pinned region hosting a live rendezvous",
    );
}

/// **Milestone 12: a call gets a reply, over one rendezvous, via a one-shot Reply cap.**
///
/// The client `CALL`s and blocks; the server `RECEIVE_CAPABILITY`s (receiving the request word plus a
/// kernel-minted `Reply` cap naming the caller), answers through that cap, and consumes it. One
/// rendezvous, not the two the pre-`Call` pattern needs, and the server was never wired to this
/// client.
#[test_case]
fn a_call_gets_a_reply() {
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicBool = AtomicBool::new(false);

    let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous from region");

    let server = super::spawn(move || {
        let m = super::inter_process_communication_receive_capability(ep); // [n, reply_slot, second_word]
        let slot = m[1];
        let crate::capability_object::Object::Reply(..) =
            *super::current_capability(slot).unwrap().object()
        else {
            panic!("RECEIVE_CAPABILITY of a CALL did not deliver a Reply capability");
        };
        super::ipc_reply(slot, [m[0] + 1, 0]).expect("consume the one-shot reply");
    })
    .expect("spawn failed");

    let client = super::spawn(move || {
        let r = super::ipc_call(ep, [41, 0]);
        ANSWER.store(r[0], Ordering::SeqCst);
        DONE.store(true, Ordering::SeqCst);
    })
    .expect("spawn failed");

    assert!(
        spin_until(|| DONE.load(Ordering::SeqCst)),
        "the call never returned"
    );
    assert_eq!(ANSWER.load(Ordering::SeqCst), 42, "wrong reply");
    assert!(
        wait_for(
            || !crate::sched::is_thread_present(server) && !crate::sched::is_thread_present(client)
        ),
        "the call/reply test's own threads had not finished when it returned",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **Milestone 12: a reply reaches the caller that called, not another.**
///
/// Two clients call and block at once; the server answers each through *its* Reply cap. Client A
/// (sent 100) must get 111 and client B (sent 200) must get 211. A shared reply rendezvous cannot
/// guarantee this: whichever client's `RECEIVE` runs grabs the reply. The Reply cap, naming the
/// specific blocked caller, makes misrouting unrepresentable.
#[test_case]
fn a_reply_reaches_the_caller_that_called() {
    static GOT_A: AtomicU64 = AtomicU64::new(0);
    static GOT_B: AtomicU64 = AtomicU64::new(0);

    let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous from region");

    // The server: field two calls, reply each caller its own word + 11, via its own cap.
    let server = super::spawn(move || {
        for _ in 0..2 {
            let m = super::inter_process_communication_receive_capability(ep);
            let (word, slot) = (m[0], m[1]);
            let crate::capability_object::Object::Reply(..) =
                *super::current_capability(slot).unwrap().object()
            else {
                panic!("not a reply cap");
            };
            super::ipc_reply(slot, [word + 11, 0]).expect("consume the one-shot reply");
        }
    })
    .expect("spawn failed");

    let client_a = super::spawn(move || {
        let r = super::ipc_call(ep, [100, 0]);
        GOT_A.store(r[0], Ordering::SeqCst);
    })
    .expect("spawn failed");
    let client_b = super::spawn(move || {
        let r = super::ipc_call(ep, [200, 0]);
        GOT_B.store(r[0], Ordering::SeqCst);
    })
    .expect("spawn failed");

    spin_until(|| GOT_A.load(Ordering::SeqCst) != 0 && GOT_B.load(Ordering::SeqCst) != 0);
    assert_eq!(
        GOT_A.load(Ordering::SeqCst),
        111,
        "client A got the wrong caller's reply"
    );
    assert_eq!(
        GOT_B.load(Ordering::SeqCst),
        211,
        "client B got the wrong caller's reply"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(server)
            && !crate::sched::is_thread_present(client_a)
            && !crate::sched::is_thread_present(client_b)),
        "this test's own threads had not finished when it returned",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **An answer to one call never completes the caller's next one** (milestone 371 (a reply
/// capability that names a call)).
///
/// Copies of one `Reply` outlive its answer: the first answers, the caller goes on to call a second
/// server, and the copies' answers arrive there. The kernel mints no second copy of a `Reply`; the
/// test files two to stand for a copy taken by any route, one for each method that answers.
#[test_case]
fn a_delayed_answer_does_not_complete_the_callers_next_call() {
    const FIRST: u64 = 0xA1;
    const STALE: u64 = 0xDEAD;
    const SECOND: u64 = 0xB2;
    static ANSWERS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    static CARRIED: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicBool = AtomicBool::new(false);
    DONE.store(false, Ordering::SeqCst);

    let region = crate::memory_region::create(2).expect("no region for the test rendezvous");
    let first = super::create_rendezvous_from(region).expect("no first rendezvous");
    let second = super::create_rendezvous_from(region).expect("no second rendezvous");
    let delegable = super::grant(crate::capability_object::rendezvous_capability(
        first,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the capability the stale answer carries");

    let client = super::spawn(move || {
        let a = super::ipc_call(first, [1, 0]);
        let b = super::ipc_call(second, [2, 0]);
        ANSWERS[0].store(a[0], Ordering::SeqCst);
        ANSWERS[1].store(b[0], Ordering::SeqCst);
        CARRIED.store(b[2], Ordering::SeqCst);
        DONE.store(true, Ordering::SeqCst);
    })
    .expect("spawn the client");

    let slot = super::inter_process_communication_receive_capability(first)[1];
    let reply = super::current_capability(slot).expect("no Reply to the first call");
    let delayed = [(); 2].map(|()| super::grant(reply).expect("file a copy of the Reply"));
    super::ipc_reply(slot, [FIRST, 0]).expect("answer the first call");

    // Collecting the second call needs the first one finished, so the client is parked in it here.
    let slot = super::inter_process_communication_receive_capability(second)[1];
    let filed = super::ipc_reply_capability(delayed[0], [STALE, 0], delegable);
    super::ipc_reply(delayed[1], [STALE, 0]).expect("a stale Reply is consumed");
    super::ipc_reply(slot, [SECOND, 0]).expect("answer the second call");

    assert!(
        wait_for(|| DONE.load(Ordering::SeqCst)),
        "the client's second call never returned"
    );
    assert_eq!(
        ANSWERS[0].load(Ordering::SeqCst),
        FIRST,
        "the first call did not get its own answer"
    );
    assert_eq!(
        ANSWERS[1].load(Ordering::SeqCst),
        SECOND,
        "the second server's call was completed by a delayed answer to the first"
    );
    assert_eq!(
        CARRIED.load(Ordering::SeqCst),
        moho_abi::rendezvous::NO_CAPABILITY,
        "a delayed answer put a capability in the second call's reply"
    );
    assert_eq!(
        filed,
        Ok(false),
        "a delayed answer said its capability reached the caller"
    );

    super::delete_current_capability(delegable).expect("drop the capability");
    assert!(
        wait_for(|| !crate::sched::is_thread_present(client)),
        "the client had not finished when the test returned",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A `Reply` is consumed with its answer, and a refused answer consumes nothing** (milestone 959
/// (a reply is consumed and delivered under one hold)), for both methods that answer.
///
/// A thread that read the slot and answers after a sibling did gets `NoSuchSlot`. One whose carried
/// capability is refused still holds the `Reply` and can answer. A key that names something else
/// answers `WrongObject` to the method that carries a capability, and keeps what it names.
#[test_case]
fn a_reply_is_consumed_with_its_answer_and_not_by_a_refused_one() {
    static GOT: AtomicU64 = AtomicU64::new(0);
    GOT.store(0, Ordering::SeqCst);
    let region = crate::memory_region::create(1).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");
    let grantable = super::grant(crate::capability_object::rendezvous_capability(
        ep,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant a capability to carry");
    let fixed = super::grant(crate::capability_object::rendezvous_capability(
        ep,
        crate::capability_object::Rights::WRITE,
    ))
    .expect("grant a capability that may not be carried");

    let client = super::spawn(move || {
        let first = super::ipc_call(ep, [1, 0]);
        let second = super::ipc_call(ep, [2, 0]);
        GOT.store(first[0] << 8 | second[0], Ordering::SeqCst);
    })
    .expect("spawn the client");

    let reply = super::inter_process_communication_receive_capability(ep)[1];
    assert_eq!(
        super::ipc_reply_capability(reply, [9, 0], fixed),
        Err(moho_abi::Error::NotPermitted),
        "a capability without GRANT was carried"
    );
    assert_eq!(
        super::ipc_reply_capability(grantable, [9, 0], grantable),
        Err(moho_abi::Error::WrongObject),
        "a rendezvous answered as a Reply"
    );
    super::current_capability(grantable).expect("the refused answer took what its key named");
    assert_eq!(super::ipc_reply(reply, [3, 0]), Ok(()));
    assert_eq!(
        super::ipc_reply(reply, [9, 0]),
        Err(moho_abi::Error::NoSuchSlot),
        "one Reply answered twice"
    );
    assert_eq!(
        super::ipc_reply_capability(reply, [9, 0], grantable),
        Err(moho_abi::Error::NoSuchSlot),
        "one Reply answered twice, the second time with a capability"
    );

    let reply = super::inter_process_communication_receive_capability(ep)[1];
    assert_eq!(
        super::ipc_reply_capability(reply, [4, 0], grantable),
        Ok(true),
        "the carried capability did not reach the caller"
    );
    assert_eq!(
        super::ipc_reply(reply, [9, 0]),
        Err(moho_abi::Error::NoSuchSlot),
        "a Reply that carried a capability answered again"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(client)),
        "the client never finished"
    );
    assert_eq!(
        GOT.load(Ordering::SeqCst),
        0x0304,
        "a refused answer reached the client"
    );
    for slot in [grantable, fixed] {
        super::delete_current_capability(slot).expect("drop the capability");
    }
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A departing thread's stale `Reply` strands nobody** (milestone 371 (a reply capability that
/// names a call)).
///
/// The first server answers and keeps its `Reply`, the caller calls a second server, and the first
/// server exits. The caller is still waiting, and gets the second server's answer.
#[test_case]
fn a_departing_servers_stale_reply_does_not_strand_the_callers_next_call() {
    const FIRST: u64 = 0xA1;
    const SECOND: u64 = 0xB2;
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicBool = AtomicBool::new(false);
    static LEAVE: AtomicBool = AtomicBool::new(false);
    DONE.store(false, Ordering::SeqCst);
    LEAVE.store(false, Ordering::SeqCst);

    let region = crate::memory_region::create(2).expect("no region for the test rendezvous");
    let first = super::create_rendezvous_from(region).expect("no first rendezvous");
    let second = super::create_rendezvous_from(region).expect("no second rendezvous");

    let server = super::spawn(move || {
        let slot = super::inter_process_communication_receive_capability(first)[1];
        let reply = super::current_capability(slot).expect("no Reply to the first call");
        super::grant(reply).expect("file a copy of the Reply");
        super::ipc_reply(slot, [FIRST, 0]).expect("answer the first call");
        while !LEAVE.load(Ordering::SeqCst) {
            super::yield_now();
        }
    })
    .expect("spawn the first server");
    let client = super::spawn(move || {
        super::ipc_call(first, [1, 0]);
        let b = super::ipc_call(second, [2, 0]);
        ANSWER.store(b[0], Ordering::SeqCst);
        DONE.store(true, Ordering::SeqCst);
    })
    .expect("spawn the client");

    // Collecting the second call needs the first one finished, so the client is parked in it here.
    let slot = super::inter_process_communication_receive_capability(second)[1];
    LEAVE.store(true, Ordering::SeqCst);
    assert!(
        wait_for(|| !crate::sched::is_thread_present(server)),
        "the first server did not exit"
    );
    assert_eq!(super::ipc_reply(slot, [SECOND, 0]), Ok(()));

    assert!(
        wait_for(|| DONE.load(Ordering::SeqCst)),
        "the client's second call never returned"
    );
    assert_eq!(
        ANSWER.load(Ordering::SeqCst),
        SECOND,
        "the first server's exit ended the second server's call"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(client)),
        "the client had not finished when the test returned",
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// The kernel's rendezvous supply grows past one chunk, and a retired chunk's endpoints keep working.
///
/// `KERNEL_EP_CHUNK_PAGES + 1` endpoints cross a chunk boundary wherever the current chunk starts,
/// so the carve path is exercised. The second assertion matters more: a rendezvous minted before
/// the transition still resolves, so forgetting a filled chunk's handle orphans nothing.
#[test_case]
fn the_kernels_rendezvous_supply_grows_past_one_chunk() {
    let mut names = [0u64; super::KERNEL_EP_CHUNK_PAGES as usize + 1];
    for slot in names.iter_mut() {
        *slot = super::create_rendezvous();
    }

    // Distinct names: a chunk transition that handed back the same page twice would show here.
    for (i, &a) in names.iter().enumerate() {
        for &b in &names[i + 1..] {
            assert_ne!(a, b, "two endpoints share a name across a chunk transition");
        }
    }

    // Every one still resolves, including the earliest, which is in a chunk we have since retired.
    let mut guard = super::IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    for (i, &ep) in names.iter().enumerate() {
        assert!(
            super::rendezvous_of(sched, ep).is_some(),
            "rendezvous {i} stopped resolving after the supply grew",
        );
    }
}

/// Fill the running thread's own capability table with copies of `ep`'s capability, and return the
/// slots filled, so a test can free one or all of them.
fn fill_own_table(
    ep: super::RendezvousId,
) -> (
    [u64; crate::capability_object::CAPABILITY_TABLE_SLOTS],
    usize,
) {
    let mut slots = [0; crate::capability_object::CAPABILITY_TABLE_SLOTS];
    let mut filled = 0;
    while filled < slots.len() {
        let Ok(slot) = super::grant(crate::capability_object::rendezvous_capability(
            ep,
            crate::capability_object::INTERFACE_RIGHTS,
        )) else {
            break;
        };
        slots[filled] = slot;
        filled += 1;
    }
    let (used, capacity) = super::current_capability_slots();
    assert_eq!(used, capacity, "the table did not fill");
    (slots, filled)
}

/// Free the highest slot [`fill_own_table`] filled: with the kernel never filing a delivery in slot
/// 0 (nifeos/nife#4828), it is the lowest slot a delivery can take once a full table has room.
fn free_a_delivery_slot(
    slots: &[u64; crate::capability_object::CAPABILITY_TABLE_SLOTS],
    filled: usize,
) {
    super::delete_current_capability(slots[filled - 1]).expect("free a slot");
}

/// **A `CALL` whose Reply has no room in the server's table is refused at the server, and the
/// caller waits** (architect ruling, 2026-12-09 UTC, option B), whichever side parks first.
///
/// The server's `RECEIVE_CAPABILITY` answers `TableFull` and the caller stays queued, untouched;
/// once the server frees a slot, its next receive collects the same call and answers it.
#[test_case]
fn a_call_into_a_full_server_table_is_refused_and_the_caller_waits() {
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static SERVER_FIRST: AtomicBool = AtomicBool::new(false);
    let region = crate::memory_region::create(1).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");

    for server_first in [true, false] {
        ANSWER.store(0, Ordering::SeqCst);
        SERVER_FIRST.store(server_first, Ordering::SeqCst);
        let (slots, filled) = fill_own_table(ep);

        let client = super::spawn(move || {
            if SERVER_FIRST.load(Ordering::SeqCst) {
                assert!(
                    wait_for(|| crate::sched::rendezvous_waiting_receivers(ep) == 1),
                    "the server never parked"
                );
            }
            ANSWER.store(super::ipc_call(ep, [7, 0])[0], Ordering::SeqCst);
        })
        .expect("spawn the client");
        if !server_first {
            assert!(
                wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 1),
                "the caller never queued"
            );
        }

        let _ = super::inter_process_communication_receive_capability(ep);
        assert!(
            super::take_ipc_aborted(),
            "a receive into a full table was not refused (server_first = {server_first})"
        );
        assert!(
            super::take_receive_table_full(),
            "a receive into a full table was refused for another reason (server_first = {server_first})"
        );
        assert!(
            wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 1),
            "the refused caller is not queued for a later receive (server_first = {server_first})"
        );
        assert_eq!(
            ANSWER.load(Ordering::SeqCst),
            0,
            "the refused caller returned"
        );

        free_a_delivery_slot(&slots, filled);
        let request = super::inter_process_communication_receive_capability(ep);
        assert!(
            !super::take_ipc_aborted(),
            "a receive with room was refused"
        );
        assert_eq!(request[0], 7, "the collected call is not the refused one");
        assert_eq!(
            request[4],
            moho_abi::rendezvous::REPLY_DELIVERED,
            "the collected call carried no Reply"
        );
        super::ipc_reply(request[1], [8, 0]).expect("answer the call");
        assert!(
            wait_for(|| !crate::sched::is_thread_present(client)),
            "the caller never finished"
        );
        assert_eq!(
            ANSWER.load(Ordering::SeqCst),
            8,
            "the caller got another answer"
        );
        for &slot in &slots[..filled - 1] {
            super::delete_current_capability(slot).expect("drop the filler");
        }
    }
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A delegation with no room in the receiver's table is refused at the receiver and stays with
/// its sender, while a send that carries nothing still arrives** (architect ruling, 2026-12-09 UTC,
/// option B), whichever side parks first.
#[test_case]
fn a_delegation_into_a_full_table_is_refused_and_a_plain_send_still_arrives() {
    static SENT: AtomicBool = AtomicBool::new(false);
    static SENDER_FIRST: AtomicBool = AtomicBool::new(false);
    let region = crate::memory_region::create(2).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");
    let plain = super::create_rendezvous_from(region).expect("no second rendezvous");

    for sender_first in [false, true] {
        SENT.store(false, Ordering::SeqCst);
        SENDER_FIRST.store(sender_first, Ordering::SeqCst);
        let (slots, filled) = fill_own_table(ep);

        let sender = super::spawn(move || {
            if !SENDER_FIRST.load(Ordering::SeqCst) {
                assert!(
                    wait_for(|| crate::sched::rendezvous_waiting_receivers(ep) == 1),
                    "the receiver never parked"
                );
            }
            super::inter_process_communication_send_capability(
                ep,
                5,
                crate::capability_object::rendezvous_capability(
                    ep,
                    crate::capability_object::INTERFACE_RIGHTS,
                ),
                0,
            );
            SENT.store(true, Ordering::SeqCst);
        })
        .expect("spawn the sender");
        if sender_first {
            assert!(
                wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 1),
                "the sender never queued"
            );
        }

        let _ = super::inter_process_communication_receive_capability(ep);
        assert!(
            super::take_ipc_aborted() && super::take_receive_table_full(),
            "a delegation into a full table was not refused TableFull (sender_first = {sender_first})"
        );
        assert!(
            wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 1),
            "the refused sender is not queued for a later receive (sender_first = {sender_first})"
        );
        assert!(!SENT.load(Ordering::SeqCst), "the refused sender returned");

        // A send that carries nothing needs no slot, so the full table takes it.
        let plain_sender = super::spawn(move || super::ipc_send(plain, [6, 0, 0]))
            .expect("spawn the plain sender");
        let words = super::inter_process_communication_receive_capability(plain);
        assert!(
            !super::take_ipc_aborted(),
            "a send that carries nothing was refused by a full table"
        );
        assert_eq!(
            (words[0], words[1]),
            (6, moho_abi::rendezvous::NO_CAPABILITY),
            "the plain send did not arrive as sent"
        );

        free_a_delivery_slot(&slots, filled);
        let delivered = super::inter_process_communication_receive_capability(ep);
        assert!(
            !super::take_ipc_aborted(),
            "a receive with room was refused"
        );
        assert_eq!(delivered[0], 5, "the collected send is not the refused one");
        super::current_capability(delivered[1]).expect("the delegation was not filed");
        super::delete_current_capability(delivered[1]).expect("drop the delegation");
        assert!(
            wait_for(|| !crate::sched::is_thread_present(sender)
                && !crate::sched::is_thread_present(plain_sender)),
            "the senders never finished"
        );
        for &slot in &slots[..filled - 1] {
            super::delete_current_capability(slot).expect("drop the filler");
        }
    }
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A delegation that would take slot 0 is filed in slot 1** (nifeos/nife#4828). A refusal answers
/// its error code in word 0 and zeroes words 1 to 5, so a delegation filed in slot 0 from an
/// unbadged sender whose first word is an error code answers exactly a refusal's six words and no
/// reader can tell them apart. The kernel files every delivery at or above slot 1, so this receiver
/// reads a slot, and slot 0 stays empty.
///
/// Falsification: replayable `kernel/falsifications/sched.rendezvous.tests.a_delegation_that_would_take_slot_zero_is_filed_in_slot_one.patch`
#[test_case]
fn a_delegation_that_would_take_slot_zero_is_filed_in_slot_one() {
    let region = crate::memory_region::create(1).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");
    let error_word = moho_abi::Error::NoSuchSlot as i64 as u64;
    let used_before = super::current_capability_slots().0;

    let delegator = super::spawn(move || {
        super::inter_process_communication_send_capability(
            ep,
            error_word,
            crate::capability_object::rendezvous_capability(
                ep,
                crate::capability_object::INTERFACE_RIGHTS,
            ),
            0,
        );
    })
    .expect("spawn the delegator");

    let delivered = super::inter_process_communication_receive_capability(ep);
    assert!(!super::take_ipc_aborted(), "the delegation was refused");
    assert_eq!(delivered[0], error_word, "the delegation's word 0 changed");
    assert_eq!(
        crate::capability_object::slot_index(capability_table::Key::from_bits(delivered[1])),
        1,
        "a delegation that would take slot 0 was not filed in slot 1"
    );
    assert_eq!(
        super::current_capability_slots().0,
        used_before + 1,
        "the delegation took a slot beside the one it was filed in"
    );
    super::current_capability(delivered[1]).expect("the delegation was not filed");
    super::delete_current_capability(delivered[1]).expect("drop the delegation");
    assert!(
        wait_for(|| !crate::sched::is_thread_present(delegator)),
        "the delegator never finished"
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **With slot 0 already held, a delegation is filed in the first free slot above it, never in
/// slot 0** (nifeos/nife#4828): the reservation costs a receiver that uses its slot 0 nothing, and
/// word 1 stays nonzero for every delivery.
///
/// Falsification: replayable `kernel/falsifications/sched.rendezvous.tests.a_delegation_with_slot_zero_held_is_filed_in_slot_one.patch`
#[test_case]
fn a_delegation_with_slot_zero_held_is_filed_in_slot_one() {
    let region = crate::memory_region::create(1).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");
    let held = super::grant(crate::capability_object::rendezvous_capability(
        ep,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("hold slot 0");
    assert_eq!(
        crate::capability_object::slot_index(capability_table::Key::from_bits(held)),
        0,
        "the receiver's slot 0 was not the first free slot"
    );

    let delegator = super::spawn(move || {
        super::inter_process_communication_send_capability(
            ep,
            5,
            crate::capability_object::rendezvous_capability(
                ep,
                crate::capability_object::INTERFACE_RIGHTS,
            ),
            0,
        );
    })
    .expect("spawn the delegator");

    let delivered = super::inter_process_communication_receive_capability(ep);
    assert!(!super::take_ipc_aborted(), "the delegation was refused");
    assert_eq!(delivered[0], 5, "the collected send is not the delegation");
    assert_eq!(
        crate::capability_object::slot_index(capability_table::Key::from_bits(delivered[1])),
        1,
        "a delegation beside a held slot 0 was not filed in slot 1"
    );
    super::current_capability(delivered[1]).expect("the delegation was not filed");
    super::delete_current_capability(delivered[1]).expect("drop the delegation");
    super::delete_current_capability(held).expect("drop the held capability");
    assert!(
        wait_for(|| !crate::sched::is_thread_present(delegator)),
        "the delegator never finished"
    );
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **An answer whose capability has no room in the caller's table is refused and consumes
/// nothing** (architect ruling, 2026-12-09 UTC, option B): `REPLY_CAPABILITY` answers `TableFull`,
/// and the server still holds both its `Reply` and the capability, so it can answer another way.
#[test_case]
fn a_reply_carrying_a_capability_into_a_full_caller_table_consumes_nothing() {
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static CARRIED: AtomicU64 = AtomicU64::new(0);
    ANSWER.store(0, Ordering::SeqCst);
    CARRIED.store(0, Ordering::SeqCst);
    let region = crate::memory_region::create(1).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");
    let delegable = super::grant(crate::capability_object::rendezvous_capability(
        ep,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the capability the answer carries");

    let client = super::spawn(move || {
        let (slots, filled) = fill_own_table(ep);
        let answer = super::ipc_call(ep, [1, 0]);
        ANSWER.store(answer[0], Ordering::SeqCst);
        CARRIED.store(answer[2], Ordering::SeqCst);
        for &slot in &slots[..filled] {
            super::delete_current_capability(slot).expect("drop the filler");
        }
    })
    .expect("spawn the client");

    let reply = super::inter_process_communication_receive_capability(ep)[1];
    assert_eq!(
        super::ipc_reply_capability(reply, [2, 0], delegable),
        Err(moho_abi::Error::TableFull),
        "an answer whose capability had no room was not refused"
    );
    let crate::capability_object::Object::Reply(..) = *super::current_capability(reply)
        .expect("the refused answer consumed the Reply")
        .object()
    else {
        panic!("the Reply's slot holds something else");
    };
    super::current_capability(delegable).expect("the refused answer took the capability");
    assert_eq!(
        reply_parked_callers(ep),
        1,
        "the refused answer released the caller"
    );

    super::ipc_reply(reply, [3, 0]).expect("answer without the capability");
    assert!(
        wait_for(|| !crate::sched::is_thread_present(client)),
        "the caller never finished"
    );
    assert_eq!(
        ANSWER.load(Ordering::SeqCst),
        3,
        "the refused answer reached the caller"
    );
    assert_eq!(
        CARRIED.load(Ordering::SeqCst),
        moho_abi::rendezvous::NO_CAPABILITY,
        "a capability reached the caller"
    );
    super::delete_current_capability(delegable).expect("drop the capability");
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A plain send overtakes a `CALL` that a full server table refused, and the call goes through
/// once a slot is free** (architect ruling, 2026-12-12 UTC, option B). Before the ruling the
/// refused caller stayed at the head of the queue and every receive answered `TableFull`, so a
/// plain request queued behind it (a "close handle" that would free a slot) never arrived: the
/// deadlock this test pins shut.
///
/// Then, with only the call waiting, the full table is refused `TableFull`; and once a slot is free
/// the call is delivered exactly once: the next receive collects a later plain send, not the call
/// again.
#[test_case]
fn a_plain_send_overtakes_a_refused_call_and_the_call_goes_through_once() {
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    ANSWER.store(0, Ordering::SeqCst);
    let region = crate::memory_region::create(1).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");
    let (slots, filled) = fill_own_table(ep);

    let client = super::spawn(move || {
        ANSWER.store(super::ipc_call(ep, [7, 0])[0], Ordering::SeqCst);
    })
    .expect("spawn the client");
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 1),
        "the caller never queued"
    );
    // Queued behind the call, so the call is the sender a plain receive would take first.
    let closer = super::spawn(move || super::ipc_send(ep, [6, 0, 0])).expect("spawn the closer");
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 2),
        "the plain sender never queued"
    );

    let words = super::inter_process_communication_receive_capability(ep);
    assert!(
        !super::take_ipc_aborted(),
        "a full table was refused while a send that needs no slot waited"
    );
    assert_eq!(
        (words[0], words[1], words[4]),
        (6, moho_abi::rendezvous::NO_CAPABILITY, 0),
        "the plain send did not overtake the refused call"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(closer)),
        "the plain sender was not released"
    );
    assert_eq!(
        crate::sched::rendezvous_waiting_senders(ep),
        1,
        "the overtaken call left the queue"
    );

    let _ = super::inter_process_communication_receive_capability(ep);
    assert!(
        super::take_ipc_aborted() && super::take_receive_table_full(),
        "a full table was not refused TableFull with only the call waiting"
    );
    assert_eq!(
        crate::sched::rendezvous_waiting_senders(ep),
        1,
        "the refused call left the queue"
    );
    assert_eq!(
        ANSWER.load(Ordering::SeqCst),
        0,
        "the refused caller returned"
    );

    free_a_delivery_slot(&slots, filled);
    let request = super::inter_process_communication_receive_capability(ep);
    assert!(
        !super::take_ipc_aborted(),
        "a receive with room was refused"
    );
    assert_eq!(
        (request[0], request[4]),
        (7, moho_abi::rendezvous::REPLY_DELIVERED),
        "the collected call is not the refused one"
    );
    assert_eq!(
        crate::sched::rendezvous_waiting_senders(ep),
        0,
        "the call is still queued after it was delivered"
    );
    super::ipc_reply(request[1], [8, 0]).expect("answer the call");
    assert!(
        wait_for(|| !crate::sched::is_thread_present(client)),
        "the caller never finished"
    );
    assert_eq!(
        ANSWER.load(Ordering::SeqCst),
        8,
        "the caller got another answer"
    );

    // Exactly once: the next sender collected is a fresh one, not the call a second time.
    let later = super::spawn(move || super::ipc_send(ep, [9, 0, 0])).expect("spawn a later sender");
    let words = super::inter_process_communication_receive_capability(ep);
    assert!(!super::take_ipc_aborted(), "the later send was refused");
    assert_eq!(words[0], 9, "the delivered call was delivered again");
    assert!(
        wait_for(|| !crate::sched::is_thread_present(later)),
        "the later sender never finished"
    );
    for &slot in &slots[..filled - 1] {
        super::delete_current_capability(slot).expect("drop the filler");
    }
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A full table is refused `TableFull` only while every waiting sender needs a slot, and a
/// refused delegation keeps its place among them** (architect ruling, 2026-12-12 UTC, option B).
/// A `CALL` and a `SEND_CAPABILITY` wait, both needing a slot: the receive is refused and both stay
/// queued. A plain send then arrives last and is taken first. Freed slots then deliver the two in
/// the order they arrived, each once.
#[test_case]
fn a_full_table_is_refused_only_while_every_sender_needs_a_slot() {
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static SENT: AtomicBool = AtomicBool::new(false);
    ANSWER.store(0, Ordering::SeqCst);
    SENT.store(false, Ordering::SeqCst);
    let region = crate::memory_region::create(1).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");
    let (slots, filled) = fill_own_table(ep);

    let caller = super::spawn(move || {
        ANSWER.store(super::ipc_call(ep, [7, 0])[0], Ordering::SeqCst);
    })
    .expect("spawn the caller");
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 1),
        "the caller never queued"
    );
    let delegator = super::spawn(move || {
        super::inter_process_communication_send_capability(
            ep,
            5,
            crate::capability_object::rendezvous_capability(
                ep,
                crate::capability_object::INTERFACE_RIGHTS,
            ),
            0,
        );
        SENT.store(true, Ordering::SeqCst);
    })
    .expect("spawn the delegator");
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 2),
        "the delegator never queued"
    );

    let _ = super::inter_process_communication_receive_capability(ep);
    assert!(
        super::take_ipc_aborted() && super::take_receive_table_full(),
        "a full table was not refused TableFull with only slot-needing senders waiting"
    );
    assert_eq!(
        crate::sched::rendezvous_waiting_senders(ep),
        2,
        "the refusal moved a sender"
    );

    let plain =
        super::spawn(move || super::ipc_send(ep, [6, 0, 0])).expect("spawn the plain sender");
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 3),
        "the plain sender never queued"
    );
    let words = super::inter_process_communication_receive_capability(ep);
    assert!(
        !super::take_ipc_aborted(),
        "the plain send was refused by a full table"
    );
    assert_eq!(
        words[0], 6,
        "the last arrival that needs no slot was not taken first"
    );

    free_a_delivery_slot(&slots, filled);
    let request = super::inter_process_communication_receive_capability(ep);
    assert!(
        !super::take_ipc_aborted(),
        "a receive with room was refused"
    );
    assert_eq!(
        (request[0], request[4]),
        (7, moho_abi::rendezvous::REPLY_DELIVERED),
        "the call, which arrived first, was not delivered first"
    );
    super::ipc_reply(request[1], [8, 0]).expect("answer the call");

    super::delete_current_capability(slots[filled - 2]).expect("free a second slot");
    let delivered = super::inter_process_communication_receive_capability(ep);
    assert!(
        !super::take_ipc_aborted(),
        "a receive with room was refused"
    );
    assert_eq!(delivered[0], 5, "the delegation was not delivered second");
    super::current_capability(delivered[1]).expect("the delegation was not filed");
    super::delete_current_capability(delivered[1]).expect("drop the delegation");
    assert_eq!(
        crate::sched::rendezvous_waiting_senders(ep),
        0,
        "a delivered sender is still queued"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(caller)
            && !crate::sched::is_thread_present(delegator)
            && !crate::sched::is_thread_present(plain)),
        "the senders never finished"
    );
    assert_eq!(
        ANSWER.load(Ordering::SeqCst),
        8,
        "the caller got another answer"
    );
    assert!(SENT.load(Ordering::SeqCst), "the delegator never returned");
    for &slot in &slots[..filled - 2] {
        super::delete_current_capability(slot).expect("drop the filler");
    }
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}

/// **A queued delegation whose capability a revocation takes stops needing a slot, even behind an
/// older sender that still needs one.** Two `SEND_CAPABILITY`s wait on a receiver whose table is
/// full: first one carrying a rendezvous, then one carrying a page frame. The receive is refused
/// `TableFull`. A revocation sweep then deletes the page frame. The second sender now files
/// nothing, so the same full receiver collects it past the first: `TableFull` would claim a slot
/// that a waiting sender no longer needs (architect ruling, 2026-12-12 UTC, option B). A freed slot
/// then delivers the first, once.
///
/// Name: provisional (lane ipc-full-table-overtake, 2026-12-12 UTC).
///
/// Falsification: replayable `kernel/falsifications/sched.rendezvous.tests.a_delegation_revoked_while_queued_reaches_a_full_receiver.patch`
#[test_case]
fn a_delegation_revoked_while_queued_reaches_a_full_receiver() {
    /// A page no test maps: the sweep below deletes every capability naming it, in every table.
    const PHYS: PhysicalMemoryAddress = PhysicalMemoryAddress::new(0xffff_f000_0000);
    static SENT: AtomicU64 = AtomicU64::new(0);
    SENT.store(0, Ordering::SeqCst);
    let region = crate::memory_region::create(1).expect("no region for the test rendezvous");
    let ep = super::create_rendezvous_from(region).expect("no rendezvous");
    let (slots, filled) = fill_own_table(ep);

    let older = super::spawn(move || {
        super::inter_process_communication_send_capability(
            ep,
            4,
            crate::capability_object::rendezvous_capability(
                ep,
                crate::capability_object::INTERFACE_RIGHTS,
            ),
            0,
        );
        SENT.fetch_add(1, Ordering::SeqCst);
    })
    .expect("spawn the older delegator");
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 1),
        "the older delegator never queued"
    );
    let revoked = super::spawn(move || {
        super::inter_process_communication_send_capability(
            ep,
            5,
            crate::capability_object::page_frame_capability(
                PHYS,
                crate::capability_object::Rights::READ,
            ),
            0,
        );
        SENT.fetch_add(1, Ordering::SeqCst);
    })
    .expect("spawn the revoked delegator");
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_senders(ep) == 2),
        "the revoked delegator never queued"
    );
    let _ = super::inter_process_communication_receive_capability(ep);
    assert!(
        super::take_ipc_aborted() && super::take_receive_table_full(),
        "a full table was not refused TableFull with two delegations waiting"
    );

    super::delete_page_frame_capabilities_where(
        |object| {
            matches!(object, crate::capability_object::Object::PageFrame(phys, _) if *phys == PHYS)
        },
        None,
    )
    .expect("the sweep refused");
    let words = super::inter_process_communication_receive_capability(ep);
    assert!(
        !super::take_ipc_aborted(),
        "a full table refused a sender whose capability was revoked"
    );
    assert_eq!(
        words[0], 5,
        "the revoked delegation did not overtake the older one"
    );
    assert_eq!(
        crate::sched::rendezvous_waiting_senders(ep),
        1,
        "the older delegation did not keep its place"
    );

    free_a_delivery_slot(&slots, filled);
    let delivered = super::inter_process_communication_receive_capability(ep);
    assert!(
        !super::take_ipc_aborted(),
        "a receive with room was refused"
    );
    assert_eq!(delivered[0], 4, "the older delegation was not delivered");
    super::delete_current_capability(delivered[1]).expect("drop the delegation");
    assert!(
        wait_for(
            || !crate::sched::is_thread_present(older) && !crate::sched::is_thread_present(revoked)
        ),
        "the delegators never finished"
    );
    assert_eq!(SENT.load(Ordering::SeqCst), 2, "a delegator never returned");
    for &slot in &slots[..filled - 1] {
        super::delete_current_capability(slot).expect("drop the filler");
    }
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
}
