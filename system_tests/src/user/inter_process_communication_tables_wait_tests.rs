//! How long a core waits for `IPC_TABLES` while every other core takes and releases it in a loop:
//! the pattern in which the seeded system call driver's conductor, polling the scheduler on one
//! core, kept another core's `schedule` waiting up to 170 ms. `IPC_TABLES` is a ticket lock
//! (`sync::InterruptSafeTicketLock`), so a waiter waits for at most the cores that asked before it.
//! See `crates/ticket_lock` and kernel/src/sync.rs.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::sched;

/// How many timed acquisitions the measuring core makes.
const SAMPLES: usize = 4096;

/// Each timed acquisition's wait, in counter ticks.
static WAITS: [AtomicU64; SAMPLES] = [const { AtomicU64::new(0) }; SAMPLES];
/// Each timed acquisition's overtakes: how many times another core took the lock between the
/// measuring core joining the line and holding the lock itself.
static OVERTAKES: [AtomicU64; SAMPLES] = [const { AtomicU64::new(0) }; SAMPLES];
/// Every contending core's acquisitions, counted inside the lock.
static ACQUISITIONS: AtomicU64 = AtomicU64::new(0);
/// Tells the contending threads to finish.
static STOP: AtomicBool = AtomicBool::new(false);
/// How many contending threads have started, and how many have finished.
static STARTED: AtomicU32 = AtomicU32::new(0);
static FINISHED: AtomicU32 = AtomicU32::new(0);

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

/// The `rank`-th smallest of `samples` (0-based), found by bisecting on the value, so no copy of
/// the samples needs a stack big enough to sort them.
fn order_statistic(samples: &[AtomicU64], rank: usize) -> u64 {
    let (mut low, mut high) = (0u64, u64::MAX);
    while low < high {
        let middle = low + (high - low) / 2;
        let at_or_below = samples
            .iter()
            .filter(|s| s.load(Ordering::Relaxed) <= middle)
            .count();
        if at_or_below > rank {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// Counter ticks to microseconds, for the report line.
fn microseconds(ticks: u64) -> u64 {
    ticks.saturating_mul(1_000_000) / crate::arch::timer::frequency()
}

/// **A core waiting for `IPC_TABLES` is overtaken at most once by each other core.** Every other
/// online core runs a thread that takes `IPC_TABLES`, holds it for about two microseconds and
/// takes it again at once, for the whole test. This core then takes it [`SAMPLES`] times and
/// counts, each time, how often the others took it while this core waited.
///
/// A ticket lock lets each other core in at most once ahead of a waiter (it may already hold a
/// ticket), so no wait is overtaken more times than there are contending cores. The count starts
/// once the waiter holds its ticket, in the seam's `queued`; counted from before the call, it also
/// held the takers that entered while a timer interrupt or the host held this core up on its way
/// to the draw, up to twice the bound under TCG. A test-and-set lock lets a releasing core retake
/// the lock before the waiter, and on a loaded KVM host overtakes then run to the thousands. On an idle host, and under TCG, a
/// test-and-set lock often passes too, so the replay needs load (the falsification says how much).
/// The longest and median wait and the contending cores' acquisitions per millisecond are printed
/// on an `ipc-tables-wait:` line.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/ipc-tables-ticket-lock.
///
/// Falsification: replayable `system_tests/falsifications/user.inter_process_communication_tables_wait_tests.a_waiter_for_the_tables_lock_is_overtaken_at_most_once_per_core.patch`
#[test_case]
fn a_waiter_for_the_tables_lock_is_overtaken_at_most_once_per_core() {
    let here = crate::cpu::id();
    let others: u32 = crate::smp::online_cpus().filter(|&c| c != here).count() as u32;
    if others == 0 {
        crate::testing::skip!("one core online: nothing to contend with");
    }
    STOP.store(false, Ordering::SeqCst);
    STARTED.store(0, Ordering::SeqCst);
    FINISHED.store(0, Ordering::SeqCst);
    ACQUISITIONS.store(0, Ordering::SeqCst);

    let hold = crate::arch::timer::frequency() / 500_000;
    for core in crate::smp::online_cpus().filter(|&c| c != here) {
        sched::spawn_on(core, move || {
            STARTED.fetch_add(1, Ordering::SeqCst);
            while !STOP.load(Ordering::Relaxed) {
                sched::with_inter_process_communication_tables_held(
                    || (),
                    || {
                        ACQUISITIONS.fetch_add(1, Ordering::Relaxed);
                        crate::arch::timer::spin_for(hold);
                    },
                );
            }
            FINISHED.fetch_add(1, Ordering::SeqCst);
        })
        .expect("spawn_on failed");
    }
    assert!(
        wait_seconds(5, || STARTED.load(Ordering::SeqCst) == others),
        "the contending threads did not all start"
    );

    let started_at = crate::arch::timer::now();
    let acquired_before = ACQUISITIONS.load(Ordering::Relaxed);
    for (wait, overtakes) in WAITS.iter().zip(&OVERTAKES) {
        let (waited, before, after) = sched::with_inter_process_communication_tables_held(
            || ACQUISITIONS.load(Ordering::Relaxed),
            || ACQUISITIONS.load(Ordering::Relaxed),
        );
        wait.store(waited, Ordering::Relaxed);
        overtakes.store(after - before, Ordering::Relaxed);
    }
    let elapsed = crate::arch::timer::now() - started_at;
    let contended = ACQUISITIONS.load(Ordering::Relaxed) - acquired_before;

    STOP.store(true, Ordering::SeqCst);
    assert!(
        wait_seconds(5, || FINISHED.load(Ordering::SeqCst) == others),
        "the contending threads did not finish"
    );

    let longest = order_statistic(&WAITS, SAMPLES - 1);
    let median = order_statistic(&WAITS, SAMPLES / 2);
    let most_overtakes = order_statistic(&OVERTAKES, SAMPLES - 1);
    let bound = u64::from(others);
    let over_bound = OVERTAKES
        .iter()
        .filter(|o| o.load(Ordering::Relaxed) > bound)
        .count();
    crate::println!(
        "ipc-tables-wait: cores={} samples={SAMPLES} longest_us={} median_us={} \
         most_overtakes={most_overtakes} over_bound={over_bound} \
         contended_per_ms={}",
        others + 1,
        microseconds(longest),
        microseconds(median),
        contended.saturating_mul(crate::arch::timer::frequency() / 1000) / elapsed.max(1),
    );
    assert!(
        over_bound == 0,
        "{over_bound} of {SAMPLES} waits for IPC_TABLES were overtaken more than {bound} times \
         ({others} other cores contending; the most was {most_overtakes}); a ticket lock allows \
         each other core in once"
    );
}
