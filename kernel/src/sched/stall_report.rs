//! **The stall report**: a core that has held a runnable thread for [`LIMIT_MILLISECONDS`] without
//! running it prints the scheduler dump, in every build, release images included. It reports and
//! never recovers: §133 (whether an idle core should drain its own inbox before parking) declined a
//! rescue so the failure stays loud. Milestone 1192 (a lost reschedule in a release image reports
//! itself) holds the threshold's measurement and margin.
//!
//! Each core watches itself from its own tick, so every word here has one writer. Two conditions
//! count, each timed from the tick that first saw it: its inbox holds a thread and the core has
//! adopted nothing since (a lost reschedule; an idle core's `wfi` still wakes on its timer), or its
//! run queue holds one and the core has switched nothing (preemption not landing). A core wedged
//! with interrupts masked does not tick; milestone 593 (a wedged kernel resets itself) covers it.
//!
//! Nothing sits on the placement, wake or switch paths: the conditions read mirrors those paths
//! keep (`PerCpu::runq_len`, `inbox_len`, `switches`, `adopted`). A healthy tick costs four
//! relaxed loads and four stores to this core's own line, about thirty instructions in a release
//! build; the counter is read only while a condition holds.
//!
//! Name: provisional, as are `tick` and `LIMIT_MILLISECONDS`.

use core::sync::atomic::AtomicBool;

use super::*;

/// How long a thread may wait runnable on a core that makes no scheduling progress before the core
/// reports it. Milestone 1192's block has the longest healthy wait measured on each architecture
/// under emulation; this is that with its margin.
pub(crate) const LIMIT_MILLISECONDS: u64 = 10_000;

/// One core's view of itself at its last tick. Owner-written; read only by the owner.
///
/// A line of its own, the size `PerCpu` is held to, because every core writes its own on every
/// tick and four 32-byte watches would otherwise share one.
#[repr(align(128))]
struct Watch {
    /// `PerCpu::adopted` at the last tick.
    adopted: AtomicU64,
    /// `PerCpu::switches` at the last tick.
    switches: AtomicU64,
    /// The counter reading when the inbox was first seen held with no adoption since, or 0.
    inbox_since: AtomicU64,
    /// The counter reading when the run queue was first seen held with no switch since, or 0.
    queue_since: AtomicU64,
}

/// One [`Watch`] per core, beside `PerCpu` rather than in it, which is held to 128 bytes.
static WATCHES: [Watch; cpu::MAXIMUM_CPUS] = [const {
    Watch {
        adopted: AtomicU64::new(0),
        switches: AtomicU64::new(0),
        inbox_since: AtomicU64::new(0),
        queue_since: AtomicU64::new(0),
    }
}; cpu::MAXIMUM_CPUS];

/// Set by the first report, so one stall prints one dump even when every core sees its own.
static REPORTED: AtomicBool = AtomicBool::new(false);

/// What a core saw, for the report's first line.
#[derive(Clone, Copy)]
enum Stall {
    Inbox,
    RunQueue,
}

/// **Check this core for a runnable thread it has not run**, and report one held past the limit.
///
/// Context: interrupt context, from [`on_tick`], on the owning core.
#[inline(never)]
pub(super) fn tick() {
    let id = cpu::id();
    let here = cpu::of(id);
    let watch = &WATCHES[id];

    let adopted = here.adopted();
    let inbox_stuck = here.inbox_len() > 0 && adopted == watch.adopted.load(Ordering::Relaxed);
    watch.adopted.store(adopted, Ordering::Relaxed);

    let switches = here.switches.load(Ordering::Relaxed);
    let queue_stuck = here.runq_len() > 0 && switches == watch.switches.load(Ordering::Relaxed);
    watch.switches.store(switches, Ordering::Relaxed);

    if !inbox_stuck && !queue_stuck {
        watch.inbox_since.store(0, Ordering::Relaxed);
        watch.queue_since.store(0, Ordering::Relaxed);
        return;
    }
    let now = crate::arch::timer::now();
    let waited = |since: &AtomicU64, stuck: bool| -> u64 {
        if !stuck {
            since.store(0, Ordering::Relaxed);
            return 0;
        }
        match since.load(Ordering::Relaxed) {
            // A counter that reads 0 is taken one count late; it costs nothing measurable.
            0 => {
                since.store(now.max(1), Ordering::Relaxed);
                0
            }
            start => now.saturating_sub(start),
        }
    };
    let inbox = waited(&watch.inbox_since, inbox_stuck);
    let queue = waited(&watch.queue_since, queue_stuck);
    let limit = crate::arch::timer::frequency() / 1000 * LIMIT_MILLISECONDS;
    let stall = if inbox >= limit {
        Stall::Inbox
    } else if queue >= limit {
        Stall::RunQueue
    } else {
        return;
    };
    if REPORTED.swap(true, Ordering::Relaxed) {
        return;
    }
    report(id, stall);
}

/// Print the report and the dump. Once per boot.
#[cold]
#[inline(never)]
fn report(id: usize, stall: Stall) {
    crate::println!();
    match stall {
        Stall::Inbox => {
            crate::println!(
                "STALL: core {id}'s inbox has held a thread for {LIMIT_MILLISECONDS} ms and the \
                 core has adopted nothing: a reschedule to core {id} was lost. Each stranded \
                 thread and the core that placed it follow, then the thread dump."
            );
            name_stranded(id);
        }
        Stall::RunQueue => crate::println!(
            "STALL: core {id}'s run queue has held a thread for {LIMIT_MILLISECONDS} ms and the \
             core has switched nothing: its preemption is not landing. The thread dump follows."
        ),
    }
    dump_threads();
}

/// Print each thread in core `id`'s inbox and the core that placed it there, which owed the
/// reschedule. The trace ring's `PlaceRemote` record of it has long since wrapped.
///
/// Context: takes `IPC_TABLES`, then core `id`'s inbox lock, `place_on`'s order.
fn name_stranded(id: usize) {
    let guard = IPC_TABLES.lock();
    if guard.is_none() {
        return;
    }
    let inbox = cpu::of(id).inbox.lock();
    for thread in inbox.iter() {
        // SAFETY: a queued thread is live, and IPC_TABLES (held) serializes every `Thread`.
        let t = unsafe { thread.as_ref() };
        crate::println!(
            "  stranded: tid={:#06x} placed by core {}",
            t.id,
            t.placed_by
        );
    }
}
