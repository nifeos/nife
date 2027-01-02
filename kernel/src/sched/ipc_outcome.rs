//! **How a blocking IPC learned it failed**: resolving a rendezvous name, and the aborted,
//! refused and table-full flags the system call layer reads and clears after the primitive returns.
//!
//! Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).

use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// The rendezvous behind a name, or `None` if the name no longer resolves, which a stale
/// `Rendezvous` capability makes ordinary user input. The `'static` is the page's pinning made a
/// lifetime: while the name resolves the page is pinned and direct-mapped.
///
/// The caller holds `IPC_TABLES`, which serializes every access to what it returns.
pub(super) fn rendezvous_of(
    sched: &IpcTables,
    ep: RendezvousId,
) -> Option<&'static mut Rendezvous> {
    rendezvous_in(&sched.rendezvous_table, ep)
}

/// [`rendezvous_of`] from the registry alone, for a caller that holds another field of
/// [`IpcTables`] borrowed, such as a sweep walking the thread table. Same contract.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake.
#[inline(always)]
pub(super) fn rendezvous_in(
    registry: &generational_table::Table<RendezvousPageAddress, MAXIMUM_RENDEZVOUS>,
    ep: RendezvousId,
) -> Option<&'static mut Rendezvous> {
    let phys = registry.get(rendezvous_entry(ep))?.address();
    // SAFETY: retyped exclusively for this rendezvous, its region pinned while the name resolves,
    // direct-mapped, and serialized by IPC_TABLES, which every caller holds.
    Some(unsafe {
        &mut *(crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get()
            as *mut Rendezvous)
    })
}

/// Mark thread `tid`'s blocking IPC as aborted (a stale rendezvous, or one revoked while it
/// blocked); the system call layer reads and clears it after the primitive returns, and hands back an
/// error. Drops any capability staged for the aborted send.
///
/// `#[cold]`: every call site is the miss of a `rendezvous_of`, on `script/fastpath-footprint`'s
/// closures, so inlined it would put the abort path on the fast path four times over.
///
/// The caller holds `IPC_TABLES`.
#[cold]
#[inline(never)]
pub(super) fn set_ipc_aborted(sched: &mut IpcTables, tid: ThreadId) {
    if let Some(t) = sched.threads.get_mut(tid) {
        t.handshake.abort();
        // A staged delegation or minted `Reply` would otherwise ride this thread's next plain
        // `SEND` to a different rendezvous. The sender keeps its own copy.
        t.outgoing_capability = None;
    }
}

/// Refuse thread `tid`'s send, because the rendezvous carries an interrupt (§101 (notification
/// objects) ruling B): an abort, so the common path pays only the existing `take_ipc_aborted`
/// branch, plus the reason that branch reads ([`take_ipc_refused`]). The sender never parked, so
/// the boot-8 gate is not weakened. `#[cold]` for [`set_ipc_aborted`]'s reason.
///
/// The caller holds `IPC_TABLES`.
///
/// Name: provisional (milestone 603 (provisional)): calef names public items.
#[cold]
#[inline(never)]
pub(super) fn set_ipc_refused(sched: &mut IpcTables, tid: ThreadId) {
    if let Some(t) = sched.threads.get_mut(tid) {
        t.handshake.abort();
        t.ipc_refused = true;
    }
}

/// **Refuse thread `tid`'s `RECEIVE_CAPABILITY`, because its capability table has no room for
/// what the sender carries** (architect ruling, 2026-12-09 UTC, option B): an abort, read back
/// through [`take_receive_table_full`], so the receive answers `TableFull` and the sender stays queued.
/// A parked receiver is the caller's to wake. `#[cold]` for [`set_ipc_aborted`]'s reason.
///
/// The caller holds `IPC_TABLES`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane ipc-full-table-refuses.
#[cold]
#[inline(never)]
pub(super) fn set_receive_table_full(sched: &mut IpcTables, tid: ThreadId) {
    if let Some(t) = sched.threads.get_mut(tid) {
        t.handshake.abort();
        t.receive_table_full = true;
    }
}

/// **Read and clear whether the current thread's aborted receive was refused for a full table**
/// ([`set_receive_table_full`]). Called by the system call layer only after [`take_ipc_aborted`]
/// returned `true`, as [`take_ipc_refused`] is.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane ipc-full-table-refuses.
#[cold]
#[inline(never)]
pub fn take_receive_table_full() -> bool {
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return false;
    };
    let tid = current_thread_id();
    sched
        .threads
        .get_mut(tid)
        .map(|t| core::mem::take(&mut t.receive_table_full))
        .unwrap_or(false)
}

/// **Read and clear why the current thread's aborted send was aborted**: `true` when the rendezvous
/// carries an interrupt and refused it ([`set_ipc_refused`]), `false` when it was stale or revoked.
/// Called by the system call layer only after [`take_ipc_aborted`] returned `true`, so an IPC that was
/// not aborted never pays for it.
///
/// Name: provisional (milestone 603 (provisional)): calef names public items.
#[cold]
#[inline(never)]
pub fn take_ipc_refused() -> bool {
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return false;
    };
    let tid = current_thread_id();
    sched
        .threads
        .get_mut(tid)
        .map(|t| core::mem::take(&mut t.ipc_refused))
        .unwrap_or(false)
}

/// Read and clear the current thread's IPC-aborted flag (object revocation), right after a
/// rendezvous IPC primitive returns: `true` means the rendezvous was stale or revoked while the
/// thread blocked, so the caller gets an error instead of the placeholder result. Kernel-side IPC
/// never sets it, because kernel endpoints are never revoked.
///
/// Takes `IPC_TABLES`. The round-trip division image (nifeos/nife#5611) marks after the lock is
/// dropped, so it binds the answer first.
pub fn take_ipc_aborted() -> bool {
    round_trip_mark!(AbortCheckEntered);
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return false;
    };
    let tid = current_thread_id();
    #[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
    {
        let aborted = sched
            .threads
            .get_mut(tid)
            .map(|t| t.handshake.take_aborted())
            .unwrap_or(false);
        drop(guard);
        round_trip_mark!(AbortChecked);
        aborted
    }
    #[cfg(not(all(feature = "round_trip_division", target_arch = "riscv64")))]
    {
        sched
            .threads
            .get_mut(tid)
            .map(|t| t.handshake.take_aborted())
            .unwrap_or(false)
    }
}
