//! Thread control blocks: creating one from a region, inserting capabilities before it starts,
//! starting it, and the binders that name what a thread is bound to. Configuring an embryo is
//! [`configure`]. See nifeos/record:notes/thread-control-block.md.
//!
//! Name: provisional (milestone 840's lane, 2026-10-11 UTC; §271 (the scheduler file splits into
//! submodules of `sched`)).

use super::*;

/// Retype a TCB out of `region`: an embryo thread, page-resident in a page of the creator's own
/// untyped, in the thread table but on no queue and not runnable. Returns its `ThreadId` (what an
/// `Object::ThreadControlBlock` capability carries), `OutOfMemory` if the region is out of
/// budget, or `SystemTableFull` if the thread table is full.
pub fn create_thread_control_block(region: u64) -> Result<ThreadId, moho_abi::Error> {
    let page =
        crate::memory_region::retype_object_page(region, crate::memory_region::ObjectKind::Thread)
            .ok_or(moho_abi::Error::OutOfMemory)?;
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        crate::memory_region::release_object(region, crate::memory_region::ObjectKind::Thread);
        return Err(moho_abi::Error::SystemTableFull);
    };
    let name = sched.threads.insert_from_page(page.get(), |tid| {
        let mut t = Thread::embryo();
        t.id = tid;
        // The region that paid, which a rendezvous reap reclaims (§32 (a supervisor may collect a
        // corpse without being able to build one)); only here is it known.
        t.thread_control_block_region = Some(region);
        t
    });
    // On a full table the page stays the region's (spend-only); nothing to recycle. The region
    // is already pinned by retype_object_page, so its destroy is refused regardless. The count
    // is a slot's, and no slot was taken.
    if name.is_none() {
        crate::memory_region::release_object(region, crate::memory_region::ObjectKind::Thread);
    }
    name.ok_or(moho_abi::Error::SystemTableFull)
}

/// Install a kernel-minted `capability` into the embryo `tid`'s table: its initial authority, one
/// slot at a time before it runs. Returns the slot it landed in; refuses a non-embryo.
///
/// `target` is `None` for the first free slot, or `Some(slot)` for a specific free one (the
/// reserved fault slot); an occupied target is `SlotOccupied` and one past the table
/// `InvalidArgument`, so a reservation is never overwritten; a full table is `TableFull`. A copy of
/// a capability the spawner holds goes through [`thread_control_block_delegate_capability`] instead
/// ([`Delegation`] has why).
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `thread_control_block_insert_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn thread_control_block_insert_capability(
    tid: ThreadId,
    capability: crate::capability_object::Capability,
    target: Option<u64>,
) -> Result<u64, moho_abi::Error> {
    thread_control_block_insert_from(tid, target, |_, _| Ok(capability))
}

/// `ThreadControlBlock::CAPABILITY_INSERT`'s body: endow an embryo with a narrowed copy of a capability
/// the running thread holds, the source read under the `IPC_TABLES` hold that files the copy
/// ([`Delegation`]). Name provisional.
pub(crate) fn thread_control_block_delegate_capability(
    tid: ThreadId,
    delegation: Delegation,
    target: Option<u64>,
) -> Result<u64, moho_abi::Error> {
    thread_control_block_insert_from(tid, target, |sched, current| {
        let capabilities = sched
            .threads
            .capabilities(current)
            .ok_or(moho_abi::Error::NoSuchSlot)?;
        delegation.derive(&capabilities.lock())
    })
}

/// The body both share. `source` runs first, so its answer comes before the embryo's, the order the
/// system call layer answered in when it read the source itself. Its table lock is released before the
/// embryo's is taken: two tables are never held at once (`sync::rank::CAPABILITY_TABLE`).
pub(super) fn thread_control_block_insert_from(
    tid: ThreadId,
    target: Option<u64>,
    source: impl FnOnce(
        &IpcTables,
        ThreadId,
    ) -> Result<crate::capability_object::Capability, moho_abi::Error>,
) -> Result<u64, moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().ok_or(moho_abi::Error::NoSuchSlot)?;
    let capability = source(sched, current_thread_id())?;
    let (t, capabilities) = sched
        .threads
        .get_mut_with_capabilities(tid)
        .ok_or(moho_abi::Error::NoSuchSlot)?;
    if t.handshake.state != State::Embryo {
        return Err(moho_abi::Error::WrongState);
    }
    let landed = match target {
        None => capabilities.lock().insert(capability),
        Some(slot) => capabilities.lock().insert_at(slot, capability),
    }
    .map(capability_table::Key::bits)
    .map_err(|refusal| match refusal {
        capability_table::Error::SlotOccupied => moho_abi::Error::SlotOccupied,
        // `insert_at`'s answer for a slot past the end of the table.
        capability_table::Error::NoSuchSlot => moho_abi::Error::InvalidArgument,
        _ => moho_abi::Error::TableFull,
    })?;
    // Cached for the context switch, which reads one field, not the table; `sched::grant` is the
    // other place a port capability enters a thread. Only the last of several ranges is kept (no consumer holds two), and one delegated
    // later by `SEND_CAPABILITY` is not cached. A `PortRange` without `WRITE` grants nothing: the TSS
    // bitmap cannot permit `in` without `out` (§121 (what a device capability is when the device
    // has no page)); the capability still lands.
    #[cfg(target_arch = "x86_64")]
    if let crate::capability_object::Object::PortRange(base, count) = *capability.object()
        && capability
            .rights()
            .allows(crate::capability_object::Rights::WRITE)
    {
        t.port_range_grant = Some((base, count));
    }
    Ok(landed)
}

/// **Make the calling thread supervised on `ep`, labeled `label`**, as `START` makes a thread whose
/// builder placed a rendezvous in the reserved fault slot (§26 (the fault endpoint)). For the test
/// progenitor, which runs a user program in a kernel thread (`user::run`) that `START` never
/// reached, so that its exit reaches a shell as a death message with the label in its sixth word,
/// as a held job's does at the real prompt (milestone 933 (every job is built the way a supervised job is)).
///
/// The benchmark boot calls it too, so that a bench program that faults or exits before its end
/// of stream reaches the row that waits on it ([`take_delivered_death`]).
///
/// Name: provisional (milestone 933's lane, 2026-10-27 UTC).
#[cfg(any(feature = "system_tests", feature = "bench"))]
pub fn supervise_current_thread(ep: RendezvousId, label: u64) {
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return;
    };
    if let Some(t) = sched.threads.get_mut(current_thread_id()) {
        t.fault_ep = Some(ep);
        t.fault_label = label;
    }
}

/// **Take the death message of `tid` once it has been received, and free the corpse.** For a kernel
/// thread that [`supervise_current_thread`] supervised, which has no TCB region for
/// [`reap_supervised`] to reclaim.
///
/// Returns the five-word §26 (the fault endpoint) message (`[event, tid, pc, address, 0]`) when
/// `tid` is a corpse whose message has left its supervision rendezvous: handed straight to a
/// waiting receiver, or collected from the sender queue. Returns `None` while `tid` is alive,
/// while its message still waits in the queue, and for a name that no longer resolves. A receiver
/// that is the only one on the rendezvous and asks after every receive therefore learns that the
/// words it just received were this death, provided nothing destroys the rendezvous while it watches
/// (that too leaves a corpse with no wait, its message unread), which the words alone cannot say: a byte-sink message
/// with a count of 1 or 2 has the same first word as a death message.
///
/// Takes and releases `IPC_TABLES`, yielding while the corpse is still on its core.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
#[cfg(any(feature = "system_tests", feature = "bench"))]
pub fn take_delivered_death(tid: ThreadId) -> Option<[u64; 5]> {
    loop {
        let guard = IPC_TABLES.lock();
        let t = guard.as_ref()?.threads.get(tid)?;
        if t.handshake.state != State::Dead {
            return None;
        }
        let ep = t.fault_ep?;
        if matches!(t.handshake.wait_on, Some(Wait::Rendezvous(queued, WaitRole::Sender)) if queued == ep)
        {
            return None; // still in the sender queue: nobody has received it yet
        }
        // The core it died on clears this at its next `finish_switch`; freeing the stack before
        // then would free the stack that core still stands on.
        if t.handshake.on_cpu {
            drop(guard);
            yield_now();
            continue;
        }
        let message = t.fault_msg?;
        process::reap_corpse(guard, tid);
        return Some(message);
    }
}

/// Start the embryo `tid` with `args` in its first registers: refuses with `WrongState` a TCB that
/// is not an embryo, or one with no bound address space or no entry, since a half-built thread must
/// never run; `SystemTableFull` when no kernel stack is to be had; `Gone` for a member of an ended
/// process. On success the thread gets its kernel stack and entry context and is placed by the
/// power of two choices.
pub fn start_thread_control_block(tid: ThreadId, args: [u64; 4]) -> Result<(), moho_abi::Error> {
    // Built before `IPC_TABLES` is taken: it maps pages and allocates frames, which other cores'
    // IPC would wait behind (nifeos/record:notes/job-mix/null-system-call-under-load.md).
    start_with_stack(tid, args, crate::thread::KernelStack::new())
}

/// [`start_thread_control_block`] as if no kernel stack were to be had, for a test: the refusal
/// that exhausting the kernel's stack budget would stage, without exhausting it.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane fix/process-lifecycle-refusals.
#[cfg(feature = "system_tests")]
pub fn start_thread_control_block_without_stack(
    tid: ThreadId,
    args: [u64; 4],
) -> Result<(), moho_abi::Error> {
    start_with_stack(tid, args, None)
}

/// [`start_thread_control_block`] with `stack` already built, or `None` if none was to be had. A
/// parameter drops after the guard, so a refusal releases the lock before the stack goes; a missing
/// stack is reported after the other refusals and before anything changes.
fn start_with_stack(
    tid: ThreadId,
    args: [u64; 4],
    stack: Option<crate::thread::KernelStack>,
) -> Result<(), moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().ok_or(moho_abi::Error::NoSuchSlot)?;
    // A member of a process that has ended may not start: `Gone`.
    if sched
        .threads
        .get(tid)
        .is_some_and(|t| process::refuses_start(sched, t))
    {
        return Err(moho_abi::Error::Gone);
    }
    let (t, capabilities) = sched
        .threads
        .get_mut_with_capabilities(tid)
        .ok_or(moho_abi::Error::NoSuchSlot)?;

    if t.handshake.state != State::Embryo {
        return Err(moho_abi::Error::WrongState); // already started
    }
    // Whole, or refuse: without a space or an entry it would drop to user mode with no code.
    if t.space.is_none() || t.entry.0.get() == 0 {
        return Err(moho_abi::Error::WrongState); // configure it first
    }
    // The last refusal, before the first change: a refused `START` keeps the fault capability in
    // its slot and the embryo unsupervised, so the same call can be retried.
    let Some(stack) = stack else {
        return Err(moho_abi::Error::SystemTableFull); // no kernel stack to be had
    };

    // The spawn-slot convention (§26 (the fault endpoint)): a `Rendezvous` capability in the
    // reserved fault slot makes this thread supervised, fixed here for life. The slot is consumed,
    // so the child cannot forge fault messages, and its badge, the child's label (§148 (a
    // supervisor restarts by asking)), reaches only the supervisor.
    // By the slot's number, at whatever generation it is at: a joined thread's table is its
    // process's, where an earlier member's start may already have emptied the slot once.
    let mut table = capabilities.lock();
    if let Some(fault_slot) =
        crate::capability_object::occupied_key(&table, moho_abi::fault::FAULT_RENDEZVOUS_SLOT)
        && let Ok(fault_capability) = table.get(fault_slot)
        && let crate::capability_object::Object::Rendezvous(ep, label) = *fault_capability.object()
    {
        t.fault_ep = Some(ep);
        t.fault_label = label;
        let _ = table.remove(fault_slot);
    }
    drop(table);

    t.start_args = args; // the child's four start words
    t.arm_for_start(stack);
    t.handshake.state = State::Ready;
    // Placement, decided once under the lock (§28 (SMP placement)): asking `target != cpu::id()`
    // again after the guard drops can disagree once this thread is stolen (see `place_on`).
    let target = pick_spawn_target();
    // Recorded for `moho_abi::survey::record::PLACEMENT`, before `take_token` re-borrows `sched`.
    t.placement = target as u8;
    let member_of = t.process;
    let remote = place_on(target, take_token(sched, tid));
    if let Some(pid) = member_of {
        process::count_start(sched, pid);
    }
    drop(guard);
    if let Some(target) = remote {
        crate::arch::interrupt_controller::send_reschedule(target);
    }
    Ok(())
}

/// Hand the current thread the address space `space`, and install it.
///
/// The space goes into the registry bound to this thread (§249 (a running address space stays
/// nameable)), and the thread keeps the copy the context switch reads; the reaper drops it when the
/// thread dies. Returns the space's name, which an address-space capability carries
/// (`user::run_with_own_space`).
pub fn adopt_address_space(space: crate::user::AddressSpace) -> u64 {
    let current = current_thread_id();
    // Before `IPC_TABLES`: the registry's lock ranks above it. The thread is live and running, so
    // the region sweep cannot take the entry in the moment before the thread holds its copy.
    let bound = crate::user::register_bound_address_space(space, current);

    // Published here as well as at switch-in: a thread adopting a space while already running was
    // switched in before it had one, and `current_cpu` would read `None` until its next preemption.
    bound.publish_current_cpu(cpu::id() as u64);

    {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        sched
            .threads
            .get_mut(current)
            .expect("no current thread")
            .space = Some(bound);
    }

    // SAFETY: `bound` is the copy of a space the registry now owns, bound to the *current* thread.
    // The current thread is the one executing this line, so it is on a CPU and cannot be reaped,
    // and the space is dropped only once its thread can never be switched in again.
    unsafe { crate::arch::mmu::switch_user_root(bound.ttbr0()) };
    bound.name()
}

/// Whether the thread a bound address space names can still run (§249; name provisional): what the
/// region sweep asks before it takes a bound space (`user::reap_address_spaces_in_region`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Binder {
    /// The name no longer resolves: the thread was reaped. Generational, so it is never a newer
    /// thread in the same slot.
    Gone,
    /// `Dead` or `Finished`, and no core is standing on its stack: it will never be switched in
    /// again, so nothing will install its root.
    Corpse,
    /// Anything else, an embryo included (a `START` would run it), and a corpse still on a core.
    CanRun,
}

/// Answer [`Binder`] questions under one hold of `IPC_TABLES`: `f` may ask as often as it likes,
/// since the sweep asks about every bound space on every scan. A scheduler not yet built answers
/// `CanRun`, so nothing is freed on a guess.
///
/// Takes `IPC_TABLES`. The region sweep's `process::with_holders` asks under the
/// address-space registry's lock (61 above 60); this entry's callers are system tests.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))] // the region sweep uses `with_holders`
pub fn with_binders<R>(f: impl FnOnce(&dyn Fn(ThreadId) -> Binder) -> R) -> R {
    let guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_ref() else {
        return f(&|_| Binder::CanRun);
    };
    f(&|tid| binder_of(sched, tid))
}

/// [`with_binders`]'s answer for one thread, for `process::with_holders` too.
pub(super) fn binder_of(sched: &IpcTables, tid: ThreadId) -> Binder {
    match sched.threads.get(tid) {
        None => Binder::Gone,
        Some(t)
            if matches!(t.handshake.state, State::Dead | State::Finished)
                && !t.handshake.on_cpu =>
        {
            Binder::Corpse
        }
        Some(_) => Binder::CanRun,
    }
}
