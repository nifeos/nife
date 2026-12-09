//! The tests for milestone 151 (notification objects), which builds DECISIONS §101 (notification objects), on
//! every architecture.
//!
//! Each proves something the crate's Kani harnesses cannot, because it is about the kernel half:
//! the registry, the wake, the TCB binding reaching into another object's wait queue, the system call
//! layer's rights and registers, and teardown. The state machine itself (no bit lost, a waiter
//! before the bound receiver, the invariant) is proved in
//! `crates/inter_process_communication/src/notification.rs` and not re-tested here.

use core::sync::atomic::{AtomicU64, Ordering};

use moho_abi::Error;

use super::{Spawn, program, run, wait_for};
use crate::arch::exceptions::TrapFrame;
use crate::capability_object::{Object, Rights};
use crate::sched;
use crate::thread::{Wait, WaitRole};

/// A region big enough for a couple of notification pages and a rendezvous.
fn region() -> u64 {
    crate::memory_region::create(4).expect("no region for a notification")
}

/// Give a test's region back once nothing in it is still live, so the suite's frame budget is what
/// it was before the test ran. It matters: the suite runs close to its frame ceiling, and the
/// first version of these tests, which kept their regions, ran a later test out of page frames on
/// riscv64.
fn reclaim(r: u64) {
    assert!(
        wait_for(|| sched::reclaim_region(r).is_ok()),
        "a test region could not be reclaimed: something in it is still live"
    );
}

/// Invoke through the real system call layer, from this kernel thread's own capability table.
fn invoke(slot: u64, method: u64, a0: u64) -> (Result<i64, Error>, TrapFrame) {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    let r = crate::system_call::invoke(&mut frame, slot, method, a0, 0, 0);
    (r, frame)
}

/// Is `tid` parked the way `want` says? Read under the scheduler's lock, from the test accessor.
fn parked(tid: crate::thread::ThreadId, want: impl Fn(Option<Wait>) -> bool) -> bool {
    sched::thread_death_disposition(tid)
        .is_some_and(|d| d.state == crate::thread::State::Blocked && want(d.wait_on))
}

/// **A bound receiver is woken out of `RECEIVE` by a signal, can tell, and the endpoint still works.**
///
/// The binding's whole mechanism in one test. The receiver blocks in an ordinary `ipc_receive`; a
/// signal on its bound notification must unlink it from the rendezvous's receiver queue, deliver
/// `(BOUND, word, 0, 0, BOUND)`, and wake it. Then a real message on the same rendezvous must still
/// reach it: a bound delivery that left a stale link in the queue (the classic intrusive-queue
/// failure) would lose or misdeliver that second message, or crash on it.
///
/// And the forgery §101's encoding permitted: the second message is `SEND(BOUND, ...)`, which puts
/// `BOUND` in `w0`, and the receiver must see `w4 == 0`, a message.
#[test_case]
fn a_bound_receiver_is_woken_out_of_receive_and_the_endpoint_still_works() {
    static FIRST: [AtomicU64; 5] = [const { AtomicU64::new(u64::MAX) }; 5];
    static SECOND: [AtomicU64; 5] = [const { AtomicU64::new(u64::MAX) }; 5];
    // Each DONE flag is published with Release after all five stores of its message. Waiting on
    // slot 0 alone raced: the main thread read the later slots before the receiver wrote them
    // (SECOND on rva23s64, #1635; FIRST on rv64, read as [2, MAX, MAX, MAX, MAX] in #1801).
    static FIRST_DONE: AtomicU64 = AtomicU64::new(0);
    static SECOND_DONE: AtomicU64 = AtomicU64::new(0);

    let r = region();
    let n = sched::create_notification_from(r).expect("notification");
    let ep = sched::create_rendezvous_from(r).expect("rendezvous");

    let receiver = sched::spawn(move || {
        let m = sched::ipc_receive(ep);
        for (slot, w) in FIRST.iter().zip(m) {
            slot.store(w, Ordering::Relaxed);
        }
        FIRST_DONE.store(1, Ordering::Release);
        let m = sched::ipc_receive(ep);
        for (slot, w) in SECOND.iter().zip(m) {
            slot.store(w, Ordering::Relaxed);
        }
        SECOND_DONE.store(1, Ordering::Release);
    })
    .expect("spawn the receiver");

    assert!(
        wait_for(|| parked(receiver, |w| matches!(
            w,
            Some(Wait::Rendezvous(e, WaitRole::Receiver)) if e == ep
        ))),
        "the receiver never parked in RECEIVE"
    );
    // Bound while already receiving, with nothing pending: nothing happens yet.
    assert_eq!(sched::notification_bind(n, receiver), Ok(()));
    assert_eq!(sched::rendezvous_waiting_receivers(ep), 1);

    assert_eq!(sched::notification_signal(n, 0b1010), Ok(()));
    assert!(
        wait_for(|| FIRST_DONE.load(Ordering::Acquire) == 1),
        "a signal on the bound notification did not end the RECEIVE"
    );
    let first: [u64; 5] = core::array::from_fn(|i| FIRST[i].load(Ordering::Relaxed));
    assert_eq!(
        first,
        [
            moho_abi::notification::BOUND,
            0b1010,
            0,
            0,
            moho_abi::notification::BOUND
        ],
        "a bound delivery must carry the tag in w0 and w4 and the word in w1"
    );

    // Back in RECEIVE on the same rendezvous: the queue must hold exactly this thread again.
    assert!(
        wait_for(|| sched::rendezvous_waiting_receivers(ep) == 1),
        "the receiver did not re-park, or the bound delivery left the queue corrupt"
    );
    sched::ipc_send(ep, [moho_abi::notification::BOUND, 0xdead, 7]);
    assert!(
        wait_for(|| SECOND_DONE.load(Ordering::Acquire) == 1),
        "a message after a bound delivery never arrived"
    );
    let second: [u64; 5] = core::array::from_fn(|i| SECOND[i].load(Ordering::Relaxed));
    assert_eq!(
        second,
        [moho_abi::notification::BOUND, 0xdead, 7, 0, 0],
        "a sender that forged BOUND in w0 must still arrive with w4 == 0"
    );
    reclaim(r);
}

/// **A signal counted while the bound thread was elsewhere ends its next receive at once**, on
/// both receive shapes (`RECEIVE` and `RECEIVE_CAPABILITY`). §101's rule 3: "counted ... and delivered when the
/// TCB next enters RECEIVE on any endpoint". Without the receive-side check a server that took a
/// signal while busy would sleep on it until an unrelated message arrived.
#[test_case]
fn a_signal_counted_while_elsewhere_ends_the_next_receive_at_once() {
    static GO: AtomicU64 = AtomicU64::new(0);
    static PLAIN: [AtomicU64; 5] = [const { AtomicU64::new(u64::MAX) }; 5];
    static WITH_CAPABILITY: [AtomicU64; 5] = [const { AtomicU64::new(u64::MAX) }; 5];
    // Release after all five stores of each message, for the reason FIRST_DONE gives above.
    static PLAIN_DONE: AtomicU64 = AtomicU64::new(0);
    static WITH_CAPABILITY_DONE: AtomicU64 = AtomicU64::new(0);

    let r = region();
    let n = sched::create_notification_from(r).expect("notification");
    let ep = sched::create_rendezvous_from(r).expect("rendezvous");

    let t = sched::spawn(move || {
        // Busy, not receiving, until told.
        while GO.load(Ordering::SeqCst) == 0 {
            sched::yield_now();
        }
        let m = sched::ipc_receive(ep);
        for (slot, w) in PLAIN.iter().zip(m) {
            slot.store(w, Ordering::Relaxed);
        }
        PLAIN_DONE.store(1, Ordering::Release);
        while GO.load(Ordering::SeqCst) == 1 {
            sched::yield_now();
        }
        let m = sched::inter_process_communication_receive_capability(ep);
        for (slot, w) in WITH_CAPABILITY.iter().zip(m) {
            slot.store(w, Ordering::Relaxed);
        }
        WITH_CAPABILITY_DONE.store(1, Ordering::Release);
    })
    .expect("spawn");

    assert_eq!(sched::notification_bind(n, t), Ok(()));
    assert_eq!(sched::notification_signal(n, 0b1), Ok(()));
    assert_eq!(sched::notification_signal(n, 0b100), Ok(()));
    GO.store(1, Ordering::SeqCst);
    assert!(wait_for(|| PLAIN_DONE.load(Ordering::Acquire) == 1));
    let plain: [u64; 5] = core::array::from_fn(|i| PLAIN[i].load(Ordering::Relaxed));
    assert_eq!(
        plain,
        [
            moho_abi::notification::BOUND,
            0b101,
            0,
            0,
            moho_abi::notification::BOUND
        ],
        "RECEIVE must take the accumulated word on entry"
    );
    assert_eq!(
        sched::rendezvous_waiting_receivers(ep),
        0,
        "it must not have queued"
    );

    assert_eq!(sched::notification_signal(n, 0b1000), Ok(()));
    GO.store(2, Ordering::SeqCst);
    assert!(wait_for(
        || WITH_CAPABILITY_DONE.load(Ordering::Acquire) == 1
    ));
    let with_capability: [u64; 5] =
        core::array::from_fn(|i| WITH_CAPABILITY[i].load(Ordering::Relaxed));
    assert_eq!(
        with_capability,
        [
            moho_abi::notification::BOUND,
            0b1000,
            0,
            0,
            moho_abi::notification::BOUND
        ],
        "RECEIVE_CAPABILITY must take it too"
    );
    reclaim(r);
}

/// **`WAIT` blocks, a signal wakes it with exactly its bits, and a notification destroyed under a
/// waiter answers `Gone`** rather than leaving it asleep for the life of the machine: the region
/// sweep aborts a notification's waiters as it aborts a rendezvous's.
#[test_case]
fn wait_blocks_until_signalled_and_a_destroyed_notification_answers_gone() {
    static WOKE: AtomicU64 = AtomicU64::new(0);
    static ORPHANED: AtomicU64 = AtomicU64::new(0);

    let r = region();
    let n = sched::create_notification_from(r).expect("notification");
    let waiter = sched::spawn(move || {
        WOKE.store(
            sched::notification_wait(n).unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
    })
    .expect("spawn");
    assert!(
        wait_for(|| parked(waiter, |w| w == Some(Wait::Notification(n)))),
        "the waiter never blocked in WAIT"
    );
    assert_eq!(sched::notification_signal(n, 0x40), Ok(()));
    assert!(wait_for(|| WOKE.load(Ordering::SeqCst) != 0));
    assert_eq!(WOKE.load(Ordering::SeqCst), 0x40);
    assert_eq!(
        sched::notification_poll(n),
        Ok(0),
        "the woken waiter took the bits"
    );

    let doomed_region = region();
    let doomed = sched::create_notification_from(doomed_region).expect("notification");
    let orphan = sched::spawn(move || {
        let answer = match sched::notification_wait(doomed) {
            Err(Error::Gone) => 1,
            _ => 2,
        };
        ORPHANED.store(answer, Ordering::SeqCst);
    })
    .expect("spawn");
    assert!(wait_for(
        || parked(orphan, |w| w == Some(Wait::Notification(doomed)))
    ));
    assert_eq!(sched::reclaim_region(doomed_region), Ok(()));
    assert!(
        wait_for(|| ORPHANED.load(Ordering::SeqCst) != 0),
        "a waiter on a destroyed notification was never woken"
    );
    assert_eq!(ORPHANED.load(Ordering::SeqCst), 1, "it must answer Gone");
    assert_eq!(sched::notification_signal(doomed, 1), Err(Error::Gone));
    assert_eq!(sched::notification_poll(doomed), Err(Error::Gone));
    reclaim(r);
}

/// **Bind is once per side, and a dead binding does not count.** A notification binds one thread
/// and a thread binds one notification (§101); a thread whose notification has been destroyed may
/// be bound again, because the stale name resolves to nothing.
#[test_case]
fn bind_is_once_per_side_and_a_destroyed_binding_frees_the_thread() {
    static STOP: AtomicU64 = AtomicU64::new(0);
    let first_region = region();
    let a = sched::create_notification_from(first_region).expect("a");
    let second_region = region();
    let b = sched::create_notification_from(second_region).expect("b");
    let t = sched::spawn(|| {
        while STOP.load(Ordering::SeqCst) == 0 {
            sched::yield_now();
        }
    })
    .expect("spawn");
    let u = sched::spawn(|| {
        while STOP.load(Ordering::SeqCst) == 0 {
            sched::yield_now();
        }
    })
    .expect("spawn");

    assert_eq!(sched::notification_bind(a, t), Ok(()));
    assert_eq!(
        sched::notification_bind(a, u),
        Err(Error::WrongState),
        "notification twice"
    );
    assert_eq!(
        sched::notification_bind(b, t),
        Err(Error::WrongState),
        "thread twice"
    );

    assert_eq!(sched::reclaim_region(first_region), Ok(()));
    assert_eq!(
        sched::notification_bind(b, t),
        Ok(()),
        "a thread whose notification was destroyed must be bindable again"
    );
    STOP.store(1, Ordering::SeqCst);
    reclaim(second_region);
}

/// **A binding to a thread that has died frees the notification before the corpse is reaped.** A
/// supervisor that binds a notification to a driver, sees it fault, and binds the same
/// notification to the replacement before reaping the corpse must succeed: a `Dead` thread never
/// runs again, so its binding can never deliver, and `BIND` already answers `Gone` for a `Dead`
/// target (nifeos/nife#4682). The corpse stays in the table throughout, which is what the old
/// check, "the bound name still resolves", refused on.
///
/// Falsification: run red on aarch64 against the old `notification_bind` (the binding check
/// "the bound name still resolves" restored, everything else as merged). It failed at "a corpse is
/// no target": the old call answered `WrongState` for the dead driver, because the notification
/// still named it, before it reached the target check. Green with the fix on all three
/// architectures.
#[test_case]
fn a_dead_unreaped_binding_frees_the_notification_for_a_replacement() {
    static STOP: AtomicU64 = AtomicU64::new(0);
    let r = region();
    let n = sched::create_notification_from(r).expect("notification");
    let fault = sched::create_rendezvous_from(r).expect("fault rendezvous");
    let child_region = crate::memory_region::create(16).expect("no region for the child");
    let driver = super::supervised_child::build(
        child_region,
        super::supervised_child::FAULT_STUB,
        &[],
        Some(super::supervised_child::supervision_endpoint(fault)),
    )
    .expect("could not build the driver");
    // Bound as an embryo, because the stub faults on its first load.
    assert_eq!(sched::notification_bind(n, driver), Ok(()));
    sched::start_thread_control_block(driver, [0; 4]).expect("start the driver");
    assert!(
        wait_for(|| sched::corpse_fault_msg(driver).is_some()),
        "the driver never died"
    );
    assert!(
        sched::is_thread_present(driver),
        "the corpse was reaped before its supervisor asked, so this test proves nothing"
    );
    assert_eq!(
        sched::notification_bind(n, driver),
        Err(Error::Gone),
        "a corpse is no target"
    );

    let replacement = sched::spawn(|| {
        while STOP.load(Ordering::SeqCst) == 0 {
            sched::yield_now();
        }
    })
    .expect("spawn the replacement");
    assert_eq!(
        sched::notification_bind(n, replacement),
        Ok(()),
        "a binding to an unreaped corpse must not refuse the replacement"
    );
    let other = sched::spawn(|| {
        while STOP.load(Ordering::SeqCst) == 0 {
            sched::yield_now();
        }
    })
    .expect("spawn a third thread");
    assert_eq!(
        sched::notification_bind(n, other),
        Err(Error::WrongState),
        "the replacement's binding is live and must still hold"
    );

    assert_eq!(
        sched::ipc_receive(fault)[1],
        driver,
        "a stranger's death arrived"
    );
    assert!(
        wait_for(|| sched::reclaim_region(child_region).is_ok()),
        "the corpse's region could not be reclaimed"
    );
    STOP.store(1, Ordering::SeqCst);
    reclaim(r);
}

/// **The rights are §101's, enforced at the system call layer**: `WRITE` signals and binds, `READ`
/// waits and polls, and neither does the other's job. Driven through `system_call::invoke` so the
/// boundary is what is proved, not the helper behind it. `RETYPE_OBJECT` mints the object, and the
/// creator's capability carries every right its budget holds (milestone 824 (a retype mints no
/// right its budget lacks)); the budget here is the root's, `INTERFACE_RIGHTS`.
///
/// Falsification: unfalsified. No planted defect has been run against it yet.
#[test_case]
fn the_rights_are_101s_and_retype_object_mints_a_full_rights_notification() {
    let r = region();
    let ut = sched::grant(crate::capability_object::memory_region_root_capability(r))
        .expect("grant the region");
    let (minted, _) = invoke(
        ut,
        moho_abi::memory_region::RETYPE_OBJECT,
        moho_abi::object_type::NOTIFICATION,
    );
    let full = minted.expect("RETYPE_OBJECT(NOTIFICATION)") as u64;
    let capability = sched::current_capability(full).expect("the minted slot");
    let Object::Notification(id) = *capability.object() else {
        panic!(
            "RETYPE_OBJECT(NOTIFICATION) minted {:?}",
            *capability.object()
        );
    };
    assert_eq!(
        capability.rights(),
        crate::capability_object::INTERFACE_RIGHTS
    );

    let read = sched::grant(crate::capability_object::notification_capability(
        id,
        Rights::READ,
    ))
    .expect("read view");
    let write = sched::grant(crate::capability_object::notification_capability(
        id,
        Rights::WRITE,
    ))
    .expect("write view");

    assert_eq!(
        invoke(read, moho_abi::notification::SIGNAL, 1).0,
        Err(Error::NotPermitted)
    );
    assert_eq!(
        invoke(read, moho_abi::notification::BIND, write).0,
        Err(Error::NotPermitted)
    );
    assert_eq!(
        invoke(write, moho_abi::notification::POLL, 0).0,
        Err(Error::NotPermitted)
    );
    assert_eq!(
        invoke(write, moho_abi::notification::WAIT, 0).0,
        Err(Error::NotPermitted)
    );
    // A timer's method on a notification. An undefined number never gets this far: the dispatcher
    // faults its caller
    // (`supervision_tests::an_undefined_call_kills_the_caller_with_an_argument_event`).
    assert_eq!(
        invoke(write, moho_abi::timer::CANCEL, 0).0,
        Err(Error::WrongObject)
    );

    assert_eq!(invoke(write, moho_abi::notification::SIGNAL, 0b11).0, Ok(0));
    assert_eq!(invoke(read, moho_abi::notification::POLL, 0).0, Ok(0b11));
    assert_eq!(
        invoke(write, moho_abi::notification::SIGNAL, 0b100).0,
        Ok(0)
    );
    assert_eq!(invoke(read, moho_abi::notification::WAIT, 0).0, Ok(0b100));
    // BIND's thread slot must hold a thread.
    assert_eq!(
        invoke(write, moho_abi::notification::BIND, read).0,
        Err(Error::WrongObject)
    );

    for slot in [write, read, full, ut] {
        let _ = sched::delete_current_capability(slot);
    }
    reclaim(r);
}

/// **A kernel-originated signal wakes a driver blocked in `Interrupt::WAIT`, through the system call
/// layer's registers.** This is the case of milestone 106 (a wait that ends on either the interrupt or the deadline), per §147 (a timer a userspace service cannot hold): `net_stack` blocks on its interrupt,
/// and a timer expiry must be able to end that wait. The signal comes through
/// [`sched::signal_notification_from_interrupt`], the entry 106's tick will call; it is invoked from
/// a kernel thread here, not from a real interrupt, so what this proves is the load-aware wake and
/// the `Interrupt::WAIT` registers, not the interrupt-stack context (which `interrupt_notify`
/// already shares).
///
/// The interrupt number is one no device on any of the three machines raises, chosen because a
/// route is global and this test must not steal a real device's.
///
/// Falsification: unfalsified. Renamed by the `irq` spelling sweep (it was
/// `a_kernel_signal_ends_an_irq_wait_with_the_word_in_x1_and_the_tag_in_x4`), which ran it green
/// and changed nothing it asserts; no defect has been injected to turn it red.
#[test_case]
fn a_kernel_signal_ends_an_interrupt_wait_with_the_word_in_x1_and_the_tag_in_x4() {
    const QUIET_INTID: u32 = 251;
    static RESULT: [AtomicU64; 3] = [const { AtomicU64::new(u64::MAX) }; 3];

    let r = region();
    let n = sched::create_notification_from(r).expect("notification");
    let ep = match sched::interrupt_route(QUIET_INTID) {
        Some(ep) => ep,
        None => {
            let ep = sched::create_rendezvous_from(r).expect("rendezvous");
            sched::bind_interrupt(QUIET_INTID, ep).expect("the quiet line has no driver");
            ep
        }
    };

    let driver = sched::spawn(move || {
        let slot = sched::grant(crate::capability_object::interrupt_capability_rights(
            QUIET_INTID,
            Rights::READ,
        ))
        .expect("grant the interrupt");
        let (answer, frame) = invoke(slot, moho_abi::interrupt::WAIT, 0);
        RESULT[0].store(answer.map_or(u64::MAX - 1, |v| v as u64), Ordering::SeqCst);
        RESULT[1].store(frame.arg(1), Ordering::SeqCst);
        RESULT[2].store(frame.arg(4), Ordering::SeqCst);
        let _ = sched::delete_current_capability(slot);
    })
    .expect("spawn the driver");

    assert_eq!(sched::notification_bind(n, driver), Ok(()));
    assert!(
        wait_for(|| parked(driver, |w| matches!(
            w,
            Some(Wait::Rendezvous(e, WaitRole::Receiver)) if e == ep
        ))),
        "the driver never blocked in Interrupt::WAIT"
    );
    sched::signal_notification_from_interrupt(n, 0x8000);
    assert!(wait_for(|| RESULT[2].load(Ordering::SeqCst) != u64::MAX));
    assert_eq!(
        RESULT[0].load(Ordering::SeqCst),
        moho_abi::notification::BOUND
    );
    assert_eq!(RESULT[1].load(Ordering::SeqCst), 0x8000);
    assert_eq!(
        RESULT[2].load(Ordering::SeqCst),
        moho_abi::notification::BOUND
    );
    reclaim(r);
}

/// **A program binds a notification to itself and is woken out of `RECEIVE` by it**, through the
/// real system call boundary and the real user-mode wrapper, on every architecture. The fixture
/// (`fixtures/src/notification_binder.rs`) checks from inside what it can: accumulation, poll,
/// wait-without-blocking, a zero signal, bind-once, `WrongObject`, and a counted signal ending its
/// next receive. It then hands this test a signal-only view of its notification and blocks, and
/// this test proves the two things only the other side can see: a signal from another thread
/// wakes it with the tag in `x4`, and a sender forging `BOUND` in `w0` arrives as a message.
#[test_case]
fn a_program_binds_a_notification_and_receive_tells_a_signal_from_a_forgery() {
    let Some(image) = program("notification_binder") else {
        crate::testing::skip!("no notification_binder program in this archive");
    };
    let budget = region();
    // From the test's own region rather than the kernel's endpoint chunks: a chunk is 32 pages
    // carved on demand and never returned, and measured here the kernel-chunk version cost the
    // suite 33 frames for good.
    let ep = sched::create_rendezvous_from(budget).expect("rendezvous");
    let report = sched::create_rendezvous_from(budget).expect("rendezvous");

    sched::spawn(move || {
        let me = sched::current();
        run(
            image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    crate::capability_object::memory_region_lending_capability(budget),
                    crate::capability_object::thread_control_block_capability(me, Rights::WRITE),
                    crate::capability_object::rendezvous_capability(ep, Rights::READ),
                    crate::capability_object::rendezvous_capability(report, Rights::WRITE),
                ],
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("spawn the binder");

    // The delegation: a WRITE-only notification capability, landed in this thread's table.
    let [_, slot, ..] = sched::inter_process_communication_receive_capability(report);
    assert_ne!(
        slot,
        moho_abi::rendezvous::NO_CAPABILITY,
        "the binder's checks failed before delegating"
    );
    let capability = sched::current_capability(slot).expect("delegated slot");
    let Object::Notification(n) = *capability.object() else {
        panic!("the binder delegated {:?}", *capability.object());
    };
    assert_eq!(capability.rights(), Rights::WRITE);

    assert!(
        wait_for(|| sched::rendezvous_waiting_receivers(ep) == 1),
        "the binder never blocked in RECEIVE"
    );
    let (signalled, _) = invoke(slot, moho_abi::notification::SIGNAL, 0x1_0000);
    assert_eq!(signalled, Ok(0));
    let m = sched::ipc_receive(report);
    assert_eq!(
        [m[0], m[1], m[2]],
        [moho_abi::notification::BOUND, 0x1_0000, 1],
        "the program's RECEIVE was not ended by the signal, or could not tell"
    );

    assert!(wait_for(|| sched::rendezvous_waiting_receivers(ep) == 1));
    sched::ipc_send(ep, [moho_abi::notification::BOUND, 0xbad, 0]);
    let m = sched::ipc_receive(report);
    assert_eq!(
        [m[0], m[1], m[2]],
        [moho_abi::notification::BOUND, 0xbad, 0],
        "a sender that put BOUND in w0 was taken for a notification"
    );
    let _ = sched::delete_current_capability(slot);
    let _ = n;
    reclaim(budget);
}
