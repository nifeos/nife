//! **A revoke whose own capability is taken away before its sweep takes nothing** (the
//! revoke-rechecks-its-capability lane, 2026-12-08 UTC, provisional).
//!
//! The system call reads the invoker's capability at entry and checks `GRANT` on that copy. The
//! sweep runs later. `delegation_pause` holds the invoker between the two while the test takes the
//! invoker's capability away and gives the object to another holder; the held revoke must then answer
//! `NotPermitted` and leave the new holder's capability where it is. Without the re-check under
//! `IPC_TABLES` (`sched::RevokeAuthority`), the stale revoke deletes the new holder's capability. See
//! nifeos/record:notes/capability-lifecycle.md.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/revoke-rechecks-its-capability, for the
//! module and the file. Cross-ISA: the `PageFrame` and `DeviceFrame` sweeps and the
//! seam are portable kernel code, so those tests run on every architecture (DECISIONS §19
//! (architectural parity is a tenet)); the `PortRange` object exists only on x86_64, so its test is
//! gated there.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use moho_abi::Error;

use crate::arch::exceptions::TrapFrame;
use crate::capability_object::{Capability, Object, Rights};
use crate::system_call::invoke;
use crate::{delegation_pause, sched};

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, 0, 0, 0)
}

/// Does any slot of `tid`'s table name `object`?
fn holds(tid: crate::thread::ThreadId, object: Object) -> bool {
    sched::with_capability_table(tid, |table| {
        table.iter().any(|(_, c)| *c.object() == object)
    })
    .unwrap_or(false)
}

/// What the held revoker reports: who it is, what its revoke answered, and that it has returned.
struct Report {
    tid: AtomicU64,
    answer: AtomicU64,
    returned: AtomicBool,
}

impl Report {
    const fn new() -> Self {
        Self {
            tid: AtomicU64::new(0),
            answer: AtomicU64::new(0),
            returned: AtomicBool::new(false),
        }
    }
}

/// Run one round. A revoker thread is granted `theirs`, armed at the seam, and invokes `method` on
/// it. While it is held there, `take_back` runs on this thread: it must take the revoker's
/// capability away and leave this thread holding a capability to the same object, whose slot it
/// returns. Then the revoker goes on. Answers the premise (the revoker's table no longer named the
/// object while it was held), the revoker's answer, and whether this thread still holds its slot.
fn round(
    report: &'static Report,
    theirs: Capability,
    method: u64,
    take_back: impl FnOnce() -> u64,
) -> (bool, i64, bool) {
    delegation_pause::disarm();
    sched::spawn(move || {
        let slot = sched::grant(theirs).expect("the revoker could not be granted its capability");
        report.tid.store(sched::current(), Ordering::SeqCst);
        delegation_pause::arm(sched::current());
        let answer = call(slot, method);
        report
            .answer
            .store(answer.unwrap_or_else(|e| e as i64) as u64, Ordering::SeqCst);
        report.returned.store(true, Ordering::SeqCst);
        let _ = sched::delete_current_capability(slot);
    })
    .expect("no revoker thread");

    assert!(
        super::wait_for(delegation_pause::is_parked),
        "the revoker never reached the seam inside its REVOKE",
    );
    let mine = take_back();
    let premise = !holds(report.tid.load(Ordering::SeqCst), *theirs.object());
    delegation_pause::release();
    assert!(
        super::wait_for(|| report.returned.load(Ordering::SeqCst)),
        "the revoker never returned after the seam released it",
    );
    let kept = sched::current_capability(mine).is_ok_and(|c| *c.object() == *theirs.object());
    let _ = sched::delete_current_capability(mine);
    (premise, report.answer.load(Ordering::SeqCst) as i64, kept)
}

/// **A `DeviceFrame::REVOKE` whose own capability was taken back before its sweep must not take the
/// device from the holder that took it back.** The revoker and this thread both hold the device
/// frame. While the revoker is held after its rights check, this thread takes the device back from
/// everyone else, the revoker included. Let go, the revoker's take-back must answer
/// `NotPermitted`, and this thread must still hold the device.
///
/// Falsification: replayable `system_tests/falsifications/user.revoke_authority_window_tests.a_device_revoke_whose_capability_was_taken_back_takes_nothing.patch`
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/revoke-rechecks-its-capability.
#[test_case]
fn a_device_revoke_whose_capability_was_taken_back_takes_nothing() {
    static REPORT: Report = Report::new();
    let region = crate::memory_region::create(2).expect("no region");
    let phys = crate::memory_region::retype_page(region).expect("no page to name as a device");
    let device = crate::capability_object::device_frame_capability(phys.get(), Rights::ALL);
    let mine = sched::grant(device).expect("this thread could not be granted the device");

    let (premise, answer, kept) = round(&REPORT, device, moho_abi::page_frame::REVOKE, || {
        crate::revoke::revoke_device_from_others(phys.get(), core::num::NonZeroU64::MIN, None)
            .expect("an unchecked take-back refused");
        mine
    });

    assert!(
        premise,
        "the take-back did not reach the revoker's own table, so this test's premise is false",
    );
    assert!(
        kept,
        "a DeviceFrame::REVOKE ran on a capability taken back after its rights check and deleted \
         the device from the holder that took it back: the sweep trusted the copy read at entry",
    );
    assert_eq!(
        answer,
        Error::NotPermitted as i64,
        "a DeviceFrame::REVOKE whose own capability was gone before its sweep did not answer \
         NotPermitted",
    );
    crate::memory_region::destroy(region);
}

/// **A `PageFrame::REVOKE` whose own capability was revoked before its sweep must not delete a
/// capability minted afterwards.** While the revoker is held, this thread revokes the run (the
/// revoker's capability goes with it) and then holds a fresh capability to the same run, as a
/// later owner of the pages would. Let go, the revoker must answer `NotPermitted`, and the fresh
/// capability must survive.
///
/// Falsification: replayable `system_tests/falsifications/user.revoke_authority_window_tests.a_frame_revoke_whose_capability_was_revoked_spares_a_later_holder.patch`
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/revoke-rechecks-its-capability.
#[test_case]
fn a_frame_revoke_whose_capability_was_revoked_spares_a_later_holder() {
    static REPORT: Report = Report::new();
    let region = crate::memory_region::create(2).expect("no region");
    let phys = crate::memory_region::retype_page(region).expect("no page");
    let frame = crate::capability_object::page_frame_run_capability(
        phys.get(),
        crate::capability_object::page_frame_run_len(1),
        Rights::ALL,
    );

    let (premise, answer, kept) = round(&REPORT, frame, moho_abi::page_frame::REVOKE, || {
        crate::revoke::revoke_page_frame(phys.get());
        sched::grant(frame).expect("this thread could not be granted the frame afresh")
    });

    assert!(
        premise,
        "the revoke did not reach the revoker's own table, so this test's premise is false",
    );
    assert!(
        kept,
        "a PageFrame::REVOKE ran on a capability revoked after its rights check and deleted a \
         capability minted afterwards: the sweep trusted the copy read at entry",
    );
    assert_eq!(
        answer,
        Error::NotPermitted as i64,
        "a PageFrame::REVOKE whose own capability was revoked before its sweep did not answer \
         NotPermitted",
    );
    crate::memory_region::destroy(region);
}

/// **A `PortRange::REVOKE` whose own capability was taken back before its sweep must not take the
/// range from the holder that took it back.** The `DeviceFrame` test's twin for the x86_64-only
/// object. The range (`0x1000`, past the legacy device ports) is the one the port tests use for
/// harmlessness, and no thread here executes `in` or `out`.
///
/// Falsification: replayable `system_tests/falsifications/user.revoke_authority_window_tests.a_port_revoke_whose_capability_was_taken_back_takes_nothing.patch`
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/revoke-rechecks-its-capability.
#[cfg(target_arch = "x86_64")]
#[test_case]
fn a_port_revoke_whose_capability_was_taken_back_takes_nothing() {
    const BASE: u16 = 0x1000;
    const COUNT: u16 = 8;
    static REPORT: Report = Report::new();
    let ports = crate::capability_object::port_range_capability(BASE, COUNT, Rights::GRANT);
    let mine = sched::grant(ports).expect("this thread could not be granted the range");

    let (premise, answer, kept) = round(&REPORT, ports, moho_abi::port_range::REVOKE, || {
        crate::revoke::revoke_port_range_from_others(BASE, COUNT, None)
            .expect("an unchecked take-back refused");
        mine
    });

    assert!(
        premise,
        "the take-back did not reach the revoker's own table, so this test's premise is false",
    );
    assert!(
        kept,
        "a PortRange::REVOKE ran on a capability taken back after its rights check and deleted the \
         range from the holder that took it back",
    );
    assert_eq!(
        answer,
        Error::NotPermitted as i64,
        "a PortRange::REVOKE whose own capability was gone before its sweep did not answer \
         NotPermitted",
    );
}
