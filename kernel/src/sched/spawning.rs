//! Spawning a kernel thread: [`spawn`], [`spawn_on`] a named core, and [`spawn_with_quota`]. See
//! nifeos/record:notes/scheduler.md ("Placement").
//!
//! The other end of a thread's life (`exit`, `exit_thread`, `fault` and the departure they share)
//! is in `sched.rs`, because `system_call::dispatch` reaches it and `script/fastpath-footprint`
//! measures it as part of `system_call_entry`.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use super::*;

#[must_use = "a remote placement owes a reschedule SGI once IPC_TABLES is released, or the thread \
              sits in an inbox nothing drains"]
/// Spawn a thread running `f` and place it on core `target`, the cross-core placement primitive.
///
/// A remote target is handed the thread through its inbox and then poked with the reschedule SGI,
/// once `IPC_TABLES` is released. Returns the new thread's id, or `None` if the thread table or the
/// kernel budget is full.
///
/// Takes `IPC_TABLES`, and sends the SGI after releasing it.
pub fn spawn_on<F: FnOnce() + Send + 'static>(target: usize, f: F) -> Option<ThreadId> {
    let (id, remote) = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut()?;
        // Built on its own TCB page rather than moved there: a `Thread` carried by value put this
        // generic function's frame over the 4096-byte guard page.
        let id = sched.threads.insert_in_place(|tid, dst| {
            // SAFETY: `dst` is the fresh, exclusively-ours TCB page `insert_in_place` claimed; it
            // is aligned for `Thread` and holds no live one, so `write` drops nothing.
            unsafe { Thread::spawn_into(f, tid, dst) }
        })?;
        // Recorded here rather than in `place_on`, which is also the wake path: one store per
        // creation instead of one per wake on the IPC fastpath.
        if let Some(t) = sched.threads.get_mut(id) {
            t.placement = target as u8;
        }
        // Decided once, here, with interrupts masked, and carried out as a value: re-deriving it
        // from `target != cpu::id()` below races a steal onto another core (see `place_on`).
        let remote = place_on(target, take_token(sched, id));
        (id, remote)
    }; // IPC_TABLES released here, before the SGI, so the target's schedule() can take it

    if let Some(target) = remote {
        // Poke the target: its handler drains the inbox we just pushed to and reschedules.
        crate::arch::interrupt_controller::send_reschedule(target);
    }
    Some(id)
}

/// Spawn a thread running `f` on the lighter of two randomly sampled online cores (§28 (SMP
/// placement)), carried there by [`spawn_on`]. Returns its id, or `None` if the table or the kernel
/// budget is full.
pub fn spawn<F: FnOnce() + Send + 'static>(f: F) -> Option<ThreadId> {
    spawn_on(pick_spawn_target(), f)
}

/// **Lend the current kernel thread a borrowed copy of an owner's space** for a coverage dump,
/// without taking the registry entry on reap. Models [`adopt_address_space`], which gives the
/// thread a space the registry newly owns. Name provisional.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
#[cfg(feature = "coverage")]
pub(crate) fn adopt_borrowed_address_space(bound: crate::user::BoundSpace) {
    let current = current_thread_id();
    {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        let thread = sched.threads.get_mut(current).expect("no current thread");
        thread.space = Some(bound);
        thread.releases_space_on_reap = false;
    }
    bound.publish_current_cpu(crate::cpu::id() as u64);

    // SAFETY: the registry drops the space when its owner is reaped, and does not count this
    // borrower, so the owner must not end while this thread runs. `dump_live_programs` upholds
    // that: it suspends the owner and then skips the target when a suspension was refused or when
    // `thread_has_finished` holds for the target's thread (for a process, for every member), and
    // spawns this thread only for a target that passed that check.
    unsafe { crate::arch::mmu::switch_user_root(bound.ttbr0()) };
}

/// **Start a kernel thread that enters the instrumented program `space` at `entry` on `user_sp`
/// with `args`**, borrowing the space until it exits. Name provisional.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
#[cfg(feature = "coverage")]
pub(crate) fn spawn_dump_thread(
    space: u64,
    entry: u64,
    user_sp: u64,
    args: [u64; 4],
) -> Option<ThreadId> {
    crate::sched::spawn(move || {
        let Some(bound) = crate::user::bound_space_copy(space) else {
            return;
        };
        adopt_borrowed_address_space(bound);
        // The grant is only for the dump thread, only under `coverage`, and only for port 0xe9:
        // the ring-3 dump writes its framed profile stream there.
        #[cfg(all(feature = "coverage", target_arch = "x86_64"))]
        {
            let mut guard = IPC_TABLES.lock();
            let current = current_thread_id();
            if let Some(t) = guard
                .as_mut()
                .and_then(|sched| sched.threads.get_mut(current))
            {
                t.port_range_grant = Some((coverage_wire::X86_64_COVERAGE_PORT, 1));
                crate::arch::segments::set_port_range_grant(Some((
                    coverage_wire::X86_64_COVERAGE_PORT,
                    1,
                )));
            }
        }
        crate::user::enter_at_on_current(entry, user_sp, args)
    })
}

/// Spawn a thread running `f` against a quota: at most `budget` of these may be alive at once.
///
/// Reserving a slot is an atomic decrement; the slot rides in the `Thread` as a [`QuotaToken`] and
/// comes back when the thread is reaped. Returns `None` if the budget is exhausted or the kernel is
/// out of memory, which the caller need not tell apart: either way it must degrade, not panic.
///
/// No caller: a userspace process spawns out of its own untyped budget, which is its quota. Kept as
/// the bound for kernel threads, allowed unconditionally (§38 (a suppression is scoped to an item
/// and carries a reason), disposition 3). See nifeos/record:notes/quotas.md.
#[allow(dead_code)]
pub fn spawn_with_quota<F: FnOnce() + Send + 'static>(
    budget: &'static AtomicU32,
    f: F,
) -> Option<ThreadId> {
    // Decrement only if there is a slot, so the count never dips below zero.
    let mut remaining = budget.load(Ordering::Relaxed);
    loop {
        if remaining == 0 {
            return None;
        }
        match budget.compare_exchange_weak(
            remaining,
            remaining - 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(actual) => remaining = actual,
        }
    }

    // The reserved slot is held by this token from here on, so every early return below hands it
    // back by dropping it, and a thread that is built carries it until it is reaped.
    let token = QuotaToken::new(budget);

    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut()?;
    // Built in place on its TCB page, as `spawn_on` does.
    let id = sched.threads.insert_in_place(|tid, dst| {
        // SAFETY: `dst` is the fresh, exclusively-ours TCB page `insert_in_place` claimed.
        unsafe { Thread::spawn_into(f, tid, dst) }
    })?;
    // `insert_in_place` just returned this id, so the thread is there.
    if let Some(t) = sched.threads.get_mut(id) {
        t.quota = Some(token); // returned to `budget` when the thread is reaped
    }
    let token = take_token(sched, id);
    // This core's queue: IPC_TABLES held, interrupts masked.
    cpu::current().with_runq(|q| q.push_back(token));
    Some(id)
}

/// Hold off an armed kill while the current kernel thread builds a user address space.
///
/// `schedule` ends a killed thread wherever it finds it running, and a spawn closure holds the
/// space it is loading as a local until [`adopt_address_space`] gives it to the registry, so a kill
/// in between would lose the image and its page tables for the boot. Pair it with [`allow_kill`]
/// right after the space is adopted; nothing in between may block. See nifeos/record:notes/frames.md.
///
/// Name: provisional (lane/frame-ledger-overrun, 2026-10-22 UTC).
pub fn defer_kill() {
    set_kill_deferred(true);
}

/// **End [`defer_kill`]'s window**, and die here if a kill arrived during it. The space is the
/// thread's now, so the reaper frees it like any other corpse's.
///
/// Name: provisional (lane/frame-ledger-overrun, 2026-10-22 UTC).
pub fn allow_kill() {
    if set_kill_deferred(false) {
        yield_now(); // `schedule` carries the kill out and does not return
    }
}

/// Set the current thread's deferral; returns whether a kill is armed on it.
fn set_kill_deferred(on: bool) -> bool {
    let current = current_thread_id();
    let mut guard = IPC_TABLES.lock();
    let t = guard
        .as_mut()
        .and_then(|sched| sched.threads.get_mut(current))
        .expect("no current thread");
    t.kill_deferred = on;
    t.killed
}
