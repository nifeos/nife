//! A core whose switch takes longer than a tick period still runs its threads: the tick that is
//! already pending when a thread is switched in does not switch it out again. See
//! `kernel/src/sched/preemption.rs` (`TICK_SEEN`) and nifeos/record:notes/scheduler/switch.md.
//!
//! The seeded system call driver met this as a budget expiry: two runnable kernel threads took
//! turns on one core for twenty seconds, each found by every tick at the same instruction, while
//! the core's switches waited on a contended `IPC_TABLES` with interrupts masked.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/teardown-lost-wake.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::sched;

/// What each of the two threads on the slowed core has counted.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Tells the two threads to finish.
static STOP: AtomicBool = AtomicBool::new(false);
/// How many of the two threads have finished.
static FINISHED: AtomicU32 = AtomicU32::new(0);

/// Each thread must count this far. A thread that runs for one tick period counts far past it.
const ENOUGH: u64 = 1000;

/// Wait for `cond`, yielding, for up to `seconds` of the counter. Returns whether it held.
fn wait_seconds(seconds: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = crate::arch::timer::now() + seconds * crate::arch::timer::frequency();
    while crate::arch::timer::now() < deadline {
        if cond() {
            return true;
        }
        sched::yield_now();
    }
    cond()
}

/// **A thread switched in with a tick already pending still runs.** Every switch on another core is
/// made to take three tick periods with interrupts masked (`sched::slow_every_switch_on`), so each
/// thread it switches in resumes with the next tick pending. Two threads that never yield count on
/// that core, and each must count to [`ENOUGH`] within two seconds. If the pending tick switched a
/// thread out before its first instruction, neither would count at all, while the core went on
/// taking ticks and switching.
///
/// The record names x86_64 alone: the held tick is taken before the thread's first instruction
/// only there, while the emulated aarch64 and riscv64 timers deliver it a period later. The test
/// still runs on every architecture; only the falsification is bounded to the leg where the
/// fixture exists.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/teardown-lost-wake.
///
/// Falsification: replayable `system_tests/falsifications/user.slow_switch_tests.a_thread_switched_in_with_a_tick_pending_still_runs.patch`
#[test_case]
fn a_thread_switched_in_with_a_tick_pending_still_runs() {
    let here = crate::cpu::id();
    let Some(target) = crate::smp::online_cpus().find(|&c| c != here) else {
        crate::testing::skip!("one core online: no other core to slow");
    };
    for c in &COUNTS {
        c.store(0, Ordering::SeqCst);
    }
    STOP.store(false, Ordering::SeqCst);
    FINISHED.store(0, Ordering::SeqCst);

    sched::slow_every_switch_on(Some(target));
    for count in &COUNTS {
        sched::spawn_on(target, move || {
            while !STOP.load(Ordering::Relaxed) {
                count.fetch_add(1, Ordering::Relaxed);
            }
            FINISHED.fetch_add(1, Ordering::SeqCst);
        })
        .expect("spawn_on failed");
    }
    let ran = wait_seconds(2, || {
        COUNTS.iter().all(|c| c.load(Ordering::Relaxed) >= ENOUGH)
    });
    let counts = [
        COUNTS[0].load(Ordering::Relaxed),
        COUNTS[1].load(Ordering::Relaxed),
    ];

    // Undo the seam before stopping the threads, so they can reach their ends either way.
    sched::slow_every_switch_on(None);
    STOP.store(true, Ordering::SeqCst);
    assert!(
        wait_seconds(2, || FINISHED.load(Ordering::SeqCst) == 2),
        "the two threads on core {target} did not finish once the seam was off"
    );
    assert!(
        ran,
        "two threads on core {target}, whose every switch took three tick periods, counted \
         {counts:?} in two seconds; each should pass {ENOUGH}"
    );
}
