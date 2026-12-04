//! Interrupt routes: which rendezvous an interrupt line is bound to, and the notification that
//! turns a raised line into a message. See notes/capabilities.md ("An interrupt is a message").
//!
//! # BUGS
//! - An `Interrupt` capability names only its intid, and carries no ownership: `WAIT` receives on
//!   whatever rendezvous the line is routed to now, and `ACKNOWLEDGE` unmasks the line. A copy that
//!   outlives its driver's route (a retired driver still alive, or any thread granted one) therefore
//!   follows the line to its next driver after a free and a rebind, and can take that driver's
//!   interrupts or unmask its line. Tying the line to a region-backed `Interrupt` object with a
//!   generational name, so every stale copy goes stale when the line frees, would close this.
//! - A driver owns its line until it leaves the thread table, which is after its fault is counted
//!   and after the report it sends before `exit`. A caller that starts the next driver on the same
//!   line as soon as it sees either can be refused with [`InterruptLineHeld`]; it waits for the
//!   first driver to be gone (`is_thread_present`), as the kill-mid-write system test does. The
//!   system tests that start one-shot drivers on one line in turn do not wait, and rely on the
//!   tests between them.
//!
//! Name: provisional (milestone 840's lane, 2026-10-11 UTC; §271 (the scheduler file splits into
//! submodules of `sched`)).

use core::sync::atomic::AtomicUsize;

use super::*;

/// intid -> rendezvous id + 1 (0 means "not routed"). A hardware interrupt, delivered as a
/// message to whoever holds the matching rendezvous.
///
/// A plain atomic array, read lock-free from the interrupt handler, where taking a lock to find
/// the destination would be one more thing to go wrong. Indexed by [`route_slot`]: the first 256
/// cover every INTID in use but LPIs (SGIs 0-15, the timer PPI at 30, virtio SPIs in the 40s), and
/// on aarch64 the rest are the LPIs, which start at 8192.
pub(crate) const MAXIMUM_INTID: usize = 256;
#[cfg(target_arch = "aarch64")]
const ROUTE_SLOTS: usize = MAXIMUM_INTID + crate::arch::interrupt_controller::MESSAGE_ROUTES;
#[cfg(not(target_arch = "aarch64"))]
const ROUTE_SLOTS: usize = MAXIMUM_INTID;
#[doc(alias = "irq")]
static INTERRUPT_ROUTES: [AtomicU64; ROUTE_SLOTS] = [const { AtomicU64::new(0) }; ROUTE_SLOTS];

/// Where `intid`'s route and owner sit in their tables, or `None` when it cannot be routed.
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
#[inline(always)]
fn route_slot(intid: u32) -> Option<usize> {
    if (intid as usize) < MAXIMUM_INTID {
        return Some(intid as usize);
    }
    #[cfg(target_arch = "aarch64")]
    return crate::arch::interrupt_controller::message_route_index(intid)
        .map(|index| MAXIMUM_INTID + index);
    #[cfg(not(target_arch = "aarch64"))]
    None
}

/// **Can `intid` be routed to a driver?** [`bind_interrupt`] panics on one that cannot.
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
pub(crate) fn is_routable(intid: u32) -> bool {
    route_slot(intid).is_some()
}

/// intid -> the thread id + 1 of the driver that owns the route (0 means "no owner": the route is
/// held for the boot). Written only under `IPC_TABLES`, so a bind's check and an owner's release
/// never interleave; read the same way.
static INTERRUPT_OWNERS: [AtomicU64; ROUTE_SLOTS] = [const { AtomicU64::new(0) }; ROUTE_SLOTS];

/// How many routes have an owner. [`release_interrupts_owned_by`] runs on every thread removal and
/// reads this first, so a boot with no owned route pays one load and no scan.
static OWNED_ROUTES: AtomicUsize = AtomicUsize::new(0);

/// **A bind refused because the line already has a driver**: [`bind_interrupt`]'s error. `intid`
/// is routed to `holder`, a rendezvous that still exists, and the route is left as it was.
///
/// A route is given back three ways, and after any of them the line binds again:
///
/// - its owner leaves the thread table ([`own_interrupt_line`], released by
///   [`release_interrupts_owned_by`] from `Threads::remove`), which is how a driver that exits, is
///   killed or has its region destroyed gives its line back;
/// - its rendezvous is destroyed (a region-backed one, when the region is reclaimed): a route to a
///   name that no longer resolves holds nothing;
/// - binding the same `ep` again is not a second driver, and is allowed.
///
/// A route with no owner whose rendezvous lives in the kernel's own chunk (`create_rendezvous`) is
/// held for the boot, as a device nobody binds is (`virtual_io::bind_to_current_thread`).
///
/// Name: provisional (step 1 of milestone 1065 (MSI replaces the interrupt lines on aarch64 and
/// riscv64)'s lane, 2026-12-01 UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub struct InterruptLineHeld {
    /// The line that was asked for.
    pub intid: u32,
    /// The rendezvous the line stays routed to.
    pub holder: RendezvousId,
}

/// Route hardware interrupt `intid` to the rendezvous `ep`: when it fires, whoever is blocked on
/// `ep` wakes, and if nobody is, the signal is counted so it is not lost.
///
/// **Refused when the line already has a driver** (milestone 1065 step 1): a live rendezvous
/// other than `ep` holds `intid`, so nothing changes, the first driver keeps its line, and the
/// answer is [`InterruptLineHeld`]. A refused caller grants no `Interrupt` capability for `intid`.
///
/// From then on `ep` refuses every send (§101 (notification objects), ruling B), because an
/// interrupt arrives as `w0 = 1`, a word any sender could forge. The rendezvous refuses
/// (`Rendezvous::bind_to_interrupt`), so it holds however the endpoint was created; `SEND`,
/// `SEND_CAPABILITY` and `CALL` answer [`moho_abi::Error::NotPermitted`]. Marked before the route is published,
/// so no instant exists where the line is live and the endpoint accepts a send.
///
/// A sender already parked on `ep` is refused the same way, under the same hold: it wakes and its
/// `SEND`, `SEND_CAPABILITY` or `CALL` answers `NotPermitted`, and any capability it staged is
/// dropped. A corpse parked with a death message is dropped, as `deliver_death` drops one that
/// finds `ep` already bound. So the driver's first `RECEIVE` is never handed a sender's words.
///
/// Name: ratified 2026-10-27 (#2797); the refusal is provisional (2026-12-01 UTC).
#[doc(alias = "irq")]
pub fn bind_interrupt(intid: u32, ep: RendezvousId) -> Result<(), InterruptLineHeld> {
    let Some(slot) = route_slot(intid) else {
        panic!("intid {intid} out of range");
    };
    let mut guard = IPC_TABLES.lock();
    // Checked and published under one hold, so two binds racing for a free line cannot both win.
    if let Some(holder) = live_route(guard.as_ref(), intid)
        && holder != ep
    {
        return Err(InterruptLineHeld { intid, holder });
    }
    if let Some(sched) = guard.as_mut()
        && let Some(rendezvous) = rendezvous_of(sched, ep)
    {
        // Refuse inside the drain, as `reap_region_objects` wakes inside its own: the pop has
        // freed the intrusive link, and `rendezvous_of`'s `'static` does not hold `sched`.
        rendezvous.bind_to_interrupt(|sender| {
            let tid = hold_token(sender);
            refuse_parked_sender(sched, tid);
        });
    }
    // +1 so 0 keeps meaning "not routed"; a name is never u64::MAX, so this cannot wrap.
    let before = INTERRUPT_ROUTES[slot].swap(ep + 1, Ordering::AcqRel);
    // A new route starts with no owner, so an owner left from a dead route is forgotten. Binding
    // the same rendezvous again keeps its owner: it is the same driver.
    if before != ep + 1 && INTERRUPT_OWNERS[slot].swap(0, Ordering::Relaxed) != 0 {
        OWNED_ROUTES.fetch_sub(1, Ordering::Release);
    }
    drop(guard);
    Ok(())
}

/// **Take back a route just made to `ep`** that nobody owns yet, for a binder that then found it may
/// not have the line, or could not carve the grant the line was routed for. Does nothing to another rendezvous's route or to an owned one.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
pub(crate) fn unbind_interrupt(intid: u32, ep: RendezvousId) {
    let Some(slot) = route_slot(intid) else {
        return;
    };
    let _guard = IPC_TABLES.lock();
    // The owner is written only under this lock, so it cannot appear between the two.
    if INTERRUPT_OWNERS[slot].load(Ordering::Relaxed) == 0
        && INTERRUPT_ROUTES[slot].load(Ordering::Acquire) == ep + 1
    {
        INTERRUPT_ROUTES[slot].store(0, Ordering::Release);
    }
}

/// The rendezvous `intid` is routed to, if that rendezvous still exists: the line's holder.
///
/// The caller holds `IPC_TABLES` (passes what it guards).
fn live_route(sched: Option<&IpcTables>, intid: u32) -> Option<RendezvousId> {
    let slot = route_slot(intid)?;
    let holder = match INTERRUPT_ROUTES[slot].load(Ordering::Acquire) {
        0 => return None,
        n => n - 1,
    };
    rendezvous_of(sched?, holder).map(|_| holder)
}

/// **Make thread `driver` the owner of `intid`'s route to `ep`**: when that thread leaves the
/// thread table, the route is cleared and the line binds again. The spawner calls it with the id
/// `spawn` returned, after the spawn, so no window exists in which the driver runs unowned and
/// unreleasable: a driver that already left (killed, or failed at once) is found gone here, under
/// the same hold as the release, and its route is cleared on the spot.
///
/// Returns `true` when `driver` owns the route. `false` changes nothing when `intid` is not routed
/// to `ep`, `ep` no longer exists, or another live thread owns it, and clears the route when
/// `driver` has left. A route nobody owns is held until its rendezvous is destroyed, which for one
/// in the kernel's own chunk is the end of the boot.
///
/// Name: provisional (milestone 1065 step 1's lane, 2026-12-01 UTC).
#[doc(alias = "irq")]
#[must_use]
pub fn own_interrupt_line(intid: u32, ep: RendezvousId, driver: ThreadId) -> bool {
    let Some(slot) = route_slot(intid) else {
        return false;
    };
    let guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_ref() else {
        return false;
    };
    // The route must be to `ep`, and `ep` must still exist: a stale route to a destroyed name
    // holds nothing, and owning it would make it hold the line again.
    if live_route(Some(sched), intid) != Some(ep) {
        return false;
    }
    let owner = INTERRUPT_OWNERS[slot].load(Ordering::Relaxed);
    if owner != 0 && owner != driver + 1 {
        return false;
    }
    if sched.threads.get(driver).is_none() {
        // Gone before it was recorded: its release already ran and found nothing to free.
        INTERRUPT_ROUTES[slot].store(0, Ordering::Release);
        return false;
    }
    if owner == 0 {
        INTERRUPT_OWNERS[slot].store(driver + 1, Ordering::Relaxed);
        OWNED_ROUTES.fetch_add(1, Ordering::Release);
    }
    true
}

/// **Take `intid` back from `driver`, which owns it, and arm a kill on that driver**, for a caller
/// about to start a driver that replaces it. Returns `false`, changing nothing, when `driver` is not
/// the route's owner: no thread owns it, a route held for the boot, or another driver, which on a
/// shared INTx line can be a different PCI function's. Only the driver the caller started is taken.
///
/// The old driver is not ended in place: one blocked forever stays blocked, and one that runs again
/// dies at its next preemption, so it never waits on the line again. The display wiring is the
/// caller: there is one GPU, and the kernel's own next GPU driver replaces its last.
///
/// # BUGS
/// - A retired driver blocked on a rendezvous nothing signals again is never scheduled, so its kill
///   never runs and it stays in the thread table, holding its pages, for the rest of the boot. The
///   display tests leave one such driver per replaced GPU driver. Ending a blocked thread in place
///   (waking it into its kill) is a scheduler change this step does not make.
///
/// Name: provisional (milestone 1065 step 1's lane, 2026-12-01 UTC).
#[must_use]
pub fn retire_interrupt_driver(intid: u32, driver: ThreadId) -> bool {
    let Some(slot) = route_slot(intid) else {
        return false;
    };
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return false;
    };
    if INTERRUPT_OWNERS[slot].load(Ordering::Relaxed) != driver + 1 {
        return false;
    }
    INTERRUPT_OWNERS[slot].store(0, Ordering::Relaxed);
    if let Some(t) = sched.threads.get_mut(driver) {
        t.killed = true;
    }
    INTERRUPT_ROUTES[slot].store(0, Ordering::Release);
    OWNED_ROUTES.fetch_sub(1, Ordering::Release);
    true
}

/// **Clear every route thread `tid` owns**, because it has just left the thread table: the hook
/// `Threads::remove` calls, so a driver that exits, is killed or has its region destroyed gives its
/// line back by the one path they all share. The line's mask at the controller is left as it is:
/// an interrupt that arrives with no route is masked by the handler, and the next driver's bind is
/// followed by its own `enable`.
///
/// The caller holds `IPC_TABLES`, which is what makes the owner table consistent with
/// [`bind_interrupt`]'s check.
pub(super) fn release_interrupts_owned_by(tid: ThreadId) {
    if OWNED_ROUTES.load(Ordering::Acquire) == 0 {
        return;
    }
    for slot in 0..ROUTE_SLOTS {
        if INTERRUPT_OWNERS[slot].load(Ordering::Relaxed) == tid + 1 {
            INTERRUPT_OWNERS[slot].store(0, Ordering::Relaxed);
            INTERRUPT_ROUTES[slot].store(0, Ordering::Release);
            OWNED_ROUTES.fetch_sub(1, Ordering::Release);
        }
    }
}

/// **Answer a sender that was parked on a rendezvous when it was bound to an interrupt.** A live
/// sender is aborted with the refusal flag set ([`set_ipc_aborted`] drops a staged capability, and
/// [`set_ipc_refused`] makes the system call layer answer `NotPermitted`), then woken. A corpse is
/// waiting on nothing now; it is left dead, and its death message is dropped.
///
/// The caller holds `IPC_TABLES`; `tid` has left the sender queue and holds its token.
///
/// Name: provisional (2026-11-11 UTC): calef names public items.
#[cold]
#[inline(never)]
fn refuse_parked_sender(sched: &mut IpcTables, tid: ThreadId) {
    let Some(t) = sched.threads.get_mut(tid) else {
        return;
    };
    if t.handshake.state == State::Dead {
        t.handshake.wait_on = None;
        return;
    }
    set_ipc_aborted(sched, tid);
    set_ipc_refused(sched, tid);
    wake(sched, tid);
}

/// The rendezvous an interrupt is routed to, if any. Read from the interrupt handler; lock-free.
///
/// Name: ratified 2026-10-27 (#2797).
#[doc(alias = "irq")]
pub fn interrupt_route(intid: u32) -> Option<RendezvousId> {
    let slot = route_slot(intid)?;
    match INTERRUPT_ROUTES[slot].load(Ordering::Acquire) {
        0 => None,
        n => Some(n - 1),
    }
}

/// Deliver an interrupt as a message to the rendezvous `ep`: wake a blocked waiter, or count the
/// signal so the next `RECEIVE` returns at once. An interrupt never waits for a receiver and is
/// never lost while the receiver is busy. A stale `ep` drops it.
///
/// Runs in interrupt context. Takes `IPC_TABLES`, which the interrupted code cannot hold, because
/// `InterruptSafeMutualExclusionLock` masks interrupts while held (§9 (locking)); sends any SGI after releasing
/// it.
///
/// Name: ratified 2026-10-27 (#2797).
// Never inlined: each trap decoder calls this on its external-interrupt arm, and riscv64's
// `riscv64_trap_body` is counted in `script/fastpath-footprint`'s `system_call_entry`, which a
// system call pays on every trap. Inlined there, this function's wake, trace and statistics code
// added 354 bytes (608 -> 962) to a path that no system call runs. The call it costs an interrupt
// is the call it already made before LLVM started inlining it.
#[doc(alias = "irq")]
#[inline(never)]
pub fn interrupt_notify(ep: RendezvousId) {
    // Counted for `vmstat`'s `in` column.
    crate::machine_statistics::interrupt();
    #[cfg(feature = "bench")]
    if WATCHED.load(Ordering::Relaxed) == ep + 1 {
        WATCHED_AT.store(crate::arch::timer::now(), Ordering::Relaxed);
    }
    // Load-aware (§28 (SMP placement), part 2): a remote placement owes an SGI, sent after
    // `IPC_TABLES` is released.
    let remote = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");

        // `signal` wakes a waiting receiver or counts the signal; it never blocks.
        let Some(rendezvous) = rendezvous_of(sched, ep) else {
            return;
        };
        if let Some(waiter) = rendezvous.signal() {
            let waiter = hold_token(waiter);
            let t = sched.threads.get_mut(waiter).unwrap();
            t.mailbox = [1, 0, 0, 0, 0];
            t.handshake.serve(); // the signal is the delivery (the boot-8 gate)
            trace::record(trace::Event::Served, waiter, 7);
            wake_load_aware(sched, waiter)
        } else {
            None
        }
    };
    if let Some(target) = remote {
        crate::arch::interrupt_controller::send_reschedule(target);
    }
}

/// The rendezvous whose interrupts [`interrupt_notify`] timestamps for a bench row, plus one (0
/// means
/// none). See [`watch_interrupt`].
#[cfg(feature = "bench")]
static WATCHED: AtomicU64 = AtomicU64::new(0);
/// The counter reading at the last interrupt delivered to the watched rendezvous.
#[cfg(feature = "bench")]
static WATCHED_AT: AtomicU64 = AtomicU64::new(0);

/// Timestamp every interrupt delivered to `ep` from now on, for a bench row that times a driver
/// from its interrupt to its answer (`bench::keyboard`). Bench builds only: the store costs one
/// compare on every interrupt.
///
/// Name: provisional, minted 2026-10-24 (UTC) for `bench::keyboard`.
#[cfg(feature = "bench")]
#[doc(alias = "irq")]
pub fn watch_interrupt(ep: RendezvousId) {
    WATCHED.store(ep + 1, Ordering::Relaxed);
}

/// The counter reading at the last interrupt [`interrupt_notify`] delivered to the watched
/// rendezvous.
///
/// Relaxed on both sides: a reader learns that the interrupt happened through an IPC the driver
/// sent after waking from it, and that IPC passes through `IPC_TABLES`, which orders this load
/// after the store.
///
/// Name: provisional, minted 2026-10-24 (UTC) for `bench::keyboard`.
#[cfg(feature = "bench")]
#[doc(alias = "irq")]
pub fn watched_interrupt_at() -> u64 {
    WATCHED_AT.load(Ordering::Relaxed)
}
