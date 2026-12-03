//! **A consumed capability stays consumed on the paths no earlier pass drove** (a tenth outsider
//! pass at the confinement claim, claims 4 and 5): a one-shot `Reply` asked to answer twice, a
//! capability whose *object* was destroyed under it rather than deleted from a slot, and a parent
//! capability deleted in the middle of a SPLIT chain.
//!
//! Every attack drives the real dispatcher (`syscall::invoke`) the way a program's `svc`/`ecall`
//! reaches it. Passes 8 and 9 consumed capabilities with `SYS_CAP_DELETE` and deleted a neighbor
//! in one flat table; the angles here are the two other ways a capability dies. Nothing parks
//! without a peer that later arrives, and every region is reclaimed.
//!
//! Name: provisional (this pass's lane, 2026-10-27 UTC), for the module, the file and each
//! function. Cross-ISA: `invoke`, the reply path, the reclamation sweep and the table are portable
//! kernel code (DECISIONS §19 (architectural parity is a tenet)).
//!
//! Attacks rows: 4, 5

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use abi::Error;

use crate::arch::exceptions::TrapFrame;
// The `cap` module and these names still carry their pre-sweep spelling
// (design/naming/capability-spelling-worklist.md renames them when the tree is quiet); aliased here so
// this file spells `capability` out everywhere a reader looks (calef, 2026-10-06).
use crate::cap::{Object, Rights, memory_region_cap_rights as region_capability_rights};
use crate::sched::{
    self, current_cap as current_capability, delete_current_cap as delete_current_capability,
};
use crate::syscall::invoke;

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it. Copied in
/// shape from `confinement_attack_tests::call`.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0, 0, 0]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// Bounded wait, the shape every suite file uses so a wedged fixture fails at an assertion instead
/// of at the watchdog.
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

/// **A one-shot `Reply` answers its caller once, and the second `REPLY` on the same slot names
/// nothing** (claim 4, §12 (call/reply IPC: a one-shot reply capability), the decision the claim
/// lives under).
///
/// The earlier passes consumed capabilities with `SYS_CAP_DELETE`; the `Reply` is the one
/// capability the kernel itself consumes, on the `REPLY` path, with no `cap_delete` from the
/// holder. A real `CALL` from a spawned caller parks it, this thread plays the server through the
/// dispatcher, and the used slot must answer `NoSuchSlot`, never a second reply that would answer
/// the caller twice.
///
/// Falsification: unfalsified. Written by the tenth outsider pass's reviewer.
#[test_case]
fn a_one_shot_reply_answers_once_and_never_again() {
    let region = crate::memory_region::create(4).expect("no region for the endpoint");
    let ep = sched::create_rendezvous_from(region).expect("no rendezvous");

    static REPLIED_WORD: AtomicU64 = AtomicU64::new(u64::MAX);
    static CALLER_ANSWERED: AtomicBool = AtomicBool::new(false);
    let client = sched::spawn(move || {
        let reply = sched::ipc_call(ep, [0x1111, 0x2222]);
        REPLIED_WORD.store(reply[0], Ordering::SeqCst);
        CALLER_ANSWERED.store(true, Ordering::SeqCst);
    })
    .expect("no client thread");

    // The caller parks as a sender before it can be met; wait for that, then play the server.
    assert!(
        wait_for(|| sched::rendezvous_waiting_senders(ep) == 1),
        "the caller never parked, so nothing proved the one-shot path",
    );
    let [word, reply_slot, second, _badge, tag] = sched::ipc_receive_cap(ep);
    assert_eq!(word, 0x1111, "the server read the wrong request word");
    assert_eq!(second, 0x2222, "the server read the wrong second word");
    assert_eq!(
        tag,
        abi::rendezvous::REPLY_DELIVERED,
        "the delivery was not tagged as a Reply (§245)",
    );
    match current_capability(reply_slot)
        .expect("the CALL delivered no reply capability")
        .object
    {
        Object::Reply(caller) => assert_eq!(caller, client, "the Reply named the wrong thread"),
        other => panic!("the delivered slot held a non-Reply object: {other:?}"),
    }

    // First use: the caller is answered, and says so.
    assert_eq!(
        call(reply_slot, abi::reply::REPLY, 0x99, 0x88, 0),
        Ok(0),
        "the one-shot Reply refused its one answer",
    );
    assert!(
        wait_for(|| CALLER_ANSWERED.load(Ordering::SeqCst)),
        "the caller was never woken by its reply",
    );
    assert_eq!(
        REPLIED_WORD.load(Ordering::SeqCst),
        0x99,
        "the caller read a different word than the reply carried",
    );

    // Second use on the consumed slot: the claim under test. A let-through would answer the
    // caller (or a recycled slot's object) a second time.
    assert_eq!(
        call(reply_slot, abi::reply::REPLY, 0x77, 0, 0),
        Err(Error::NoSuchSlot),
        "a consumed Reply was invoked again and the dispatcher acted on it: a one-shot \
         capability answered twice (claim 4)",
    );
    assert!(
        current_capability(reply_slot).is_err(),
        "the consumed Reply's slot still resolves to an object",
    );

    assert!(
        wait_for(|| !sched::is_thread_present(client)),
        "the answered caller never exited",
    );
    crate::memory_region::destroy(region);
}

/// **A capability whose object was destroyed under it performs nothing** (claim 4): the frame is
/// consumed by `MemoryRegion::DESTROY`, not by a slot delete, and the reclamation sweep is what
/// must have reached the holder's table.
///
/// The destroyer and the holder are two capabilities in one table, the shape a spawner and a
/// client would have. After `DESTROY` the stale frame slot must answer `NoSuchSlot` (the sweep
/// deleted it), and a slice must not mint a fresh capability naming pages the region took back.
///
/// Falsification: unfalsified. Written by the tenth outsider pass's reviewer.
#[test_case]
fn a_capability_over_a_destroyed_object_performs_nothing() {
    let region = crate::memory_region::create(16).expect("no region");
    let budget = sched::grant(region_capability_rights(region, Rights::ALL)).expect("grant budget");
    let frame = call(budget, abi::memory_region::RETYPE, 0, 0, 0).expect("RETYPE refused") as u64;
    let destroyer =
        sched::grant(region_capability_rights(region, Rights::WRITE)).expect("grant destroyer");

    // Destroy the region under the frame's feet: every object retyped from it is reclaimed.
    assert_eq!(
        call(destroyer, abi::memory_region::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused a childless region with no resident",
    );

    // The stale frame capability: a slice would mint a new capability naming pages the region
    // returned to the untyped pool.
    assert_eq!(
        call(frame, abi::page_frame::SLICE, 0, 1, 0),
        Err(Error::NoSuchSlot),
        "a capability over a destroyed object sliced after the destruction: a consumed object \
         was used again, and the new capability names reclaimed pages (claim 4)",
    );
    // The stale budget capability: a retype would spend pages the region no longer has. Unlike
    // the frame, a region capability names a generational id, so the refusal word is whichever
    // gate refuses; what the claim forbids is a success.
    assert!(
        call(budget, abi::memory_region::RETYPE, 0, 0, 0).is_err(),
        "a capability naming a destroyed region retyped pages after the destruction (claim 4)",
    );
    assert!(
        current_capability(frame).is_err(),
        "the reclamation sweep left a frame capability to reclaimed pages in this table",
    );
}

/// **Deleting a parent capability in a SPLIT chain disturbs neither the child nor the reclaim**
/// (claim 5): the parent slot is deleted while the child capability and the child region both
/// live, and the child still resolves and still spends.
///
/// `ninth_pass_confinement_tests` deleted a neighbor in one flat table; the chain here is the
/// spawner's shape (a parent budget, a split child budget in another slot), where a delete that
/// walked the chain would take the child's authority with it.
///
/// Falsification: unfalsified. Written by the tenth outsider pass's reviewer.
#[test_case]
fn deleting_a_parent_capability_leaves_the_split_child_unharmed() {
    let region = crate::memory_region::create(16).expect("no region");
    let parent = sched::grant(region_capability_rights(region, Rights::ALL)).expect("grant parent");
    let child = call(parent, abi::memory_region::SPLIT, 4, 0, 0).expect("SPLIT refused") as u64;

    // Delete the parent only. The child slot and the child region both stay.
    delete_current_capability(parent).expect("delete of the parent failed");
    assert!(
        current_capability(parent).is_err(),
        "the parent slot still resolves"
    );
    assert!(
        current_capability(child).is_ok(),
        "deleting the parent emptied the child's slot (claim 5)",
    );

    // The child still resolves AND still spends: a retype through the real dispatcher.
    let frame = call(child, abi::memory_region::RETYPE, 0, 0, 0)
        .expect("the child budget could not retype after its parent slot was deleted");
    let _ = delete_current_capability(frame as u64);

    // Teardown: destroy the child region through the child capability, then the parent's region
    // comes back whole, proving the chain was left consistent.
    assert_eq!(
        call(child, abi::memory_region::DESTROY, 0, 0, 0),
        Ok(0),
        "the child region could not be destroyed after the parent slot was deleted",
    );
    let _ = delete_current_capability(child);
    sched::reclaim_region(region).expect("the parent region did not come back");
}
