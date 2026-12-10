//! A wait the system tests share, kept outside any one test module.
//!
//! Name: provisional (milestone 872's lane, 2026-10-11 UTC; §281 (the kernel's user-mode file
//! splits into child modules of `user`)).

#[cfg(any(test, feature = "system_tests"))]
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))] // the system tests call it; a unit-test boot on some ISAs does not
/// Spin the scheduler until `done()`, or give up after about 2 s of wall clock. Returns whether it
/// happened.
///
/// Time-based, not a yield count (§28 (SMP placement)): on an idle core a yield returns at once, so a
/// count elapses in no real time. Two seconds lets other cores finish and stays far under the 60 s
/// hang watchdog. Here rather than in `user::tests`, which not every target compiles. See
/// nifeos/record:notes/hvf-leg.md.
///
/// # BUGS
/// - The deadline is the counter's, and under TCG the counter follows the host's clock. On an
///   oversubscribed host a vCPU can be descheduled for most of the two seconds, so a wait gives up on
///   work that was runnable and finishes later. On 2026-12-10 (UTC), 120 x86_64 guests at once
///   (load average about 190 on 80 cores) failed `a_dead_user_thread_frees_its_whole_address_space`
///   in 188 of 600 boots this way, and a budget of ticks on every core alone still failed 53 of 600.
///   That test now waits on the reap and on the subject's state. The other callers have the same
///   exposure and want the same treatment, one at a time: a wait on the property, failing early
///   only from a state that cannot reach it (nifeos/record:notes/load-sensitive-assertions.md).
pub fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    let deadline = crate::arch::timer::now() + 2 * crate::arch::timer::frequency();
    while crate::arch::timer::now() < deadline {
        if done() {
            return true;
        }
        crate::sched::yield_now();
    }
    done()
}
