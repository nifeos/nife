//! Region reaping: what a region's destruction does to every thread, rendezvous, notification and
//! timer it pinned, `reclaim_region`, and the supervised reap and survey built on them (§271 part
//! 3). See nifeos/record:notes/region-reaping.md.
//!
//! Name: provisional (milestone 840's lane, 2026-10-11 UTC; §271 (the scheduler file splits into
//! submodules of `sched`)).

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;

/// What the refuse phase of [`reap_region_objects`] decides about one resident thread. See
/// nifeos/record:notes/region-reaping.md ("The verdict on one resident").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RegionReap {
    /// Free its pages: it can never run again and no core is standing on its stack.
    Reap,
    /// It can still be scheduled. Refuse, and arm DECISIONS §16's kill so the owner's retry
    /// reclaims a runaway rather than being told to wait forever.
    RefuseAndArm,
    /// It is dead but has not left its own kernel stack yet. Refuse, and arm **nothing**: there is
    /// nothing left to doom, and the condition clears on its own one context switch from now.
    RefuseStanding,
    /// It is `Blocked`, and an armed kill would never reach it: unlink it from whatever queue holds
    /// it, sweep the `Reply` capabilities that name it, and write it to `Finished` without letting
    /// it run again ([`finish_blocked_resident`]). Named for what the pass does, because
    /// [`RegionReap::RefuseAndArm`] is not enough for a `Blocked` thread and nothing at the arm
    /// shows that.
    FinishInPlace,
}

/// The refuse phase's rule for one resident.
///
/// `state` is the thread's run state. `standing` is `handshake.on_cpu` or'd with
/// [`being_reaped`](crate::thread::Thread::being_reaped): a core is standing on the thread's kernel
/// stack, or the reaper is freeing it outside `IPC_TABLES`. `state` says whether the thread can run
/// again and `standing` whether freeing it would unmap a stack in use; they are different
/// questions. Returns the verdict; the table and the reasons are in notes/region-reaping.md ("The
/// verdict on one resident"), and the stack fault behind `standing` in
/// nifeos/record:notes/stack/kernel-stack-freed-under-its-owner.md.
pub(super) fn region_reap_verdict(state: State, standing: bool) -> RegionReap {
    if matches!(state, State::Ready | State::Running) {
        RegionReap::RefuseAndArm
    } else if state == State::Blocked && !standing {
        // An armed kill is spent only for a `Running` thread, which this one never becomes.
        RegionReap::FinishInPlace
    } else if standing {
        // Includes a `Blocked` thread still on its core: it is mid-switch-out, its saved context
        // is stale, and ending it would free the stack that core stands on.
        RegionReap::RefuseStanding
    } else {
        RegionReap::Reap
    }
}

/// End one permanently blocked resident of a region being destroyed: unlink it from whatever queue
/// holds it, delete every outstanding `Reply` capability that names it, drop the capability it had
/// staged to send, and write it to `Finished` without waking it.
///
/// `tid` must be `Blocked` with its wait recorded in `handshake.wait_on`. Waking it would let
/// it run on in a region being destroyed. See nifeos/record:notes/region-reaping.md ("Ending a blocked
/// resident") and nifeos/record:notes/blocked-thread-teardown.md.
///
/// The caller holds `IPC_TABLES`.
pub(super) fn finish_blocked_resident(sched: &mut IpcTables, tid: ThreadId) {
    debug_assert!(
        sched
            .threads
            .get(tid)
            .is_none_or(|t| t.handshake.wait_on.is_some()),
        "a Blocked thread with no recorded wait: some block site wrote the state by hand",
    );

    // Unlink. `wait_on` names the object; the pointer identifies the thread on its queue.
    match sched.threads.get(tid).and_then(|t| t.handshake.wait_on) {
        Some(Wait::Rendezvous(ep, _role)) => {
            let ptr = thread_control_block_ptr(sched, tid);
            if let Some(rendezvous) = rendezvous_of(sched, ep) {
                // `ptr` is only compared. The token goes home to the thread, to be freed with it.
                for token in [
                    rendezvous.remove_sender(ptr),
                    rendezvous.remove_receiver(ptr),
                ]
                .into_iter()
                .flatten()
                {
                    hold_token(token);
                }
            }
        }
        // Linked on the notification's queue, whose page may outlive this region.
        Some(Wait::Notification(id)) => {
            let ptr = thread_control_block_ptr(sched, tid);
            if let Some(page) = notification_of(sched, id)
                && let Some(token) = page.state.remove_waiter(ptr)
            {
                hold_token(token);
            }
        }
        // On the address wait table under its key, where a later `WAKE` would walk a freed TCB.
        Some(Wait::Address(key)) => {
            let ptr = thread_control_block_ptr(sched, tid);
            if let Some(token) = sched.address_waits.remove(key, ptr) {
                hold_token(token);
            }
        }
        // A suspended thread (§300 (the paused state, a TCB verb, silent)) is on no queue and
        // already holds its token.
        Some(Wait::Resume) | None => {}
    }

    // The victim is never woken, but a `Reply` outliving it would go stale only on its next
    // use, through a slot generation `ipc_reply` cannot see.
    delete_reply_capabilities_naming(sched, tid);

    // `killed` marks a thread this teardown doomed. `wait_on` is cleared because a hang dump reads
    // `Some` as still waiting.
    if let Some(t) = sched.threads.get_mut(tid) {
        t.killed = true;
        t.handshake.state = State::Finished;
        t.handshake.wait_on = None;
        // A delegation staged for the rendezvous it waited on would otherwise go with its death
        // message to its supervisor ([`process::report_if_supervised`]).
        t.outgoing_capability = None;
    }
}

/// The first live entry of `table` at slot `from` or later that satisfies `doomed`, as its slot and
/// key, or `None`.
///
/// A sweep that must act on each victim with scheduler state in hand (waking its waiters) cannot
/// hold a borrow of the table across the action, so it asks for one victim at a time. Rescanning
/// from slot 0 each time is quadratic in the table. Resuming at `slot + 1` is linear and loses
/// nothing: a slot below the cursor was either examined and kept, or removed, and a removal never
/// moves another entry to a lower slot. The caller resumes at the slot *after* the victim, so an
/// adjacent victim is the next one found.
pub(super) fn next_slot_in<T, const N: usize>(
    table: &generational_table::Table<T, N>,
    from: usize,
    doomed: impl Fn(&T) -> bool,
) -> Option<(usize, generational_table::Key<T>)> {
    table
        .iter_from_slot_index(from)
        .find(|&(_, _, entry)| doomed(entry))
        .map(|(slot, key, _)| (slot, key))
}

/// Tear down every kernel object whose backing page lies in `[base, end)`, so
/// `memory_region::destroy` can reclaim the region (§16 (object revocation)).
///
/// Removes the region's rendezvous, notifications, timers and processes on every pass and ends each
/// `Blocked` resident in place. `Err`, with the region still pinned, if a resident can still run
/// (its kill is armed) or stands on its kernel stack, or a member of one of its processes elsewhere
/// does; otherwise every resident is removed. A refused pass removes no thread and keeps each corpse's
/// report and supervision, but what it did first stays done: those objects are gone and their waiters
/// aborted, each process is ended and its embryos detached, blocked residents and members are
/// finished, and kills are armed. See
/// nifeos/record:notes/region-reaping.md ("The phases of `reap_region_objects`").
///
/// Takes `IPC_TABLES`, so it must run outside any teardown `Drop`.
///
/// `collecting` is `Some((ep, tid))` for a supervised reap of `tid` through `ep`, of a `region`
/// still open. The pass then refuses, before it changes anything, unless every thread it would
/// touch is one [`collect_takes`] takes ([`collect_refuses`]) and the region has no child and no
/// run in flight; only then does it close the region ([`closes_after_checks`]). So a refused `REAP`
/// leaves the region open and every object in it as it was, and a `REAP` never ends a thread that
/// could still run. Without `collecting`, the caller has closed `region` already.
pub(super) fn reap_region_objects(
    region: u64,
    base: PhysicalMemoryAddress,
    end: PhysicalMemoryAddress,
    collecting: Option<(RendezvousId, ThreadId)>,
) -> Result<(), ()> {
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        record_refusal(ReclaimRefusal::NoScheduler);
        return Err(());
    };
    if let Some((ep, tid)) = collecting
        && !closes_region_for_collect(sched, region, base, end, ep, tid)
    {
        return Err(());
    }
    // A TCB sits at the start of its page, so the thread pointer translated back is its page.
    let page_of = |t: &Thread| {
        crate::arch::mmu::virt_to_phys(VirtualCpuAddress::new(t as *const Thread as u64))
    };

    // Rendezvous phase, first and refusal or not: draining a rendezvous wakes its waiters, which
    // lets a resident parked in `RECEIVE` here become schedulable and spend its kill. Every phase
    // that removes rescans for one victim at a time, because a list of victims would be a scratch
    // array on one of the kernel's deepest frames (nifeos/record:notes/stack-high-water.md).
    let mut cursor = 0;
    while let Some((slot, name)) = next_slot_in(
        &sched.rendezvous_table,
        cursor,
        |entry: &RendezvousPageAddress| {
            (base..end).contains(&PhysicalMemoryAddress::new(entry.address()))
        },
    ) {
        cursor = slot + 1;

        // Wake inside the drain, not from a list. `drain_waiters` pops each entry before calling
        // back, so its intrusive link is free for `wake`, and `rendezvous_of` returns a `'static`
        // reference that does not hold the `sched` borrow.
        if let Some(rendezvous) = rendezvous_of(sched, name.to_bits()) {
            rendezvous.drain_waiters(|w| {
                let tid = hold_token(w);
                // A corpse whose unread report goes with the rendezvous waits on nothing now.
                if let Some(t) = sched.threads.get_mut(tid)
                    && t.handshake.state == State::Dead
                {
                    t.handshake.wait_on = None;
                } else {
                    set_ipc_aborted(sched, tid);
                    wake(sched, tid);
                }
            });
        }
        sched.rendezvous_table.remove(name);
        // A `CALL` whose request was taken has left the sender queue, so the drain misses it;
        // only its `wait_on` names this rendezvous.
        strand_callers_awaiting(sched, name.to_bits());
    }

    // Notification phase, before the finish phase for the rendezvous phase's reason: a waiter
    // here is aborted and woken.
    reap_region_notifications(sched, base, end);
    // An armed timer has no waiter to abort; it just never fires.
    reap_region_timers(sched, base, end);
    // Processes: ended, embryos detached, parked members elsewhere finished.
    process::reap_region(sched, base, end);

    // Finish phase, after the drains: a waiter they woke is no longer `Blocked`.
    finish_blocked_residents(sched, base, end);

    // Refuse phase: arm the kill on every resident that can still run, and refuse without arming
    // while one stands on its own kernel stack. `Dead`, `Embryo` and `Finished` are reapable.
    let mut live = false;
    let mut standing = false;
    for t in sched.threads.iter_mut() {
        let phys = page_of(t);
        if !(base <= phys && phys < end) {
            continue;
        }
        let verdict = region_reap_verdict(t.handshake.state, t.handshake.on_cpu || t.being_reaped);
        if verdict != RegionReap::Reap {
            record_refusal(ReclaimRefusal::resident(t));
        }
        match verdict {
            RegionReap::RefuseAndArm => {
                t.killed = true;
                live = true;
            }
            RegionReap::RefuseStanding => standing = true,
            // Unreachable after the finish phase. A conservative refusal costs the owner one
            // retry, where an `unreachable!` would panic on a teardown path.
            RegionReap::FinishInPlace => {
                t.killed = true;
                live = true;
            }
            RegionReap::Reap => {}
        }
    }
    if live || standing {
        return Err(());
    }
    // The last refusal comes before the first removal, so a refused `REAP` keeps its corpse and the
    // corpse's unread message.
    settle_members_outside(sched, base, end)?;
    // Removal phase: every resident is `Embryo`, `Finished` or `Dead`. Rescan, one at a time.
    loop {
        let doomed = sched
            .threads
            .iter_mut()
            .find(|t| {
                let phys = page_of(t);
                base <= phys && phys < end
            })
            .map(|t| t.id);
        let Some(tid) = doomed else { break };
        // A supervised corpse nobody received from is parked on its supervisor's rendezvous,
        // outside this region (§26 (the fault endpoint) implementation note 2). Unlink it before
        // freeing the TCB, or the supervisor's next `RECEIVE` follows a pointer into a recycled
        // page.
        let parked = sched
            .threads
            .get(tid)
            .filter(|t| t.handshake.state == State::Dead)
            .and_then(|t| t.fault_ep);
        if let Some(ep) = parked {
            let ptr = thread_control_block_ptr(sched, tid);
            // `ptr` is only compared; the corpse's token comes home, to be freed with it.
            if let Some(rendezvous) = rendezvous_of(sched, ep)
                && let Some(token) = rendezvous.remove_sender(ptr)
            {
                hold_token(token);
            }
        }
        // Free the callers named by reply capabilities this thread collected, unless another
        // member of its process may still answer them; freeing the TCB would make them
        // unreachable.
        strand_callers_left_by(sched, tid);
        // Its thread page slot goes back through its process, which may live on.
        process::hold_thread_page(sched, tid);
        let _ = process::leave(sched, tid); // its process's space falls to the registry sweep
        sched.threads.remove(tid);
    }

    process::forget_empty(sched, base, end)
}

/// End each resident still `Blocked` and off its core, which an armed kill would never reach. A
/// member its process's end marked killed on its way into a block reports that end, as
/// [`process::reap_corpses`] makes it. Each pass writes one to `Finished` or `Dead`, so the rescan
/// terminates. Caller holds `IPC_TABLES`.
fn finish_blocked_residents(
    sched: &mut IpcTables,
    base: PhysicalMemoryAddress,
    end: PhysicalMemoryAddress,
) {
    loop {
        let doomed = sched
            .threads
            .iter_mut()
            .find(|t| {
                let phys =
                    crate::arch::mmu::virt_to_phys(VirtualCpuAddress::new(&raw const **t as u64));
                base <= phys
                    && phys < end
                    && region_reap_verdict(t.handshake.state, t.handshake.on_cpu || t.being_reaped)
                        == RegionReap::FinishInPlace
            })
            .map(|t| t.id);
        let Some(tid) = doomed else { break };
        finish_blocked_resident(sched, tid);
        process::report_if_ended(sched, tid);
    }
}

/// Refuse the pass for a member elsewhere that can still run, or, with nothing left to refuse it,
/// detach the corpses elsewhere. Caller holds `IPC_TABLES`.
fn settle_members_outside(
    sched: &mut IpcTables,
    base: PhysicalMemoryAddress,
    end: PhysicalMemoryAddress,
) -> Result<(), ()> {
    if let Some(t) = process::member_outside(sched, base, end) {
        record_refusal(ReclaimRefusal::resident(t));
        return Err(());
    }
    process::detach_corpses_outside(sched, base, end);
    Ok(())
}

/// Why [`reclaim_region`] last refused, for test logs: a refusal reaches userspace as one
/// `NotPermitted` whatever its cause.
///
/// Each refusing check overwrites it and nothing clears it, so read it right after the refusal it
/// explains. For a resident it records the last one the refuse phase turned away, with the two
/// flags that make up `standing`. See nifeos/record:notes/region-reaping.md ("The supervised reap").
///
/// Name: provisional, minted 2026-10-22 (UTC) by lane/321-reclaim-refused.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub enum ReclaimRefusal {
    /// A child region still owns part of the run.
    HasChildren,
    /// A `MemoryRegion::RETYPE` has carved a run and not yet filed the capability that names it
    /// (`memory_region::RunInFlight`).
    RunInFlight,
    /// The region name is stale: it was destroyed already, or never existed.
    NoRegion,
    /// A region below the one a subtree reclaim was asked for holds a run in flight, or still
    /// counts a child whose own reclaim another caller has not finished. Name: provisional.
    DescendantHeld,
    /// No scheduler yet.
    NoScheduler,
    /// A thread in the region, or a member of a process in it, can still run or is still standing on
    /// its own kernel stack.
    Resident {
        tid: ThreadId,
        state: State,
        on_cpu: bool,
        being_reaped: bool,
    },
}

impl ReclaimRefusal {
    fn resident(t: &Thread) -> Self {
        Self::Resident {
            tid: t.id,
            state: t.handshake.state,
            on_cpu: t.handshake.on_cpu,
            being_reaped: t.being_reaped,
        }
    }
}

#[cfg(feature = "system_tests")]
static LAST_REFUSAL: crate::sync::InterruptSafeMutualExclusionLock<Option<ReclaimRefusal>> =
    crate::sync::InterruptSafeMutualExclusionLock::new(crate::sync::rank::RECLAIM_REFUSAL, None);

#[cfg_attr(not(feature = "system_tests"), allow(unused_variables))]
fn record_refusal(why: ReclaimRefusal) {
    #[cfg(feature = "system_tests")]
    {
        *LAST_REFUSAL.lock() = Some(why);
    }
}

/// The cause [`reclaim_region`] recorded at its most recent refusal. See [`ReclaimRefusal`].
///
/// Name: provisional, minted 2026-10-22 (UTC) by lane/321-reclaim-refused.
#[cfg(feature = "system_tests")]
pub fn last_reclaim_refusal() -> Option<ReclaimRefusal> {
    *LAST_REFUSAL.lock()
}

/// Reclaim an untyped region and every object retyped from it (§16 (object revocation)): mark it
/// closing, tear down the objects in `region`, reap the address spaces it ends, unpin it and return
/// its memory. `Err` if it has children, a `RETYPE`'s run is in flight, its name is stale or a
/// resident refuses (`last_reclaim_refusal` says which).
///
/// The mark comes first (decision 0321), so no object creation or split lands in the region
/// between the reap's scan and the claim: without it a holder of the region's capability on
/// another core could retype an object in after the scan, and the unpin would clear that live
/// object's pin. A refusal for children marks nothing; any later refusal leaves the region closed,
/// so a retry finds nothing new built in it.
///
/// Takes `IPC_TABLES`, then the address-space registry's lock; never inside a `Drop`.
///
/// # BUGS (in full in nifeos/record:notes/region-reaping.md)
/// - `Err` and `Ok` both end what they find, so `reclaim_region(r).is_err()` dooms the answer. A
///   supervised reap ([`reap_supervised`]) is the exception: its refusal changes nothing.
/// - It reaches outside the region: callers of its rendezvous and of reaped threads get `Gone`.
/// - A corpse in the region is removed whoever supervises it, so a supervised reap of one corpse
///   discards a co-resident corpse's unread death report to another supervisor, who never learns
///   of that death.
pub fn reclaim_region(region: u64) -> Result<(), ()> {
    // Refuse for children before any teardown or mark, so that refusal leaves the region as it was.
    match crate::memory_region::close_childless(region) {
        None => {
            record_refusal(ReclaimRefusal::NoRegion);
            return Err(());
        }
        Some(false) => {
            record_refusal(ReclaimRefusal::HasChildren);
            return Err(());
        }
        Some(true) => {}
    }
    reap_closed(region, false, None)
}

/// **Reclaim a region and everything below it** (decision 0321, `MemoryRegion::DESTROY_SUBTREE`):
/// every region split from it at any depth, every object retyped from any of them and every
/// mapping of their pages, and the region's whole run goes back as [`reclaim_region`] returns it.
/// `Err` when a resident anywhere in the subtree refuses, a run of the region or of one below it is
/// in flight, a region below it still counts a child that another caller is reclaiming, or the
/// name is stale (`last_reclaim_refusal` says which); the subtree then stays closed, and a retry
/// finds nothing new built in it.
///
/// A subtree is one physical span, since every child's run lies inside its parent's, so one pass
/// of the reap and one revoke cover it with no tree walk. The regions below are then removed one
/// per hold of the region lock, deepest first, and the root's claim gives back what the whole
/// subtree counted in one ancestor walk.
///
/// Takes `IPC_TABLES`, then the address-space registry's lock; never inside a `Drop`.
///
/// # BUGS
/// - As [`reclaim_region`]'s, over the whole subtree.
///
/// Name: provisional.
pub fn reclaim_subtree(region: u64) -> Result<(), ()> {
    if !crate::memory_region::close(region) {
        record_refusal(ReclaimRefusal::NoRegion);
        return Err(());
    }
    reap_closed(region, true, None)
}

/// The reclaim behind a supervised reap of `tid` through `ep`: [`reclaim_region`], except that
/// every check comes before the close, so a refusal leaves the region open and every object in it
/// as it was. [`reap_region_objects`] makes the checks and the close in one hold.
fn reclaim_collecting(region: u64, ep: RendezvousId, tid: ThreadId) -> Result<(), ()> {
    reap_closed(region, false, Some((ep, tid)))
}

/// The rest of a reclaim once `region` is closed: reap its span, remove the regions below it when
/// `subtree` asks for them, unpin it and claim it. With `collecting`, the region is still open
/// here, and [`reap_region_objects`] closes it once its checks pass.
fn reap_closed(
    region: u64,
    subtree: bool,
    collecting: Option<(RendezvousId, ThreadId)>,
) -> Result<(), ()> {
    // A supervised reap checks for a run in flight in the hold that closes the region.
    if collecting.is_none() && crate::memory_region::has_runs_in_flight(region) {
        record_refusal(ReclaimRefusal::RunInFlight);
        return Err(());
    }
    let Some((base, size)) = crate::memory_region::region_bounds(region) else {
        record_refusal(ReclaimRefusal::NoRegion);
        return Err(());
    };
    let base = PhysicalMemoryAddress::new(base);
    let end = PhysicalMemoryAddress::new(base.get() + size);
    // Threads first (IPC_TABLES), then the address spaces (the registry's lock, which takes
    // IPC_TABLES beneath it).
    reap_region_objects(region, base, end, collecting)?;
    crate::user::reap_address_spaces_in_region(base.get(), end.get());
    if subtree {
        loop {
            match crate::memory_region::remove_deepest_descendant(region) {
                Some(memory_regions::DescendantRemoval::Removed) => {}
                Some(memory_regions::DescendantRemoval::NoneLeft) => break,
                Some(memory_regions::DescendantRemoval::Held) => {
                    record_refusal(ReclaimRefusal::DescendantHeld);
                    return Err(());
                }
                None => {
                    record_refusal(ReclaimRefusal::NoRegion);
                    return Err(());
                }
            }
        }
    }
    crate::memory_region::unpin(region);
    if crate::memory_region::destroy(region) {
        return Ok(());
    }
    // The closed region refused no frame run, and another caller may have claimed it or still be
    // returning a child of it.
    record_refusal(if crate::memory_region::has_runs_in_flight(region) {
        ReclaimRefusal::RunInFlight
    } else if crate::memory_region::has_children(region) {
        ReclaimRefusal::HasChildren
    } else {
        ReclaimRefusal::NoRegion
    });
    Err(())
}

/// **May this supervision rendezvous collect this thread's corpse?** A supervisor may collect a
/// corpse without being able to build one.
///
/// The whole authorization decision of a reap, which [`reap_supervised`] makes before the reclaim;
/// nothing here mints, widens, or returns a capability, so a supervisor gains no memory authority
/// by reaping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reap {
    /// Authorized: this rendezvous supervises that thread, and the thread is a corpse.
    Permitted,
    /// The thread is supervised here but still running. Collecting a corpse is not killing.
    StillAlive,
    /// No thread by that name is supervised by *this* rendezvous: it never existed, it is
    /// unsupervised, it belongs to another supervisor, or its name is stale.
    NotSupervised,
}

/// The decision, from the three facts the kernel has: the thread's recorded supervision rendezvous
/// (`None` if the thread does not resolve at all, or resolves and is unsupervised), the rendezvous
/// actually being invoked, and whether the thread is dead.
///
/// The supervision check comes first, so a live stranger and a stale name give the same answer;
/// liveness is disclosed only inside the relationship.
const fn reap_decision(
    supervising_rendezvous: Option<RendezvousId>,
    invoked_rendezvous: RendezvousId,
    dead: bool,
) -> Reap {
    match supervising_rendezvous {
        Some(rendezvous) if rendezvous == invoked_rendezvous => {
            if dead {
                Reap::Permitted
            } else {
                Reap::StillAlive
            }
        }
        _ => Reap::NotSupervised,
    }
}

/// **May a supervised reap take this thread down with the corpse it collects?** One thread a
/// collecting reclaim would touch: a `resident` (its page is in the corpse's region) or a member
/// elsewhere of a process whose page is.
///
/// `REAP` has authority to collect a corpse and nothing more (§32 (a supervisor may collect a
/// corpse without being able to build one)), so it takes only what can never run again: an embryo,
/// a finished thread, a corpse, or a blocked thread already killed, which an armed kill would never
/// reach. It refuses a thread that can be scheduled (`Ready`, `Running`), a
/// `Blocked` one nobody killed, and anything `standing` (on its core, or held by the reaper), since
/// each would be ended or refused by a later phase. A member elsewhere killed with a wake pending is
/// its waker's to end, so it refuses too. A corpse is taken whoever supervises it (the BUGS of
/// [`reclaim_region`]).
///
/// What the refuse phase and [`process::member_outside`] would have refused after a mutation, this
/// refuses before any. Its Kani proof, `a_reap_that_refuses_changes_nothing`, shows that a thread it
/// takes is one no later phase refuses or ends alive.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/reap-refuses-before-reclaiming.
const fn collect_takes(
    state: State,
    standing: bool,
    killed: bool,
    wake_pending: bool,
    resident: bool,
) -> bool {
    if standing {
        return false;
    }
    match state {
        State::Ready | State::Running => false,
        State::Blocked => killed && (resident || !wake_pending),
        State::Embryo | State::Finished | State::Dead => true,
    }
}

/// **Refuse a supervised reap before it changes anything.** `true` to refuse.
///
/// Repeats [`reap_decision`] for `tid` under the lock the reclaim runs under, so a corpse collected
/// or recycled since [`reap_supervised`] looked is not reclaimed on stale authority, and checks
/// that `tid`'s page is in `[base, end)`. Then applies [`collect_takes`] to every resident and to
/// every member elsewhere of a process whose page is in the region. One walk of the thread table,
/// with one process-table lookup per thread. Caller holds `IPC_TABLES`.
fn collect_refuses(
    sched: &IpcTables,
    base: PhysicalMemoryAddress,
    end: PhysicalMemoryAddress,
    ep: RendezvousId,
    tid: ThreadId,
) -> bool {
    let in_region = |t: &Thread| {
        (base..end).contains(&crate::arch::mmu::virt_to_phys(VirtualCpuAddress::new(
            t as *const Thread as u64,
        )))
    };
    let Some(corpse) = sched.threads.get(tid) else {
        return true;
    };
    let dead = corpse.handshake.state == State::Dead;
    if reap_decision(corpse.fault_ep, ep, dead) != Reap::Permitted || !in_region(corpse) {
        return true;
    }
    for (_, t) in sched.threads.iter_from(0) {
        let resident = in_region(t);
        let member = t
            .process
            .and_then(|pid| sched.processes.get(process_entry(pid)))
            .is_some_and(|entry| {
                (base..end).contains(&PhysicalMemoryAddress::new(entry.address()))
            });
        if !resident && !member {
            continue;
        }
        let takes = collect_takes(
            t.handshake.state,
            t.handshake.on_cpu || t.being_reaped,
            t.killed,
            t.handshake.wake_pending,
            resident,
        );
        if !takes {
            record_refusal(ReclaimRefusal::resident(t));
            return true;
        }
    }
    false
}

/// **A supervised reap's checks, then its close**: `true` when the reap goes on. `refuses` is the
/// read of the thread table ([`collect_refuses`]); `close` makes the region's own checks (no child,
/// no run in flight) and closes it only when they pass, in one hold of `REGIONS`. The close comes
/// last, so a refused reap leaves the region open: a mark that nothing clears would stop a program
/// still running in the region from building anything there again. Kani proves the order,
/// `a_refused_reap_leaves_the_region_open`.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/reap-refuses-before-reclaiming.
fn closes_after_checks(refuses: impl FnOnce() -> bool, close: impl FnOnce() -> bool) -> bool {
    !refuses() && close()
}

/// The supervised reap's gate, run under the caller's hold of `IPC_TABLES`: the thread check
/// ([`collect_refuses`]), then the region's own checks and its close
/// ([`crate::memory_region::close_if_idle`]), in the order [`closes_after_checks`] fixes. Answers
/// whether the region is now closed and the pass may go on; a refusal is recorded and closes
/// nothing.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/reap-refuses-before-reclaiming.
fn closes_region_for_collect(
    sched: &IpcTables,
    region: u64,
    base: PhysicalMemoryAddress,
    end: PhysicalMemoryAddress,
    ep: RendezvousId,
    tid: ThreadId,
) -> bool {
    use crate::memory_region::CloseRefusal;
    // Lock order: the caller holds `IPC_TABLES` (rank 60), and the close takes `REGIONS` (rank 58)
    // beneath it, which `sync::rank` allows: a lock is taken strictly below every rank held. Both
    // holds span the checks and the close, so nothing is built in the region between them.
    closes_after_checks(
        || collect_refuses(sched, base, end, ep, tid),
        || match crate::memory_region::close_if_idle(region) {
            Ok(()) => true,
            Err(refusal) => {
                record_refusal(match refusal {
                    CloseRefusal::NoRegion => ReclaimRefusal::NoRegion,
                    CloseRefusal::HasChildren => ReclaimRefusal::HasChildren,
                    CloseRefusal::RunInFlight => ReclaimRefusal::RunInFlight,
                });
                false
            }
        },
    )
}

/// **Is this thread inside the domain that rendezvous supervises?**
///
/// The scoping decision of a process view, which [`survey_supervised`] applies to each thread it
/// reports. It is the predicate [`reap_decision`] authorizes with, so the threads a supervisor sees
/// are the ones whose deaths reach it. Liveness is not an input: an uncollected corpse is still in
/// the domain.
const fn survey_includes(
    supervising_rendezvous: Option<RendezvousId>,
    invoked_rendezvous: RendezvousId,
) -> bool {
    matches!(supervising_rendezvous, Some(rendezvous) if rendezvous == invoked_rendezvous)
}

/// Collect a corpse a supervision rendezvous supervises (§32 (a supervisor may collect a
/// corpse without being able to build one), `rendezvous::REAP`).
///
/// `ep` is the invoked rendezvous and `tid` the id on the death message. Authorized when the
/// thread's `fault_ep` is `ep` (`reap_decision`), it reclaims the region the TCB came
/// from. Returns `NotSupervised`, `StillAlive`, or `WrongState` when the reclaim refuses. The
/// reclaim refuses before it changes anything, and refuses whenever a thread it would take down
/// with the corpse could still run ([`collect_takes`]): collecting a corpse is not killing, as
/// FreeBSD's `kern_wait` and OpenBSD's `dowait` collect only zombies. See
/// nifeos/record:notes/region-reaping.md ("The supervised reap").
///
/// Takes and releases `IPC_TABLES`, yielding while the corpse is still on its core.
pub fn reap_supervised(ep: RendezvousId, tid: ThreadId) -> Result<(), moho_abi::Error> {
    let region = loop {
        let guard = IPC_TABLES.lock();
        let sched = guard.as_ref().ok_or(moho_abi::Error::NotSupervised)?;
        // A stale or recycled tid resolves to `None`, so it reads as unsupervised.
        let t = sched.threads.get(tid);
        let fault_ep = t.and_then(|t| t.fault_ep);
        let dead = t.is_some_and(|t| t.handshake.state == State::Dead);
        match reap_decision(fault_ep, ep, dead) {
            Reap::NotSupervised => return Err(moho_abi::Error::NotSupervised),
            Reap::StillAlive => return Err(moho_abi::Error::StillAlive),
            Reap::Permitted => {}
        }
        // A corpse whose core still stands on its stack clears at that core's next
        // `finish_switch`; refusing would reach userspace as `WrongState`. Yield the lock and
        // look again.
        if t.is_some_and(|t| t.handshake.on_cpu) {
            drop(guard);
            yield_now();
            continue;
        }
        // A supervised thread is always retyped from a region, so this is `Some`.
        break t
            .and_then(|t| t.thread_control_block_region)
            .ok_or(moho_abi::Error::NotSupervised)?;
    };
    // A restart policy reads `WrongState` as "not yet". The lock was dropped above, so the reclaim
    // makes the decision again under its own hold before it touches anything.
    reclaim_collecting(region, ep, tid).map_err(|_| moho_abi::Error::WrongState)
}

/// Read one entry of the domain a supervision rendezvous supervises (`rendezvous::SURVEY`).
///
/// `ep` is the invoked rendezvous, `cursor` the value the last call returned (0 to start) and
/// `record` a `moho_abi::survey::record` selector. Returns `(next_cursor, tid, word)`, where `word` is
/// the selected fact; a `next_cursor` of `moho_abi::survey::DONE` ends the walk and the other words are
/// 0. A thread is in the domain when its `fault_ep` is `ep` (`survey_includes`). The dispatcher
/// faults an unknown `record` before it arrives; a direct caller passing one gets
/// `InvalidArgument`, before the walk. See nifeos/record:notes/process-view.md and
/// nifeos/record:notes/region-reaping.md ("The survey").
///
/// Takes `IPC_TABLES` for one entry and releases it before returning.
pub fn survey_supervised(
    ep: RendezvousId,
    cursor: u64,
    record: u64,
) -> Result<(u64, u64, u64), moho_abi::Error> {
    // Before the lock, so the refusal does not depend on whether the domain has a member.
    if !moho_abi::survey::record::is_known(record) {
        return Err(moho_abi::Error::InvalidArgument);
    }
    let guard = IPC_TABLES.lock();
    // No scheduler means no domain: "nothing here", not a refusal.
    let Some(sched) = guard.as_ref() else {
        return Ok((moho_abi::survey::DONE, 0, 0));
    };
    // A cursor past the table is empty, not an error (`iter_from`'s contract).
    let from = usize::try_from(cursor).unwrap_or(usize::MAX);
    for (slot, t) in sched.threads.iter_from(from) {
        if survey_includes(t.fault_ep, ep) {
            let word = match record {
                moho_abi::survey::record::STATE => survey_state(t.handshake.state),
                moho_abi::survey::record::PLACEMENT => survey_placement(t.placement),
                moho_abi::survey::record::CPU_TIME => survey_cpu_time(slot),
                moho_abi::survey::record::PROCESS => survey_process(&sched.threads, ep, t),
                // Refused by `is_known` above. Kept so a record added there without an arm
                // here fails loudly instead of reporting zero.
                _ => return Err(moho_abi::Error::InvalidArgument),
            };
            return Ok((slot as u64 + 1, t.id, word));
        }
    }
    Ok((moho_abi::survey::DONE, 0, 0))
}

/// The CPU time a survey reports for the thread in `slot`, as an
/// `moho_abi::survey::record::CPU_TIME` word in milliseconds.
///
/// The slot is the walk's own and equals the tid's low word. Milliseconds keep `TICK_HERTZ` out of
/// the ABI; at 100 Hz the value moves in steps of ten.
///
/// Called under `IPC_TABLES` with the thread in hand, so the slot is live.
pub(super) fn survey_cpu_time(slot: usize) -> u64 {
    let ticks = CPU_TICKS.get(slot).map_or(0, |c| c.load(Ordering::Relaxed));
    // Multiplied first; overflows only past 1.8e16 ticks, 5.8 million years of CPU at 100 Hz.
    ticks * 1000 / crate::arch::timer::TICK_HERTZ
}

/// What makes two threads one process: the process they joined, or themselves when they joined none.
///
/// The `bool` keeps a thread's own id from comparing equal to a process's name, since the two are
/// separate generational spaces.
fn process_key(t: &Thread) -> (bool, u64) {
    match t.process {
        Some(pid) => (true, pid),
        None => (false, t.id),
    }
}

/// The process label a survey reports for `of`, as a `moho_abi::survey::record::PROCESS` word: the
/// ordinal, from 1, of its process among the processes the domain `ep` holds, counted in the order
/// the walk meets each one's first thread.
///
/// Stateless, because the walk's only state is its cursor: the label is recomputed from the table
/// on each call, in one walk ([`process_ordinal`]), and leaks neither a `ProcessId` nor an address
/// (§313 (`ENUMERATE` on a domain covers which of its threads share a process)).
///
/// Called under `IPC_TABLES` with `of` in the domain.
fn survey_process(threads: &Threads, ep: RendezvousId, of: &Thread) -> u64 {
    let domain = threads
        .iter_from(0)
        .filter(|(_, t)| survey_includes(t.fault_ep, ep))
        .map(|(_, t)| process_key(t));
    process_ordinal(domain, process_key(of)).0
}

/// The ordinal, from 1, of `target` among the distinct keys of `domain` in the order each first
/// appears, and how many keys it read to find it. `(0, n)` when `target` is not there.
///
/// One pass: a process key is remembered in a bitmap over process-table slots, one bit each, so a
/// later thread of a process already counted costs one bit test rather than a rescan. The slot is a
/// process id's low word, which `generational_table` packs as in [`super::thread_table::slot_of`].
/// Exact because a thread's `process` names a live process, and two live processes never share a
/// slot. A thread of no process is its own key and always new. 128 bytes of stack.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/reap-refuses-before-reclaiming.
fn process_ordinal(domain: impl Iterator<Item = (bool, u64)>, target: (bool, u64)) -> (u64, usize) {
    let mut counted = [0u64; process::MAXIMUM_PROCESSES.div_ceil(64)];
    let mut ordinal = 0u64;
    let mut read = 0usize;
    for key in domain {
        read += 1;
        let new = match key {
            (true, pid) => {
                let slot = (pid & 0xffff_ffff) as usize;
                match counted.get_mut(slot / 64) {
                    Some(word) => {
                        let bit = 1u64 << (slot % 64);
                        let new = *word & bit == 0;
                        *word |= bit;
                        new
                    }
                    // No table mints a slot past its size; counted as new rather than lost.
                    None => true,
                }
            }
            (false, _) => true,
        };
        if new {
            ordinal += 1;
            if key == target {
                return (ordinal, read);
            }
        }
    }
    (0, read)
}

/// The placement a survey reports, as a `moho_abi::survey::record::PLACEMENT` word.
///
/// Widens a CPU id, and maps the kernel's `u8::MAX` "not placed" to `record::NO_CPU`
/// (`u64::MAX`), because 255 is a plausible CPU id for a reader to tally.
pub(super) const fn survey_placement(placement: u8) -> u64 {
    if placement == u8::MAX {
        moho_abi::survey::record::NO_CPU
    } else {
        placement as u64
    }
}

/// The run state a survey reports, as a `moho_abi::survey` code.
///
/// `Embryo` and `Finished` cannot be supervised (supervision is recorded at `START`, and a
/// supervised death is `Dead`); they map to their nearest neighbors, `READY` and `DEAD`.
pub(super) const fn survey_state(state: State) -> u64 {
    match state {
        State::Embryo | State::Ready => moho_abi::survey::READY,
        State::Running => moho_abi::survey::RUNNING,
        State::Blocked => moho_abi::survey::BLOCKED,
        State::Finished | State::Dead => moho_abi::survey::DEAD,
    }
}

/// Kani proofs of the supervision decisions, `reap_decision` and `survey_includes`: who may reap,
/// what a refusal discloses, and that the survey and the reap share one scope.
#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests {
    //! Tests for reclaiming a region: an embryo's thread control block, an unbound address space,
    //! split pages, slot reuse and an idle rendezvous; and the supervision decisions a reap and a
    //! survey make.

    use super::{Reap, process_ordinal, reap_decision, survey_includes};

    /// The four cases of the reap gate, spelled out as the readable companion to the symbolic
    /// proofs in `verification`: my corpse, my live child, another supervisor's child, an
    /// unsupervised thread (which is also what a stale tid looks like, because a name that does not
    /// resolve carries no rendezvous).
    #[test_case]
    fn reap_authorizes_only_a_corpse_this_rendezvous_supervises() {
        assert_eq!(reap_decision(Some(7), 7, true), Reap::Permitted);
        assert_eq!(reap_decision(Some(7), 7, false), Reap::StillAlive);
        assert_eq!(reap_decision(Some(9), 7, true), Reap::NotSupervised);
        assert_eq!(reap_decision(None, 7, true), Reap::NotSupervised);
    }

    /// The scoping half of the gate. A mutation run once replaced `survey_includes` with a constant
    /// `true` and again with a constant `false`, and both survived the whole suite; the Kani proofs
    /// run on a different cadence from the tests, so a build that answered "everyone is in your
    /// domain" would reach a reviewer with the tests green. Liveness is deliberately absent: a
    /// corpse is still in the domain, which is what lets `ps` show a `Dead` child its supervisor
    /// has not collected.
    #[test_case]
    fn a_survey_shows_this_rendezvous_children_and_nobody_else() {
        assert!(survey_includes(Some(7), 7));
        assert!(survey_includes(Some(0), 0));
        assert!(!survey_includes(Some(9), 7));
        assert!(!survey_includes(None, 7));
    }

    /// Object revocation reclaims a region holding an unstarted TCB, the smallest proof of the
    /// mechanism: the TCB's slot is freed, its name dies, and the region's frames return.
    /// One survey of a full domain reads each thread once (#4688): the last label of a domain of
    /// `MAXIMUM_THREADS` threads in half as many processes, each process's two threads far apart,
    /// costs one read per thread. The quadratic label it replaced rescanned every earlier thread for
    /// each, about half a million reads here. Ordinals and the not-found case are checked too.
    #[test_case]
    fn a_survey_label_reads_each_thread_once() {
        let n = crate::sched::MAXIMUM_THREADS;
        let half = (n / 2) as u64;
        // Threads 0..half are processes 0..half; threads half..n are the same processes again.
        let domain = || (0..n as u64).map(|i| (true, (7 << 32) | (i % half)));
        assert_eq!(
            process_ordinal(domain(), (true, (7 << 32) | (half - 1))),
            (half, half as usize)
        );
        assert_eq!(process_ordinal(domain(), (true, (7 << 32) | 3)), (4, 4));
        // A thread of no process is its own label, never merged with a process of the same word.
        let mixed = [(true, 5), (false, 5), (true, 5), (false, 6)];
        assert_eq!(process_ordinal(mixed.into_iter(), (false, 6)), (3, 4));
        // A label after the repeats: every repeat costs one read, so `n + 1` in all.
        let then_one_more = domain().chain(core::iter::once((false, 99)));
        assert_eq!(
            process_ordinal(then_one_more, (false, 99)),
            (half + 1, n + 1)
        );
        // Absent: the whole domain, once.
        assert_eq!(process_ordinal(domain(), (true, (7 << 32) | half)), (0, n));
    }

    #[test_case]
    fn reclaim_frees_an_embryo_thread_control_blocks_region() {
        let region = crate::memory_region::create(2).expect("a fresh 2-page region");
        // The region's own frames, by name, not a machine-wide free count (`testing::RegionRun`).
        let run = crate::testing::RegionRun::of(region);
        let tid = crate::sched::create_thread_control_block(region)
            .expect("retype a TCB from the region");

        // Named, not counted: a headcount races neighboring threads. See
        // nifeos/record:notes/load-sensitive-assertions.md.
        assert!(
            crate::sched::is_thread_present(tid),
            "the embryo should be in the table before reclaim"
        );
        run.assert_held("the live region's pages should still be spent");

        crate::sched::reclaim_region(region)
            .expect("reclaim a region whose only object is an unstarted TCB");

        assert!(
            !crate::sched::is_thread_present(tid),
            "the TCB's table slot must be freed by reclaim"
        );
        run.assert_returned("reclaim must return every one of the region's own frames");
    }

    /// Object revocation reclaims a region holding an unbound address space: the space's name
    /// goes stale, its ASID is freed by `Drop`, and the region's frames return.
    #[test_case]
    fn reclaim_frees_an_unbound_address_spaces_region() {
        let region = crate::memory_region::create(8).expect("a fresh region");
        let run = crate::testing::RegionRun::of(region); // this region's frames, not the machine's
        let name = crate::user::user_address_space_create(region)
            .expect("an address space from the region");

        assert!(
            crate::user::user_address_space_root(name).is_some(),
            "the space should resolve before reclaim"
        );
        run.assert_held("the live region's pages should still be spent");

        crate::sched::reclaim_region(region).expect("reclaim the space's own region");

        assert!(
            crate::user::user_address_space_root(name).is_none(),
            "the space's name must be stale after reclaim"
        );
        run.assert_returned("reclaim must return every one of the region's own frames");
    }

    /// **`MemoryRegion` SPLIT returns a child's pages to the parent on reclaim (LIFO), so a split
    /// parent is not committed for its lifetime.** Carve a region into two children; the parent
    /// refuses reclaim while they live. Reclaiming a child out of order (not the top of the
    /// watermark) leaves a hole; reclaiming the top child un-bumps the parent, so its budget is
    /// re-splittable. Either way a child's pages go back to the *parent*, not the allocator, so the
    /// free-frame count does not move until the parent itself, now childless, is destroyed.
    #[test_case]
    fn split_returns_child_pages_to_the_parent() {
        let parent = crate::memory_region::create(8).expect("parent region");
        // A child's pages return to the parent, never the allocator; only the root parent's
        // destroy frees the run.
        let run = crate::testing::RegionRun::of(parent);

        let child_a = crate::memory_region::split(parent, 4).expect("split child a"); // [0,4)
        let child_b = crate::memory_region::split(parent, 4).expect("split child b"); // [4,8), the top
        assert_ne!(child_a, child_b);
        assert!(crate::memory_region::has_children(parent));
        assert!(
            crate::sched::reclaim_region(parent).is_err(),
            "a parent with live children refuses reclaim",
        );
        assert!(
            crate::memory_region::split(parent, 1).is_err(),
            "a fully-carved parent cannot split further",
        );

        // Reclaim out of order (child_a is not the top): a hole, its pages returned to the parent,
        // nothing to the allocator.
        crate::sched::reclaim_region(child_a).expect("reclaim child a (leaves a hole)");
        run.assert_held("a reclaimed child returns pages to the parent, not the allocator");
        assert!(
            crate::memory_region::has_children(parent),
            "one child still lives"
        );

        // Reclaim the top child: the parent un-bumps and is childless, and its budget re-splits.
        crate::sched::reclaim_region(child_b).expect("reclaim child b (the LIFO top)");
        assert!(
            !crate::memory_region::has_children(parent),
            "no children remain"
        );
        let child_c =
            crate::memory_region::split(parent, 4).expect("the LIFO-returned pages re-split");
        crate::sched::reclaim_region(child_c).expect("reclaim child c");

        // Nothing reached the allocator until now: destroying the childless root parent frees the
        // whole run, the hole included, exactly once.
        crate::sched::reclaim_region(parent).expect("destroy the now-childless root parent");
        run.assert_returned("the root parent's pages return to the allocator");
    }

    /// A destroyed region's table slot is reused: create and destroy more regions than the table
    /// has slots, and each round returns its own page.
    #[test_case]
    fn destroyed_region_slots_are_reused() {
        // More than MAXIMUM_REGIONS, and the frame is checked per round, so a leak fails on the
        // round that leaked.
        for _ in 0..crate::memory_region::MAXIMUM_REGIONS + 64 {
            let r = crate::memory_region::create(1)
                .expect("a region slot must be reused, not exhausted");
            let run = crate::testing::RegionRun::of(r);
            crate::memory_region::destroy(r);
            // No round number: the frame's address is in the message.
            run.assert_returned("destroying a region did not return its page");
        }
    }

    /// **Object revocation reclaims a region holding an idle rendezvous.** An rendezvous nobody is
    /// blocked on is torn down with its region: removed from the registry (its name goes stale, so
    /// every Rendezvous capability to it fails), and its page returned. Frames back to baseline.
    #[test_case]
    fn reclaim_frees_a_regions_idle_rendezvous() {
        let region = crate::memory_region::create(2).expect("region");
        let run = crate::testing::RegionRun::of(region); // this region's frames, not the machine's
        let _ep = crate::sched::create_rendezvous_from(region).expect("rendezvous from region");
        run.assert_held("the live region's pages should still be spent");
        crate::sched::reclaim_region(region)
            .expect("reclaim a region with only an idle rendezvous");
        run.assert_returned("the idle rendezvous's region must give back every frame it held");
    }

    /// Decision 0321: a subtree reclaim takes every region below its root, with their objects, and
    /// gives the whole run back to the allocator once, where `reclaim_region` refuses the parent.
    #[test_case]
    fn reclaim_subtree_takes_every_region_below_and_returns_the_run_once() {
        let root = crate::memory_region::create(16).expect("root region");
        let run = crate::testing::RegionRun::of(root);
        let job = crate::memory_region::split(root, 12).expect("split the job");
        let a = crate::memory_region::split(job, 4).expect("split a");
        let b = crate::memory_region::split(job, 4).expect("split b");
        let a1 = crate::memory_region::split(a, 2).expect("split a's child");
        let _ep = crate::sched::create_rendezvous_from(a1).expect("rendezvous in a's child");
        let _other = crate::sched::create_rendezvous_from(b).expect("rendezvous in b");
        assert!(
            crate::sched::reclaim_region(root).is_err(),
            "a parent with children still refuses a reclaim of itself alone",
        );
        assert!(
            crate::memory_region::split(root, 1).is_ok(),
            "a reclaim refused for children leaves the region open",
        );
        crate::sched::reclaim_subtree(root).expect("reclaim the whole subtree");
        for r in [root, job, a, b, a1] {
            assert!(
                crate::memory_region::usage(r).is_none(),
                "a region of the subtree still resolves",
            );
        }
        run.assert_returned("the root's run goes back to the allocator once, children included");
    }

    /// Decision 0321: a split region's subtree goes back to its parent, and the parent's counts and
    /// child count come back with it, so the parent is reclaimable on its own afterwards.
    #[test_case]
    fn reclaim_subtree_of_a_child_returns_its_run_to_the_parent() {
        let parent = crate::memory_region::create(8).expect("parent region");
        let run = crate::testing::RegionRun::of(parent);
        let child = crate::memory_region::split(parent, 8).expect("split the child");
        let grandchild = crate::memory_region::split(child, 4).expect("split the grandchild");
        let _ep = crate::sched::create_rendezvous_from(grandchild).expect("rendezvous");
        crate::sched::reclaim_subtree(child).expect("reclaim the child's subtree");
        run.assert_held("a split region's pages return to its parent, not the allocator");
        assert!(!crate::memory_region::has_children(parent));
        assert_eq!(crate::memory_region::usage(parent), Some((0, 8)));
        crate::sched::reclaim_region(parent).expect("the parent is childless again");
        run.assert_returned("the parent's run goes back whole");
    }

    /// Decision 0321: once a reclaim has begun, no object creation or split lands in the region or
    /// below it, and a refused subtree reclaim leaves the subtree closed.
    #[test_case]
    fn a_closed_region_refuses_new_objects_and_splits_below_it() {
        let root = crate::memory_region::create(8).expect("root region");
        let child = crate::memory_region::split(root, 4).expect("split the child");
        assert!(crate::memory_region::close(root));
        assert!(
            crate::sched::create_rendezvous_from(child).is_err(),
            "an object retyped below a closing region",
        );
        assert_eq!(
            crate::memory_region::split(child, 1),
            Err(moho_abi::Error::OutOfMemory),
            "a split below a closing region",
        );
        crate::sched::reclaim_subtree(root).expect("reclaim the closed subtree");
    }
}
