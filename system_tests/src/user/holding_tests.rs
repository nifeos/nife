//! `user::holding::Holding::release` waits for the cores its threads run on, not for the clock. See
//! nifeos/record:notes/load-sensitive-assertions.md.
//!
//! Name: provisional (lane/holding-release-cause).

use core::sync::atomic::{AtomicBool, Ordering};

use crate::sched;
use crate::testing::wait_on_every_core;
use crate::user::holding::Holding;

/// Set by the held thread once its core's interrupts are masked.
static MASKED: AtomicBool = AtomicBool::new(false);

/// **A holding comes back when the core its thread runs on stops for longer than two seconds.** The
/// thread masks its core's interrupts for three seconds of the counter, which is what a host that
/// stops running that vCPU looks like from inside, and then exits. Nothing leaked, so `release`
/// must not report a leak, as a deadline of two seconds of the counter does.
///
/// Name: provisional (lane/holding-release-cause).
///
/// Falsification: replayable `system_tests/falsifications/user.holding_tests.a_release_outlasts_a_core_that_stops_under_its_thread.patch`
#[test_case]
fn a_release_outlasts_a_core_that_stops_under_its_thread() {
    let here = crate::cpu::id();
    let Some(target) = crate::smp::online_cpus().find(|&c| c != here) else {
        crate::testing::skip!("one core online: no other core to stop");
    };
    MASKED.store(false, Ordering::SeqCst);
    let tid = sched::spawn_on(target, || {
        let was_enabled = crate::arch::interrupts::disable();
        MASKED.store(true, Ordering::SeqCst);
        crate::arch::timer::spin_for(3 * crate::arch::timer::frequency());
        crate::arch::interrupts::restore(was_enabled);
    })
    .expect("spawn_on failed");
    assert!(
        wait_on_every_core(|| MASKED.load(Ordering::SeqCst)).is_ok(),
        "the held thread never masked its interrupts on core {target}"
    );

    let mut held = Holding::new();
    held.add_thread(tid);
    held.release_or_fail("a thread whose core stopped for three seconds");
}
