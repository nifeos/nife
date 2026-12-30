//! Notifications: creating one, signal, wait and poll, and binding one to a thread so a signal
//! reaches a receiver parked on its rendezvous. See nifeos/record:notes/notification-objects.md ("The kernel
//! half").
//!
//! Name: provisional (milestone 840's lane, 2026-10-11 UTC; §271 (the scheduler file splits into
//! submodules of `sched`)).

use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// The most notifications that can exist at once, whole machine: a registry bound like
/// [`MAXIMUM_RENDEZVOUS`], and half of it, since §101 (notification objects)'s consumers want about
/// one per thread or service. It bounds only the name table, 16 bytes a slot; the pages come from
/// the creators' regions.
pub(crate) const MAXIMUM_NOTIFICATIONS: usize = 1024;

/// A notification's name: a generational name over the notification registry, what an
/// `Object::Notification` capability carries. Stale-safe like every other name.
pub type NotificationId = u64;

/// What lives at the start of a notification's page: the proved state machine, and the one thread
/// it is bound to, if any. The binding is here and on the thread (`Thread::bound_notification`) so
/// a signal and a receive each find the other side without a search.
pub(super) struct NotificationPage {
    pub(super) state: inter_process_communication::notification::Notification<Thread>,
    /// Set by `BIND`, and replaced by a later `BIND` only once its thread has ended. A generational
    /// name, so a reaped thread leaves it stale and every reader treats a miss as unbound.
    pub(super) bound: Option<ThreadId>,
}

/// The notification behind a name, or `None` if it no longer resolves. Caller holds `IPC_TABLES`.
/// The `'static` is [`rendezvous_of`]'s, for the same reason: the page is pinned while the name
/// resolves, and `IPC_TABLES` serializes every access.
pub(super) fn notification_of(
    sched: &IpcTables,
    id: NotificationId,
) -> Option<&'static mut NotificationPage> {
    let phys = sched
        .notification_table
        .get(notification_entry(id))?
        .address();
    // SAFETY: retyped exclusively for this notification, its region pinned while the name
    // resolves, direct-mapped, and serialized by IPC_TABLES, which every caller holds.
    Some(unsafe {
        &mut *(crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get()
            as *mut NotificationPage)
    })
}

/// Create a notification in `region`'s memory: one page retyped and pinned, the object at its
/// start, a fresh name. `RETYPE_OBJECT`'s engine, shaped like [`try_create_rendezvous_from`]: the
/// registry is checked before a page is spent. `OutOfMemory` when the region is out of budget,
/// and `SystemTableFull` when the registry is full.
pub fn create_notification_from(region: u64) -> Result<NotificationId, moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().ok_or(moho_abi::Error::SystemTableFull)?;
    if sched.notification_table.len() >= MAXIMUM_NOTIFICATIONS {
        return Err(moho_abi::Error::SystemTableFull);
    }
    let phys = crate::memory_region::retype_object_page(
        region,
        crate::memory_region::ObjectKind::Notification,
    )
    .ok_or(moho_abi::Error::OutOfMemory)?;
    // SAFETY: fresh page, exclusively ours, direct-mapped.
    unsafe {
        (crate::arch::mmu::phys_to_virt(phys).get() as *mut NotificationPage).write(
            NotificationPage {
                state: inter_process_communication::notification::Notification::new(),
                bound: None,
            },
        );
    }
    // The check above counts live entries, so a table with no free slot can still refuse the
    // insert. Then the count the retype took goes back; the page stays spent.
    let name = sched
        .notification_table
        .insert_with_key(|_| NotificationPageAddress::new(phys.get()))
        .ok()
        .map(Key::to_bits);
    if name.is_none() {
        crate::memory_region::release_object(
            region,
            crate::memory_region::ObjectKind::Notification,
        );
    }
    name.ok_or(moho_abi::Error::SystemTableFull)
}

/// The mailbox of a receive the bound notification ended, `(BOUND, word, 0, 0, BOUND)`: §101's
/// `w0 = 2`, the word in `w1`, and the tag again in `w4`, the one register no sender can write (see
/// `moho_abi::notification::BOUND`, and nifeos/record:notes/notification-objects.md for why `w0` alone is forgeable).
pub(super) const fn bound_delivery(word: u64) -> [u64; 5] {
    [
        moho_abi::notification::BOUND,
        word,
        0,
        0,
        moho_abi::notification::BOUND,
    ]
}

/// The bound thread and the rendezvous it is parked on, if it is parked in a receive right now:
/// `Blocked` as a `Receiver` with nothing delivered yet, which is exactly "still linked on that
/// receiver queue". This is the boolean the crate's `signal` takes on trust; the argument is in
/// nifeos/record:notes/notification-objects.md ("Who counts as a bound receiver").
///
/// The caller holds `IPC_TABLES`.
pub(super) fn bound_receiver(
    sched: &IpcTables,
    page: &NotificationPage,
) -> Option<(ThreadId, RendezvousId)> {
    let tid = page.bound?;
    let t = sched.threads.get(tid)?;
    match t.handshake.wait_on {
        Some(Wait::Rendezvous(ep, WaitRole::Receiver))
            if t.handshake.state == State::Blocked && !t.handshake.is_delivered() =>
        {
            Some((tid, ep))
        }
        _ => None,
    }
}

/// Deliver `word` to the bound thread `tid` parked receiving on `ep`: unlink it from the receiver
/// queue in constant time, fill its mailbox with [`bound_delivery`], and record the delivery. The
/// caller wakes it.
///
/// The caller holds `IPC_TABLES`, and got `(tid, ep)` from [`bound_receiver`] in the same
/// hold. Runs in interrupt context when a timer expiry or an interrupt source signals.
pub(super) fn deliver_bound(sched: &mut IpcTables, tid: ThreadId, ep: RendezvousId, word: u64) {
    let ptr = thread_control_block_ptr(sched, tid);
    // SAFETY: `ptr` is on `ep`'s receiver queue. `bound_receiver` found `tid` blocked there as a
    // receiver with nothing delivered, which is exactly "still linked on that receiver queue", in
    // this same hold of `IPC_TABLES`, and only a delivery or a removal under that lock unlinks
    // it. The token the unlink hands back goes home to the thread.
    let unlinked =
        rendezvous_of(sched, ep).and_then(|r| unsafe { r.remove_receiver_unchecked(ptr) });
    debug_assert!(
        unlinked.is_some(),
        "a bound receiver was not on the receiver queue it was parked on"
    );
    if let Some(token) = unlinked {
        hold_token(token);
    }
    let t = sched
        .threads
        .get_mut(tid)
        .expect("bound receiver vanished under IPC_TABLES");
    t.mailbox = bound_delivery(word);
    t.handshake.serve(); // delivered: this wake passes the boot-8 gate
    trace::record(trace::Event::Served, tid, 10);
}

/// Where a notification wake queues the thread it woke: a thread's signal is a local [`wake`], and
/// a signal from interrupt context is [`wake_load_aware`] (§28 (SMP placement) step 2), because an
/// interrupt or a timer expiry carries no locality.
#[derive(Clone, Copy)]
pub(super) enum WakePlacement {
    Local,
    // The timer expiry walk (`expire_timers`) and `signal_notification_from_interrupt`.
    LoadAware,
}

/// Wake `tid` by `placement`. Returns the remote core to poke once `IPC_TABLES` is released, as
/// [`wake_load_aware`] does; a local wake never needs one.
pub(super) fn wake_placed(
    sched: &mut IpcTables,
    tid: ThreadId,
    placement: WakePlacement,
) -> Option<usize> {
    match placement {
        WakePlacement::Local => {
            wake(sched, tid);
            None
        }
        WakePlacement::LoadAware => wake_load_aware(sched, tid),
    }
}

/// The one signal path, for a thread's `SIGNAL` and a kernel-originated signal alike: OR `bits`
/// into notification `id`, waking a waiter or the bound receiver by `placement`. `Err(Gone)` if the
/// name no longer resolves; otherwise the remote core to poke, if any.
///
/// The caller holds `IPC_TABLES`; legal in interrupt context
/// (nifeos/record:notes/notification-objects.md, "One signal path").
pub(super) fn signal_locked(
    sched: &mut IpcTables,
    id: NotificationId,
    bits: u64,
    placement: WakePlacement,
) -> Result<Option<usize>, moho_abi::Error> {
    use inter_process_communication::notification::SignalVerdict;
    let page = notification_of(sched, id).ok_or(moho_abi::Error::Gone)?;
    let bound = bound_receiver(sched, page);
    match page.state.signal(bits, bound.is_some()) {
        SignalVerdict::Woke(waiter, word) => {
            let tid = hold_token(waiter);
            let t = sched
                .threads
                .get_mut(tid)
                .expect("a notification waiter vanished under IPC_TABLES");
            t.mailbox = [word, 0, 0, 0, 0];
            t.handshake.serve();
            trace::record(trace::Event::Served, tid, 9);
            Ok(wake_placed(sched, tid, placement))
        }
        SignalVerdict::ToBound(word) => {
            let (tid, ep) = bound.expect("the crate answered ToBound without a bound receiver");
            deliver_bound(sched, tid, ep, word);
            Ok(wake_placed(sched, tid, placement))
        }
        SignalVerdict::Counted | SignalVerdict::Empty => Ok(None),
    }
}

/// `Notification::SIGNAL`: OR `bits` in, waking a waiter or the bound receiver. Never blocks.
pub fn notification_signal(id: NotificationId, bits: u64) -> Result<(), moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    // A local wake never returns a core to poke.
    signal_locked(sched, id, bits, WakePlacement::Local).map(|_| ())
}

/// Signal a notification from interrupt context, placed load-aware: safe from a handler for
/// [`interrupt_notify`]'s reason. A stale name is dropped silently, as `interrupt_notify` drops a
/// revoked
/// route.
///
/// Only a kernel test calls it: the timer expiry walk ([`expire_timers`]) calls [`signal_locked`]
/// directly under one hold for several timers. Kept for a source that signals one at a time.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub fn signal_notification_from_interrupt(id: NotificationId, bits: u64) {
    let remote = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        signal_locked(sched, id, bits, WakePlacement::LoadAware)
            .ok()
            .flatten()
    };
    if let Some(target) = remote {
        crate::arch::interrupt_controller::send_reschedule(target);
    }
}

/// `Notification::WAIT`: take the word, or block until a signal arrives. `Err(Gone)` if the
/// notification is stale or destroyed while this thread waits (the region sweep aborts waiters).
pub fn notification_wait(id: NotificationId) -> Result<u64, moho_abi::Error> {
    use inter_process_communication::notification::WaitVerdict as Waited;
    let immediate = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        let current = current_thread_id();
        let page = notification_of(sched, id).ok_or(moho_abi::Error::Gone)?;
        // A queued token stays live: the reaper never frees a `Blocked` thread.
        match page.state.wait(take_token(sched, current)) {
            Waited::Word(word, me) => {
                hold_token(me);
                Some(word)
            }
            Waited::Blocked => {
                let t = sched.threads.get_mut(current).expect("running thread");
                t.handshake.park(Wait::Notification(id)); // only a signal (or an abort) may wake us
                trace::record(trace::Event::BlockSelf, current, id as u8);
                None
            }
        }
    };
    if let Some(word) = immediate {
        return Ok(word);
    }
    schedule(); // blocks; a signal fills our mailbox and wakes us
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    let t = sched
        .threads
        .get_mut(current_thread_id())
        .expect("running thread");
    debug_assert!(
        t.handshake.is_delivered(),
        "notification wait resumed with nothing delivered"
    );
    if t.handshake.take_aborted() {
        return Err(moho_abi::Error::Gone);
    }
    Ok(t.mailbox[0])
}

/// `Notification::POLL`: take the word without blocking; `0` if nothing was pending.
pub fn notification_poll(id: NotificationId) -> Result<u64, moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    let page = notification_of(sched, id).ok_or(moho_abi::Error::Gone)?;
    Ok(page.state.try_wait())
}

/// Can the thread behind `tid` never run again? `true` for a name that no longer resolves and for
/// a `Finished` or `Dead` thread still in the table, reaped or not. A binding to such a thread can
/// never deliver, so `BIND` counts it as no binding on either side.
///
/// The caller holds `IPC_TABLES`.
fn has_ended(sched: &IpcTables, tid: ThreadId) -> bool {
    sched
        .threads
        .get(tid)
        .is_none_or(|t| matches!(t.handshake.state, State::Finished | State::Dead))
}

/// `Notification::BIND`: bind notification `id` to thread `tid`, once each (§101).
///
/// `Gone` if the notification is stale or the thread has ended; `WrongState` if either side is
/// bound to something that still exists and can still take a delivery. A thread that has ended,
/// whether reaped or still a corpse waiting for its supervisor, holds no binding: the same test
/// that answers `Gone` for the target frees a notification whose bound thread has ended, so a
/// supervisor may bind a replacement before it reaps the old thread. The move clears the corpse's
/// own `bound_notification`. A word already waiting is delivered at once if the thread is
/// receiving, or a server blocked forever in `RECEIVE` would never see it.
///
/// Takes `IPC_TABLES`. See nifeos/record:notes/notification-objects.md ("Binding, and a word
/// already waiting").
pub fn notification_bind(id: NotificationId, tid: ThreadId) -> Result<(), moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    let page = notification_of(sched, id).ok_or(moho_abi::Error::Gone)?;
    if page.bound.is_some_and(|b| !has_ended(sched, b)) {
        return Err(moho_abi::Error::WrongState);
    }
    if has_ended(sched, tid) {
        return Err(moho_abi::Error::Gone);
    }
    let t = sched
        .threads
        .get(tid)
        .expect("has_ended answered a miss as ended");
    if t.bound_notification
        .is_some_and(|n| notification_of(sched, n).is_some())
    {
        return Err(moho_abi::Error::WrongState);
    }
    // A corpse still in the table keeps naming this notification until the move; clear it, so no
    // reader of a thread's binding finds two threads claiming one notification.
    if let Some(corpse) = page.bound.and_then(|b| sched.threads.get_mut(b)) {
        corpse.bound_notification = None;
    }
    page.bound = Some(tid);
    sched
        .threads
        .get_mut(tid)
        .expect("checked above under this hold")
        .bound_notification = Some(id);

    if page.state.word() != 0
        && let Some((tid, ep)) = bound_receiver(sched, page)
    {
        let word = page.state.try_wait();
        deliver_bound(sched, tid, ep, word);
        wake(sched, tid);
    }
    Ok(())
}

/// The receive-side half of the binding: a bound thread entering a receive takes a word counted
/// while it was elsewhere, and returns without blocking. `None` when the thread has no live binding
/// or the word is zero. Returns the bare word, which comes back in a register.
///
/// `#[cold]` and out of line, so only a bound thread pays for it and its bytes stay out of
/// `script/fastpath-footprint`'s closure.
///
/// The caller holds `IPC_TABLES`.
#[cold]
#[inline(never)]
pub(super) fn take_bound_signal(sched: &mut IpcTables, tid: ThreadId) -> Option<u64> {
    let id = sched.threads.get(tid)?.bound_notification?;
    match notification_of(sched, id)?.state.try_wait() {
        0 => None,
        word => Some(word),
    }
}

/// Tear down every notification whose page lies in `[base, end)`: abort and wake each waiter, then
/// drop the name, resuming at the slot after each victim as the rendezvous sweep does (nifeos/record:notes/region-reaping.md). A thread bound
/// to one keeps a stale name, which every reader treats as unbound.
///
/// The caller holds `IPC_TABLES`.
pub(super) fn reap_region_notifications(
    sched: &mut IpcTables,
    base: PhysicalMemoryAddress,
    end: PhysicalMemoryAddress,
) {
    let mut cursor = 0;
    while let Some((slot, key)) = next_slot_in(
        &sched.notification_table,
        cursor,
        |entry: &NotificationPageAddress| {
            (base..end).contains(&PhysicalMemoryAddress::new(entry.address()))
        },
    ) {
        cursor = slot + 1;
        if let Some(page) = notification_of(sched, key.to_bits()) {
            page.state.drain_waiters(|w| {
                let tid = hold_token(w);
                set_ipc_aborted(sched, tid);
                wake(sched, tid);
            });
        }
        sched.notification_table.remove(key);
    }
}
