//! **What a supervised member of a process leaves when it does not run to its own end**
//! (nifeos/nife#4697, #4698 and #4699): a `START` refused for want of a kernel stack leaves the
//! supervision rendezvous in the fault slot, a member its region's reclaim kills while its process
//! lives reports nothing to its supervisor, and a member a region's reclaim removes gives its
//! thread page slot back. The process and its members come from `process_tests`' helpers.

//! Name: provisional, minted 2026-12-10 (UTC) by lane fix/process-lifecycle-refusals.

use moho_abi::Error;
use moho_abi::fault::FAULT_RENDEZVOUS_SLOT;

use super::process_tests::{
    SPINNER, STACK_B_VA, STACK_VA, THREAD_EXITER, call, create_process, join, lay_out, supervise,
    try_join, wait_for,
};
use crate::sched;

/// **A refused `START` changes nothing.** An embryo with its supervision rendezvous in the fault
/// slot is refused for want of a kernel stack, and the slot still holds the rendezvous; the retry
/// starts the thread supervised, and its supervisor hears its end. `start_thread_control_block_without_stack`
/// stages the refusal that an exhausted stack budget would make.
///
/// Falsification: replayable `system_tests/falsifications/user.member_supervision_tests.a_start_refused_for_want_of_a_stack_changes_nothing.patch`
#[test_case]
fn a_start_refused_for_want_of_a_stack_changes_nothing() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[THREAD_EXITER]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    supervise(member, supervisor);
    let holds_fault_slot = || {
        sched::with_capability_table(member, |t| {
            crate::capability_object::occupied_key(t, FAULT_RENDEZVOUS_SLOT).is_some()
        })
        .unwrap_or(false)
    };

    assert_eq!(
        sched::start_thread_control_block_without_stack(member, [0; 4]),
        Err(Error::SystemTableFull),
        "a START with no kernel stack was not refused",
    );
    assert!(
        holds_fault_slot(),
        "a refused START took the supervision rendezvous out of the fault slot",
    );
    sched::start_thread_control_block(member, [0; 4]).expect("the retried START was refused");
    assert!(!holds_fault_slot(), "premise: a START takes the fault slot");
    assert!(
        wait_for(5, || sched::rendezvous_waiting_senders(supervisor) == 1),
        "the retried member's end never reached its supervisor",
    );
    let msg = sched::ipc_receive(supervisor);
    assert_eq!(
        msg[1], member,
        "the supervisor heard {msg:?}, not the member"
    );
    assert!(
        wait_for(5, || sched::reap_supervised(supervisor, member).is_ok()),
        "the supervised member was not reapable",
    );
    for slot in [process, member_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// **A member its region's reclaim kills while its process lives reports nothing.** The member is
/// supervised and spins in a region of its own, and a second member keeps the process alive. The
/// reclaim arms the kill and the member dies at its next preemption, with no process end to report:
/// its supervisor hears nothing, as for the blocked member the same reclaim finishes in place,
/// rather than an event `moho_abi::fault` does not define.
///
/// Falsification: replayable `system_tests/falsifications/user.member_supervision_tests.a_member_killed_by_its_region_in_a_live_process_reports_nothing.patch`
#[test_case]
fn a_member_killed_by_its_region_in_a_live_process_reports_nothing() {
    let region = crate::memory_region::create(32).expect("no region");
    let threads = crate::memory_region::create(2).expect("no thread region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, pid) = create_process(region, space);
    let (keeper, keeper_tcb) = join(region, process, 0, STACK_VA);
    sched::start_thread_control_block(keeper, [0; 4]).expect("start the keeper");
    let (member, member_tcb) = join(threads, process, 0, STACK_B_VA);
    supervise(member, supervisor);
    sched::start_thread_control_block(member, [0; 4]).expect("start the member");

    assert!(
        sched::reclaim_region(threads).is_err(),
        "a region was reclaimed from under its running resident",
    );
    assert!(
        wait_for(5, || sched::with_binders(|b| b(member))
            != sched::Binder::CanRun),
        "the armed kill never ended the member",
    );
    assert!(
        sched::process_state(pid).is_some_and(|(_, ended)| !ended),
        "premise: the process lives on without the member",
    );
    let heard = sched::rendezvous_waiting_senders(supervisor);
    let msg = if heard == 0 {
        None
    } else {
        Some(sched::ipc_receive(supervisor))
    };
    assert_eq!(
        msg, None,
        "a member removed from a live process reported a death its process never had",
    );
    assert!(
        wait_for(5, || sched::reclaim_region(threads).is_ok()),
        "the retry never reclaimed the member's region",
    );

    assert_eq!(call(process, moho_abi::process::DESTROY, 0, 0, 0), Ok(0));
    assert!(
        wait_for(5, || !sched::is_thread_present(keeper)),
        "DESTROY did not end the keeper",
    );
    for slot in [process, keeper_tcb, member_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// **A member a region's reclaim removes gives its thread page slot back.** A process with one
/// running member starts a supervised member in a region of its own, which ends itself; its
/// supervisor `REAP`s it, which reclaims that region. Done once for every slot the process has,
/// each join still finds a slot: a removed member's is not lost for the life of the space.
///
/// Falsification: replayable `system_tests/falsifications/user.member_supervision_tests.a_member_its_region_removes_gives_its_thread_page_slot_back.patch`
#[test_case]
fn a_member_its_region_removes_gives_its_thread_page_slot_back() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER, THREAD_EXITER]);
    let (process, _) = create_process(region, space);
    let (keeper, keeper_tcb) = join(region, process, 0, STACK_VA);
    sched::start_thread_control_block(keeper, [0; 4]).expect("start the keeper");

    for round in 0..moho_abi::current_cpu::THREAD_PAGE_SLOTS {
        let threads = crate::memory_region::create(2).expect("no thread region");
        let (member, member_tcb, page) = try_join(threads, process, 1, STACK_B_VA);
        assert!(
            page.is_ok(),
            "join {round} was refused with {page:?}: a removed member's thread page slot was lost",
        );
        supervise(member, supervisor);
        sched::start_thread_control_block(member, [0; 4]).expect("start the member");
        assert!(
            wait_for(5, || sched::rendezvous_waiting_senders(supervisor) == 1),
            "member {round}'s end never reached its supervisor",
        );
        let msg = sched::ipc_receive(supervisor);
        assert_eq!(
            msg[1], member,
            "the supervisor heard {msg:?}, not member {round}"
        );
        assert!(
            wait_for(5, || sched::reap_supervised(supervisor, member).is_ok()),
            "member {round} was not reapable",
        );
        let _ = sched::delete_current_capability(member_tcb);
    }

    assert_eq!(call(process, moho_abi::process::DESTROY, 0, 0, 0), Ok(0));
    assert!(
        wait_for(5, || !sched::is_thread_present(keeper)),
        "DESTROY did not end the keeper",
    );
    for slot in [process, keeper_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}
