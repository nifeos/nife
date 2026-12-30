//! Timers: one-shot deadlines that signal a notification, armed and cancelled by their holder and
//! expired from the tick. See nifeos/record:notes/timer-capability.md.
//!
//! Name: provisional (milestone 840's lane, 2026-10-11 UTC; §271 (the scheduler file splits into
//! submodules of `sched`)).

use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// The most timers that can exist at once, whole machine: the notification registry's bound, since
/// a timer is per waiter. The expiry walk reads at most this many timer pages, and runs only on a
/// due tick.
pub(crate) const MAXIMUM_TIMERS: usize = 1024;

/// A timer's name: a generational name over the timer registry, what an `Object::Timer`
/// capability carries. *(Provisional, as the object type is.)*
pub type TimerId = u64;

/// **What lives at the start of a timer's page**: the proved decision core, armed with the
/// notification to signal and the bits to signal it with.
pub(super) struct TimerPage {
    state: inter_process_communication::timer::Timer<(NotificationId, u64)>,
}

/// The cached earliest deadline, in counter ticks: never later than any armed timer's deadline
/// (the invariant `inter_process_communication::timer` proves), `NEVER` when nothing is armed.
///
/// An atomic beside `IPC_TABLES` so the idle tick reads it without the lock. Every write is under
/// `IPC_TABLES`; a tick may read it one write stale, and either way is safe: stale-high delays an
/// expiry to the tick after the lock release that publishes it, stale-low costs one walk that finds
/// nothing. So `Relaxed`, and the walk re-reads everything under the lock.
pub(super) static EARLIEST_DEADLINE: AtomicU64 =
    AtomicU64::new(inter_process_communication::timer::NEVER);

/// The timer behind a name, or `None` if it no longer resolves. Caller holds `IPC_TABLES`; the
/// `'static` is [`notification_of`]'s.
pub(super) fn timer_of(sched: &IpcTables, id: TimerId) -> Option<&'static mut TimerPage> {
    let phys = sched.timer_table.get(timer_entry(id))?.address();
    // SAFETY: retyped exclusively for this timer, its region pinned while the name resolves,
    // direct-mapped, and serialized by IPC_TABLES, which every caller holds.
    Some(unsafe {
        &mut *(crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get()
            as *mut TimerPage)
    })
}

/// Create a timer **in `region`'s memory**, disarmed. [`create_notification_from`]'s shape,
/// registry checked before a page is spent. `OutOfMemory` when the region is out of budget, and
/// `SystemTableFull` when the registry is full.
pub fn create_timer_from(region: u64) -> Result<TimerId, moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().ok_or(moho_abi::Error::SystemTableFull)?;
    if sched.timer_table.len() >= MAXIMUM_TIMERS {
        return Err(moho_abi::Error::SystemTableFull);
    }
    let phys =
        crate::memory_region::retype_object_page(region, crate::memory_region::ObjectKind::Timer)
            .ok_or(moho_abi::Error::OutOfMemory)?;
    // SAFETY: fresh page, exclusively ours, direct-mapped.
    unsafe {
        (crate::arch::mmu::phys_to_virt(phys).get() as *mut TimerPage).write(TimerPage {
            state: inter_process_communication::timer::Timer::new(),
        });
    }
    // The capacity check counts live entries, so a table with no free slot can still refuse the
    // insert. Then the count the retype took goes back; the page stays spent.
    let name = sched
        .timer_table
        .insert_with_key(|_| TimerPageAddress::new(phys.get()))
        .ok()
        .map(Key::to_bits);
    if name.is_none() {
        crate::memory_region::release_object(region, crate::memory_region::ObjectKind::Timer);
    }
    name.ok_or(moho_abi::Error::SystemTableFull)
}

/// **`Timer::ARM`**: arm `id` to signal `bits` into `notification` at `deadline` (counter ticks),
/// replacing any pending deadline. A deadline already reached signals now, from here, with a
/// thread's placement (the arming thread's core is warm). `Gone` if either name is stale.
pub fn timer_arm(
    id: TimerId,
    deadline: u64,
    notification: NotificationId,
    bits: u64,
) -> Result<(), moho_abi::Error> {
    use inter_process_communication::timer::{ArmVerdict, lowered};
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    // Refuse a dead notification at arm time rather than letting the expiry discover it: the
    // caller can still act on `Gone` now, and nobody can act on it at the deadline.
    notification_of(sched, notification).ok_or(moho_abi::Error::Gone)?;
    let page = timer_of(sched, id).ok_or(moho_abi::Error::Gone)?;
    let now = crate::arch::timer::now();
    match page.state.arm(deadline, (notification, bits), now) {
        ArmVerdict::Pending => {
            let cached = EARLIEST_DEADLINE.load(Ordering::Relaxed);
            EARLIEST_DEADLINE.store(lowered(cached, deadline), Ordering::Relaxed);
            Ok(())
        }
        // A local wake never returns a core to poke; the notification was checked above, so a
        // `Gone` here is impossible under this same hold.
        ArmVerdict::DueNow((n, b)) => signal_locked(sched, n, b, WakePlacement::Local).map(|_| ()),
    }
}

/// `Timer::CANCEL`: disarm `id`. `true` if a deadline was pending and now never fires. The cache is
/// left alone: only a walk raises it, and stale-low is safe. `Gone` if the name is stale.
pub fn timer_cancel(id: TimerId) -> Result<bool, moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    Ok(timer_of(sched, id)
        .ok_or(moho_abi::Error::Gone)?
        .state
        .cancel())
}

/// The expiry walk: fire every due timer, then store the exact earliest deadline left, through
/// [`signal_locked`] with load-aware placement.
///
/// **The per-tick bound**: one [`ExpiryPass`](inter_process_communication::timer::ExpiryPass) reads
/// each timer page once and signals each due timer once, so a due tick costs at most
/// [`MAXIMUM_TIMERS`] page reads and as many signals, linear however many are due. Each step
/// resumes the table walk one slot past the timer it fired, since signaling needs the table
/// released. Nothing inside the walk inserts or removes a timer (the caller holds `IPC_TABLES`, and
/// `signal_locked` touches no timer), so the slot order the steps share is stable. Paid only on a
/// due tick. `#[cold]` and out of line, so its bytes stay out of `on_tick`'s.
///
/// Runs from the tick, in interrupt context on the interrupt stack; takes `IPC_TABLES`. Legal for
/// [`signal_notification_from_interrupt`]'s reason.
#[cold]
#[inline(never)]
pub(super) fn expire_timers() {
    use inter_process_communication::timer::{ExpiryPass, ExpiryStep};
    // The cores a wake placed a thread on, poked once each after the lock is released.
    let mut poke = cpu_set::CpuSet::<{ cpu::CPU_SET_WORDS }>::new();
    {
        let mut guard = IPC_TABLES.lock();
        let Some(sched) = guard.as_mut() else { return };
        let mut pass = ExpiryPass::new(crate::arch::timer::now());
        let left = loop {
            let timers = sched
                .timer_table
                .iter_from_slot_index(pass.resume_at())
                .map(|(slot, _, entry)| {
                    let page =
                        crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(entry.address()))
                            .get() as *mut TimerPage;
                    // SAFETY: each value is a live timer page, as `timer_of` argues.
                    (slot, unsafe { &mut (*page).state })
                });
            let (notification, bits) = match pass.step(timers) {
                ExpiryStep::Fired(target) => target,
                ExpiryStep::Finished(left) => break left,
            };
            // A notification destroyed while the timer was armed: nobody left to tell, dropped
            // as `signal_notification_from_interrupt` drops a stale name.
            if let Ok(Some(cpu)) =
                signal_locked(sched, notification, bits, WakePlacement::LoadAware)
            {
                poke.insert(cpu);
            }
        };
        EARLIEST_DEADLINE.store(
            left.unwrap_or(inter_process_communication::timer::NEVER),
            Ordering::Relaxed,
        );
    }
    for cpu in poke.iter() {
        crate::arch::interrupt_controller::send_reschedule(cpu);
    }
}

/// **Tear down every timer whose page lies in `[base, end)`**: drop the name. A timer has no
/// waiters of its own, so there is nothing to abort; an armed one simply never fires. The cache may
/// be left stale-low, which is safe. Caller holds `IPC_TABLES`.
pub(super) fn reap_region_timers(
    sched: &mut IpcTables,
    base: PhysicalMemoryAddress,
    end: PhysicalMemoryAddress,
) {
    sched
        .timer_table
        .retain(|_, entry| !(base..end).contains(&PhysicalMemoryAddress::new(entry.address())));
}
