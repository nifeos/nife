//! The current thread's capabilities, and deleting capabilities across every table: lookup,
//! `grant` and delegation, and the page-frame, device-frame and port-range deleters, which walk
//! every thread's table under `IPC_TABLES` and so stay in `sched` (§271 part 2). See
//! nifeos/record:notes/capability-lifecycle.md ("The sweeps that delete capabilities from every table").
//!
//! Name: provisional (milestone 840's lane, 2026-10-11 UTC; §271 (the scheduler file splits into
//! submodules of `sched`)).

use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// **The capability a revoke was invoked through**: the invoker's slot and the object the system call
/// read there at entry. The call checked `GRANT` on that copy, and the copy can go stale before the
/// sweep runs: another holder's revoke, or a region's destruction, can delete the invoker's own
/// capability in between. A sweep given one re-reads the slot under `IPC_TABLES`, the lock every
/// deleter holds, and refuses with `NotPermitted` unless the slot still holds `object` with `GRANT`.
/// So a revoke takes effect only while its authority is live, as if it ran whole at that instant.
/// See nifeos/record:notes/capability-lifecycle.md.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/revoke-rechecks-its-capability, for the type
/// and its fields.
#[derive(Clone, Copy, Debug)]
pub struct RevokeAuthority {
    /// The invoker's slot, as the system call named it.
    pub slot: u64,
    /// The object the system call read in that slot.
    pub object: crate::capability_object::Object,
}

impl RevokeAuthority {
    /// Whether the running thread's slot still holds [`Self::object`] with `GRANT`. Called with
    /// `IPC_TABLES` held, so no sweep can run between this answer and the caller's deletions.
    ///
    /// Takes the running thread's table lock, beneath `IPC_TABLES`, as every sweep does.
    fn is_live(&self) -> bool {
        current_capability(self.slot).is_ok_and(|held| {
            *held.object() == self.object
                && held
                    .rights()
                    .allows(crate::capability_object::Rights::GRANT)
        })
    }
}

/// The re-check every revoking sweep makes first, under `IPC_TABLES`: `Ok` with no authority to
/// check (a kernel-internal sweep) or a live one, `NotPermitted` for a stale one.
fn check_authority(authority: Option<RevokeAuthority>) -> Result<(), moho_abi::Error> {
    match authority {
        Some(a) if !a.is_live() => Err(moho_abi::Error::NotPermitted),
        _ => Ok(()),
    }
}

/// Delete every `PageFrame` capability naming exactly the run `(phys, count)` from every thread's
/// table and hand-off slot, the caller's included: `PageFrame::REVOKE`'s sweep (§13 (capability
/// revocation and untyped reclamation), §102 (a frame names a run of pages)).
///
/// Matches by object equality: a narrowed copy matches, a different sub-range of the same memory
/// does not. A `count` of 0 deletes nothing. Reclamation wants
/// [`delete_page_frame_capabilities_overlapping`] instead. See nifeos/record:notes/capability-lifecycle.md.
///
/// With an `authority`, refuses `NotPermitted` and deletes nothing once the invoker's own
/// capability is gone ([`RevokeAuthority`]).
///
/// Takes `IPC_TABLES`, then each table's lock.
pub(crate) fn delete_page_frame_capabilities(
    phys: u64,
    count: u64,
    authority: Option<RevokeAuthority>,
) -> Result<(), moho_abi::Error> {
    let Some(count) = core::num::NonZeroU64::new(count) else {
        return Ok(());
    };
    let target =
        crate::capability_object::Object::PageFrame(PhysicalMemoryAddress::new(phys), count);
    delete_page_frame_capabilities_where(|object| *object == target, authority)
}

/// Delete every `PageFrame` capability whose run overlaps `[base, base + size)` from every thread's
/// table and hand-off slot: the reclamation sweep, run before `memory_region::destroy` returns the
/// range to the allocator.
///
/// Overlap, because equality misses a run capability that covers a page of the range. The end
/// saturates, so a run near `u64::MAX` overlaps everything rather than wrapping out. See
/// nifeos/record:notes/capability-lifecycle.md.
///
/// Takes `IPC_TABLES`, then each table's lock.
pub(crate) fn delete_page_frame_capabilities_overlapping(base: u64, size: u64) {
    let end = base.saturating_add(size);
    let swept = delete_page_frame_capabilities_where(
        |object| match object {
            crate::capability_object::Object::PageFrame(phys, count) => {
                let run_end = phys
                    .get()
                    .saturating_add(count.get().saturating_mul(page_frames::FRAME_BYTES));
                phys.get() < end && base < run_end
            }
            _ => false,
        },
        None,
    );
    debug_assert!(swept.is_ok(), "a sweep with no authority to check refused");
}

/// The body both `PageFrame` sweeps share: delete every slot whose object satisfies `matches`, in
/// every thread's table, and the [`Thread::outgoing_capability`] parked in its hand-off slot.
///
/// A capability in flight to a receiver is in no table, so a sweep of tables alone would leave it
/// alive. The send still delivers its data word and the receiver sees `NO_CAPABILITY`. See
/// nifeos/record:notes/capability-lifecycle.md.
///
/// With an `authority`, refuses `NotPermitted` and deletes nothing once the invoker's own
/// capability is gone ([`RevokeAuthority`]).
///
/// Takes `IPC_TABLES`, then each table's lock.
pub(super) fn delete_page_frame_capabilities_where(
    matches: impl Fn(&crate::capability_object::Object) -> bool,
    authority: Option<RevokeAuthority>,
) -> Result<(), moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return Ok(());
    };
    check_authority(authority)?;
    for (t, capabilities) in sched.threads.iter_mut_with_capabilities() {
        capabilities.lock().remove_matching(&matches);
        if matches!(t.outgoing_capability, Some(c) if matches(c.object())) {
            drop_revoked_outgoing_capability(&sched.rendezvous_table, t);
        }
    }
    Ok(())
}

/// Delete every `DeviceFrame` capability whose run overlaps the `count` pages at `phys` from every
/// table and hand-off slot except the calling thread's (§41 (the endpoint is the broker)). The
/// caller keeps its own: this takes a device back to hand on.
/// [`crate::revoke::revoke_device_from_others`] has the reasoning, and why overlap and not
/// equality.
///
/// With an `authority`, refuses `NotPermitted` and deletes nothing once the invoker's own
/// capability is gone ([`RevokeAuthority`]): a holder whose device was taken back must not take it
/// back in turn from the one that holds it now.
///
/// Takes `IPC_TABLES`, then each table's lock.
pub(crate) fn delete_device_frame_capabilities_from_others(
    phys: u64,
    count: core::num::NonZeroU64,
    authority: Option<RevokeAuthority>,
) -> Result<(), moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return Ok(());
    };
    check_authority(authority)?;
    let keeper = current_thread_id();
    let overlaps = |object: &crate::capability_object::Object| match object {
        crate::capability_object::Object::DeviceFrame(base, pages) => {
            device_runs_overlap((*base, pages.get()), (phys, count.get()))
        }
        _ => false,
    };
    for (t, owned) in sched.threads.iter_mut_with_capabilities() {
        if t.id == keeper {
            continue;
        }
        let mut table = owned.lock();
        table.remove_matching(&overlaps);
        drop(table);
        if matches!(t.outgoing_capability, Some(c) if overlaps(c.object())) {
            drop_revoked_outgoing_capability(&sched.rendezvous_table, t);
        }
    }
    Ok(())
}

/// Whether two page runs, each `(base, pages)`, share a page. The ends saturate, as
/// [`delete_page_frame_capabilities_overlapping`]'s do, so a run near `u64::MAX` overlaps rather
/// than wrapping out of range.
fn device_runs_overlap((a, a_pages): (u64, u64), (b, b_pages): (u64, u64)) -> bool {
    let end =
        |base: u64, pages: u64| base.saturating_add(pages.saturating_mul(page_frames::FRAME_BYTES));
    a < end(b, b_pages) && b < end(a, a_pages)
}

/// Take a port range back from every other thread: `PortRange::REVOKE`'s body. `x86_64` only.
///
/// Deletes every `PortRange(base, count)` capability but the caller's, clears each affected
/// thread's cached grant, and resets every other core's TSS bitmap, so the holder faults on its
/// next `in`/`out`. See nifeos/record:notes/capability-lifecycle.md.
///
/// # BUGS
///
/// Matches by object equality, so a capability over a wider or narrower range of the same ports is
/// left alone. No system call can name a sub-range today (nifeos/record:notes/capability-lifecycle.md, "BUGS").
///
/// With an `authority`, refuses `NotPermitted` and deletes nothing once the invoker's own
/// capability is gone ([`RevokeAuthority`]).
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `delete_port_range_capabilities_from_others` under the capability ruling of 2026-10-06 (UTC).
#[cfg(target_arch = "x86_64")]
pub fn delete_port_range_capabilities_from_others(
    base: u16,
    count: u16,
    authority: Option<RevokeAuthority>,
) -> Result<(), moho_abi::Error> {
    delete_port_range_capabilities_impl(base, count, Some(current_thread_id()), authority)
}

/// Take a port range back from everyone, the invoker included: the whole-machine revoke the
/// kernel's tests use. No system call reaches it. `x86_64` only.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `delete_port_range_capabilities` under the capability ruling of 2026-10-06 (UTC).
#[cfg(target_arch = "x86_64")]
#[cfg_attr(
    not(any(test, feature = "system_tests", initial_ramdisk)),
    allow(dead_code)
)]
pub fn delete_port_range_capabilities(base: u16, count: u16) {
    let swept = delete_port_range_capabilities_impl(base, count, None, None);
    debug_assert!(swept.is_ok(), "a sweep with no authority to check refused");
}

/// The body of both port-range sweeps. `keeper` is the thread spared (the take-back's invoker), or
/// `None` for the whole-machine sweep. `x86_64` only. An `authority` is re-checked first
/// ([`RevokeAuthority`]).
///
/// Takes `IPC_TABLES`, then each table's lock, and sends the TSS broadcast under it.
#[cfg(target_arch = "x86_64")]
pub(super) fn delete_port_range_capabilities_impl(
    base: u16,
    count: u16,
    keeper: Option<ThreadId>,
    authority: Option<RevokeAuthority>,
) -> Result<(), moho_abi::Error> {
    {
        let mut guard = IPC_TABLES.lock();
        let Some(sched) = guard.as_mut() else {
            return Ok(());
        };
        check_authority(authority)?;
        let target = crate::capability_object::Object::PortRange(base, count);
        for (t, capabilities) in sched.threads.iter_mut_with_capabilities() {
            if Some(t.id) == keeper {
                continue;
            }
            let mut table = capabilities.lock();
            table.remove_matching(|object| *object == target);
            drop(table);
            // A `PortRange` in flight is in no table; see `delete_page_frame_capabilities_where`.
            if matches!(t.outgoing_capability, Some(c) if *c.object() == target) {
                drop_revoked_outgoing_capability(&sched.rendezvous_table, t);
            }
            // Forget the cached grant if it named the revoked range, so switching to this thread
            // installs nothing. x86 only; the field exists nowhere else.
            #[cfg(target_arch = "x86_64")]
            if t.port_range_grant == Some((base, count)) {
                t.port_range_grant = None;
            }
        }
        // Inside the lock: every TSS bitmap writer holds `IPC_TABLES`, so the revocation NMI
        // cannot land inside `install_port_grant` and no core can install a grant this sweep
        // cleared. The invoker's own core keeps its bitmap, which is the invoker's own grant.
        #[cfg(target_arch = "x86_64")]
        crate::arch::segments::revoke_port_grant_everywhere(base, count, keeper.is_some());
    }
    Ok(())
}

/// Remove the capability in `slot` from the current thread's table. A `Reply` is consumed in
/// [`ipc_reply`] instead, with its answer. On `x86_64`, deleting the `PortRange` behind the
/// thread's cached grant also drops the grant and resets this core's TSS bitmap. Returns the
/// table's error for an empty slot. See nifeos/record:notes/capability-lifecycle.md.
///
/// Takes the thread's own table lock; on `x86_64` a deleted `PortRange` then takes
/// `IPC_TABLES`.
///
/// # BUGS
/// Deleting one of two copies of one `PortRange` drops the grant both name (fails safe).
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `delete_current_capability` under the capability ruling of 2026-10-06 (UTC).
pub fn delete_current_capability(slot: u64) -> Result<(), crate::capability_object::Error> {
    // The removal hands back what it took, so the x86 grant check below reads the same capability.
    let deleted = current_capabilities()
        .ok_or(crate::capability_object::Error::NoSuchSlot)?
        .remove(capability_table::Key::from_bits(slot))?;
    #[cfg(target_arch = "x86_64")]
    if let crate::capability_object::Object::PortRange(base, count) = *deleted.object() {
        let mut guard = IPC_TABLES.lock();
        let current = current_thread_id();
        let held = guard
            .as_mut()
            .and_then(|sched| sched.threads.get_mut(current))
            .filter(|t| t.port_range_grant == Some((base, count)));
        if let Some(t) = held {
            t.port_range_grant = None;
            // Under the lock, as every TSS bitmap writer is. This core is the only one to tell:
            // a core's bitmap permits a range only for the thread running on it, the caller.
            crate::arch::segments::revoke_installed_port_grant(base, count);
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = deleted; // no capability is enforced outside the table on this architecture
    Ok(())
}

/// Look up a capability in the **current thread's** table.
///
/// `slot` comes from userspace and indexes a table in kernel memory that userspace has never seen.
/// An empty slot is `NoSuchSlot`: there is nothing there, not "permission denied". Takes the
/// running thread's own table lock, not `IPC_TABLES`.
///
/// `#[inline(never)]` because `script/fastpath-footprint` counts it once as a root and
/// `system_call::dispatch` flat (milestone 758 (the IPC fast paths shrink back inside their band));
/// inlined, it lands on aarch64's `system_call_entry`.
#[inline(never)]
// In the pinned hot section: milestone 796 (pin the hot trap path's placement).
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `current_capability` under the capability ruling of 2026-10-06 (UTC).
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".text.hot.sched.current_capability")
)]
pub fn current_capability(
    slot: u64,
) -> Result<crate::capability_object::Capability, crate::capability_object::Error> {
    // The lock-wait instrument marks this call as `site=current_capability`. The closure takes no other
    // lock, so that marks exactly the table lock's acquisition (`crate::lock_wait`).
    #[cfg(feature = "lock_wait")]
    crate::lock_wait::enter_current_capability();
    let table = current_capabilities();
    #[cfg(feature = "lock_wait")]
    crate::lock_wait::leave_current_capability();
    match table {
        Some(table) => table.get(capability_table::Key::from_bits(slot)).copied(),
        None => Err(crate::capability_object::Error::NoSuchSlot),
    }
}

/// Hand the current thread a capability. **The only way authority ever enters a process.**
///
/// The running thread's own table, under its own lock and not `IPC_TABLES`, as [`current_capability`].
/// On `x86_64` a `PortRange` with `WRITE` also becomes the thread's port grant
/// (`install_current_port_grant`), as one placed in an embryo by `CAPABILITY_INSERT` does.
///
/// # BUGS
///
/// - **Until the answer's shape changes, a key with bit 63 set reads as an error.** A method that
///   answers a key (`RETYPE`, `RETYPE_OBJECT`, `SPLIT`, `SLICE`, `BADGE`, `CAPABILITY_INSERT`)
///   puts it whole in word 0, where a negative `i64` is a refusal, so the capability is installed
///   and the caller is told of an error. `grant_from`, `grant_derived` and
///   `thread_control_block_insert_from` share this. A slot needs 2^47 reuses to reach such a key; it is
///   retired only at generation 2^48 - 1. The keys `RECEIVE_CAPABILITY` and `CALL` answer travel in
///   words 1 and 2 and are not affected. Step 11 of
///   nifeos/record:design/roadmap/1128-moho-rulings-implementation-plan.md moves every answer's
///   values to word 1 and up, which ends this.
pub fn grant(
    capability: crate::capability_object::Capability,
) -> Result<u64, crate::capability_object::Error> {
    let slot = current_capabilities()
        .map_or(Err(crate::capability_object::Error::NoFreeSlot), |mut t| {
            t.insert(capability).map(capability_table::Key::bits)
        })?;
    #[cfg(target_arch = "x86_64")]
    install_current_port_grant(capability);
    Ok(slot)
}

/// Make a `PortRange` the running thread was just granted its port grant, and open its ports on
/// this core now: a kernel-built process enters user mode on this core with no context switch in
/// between, so the switch-in install would come too late for its first `in`. A capability that is
/// not a `PortRange`, or lacks `WRITE`, changes nothing (the bitmap cannot permit `in` without
/// `out`, §121 (what a device capability is when the device has no page)). `x86_64` only.
///
/// Takes `IPC_TABLES`, as every TSS bitmap writer does, after the table lock is dropped.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/cmos-read-in-the-clock-service for
/// milestone 1062 (the device control planes leave the kernel), step 6.
#[cfg(target_arch = "x86_64")]
fn install_current_port_grant(capability: crate::capability_object::Capability) {
    let crate::capability_object::Object::PortRange(base, count) = *capability.object() else {
        return;
    };
    if !capability
        .rights()
        .allows(crate::capability_object::Rights::WRITE)
    {
        return;
    }
    let mut guard = IPC_TABLES.lock();
    let current = current_thread_id();
    if let Some(t) = guard
        .as_mut()
        .and_then(|sched| sched.threads.get_mut(current))
    {
        t.port_range_grant = Some((base, count));
        crate::arch::segments::set_port_range_grant(Some((base, count)));
    }
}

/// `(occupied, capacity)` of the running thread's capability table, for the test runner's repeat
/// mode (`testing::runner`), which refuses before a slot leaked per run fills the table.
///
/// Name: provisional, minted 2026-10-22 (UTC) by lane/321-repeat-count.
#[cfg(any(test, feature = "system_tests"))]
pub fn current_capability_slots() -> (usize, usize) {
    current_capabilities().map_or((0, 0), |t| (t.len(), t.capacity()))
}

/// **Read the running thread's own capability table** under its lock, for a test that needs each
/// occupied slot's key and not only the capability a known key reaches. Answers `None` before
/// this core runs a thread. The reader must not block or take `IPC_TABLES`.
///
/// Context: takes the running thread's own table lock.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane pin-capability-table-pre-1.
#[cfg(feature = "system_tests")]
pub fn with_current_capability_table<R>(
    read: impl FnOnce(&crate::capability_object::CapabilityTable) -> R,
) -> Option<R> {
    current_capabilities().map(|t| read(&t))
}

/// Hand the current thread a capability at an explicit `slot`, leaving lower slots empty.
///
/// [`grant`] fills the first free slot. Some conventions (nifeos/record:notes/abi.md, section 4) name a fixed
/// slot whose lower neighbors' emptiness is meaningful: a std program holding slot 4 with 2 and 3
/// empty has no network. The kernel's counterpart of `ThreadControlBlock::CAPABILITY_INSERT`.
pub fn grant_at(
    slot: u64,
    capability: crate::capability_object::Capability,
) -> Result<u64, crate::capability_object::Error> {
    current_capabilities().map_or(Err(crate::capability_object::Error::NoFreeSlot), |mut t| {
        t.insert_at(slot, capability)
            .map(capability_table::Key::bits)
    })
}

/// How many pages every `PageFrame` run the current thread holds names, summed
/// ([`crate::capability_object::Object::mappable_pages`]). Name provisional (the surface map budget lane,
/// 2026-10-21 UTC).
///
/// `user::entry`'s spawn sizes the new space's mapping log from it. It counts the table itself, so
/// a run placed with [`grant_at`] and absent from `Spawn::grants` is still counted.
pub(crate) fn current_mappable_pages() -> u64 {
    current_capabilities().map_or(0, |t| {
        t.iter().map(|(_, c)| c.object().mappable_pages()).sum()
    })
}

/// [`grant`], into the first free slot at or above `floor`: `RETYPE_OBJECT`'s third word, so a
/// `std` program can make objects without filling a fixed slot it was not given. Milestone 812
/// (`std::thread::spawn` runs real threads in one address space) added it.
pub(crate) fn grant_from(
    floor: u64,
    capability: crate::capability_object::Capability,
) -> Result<u64, crate::capability_object::Error> {
    current_capabilities().map_or(Err(crate::capability_object::Error::NoFreeSlot), |mut t| {
        t.insert_at_or_above(floor, capability)
            .map(capability_table::Key::bits)
    })
}

/// A copy of a capability the running thread holds, narrowed, about to be filed somewhere: the
/// source `slot` and the `rights` the copy keeps. [`Delegation::derive`] is the rule. Name
/// provisional.
///
/// The source is a slot, not a capability, so it is read in the same critical section that files
/// the copy, which excludes every revocation sweep. See nifeos/record:notes/capability-lifecycle.md
/// ("Delegation reads its source in the critical section that files the copy").
#[derive(Clone, Copy)]
pub(crate) struct Delegation {
    /// The source's slot in the running thread's table.
    pub slot: u64,
    /// The rights the copy keeps: a subset of the source's.
    pub rights: crate::capability_object::Rights,
}

impl Delegation {
    /// **The delegation rule**: the source exists, its holder was trusted to pass it on (`GRANT`),
    /// and the copy only narrows. Applied to a table the caller holds under a lock every sweep
    /// takes.
    pub(super) fn derive(
        self,
        table: &crate::capability_object::CapabilityTable,
    ) -> Result<crate::capability_object::Capability, moho_abi::Error> {
        // The crate's `derive`, which its proofs cover: an empty slot is `NoSuchSlot`, and the
        // two refusals of the rule (no `GRANT`, a wider request) are one answer on the system
        // call surface. The copy is filed by the caller, in whichever table receives it.
        table
            .derive(capability_table::Key::from_bits(self.slot), self.rights)
            .map_err(delegation_refusal)
    }
}

/// The system call surface's answer to a refused [`Delegation::derive`]. `#[cold]` and out of
/// line because `SEND`, `CALL` and `RECEIVE` all inline the delegation, and a refusal is never the
/// path a round trip takes: kept inline, this match put bytes on `script/fastpath-footprint`'s
/// closures for a branch no benchmark runs. Name provisional.
#[cold]
#[inline(never)]
fn delegation_refusal(error: crate::capability_object::Error) -> moho_abi::Error {
    match error {
        crate::capability_object::Error::NoSuchSlot | crate::capability_object::Error::StaleKey => {
            moho_abi::Error::NoSuchSlot
        }
        _ => moho_abi::Error::NotPermitted,
    }
}

/// File, in the running thread's own table, a capability derived from the one in `slot`, reading
/// the source and filing the copy under one hold of that table's lock ([`Delegation`] has why).
/// `Err` is `derive`'s, `NoSuchSlot` for an empty slot, or `TableFull` for a full table. Name
/// provisional.
pub(crate) fn grant_derived(
    slot: u64,
    derive: impl FnOnce(
        crate::capability_object::Capability,
    ) -> Result<crate::capability_object::Capability, moho_abi::Error>,
) -> Result<u64, moho_abi::Error> {
    let mut table = current_capabilities().ok_or(moho_abi::Error::NoSuchSlot)?;
    let src = table
        .get(capability_table::Key::from_bits(slot))
        .copied()
        .map_err(|_| moho_abi::Error::NoSuchSlot)?;
    let copy = derive(src)?;
    table
        .insert(copy)
        .map(capability_table::Key::bits)
        .map_err(|_| moho_abi::Error::TableFull)
}

/// **Drop the capability `t` staged to deliver, because a revocation took it.** If `t` waits
/// queued as a sender, its delivery now files nothing in the receiver's table, so it moves to its
/// rendezvous's slot-free queue, at the place its arrival gives it there: a receiver whose table is
/// full is then refused `TableFull` only while every waiting sender still needs a slot (architect
/// ruling, 2026-12-12 UTC, option B). Walks that rendezvous's sender queues, which only a sweep
/// pays.
///
/// Caller holds `IPC_TABLES`; `registry` is its rendezvous registry, passed apart from the thread
/// table the sweep walks.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake.
pub(super) fn drop_revoked_outgoing_capability(
    registry: &generational_table::Table<RendezvousPageAddress, MAXIMUM_RENDEZVOUS>,
    t: &mut Thread,
) {
    t.outgoing_capability = None;
    let Some(Wait::Rendezvous(ep, WaitRole::Sender)) = t.handshake.wait_on else {
        return;
    };
    // Only compared, never dereferenced unless the queue holds it: `t` is not used again.
    let me = core::ptr::NonNull::from(t);
    if let Some(rendezvous) = rendezvous_in(registry, ep) {
        rendezvous.sender_no_longer_needs_slot(me);
    }
}

/// Whether the running thread's table has a free slot at or above `floor`, without filing
/// anything: [`grant_from`]'s precondition, asked before a retype makes the object it would file.
///
/// Takes the running thread's own table lock and releases it before it answers, so the answer can
/// be stale by the time [`grant_from`] runs. Not called in interrupt context.
///
/// Name: provisional.
pub(crate) fn has_free_slot_from(floor: u64) -> bool {
    // The mask shifts a `u64` by `floor`, which the early return keeps below the table's size: a
    // table wider than 64 slots would shift by 64.
    const _: () = assert!(crate::capability_object::CAPABILITY_TABLE_SLOTS <= u64::BITS as usize);
    let Some(t) = current_capabilities() else {
        return false;
    };
    if floor >= crate::capability_object::CAPABILITY_TABLE_SLOTS as u64 {
        return false;
    }
    let mut occupied = 0u64;
    for (key, _) in t.iter() {
        occupied |= 1 << crate::capability_object::slot_index(key);
    }
    let mask = (u64::MAX << floor)
        & (u64::MAX >> (u64::BITS as usize - crate::capability_object::CAPABILITY_TABLE_SLOTS));
    mask & !occupied != 0
}
