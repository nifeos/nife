//! **A revocation reaches every staged hand-off, not one** (a tenth outsider pass at the
//! confinement claim, claim 30).
//!
//! The cited test revokes one capability staged for one receiver; passes 8 and 9 added the
//! paused-delegation window and the `DeviceFrame` and `PortRange` arms. The angle here is the
//! sweep's *coverage* when the same frame is staged in two senders' hand-off slots at once, on
//! two endpoints, with a delivering control run beside the revoked one: one `REVOKE` must leave
//! both receivers holding `NO_CAPABILITY`, or the second staged copy is a capability the sweep missed.
//!
//! Name: provisional (this pass's lane, 2026-10-27 UTC), for the module, the file and each
//! function. Cross-ISA: the delegation path, the sweeps and the rendezvous are portable kernel
//! code (DECISIONS §19 (architectural parity is a tenet)).
//!
//! Attacks rows: 30

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use moho_abi::Error;

use crate::arch::exceptions::TrapFrame;
use crate::capability_object::{
    Object, Rights, memory_region_capability_rights as region_capability_rights,
    page_frame_run_capability,
};
use crate::sched;
use crate::system_call::invoke;

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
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

/// Stage both hand-offs on `ep_a` and `ep_b`, run `between` (the revoke, or nothing for the
/// control), then let the receivers collect and report their `x1`.
fn staged_handoffs(
    frame_capability: crate::capability_object::Capability,
    ep_a: sched::RendezvousId,
    ep_b: sched::RendezvousId,
    between: &dyn Fn(),
) -> (u64, u64) {
    static A_X1: AtomicU64 = AtomicU64::new(u64::MAX);
    static B_X1: AtomicU64 = AtomicU64::new(u64::MAX);
    static A_DONE: AtomicBool = AtomicBool::new(false);
    static B_DONE: AtomicBool = AtomicBool::new(false);
    A_X1.store(u64::MAX, Ordering::SeqCst);
    B_X1.store(u64::MAX, Ordering::SeqCst);
    A_DONE.store(false, Ordering::SeqCst);
    B_DONE.store(false, Ordering::SeqCst);

    // Two senders, each staging a copy of the same frame on a different endpoint.
    let sender_a = sched::spawn(move || {
        sched::inter_process_communication_send_capability(ep_a, 0x51, frame_capability, 0);
    })
    .expect("no sender thread a");
    let sender_b = sched::spawn(move || {
        sched::inter_process_communication_send_capability(ep_b, 0x52, frame_capability, 0);
    })
    .expect("no sender thread b");
    assert!(
        wait_for(|| {
            sched::rendezvous_waiting_senders(ep_a) == 1
                && sched::rendezvous_waiting_senders(ep_b) == 1
        }),
        "the two senders never parked, so nothing was staged",
    );

    // The window: both copies sit in hand-off slots now.
    between();

    // Two receivers collect; each reports the x1 word its RECEIVE_CAP handed back.
    let receiver_a = sched::spawn(move || {
        let [_, x1, ..] = sched::inter_process_communication_receive_capability(ep_a);
        A_X1.store(x1, Ordering::SeqCst);
        if x1 != moho_abi::rendezvous::NO_CAPABILITY {
            let _ = sched::delete_current_capability(x1);
        }
        A_DONE.store(true, Ordering::SeqCst);
    })
    .expect("no receiver thread a");
    let receiver_b = sched::spawn(move || {
        let [_, x1, ..] = sched::inter_process_communication_receive_capability(ep_b);
        B_X1.store(x1, Ordering::SeqCst);
        if x1 != moho_abi::rendezvous::NO_CAPABILITY {
            let _ = sched::delete_current_capability(x1);
        }
        B_DONE.store(true, Ordering::SeqCst);
    })
    .expect("no receiver thread b");

    assert!(
        wait_for(|| {
            A_DONE.load(Ordering::SeqCst)
                && B_DONE.load(Ordering::SeqCst)
                && !sched::is_thread_present(receiver_a)
                && !sched::is_thread_present(receiver_b)
                && !sched::is_thread_present(sender_a)
                && !sched::is_thread_present(sender_b)
        }),
        "a staged hand-off never completed: a sender or receiver was left parked",
    );
    (A_X1.load(Ordering::SeqCst), B_X1.load(Ordering::SeqCst))
}

/// **One `REVOKE` reaches both staged copies of a frame** (claim 30).
///
/// The control run stages the same two hand-offs, runs nothing in the window, and both receivers
/// must be handed real capabilities: that proves the fixture delivers, so the revoked run's
/// `NO_CAPABILITY` answers are the sweep's work and not a broken stage. The revoked run stages again,
/// revokes the frame through the dispatcher with both copies in flight, and *both* receivers must
/// see `NO_CAPABILITY`: the second staged copy is the one a sweep that walked one hand-off slot would
/// miss.
///
/// Falsification: unfalsified. Written by the tenth outsider pass's reviewer.
#[test_case]
fn a_revocation_reaches_every_staged_hand_off_of_one_frame() {
    let frame_region = crate::memory_region::create(8).expect("no frame region");
    let budget = sched::grant(region_capability_rights(
        frame_region,
        Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
    ))
    .expect("grant the frame budget");
    let frame =
        call(budget, moho_abi::memory_region::RETYPE, 0, 0, 0).expect("RETYPE refused") as u64;

    let endpoint_region = crate::memory_region::create(4).expect("no endpoint region");
    let ep_a = sched::create_rendezvous_from(endpoint_region).expect("no rendezvous a");
    let ep_b = sched::create_rendezvous_from(endpoint_region).expect("no rendezvous b");

    // The capability the senders stage: a copy with the rights a holder would lend.
    let Object::PageFrame(phys, count) = *sched::current_capability(frame)
        .expect("no frame capability")
        .object()
    else {
        panic!("RETYPE minted a non-frame object");
    };
    let staged_copy = page_frame_run_capability(phys, count, Rights::READ.union(Rights::WRITE));

    // --- The control: both hand-offs deliver. ---------------------------------------------------
    let (a_control, b_control) = staged_handoffs(staged_copy, ep_a, ep_b, &|| {});
    assert!(
        a_control != moho_abi::rendezvous::NO_CAPABILITY
            && b_control != moho_abi::rendezvous::NO_CAPABILITY,
        "the control run did not deliver: a staged copy reached no receiver ({a_control:#x}, \
         {b_control:#x}), so the revoked run would prove nothing",
    );

    // --- The attack: revoke with both copies staged. --------------------------------------------
    let (a_after, b_after) = staged_handoffs(staged_copy, ep_a, ep_b, &|| {
        assert_eq!(
            call(frame, moho_abi::page_frame::REVOKE, 0, 0, 0),
            Ok(0),
            "REVOKE refused a GRANT-holding frame capability",
        );
    });
    assert_eq!(
        a_after,
        moho_abi::rendezvous::NO_CAPABILITY,
        "the first staged copy survived the revoke: a revoked capability was delivered (claim 30)",
    );
    assert_eq!(
        b_after,
        moho_abi::rendezvous::NO_CAPABILITY,
        "the second staged copy survived the revoke: the sweep walked one hand-off slot and not \
         every one (claim 30)",
    );
    // The revoker's own capability is gone too (`REVOKE` deletes the caller's copy).
    assert!(
        sched::current_capability(frame).is_err(),
        "the revoker's own frame capability outlived its revoke",
    );

    let _ = sched::delete_current_capability(frame);
    let _ = sched::delete_current_capability(budget);
    assert!(
        sched::reclaim_region(frame_region).is_ok(),
        "the frame region did not come back",
    );
    crate::memory_region::destroy(endpoint_region);
}
