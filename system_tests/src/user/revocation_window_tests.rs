//! A revocation sweep that lands inside a delegation leaves no copy behind.
//!
//! `SEND_CAPABILITY`, `ThreadControlBlock::CAPABILITY_INSERT`, `Process::CAPABILITY_INSERT` and
//! `PageFrame::SLICE` each read a source capability and file a narrowed copy, and a sweep falling
//! between the two would leave the copy alive. These tests drive a `PageFrame` sweep into that
//! window on each: a frame has no generation, so the sweep is the only thing that takes it back
//! (fatal risk 7, DECISIONS §13 (capability revocation and untyped reclamation)). `delegation_pause` holds an armed thread at
//! the start of its delegation with no lock held while the test runs the whole sweep. See
//! nifeos/record:notes/capability-lifecycle.md, "Delegation reads its source in the critical section that files the copy".

//! # BUGS
//!
//! - The `DeviceFrame` and `PortRange` take-backs go through the same two sched functions, so the
//!   fix covers them by construction, but no test here drives either.
//! - A `MAP` that read its frame before a sweep is a use, not a delegation: `revoke::MappingHold`
//!   closes it and `map_revocation_window_tests` drives it with this file's seam.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use moho_abi::Error;

use super::process_tests::{STACK_VA, create_process, join, lay_out};
use super::process_tests_helpers::SPINNER;
use super::wait_for;
use crate::arch::exceptions::TrapFrame;
use crate::capability_object::{Object, Rights, page_frame_run_capability, page_frame_run_len};
use crate::system_call::invoke;
use crate::{delegation_pause, sched};

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// Does any slot of `tid`'s table name a `PageFrame` overlapping `[base, base + pages)`?
fn holds_frame_in(tid: crate::thread::ThreadId, base: u64, pages: u64) -> bool {
    let end = base + pages * page_frames::FRAME_BYTES;
    // Lent rather than copied out: a 64-slot copy in this frame is what put the nth-retype tests
    // over the guard page (milestone 754 (the capability table grows to 64 slots)).
    sched::with_capability_table(tid, |table| {
        table.iter().any(|(_, c)| {
            matches!(*c.object(), Object::PageFrame(p, n)
                if p.get() < end && base < p.get() + n.get() * page_frames::FRAME_BYTES)
        })
    })
    .unwrap_or(false)
}

/// A system call answer as `x0` carries it: the value, or the error's negative code.
fn encode(answer: Result<i64, Error>) -> u64 {
    answer.unwrap_or_else(|e| e as i64) as u64
}

/// A `PageFrame::REVOKE` that lands inside a `SEND_CAPABILITY` must not let the copy reach anyone.
///
/// The sender holds a frame with `GRANT` and sends a read-only copy to a rendezvous nobody is
/// receiving on. It is held at the delegation seam; the revoke runs whole-machine; then it goes on.
/// Either the send finds its source gone (`NoSuchSlot`, as if it had started after the revoke) or it
/// parks a copy the receiver then collects. The headline is that the receiver is not handed a
/// capability naming the revoked frame; above it sit a vacuity guard (the sender really was held
/// inside the delegation) and a premise check (the revoke reached the sender's own table).
///
/// Falsification: replayable `system_tests/falsifications/user.revocation_window_tests.a_revoke_inside_a_send_capability_leaves_the_receiver_no_copy.patch`
#[test_case]
fn a_revoke_inside_a_send_capability_leaves_the_receiver_no_copy() {
    static SENDER: AtomicU64 = AtomicU64::new(0);
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static RETURNED: AtomicBool = AtomicBool::new(false);

    let region = crate::memory_region::create(4).expect("no region");
    let ep = sched::create_rendezvous_from(region).expect("no rendezvous");
    let phys = crate::memory_region::retype_page(region).expect("no page");

    delegation_pause::disarm();
    sched::spawn(move || {
        let ep_slot = sched::grant(crate::capability_object::rendezvous_capability(
            ep,
            Rights::WRITE,
        ))
        .expect("grant ep");
        let frame_slot = sched::grant(page_frame_run_capability(
            phys,
            page_frame_run_len(1),
            Rights::ALL,
        ))
        .expect("grant the frame");
        SENDER.store(sched::current(), Ordering::SeqCst);
        delegation_pause::arm(sched::current());
        let answer = call(
            ep_slot,
            moho_abi::rendezvous::SEND_CAPABILITY,
            frame_slot,
            u64::from(Rights::READ.bits()),
            7,
        );
        ANSWER.store(encode(answer), Ordering::SeqCst);
        RETURNED.store(true, Ordering::SeqCst);
        let _ = sched::delete_current_capability(frame_slot);
        let _ = sched::delete_current_capability(ep_slot);
    })
    .expect("no sender thread");

    assert!(
        wait_for(delegation_pause::is_parked),
        "the sender never reached the delegation seam, so no revoke landed inside its SEND_CAPABILITY",
    );
    crate::revoke::revoke_page_frame(phys.get());
    let sender = SENDER.load(Ordering::SeqCst);
    let premise = holds_frame_in(sender, phys.get(), 1);
    delegation_pause::release();

    // Post-fix the send fails and returns; pre-fix it parks the copy. Either way it settles.
    assert!(
        wait_for(|| RETURNED.load(Ordering::SeqCst) || sched::rendezvous_waiting_senders(ep) == 1),
        "the sender neither returned nor parked after the seam released it",
    );
    let delivered = if RETURNED.load(Ordering::SeqCst) {
        None
    } else {
        let [_word, slot, ..] = sched::inter_process_communication_receive_capability(ep);
        let got = (slot != moho_abi::rendezvous::NO_CAPABILITY)
            .then(|| sched::current_capability(slot).ok())
            .flatten();
        if slot != moho_abi::rendezvous::NO_CAPABILITY {
            let _ = sched::delete_current_capability(slot);
        }
        got
    };
    assert!(
        wait_for(|| RETURNED.load(Ordering::SeqCst)),
        "the sender never returned"
    );

    assert!(
        !premise,
        "the revoke did not reach the sender's own table, so this test's premise is false",
    );
    assert!(
        !matches!(delivered, Some(c) if *c.object() == Object::PageFrame(phys, page_frame_run_len(1))),
        "a PageFrame revoked while its SEND_CAPABILITY was in progress reached the receiver: the send read \
         its source before the sweep and filed the copy after it (answer {:#x})",
        ANSWER.load(Ordering::SeqCst),
    );

    crate::memory_region::destroy(region);
}

/// **A `PageFrame::REVOKE` that lands inside a `CAPABILITY_INSERT` must not leave the embryo a copy.**
///
/// The loader-side twin of the test above: the spawner endows an embryo with a narrowed copy of a
/// frame it holds, and the revoke lands at the seam. The embryo's table is read directly afterwards.
///
/// Falsification: replayable `system_tests/falsifications/user.revocation_window_tests.a_revoke_inside_a_capability_insert_leaves_the_embryo_no_copy.patch`
#[test_case]
fn a_revoke_inside_a_capability_insert_leaves_the_embryo_no_copy() {
    static SPAWNER: AtomicU64 = AtomicU64::new(0);
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static RETURNED: AtomicBool = AtomicBool::new(false);

    let frames = crate::memory_region::create(2).expect("no frame region");
    let phys = crate::memory_region::retype_page(frames).expect("no page");
    let embryo_region = crate::memory_region::create(4).expect("no embryo region");
    let embryo = sched::create_thread_control_block(embryo_region).expect("no tcb");

    delegation_pause::disarm();
    sched::spawn(move || {
        let tcb_slot = sched::grant(crate::capability_object::thread_control_block_capability(
            embryo,
            Rights::ALL,
        ))
        .expect("grant the tcb");
        let frame_slot = sched::grant(page_frame_run_capability(
            phys,
            page_frame_run_len(1),
            Rights::ALL,
        ))
        .expect("grant the frame");
        SPAWNER.store(sched::current(), Ordering::SeqCst);
        delegation_pause::arm(sched::current());
        let answer = call(
            tcb_slot,
            moho_abi::thread_control_block::CAPABILITY_INSERT,
            frame_slot,
            u64::from(Rights::READ.bits()),
            0,
        );
        ANSWER.store(encode(answer), Ordering::SeqCst);
        RETURNED.store(true, Ordering::SeqCst);
        let _ = sched::delete_current_capability(frame_slot);
        let _ = sched::delete_current_capability(tcb_slot);
    })
    .expect("no spawner thread");

    assert!(
        wait_for(delegation_pause::is_parked),
        "the spawner never reached the delegation seam, so no revoke landed inside its CAPABILITY_INSERT",
    );
    crate::revoke::revoke_page_frame(phys.get());
    let premise = holds_frame_in(SPAWNER.load(Ordering::SeqCst), phys.get(), 1);
    delegation_pause::release();
    assert!(
        wait_for(|| RETURNED.load(Ordering::SeqCst)),
        "the spawner never returned"
    );

    assert!(
        !premise,
        "the revoke did not reach the spawner's own table, so this test's premise is false",
    );
    assert!(
        !holds_frame_in(embryo, phys.get(), 1),
        "a PageFrame revoked while its CAPABILITY_INSERT was in progress was filed in the embryo's table: \
         the insert read its source before the sweep and filed the copy after it (answer {:#x})",
        ANSWER.load(Ordering::SeqCst),
    );

    let _ = wait_for(|| sched::reclaim_region(embryo_region).is_ok());
    crate::memory_region::destroy(frames);
}

/// **A `PageFrame::REVOKE` that lands inside a process's `CAPABILITY_INSERT` leaves the process no
/// copy.**
///
/// The loader-side twin of the tests above, through `Process::CAPABILITY_INSERT`: the spawner
/// endows a process with a narrowed copy of a frame it holds, and the revoke lands at the seam.
/// The joined member's table is read directly afterwards.
///
/// Falsification: replayable `system_tests/falsifications/user.revocation_window_tests.a_revoke_inside_a_process_capability_insert_leaves_the_process_no_copy.patch`
#[test_case]
fn a_revoke_inside_a_process_capability_insert_leaves_the_process_no_copy() {
    static SPAWNER: AtomicU64 = AtomicU64::new(0);
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static RETURNED: AtomicBool = AtomicBool::new(false);

    let region = crate::memory_region::create(32).expect("no region");
    let frames = crate::memory_region::create(2).expect("no frame region");
    let phys = crate::memory_region::retype_page(frames).expect("no page");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, pid) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);

    delegation_pause::disarm();
    sched::spawn(move || {
        let process_slot = sched::grant(crate::capability_object::process_capability(
            pid,
            Rights::ALL,
        ))
        .expect("grant the process");
        let frame_slot = sched::grant(page_frame_run_capability(
            phys,
            page_frame_run_len(1),
            Rights::ALL,
        ))
        .expect("grant the frame");
        SPAWNER.store(sched::current(), Ordering::SeqCst);
        delegation_pause::arm(sched::current());
        let answer = call(
            process_slot,
            moho_abi::process::CAPABILITY_INSERT,
            frame_slot,
            u64::from(Rights::READ.bits()),
            0,
        );
        ANSWER.store(encode(answer), Ordering::SeqCst);
        RETURNED.store(true, Ordering::SeqCst);
        let _ = sched::delete_current_capability(frame_slot);
        let _ = sched::delete_current_capability(process_slot);
    })
    .expect("no spawner thread");

    assert!(
        wait_for(delegation_pause::is_parked),
        "the spawner never reached the delegation seam, so no revoke landed inside its CAPABILITY_INSERT",
    );
    crate::revoke::revoke_page_frame(phys.get());
    let premise = holds_frame_in(SPAWNER.load(Ordering::SeqCst), phys.get(), 1);
    delegation_pause::release();
    assert!(
        wait_for(|| RETURNED.load(Ordering::SeqCst)),
        "the spawner never returned"
    );

    assert!(
        !premise,
        "the revoke did not reach the spawner's own table, so this test's premise is false",
    );
    assert!(
        !holds_frame_in(member, phys.get(), 1),
        "a PageFrame revoked while its CAPABILITY_INSERT was in progress was filed in the process's table: \
         the insert read its source before the sweep and filed the copy after it (answer {:#x})",
        ANSWER.load(Ordering::SeqCst),
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(|| sched::reclaim_region(region).is_ok()),
        "the process's region did not come back"
    );
    crate::memory_region::destroy(frames);
}

/// **A reclamation sweep that lands inside a `SLICE` must not leave the slicer a slice.**
///
/// `MemoryRegion::DESTROY`'s capability pass deletes every `PageFrame` overlapping the region,
/// because the allocator is about to reuse it. A slice filed after that pass names pages the
/// allocator owns again. This drives the pass itself (`revoke::revoke_region`) rather than a whole
/// destroy, so the pages stay put and the assertion reads a table rather than a reused page.
///
/// Falsification: replayable `system_tests/falsifications/user.revocation_window_tests.a_reclamation_inside_a_slice_leaves_the_slicer_no_slice.patch`
#[test_case]
fn a_reclamation_inside_a_slice_leaves_the_slicer_no_slice() {
    static SLICER: AtomicU64 = AtomicU64::new(0);
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static RETURNED: AtomicBool = AtomicBool::new(false);

    let region = crate::memory_region::create(4).expect("no region");
    let (base, count) = crate::memory_region::retype_run(region, 2).expect("no run");
    assert_eq!(count, 2, "a two-page run came back {count} pages long");

    delegation_pause::disarm();
    sched::spawn(move || {
        let run_slot = sched::grant(page_frame_run_capability(
            base,
            page_frame_run_len(2),
            Rights::ALL,
        ))
        .expect("grant the run");
        SLICER.store(sched::current(), Ordering::SeqCst);
        delegation_pause::arm(sched::current());
        let answer = call(run_slot, moho_abi::page_frame::SLICE, 1, 1, 0);
        ANSWER.store(encode(answer), Ordering::SeqCst);
        RETURNED.store(true, Ordering::SeqCst);
        if let Ok(slot) = answer {
            let _ = sched::delete_current_capability(slot as u64);
        }
        let _ = sched::delete_current_capability(run_slot);
    })
    .expect("no slicer thread");

    assert!(
        wait_for(delegation_pause::is_parked),
        "the slicer never reached the delegation seam, so no sweep landed inside its SLICE",
    );
    crate::revoke::revoke_region(base.get(), 2 * page_frames::FRAME_BYTES);
    let premise = holds_frame_in(SLICER.load(Ordering::SeqCst), base.get(), 2);
    delegation_pause::release();
    assert!(
        wait_for(|| RETURNED.load(Ordering::SeqCst)),
        "the slicer never returned"
    );
    let answer = ANSWER.load(Ordering::SeqCst) as i64;

    assert!(
        !premise,
        "the reclamation sweep did not reach the slicer's own table, so this test's premise is false",
    );
    // A successful SLICE filed a slice: that is the copy, and it is what the slicer's own cleanup
    // deleted afterwards. So the answer is the evidence, not a later read of the table.
    assert!(
        answer < 0,
        "a SLICE whose run was reclaimed while it was in progress filed a slice in slot {answer}: it \
         read its source before the sweep and filed a capability naming reclaimed pages after it",
    );

    crate::memory_region::destroy(region);
}
