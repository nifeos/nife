//! **Rendezvous**: creating one, and send, receive, call and reply on it, with capability transfer
//! and the stranding of callers whose server is gone. See nifeos/record:notes/scheduler/rendezvous.md.
//!
//! Name: provisional (milestone 840's lane, 2026-10-11 UTC; §271 (the scheduler file splits into
//! submodules of `sched`)).

use super::*;

/// Why creating an rendezvous failed. The two causes need telling apart because they call for opposite
/// responses: a full region means carve more memory and retry, a full registry means give up.
pub(super) enum RendezvousFailure {
    /// The region has no page left to retype. Nothing was spent.
    RegionFull,
    /// The registry is at [`MAXIMUM_RENDEZVOUS`]. Checked *before* spending a page, so nothing was
    /// spent.
    RegistryFull,
}

/// Create an rendezvous **in `region`'s memory** (milestone 19a): one page retyped and pinned, the
/// rendezvous at its start, a fresh generational name in the registry. The shared engine of the
/// `RETYPE_OBJECT` system call and the kernel's own [`create_rendezvous`]. Returns the name, or which
/// limit refused it; a refusal spends nothing.
///
/// Takes `IPC_TABLES`, and `MEMORY_REGION` beneath it.
pub(super) fn try_create_rendezvous_from(region: u64) -> Result<RendezvousId, RendezvousFailure> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().ok_or(RendezvousFailure::RegistryFull)?;

    // Checked before the retype, so a registry full of live entries spends no page.
    if sched.rendezvous_table.len() >= MAXIMUM_RENDEZVOUS {
        return Err(RendezvousFailure::RegistryFull);
    }

    // Rank: MEMORY_REGION (58) under IPC_TABLES (60) is a legal descent; the pin rides in the same lock
    // hold as the carve, so no destroy can race the page away (see retype_object_page).
    let phys = crate::memory_region::retype_object_page(
        region,
        crate::memory_region::ObjectKind::Rendezvous,
    )
    .ok_or(RendezvousFailure::RegionFull)?;

    // The page arrives zeroed, and an all-zero Rendezvous happens to be valid; write it explicitly
    // anyway, because "happens to be" is the kind of truth that stops being one silently.
    // SAFETY: fresh page, exclusively ours, direct-mapped.
    unsafe {
        (crate::arch::mmu::phys_to_virt(phys).get() as *mut Rendezvous).write(Rendezvous::new());
    };

    // The check above counts live entries, so a table with no free slot can still refuse the
    // insert. Then the count the retype took goes back; the page stays spent.
    let Some(name) = sched
        .rendezvous_table
        .insert_with_key(|_| RendezvousPageAddress::new(phys.get()))
        .ok()
        .map(Key::to_bits)
    else {
        crate::memory_region::release_object(region, crate::memory_region::ObjectKind::Rendezvous);
        return Err(RendezvousFailure::RegistryFull);
    };
    PEAK_RENDEZVOUS.fetch_max(sched.rendezvous_table.len(), Ordering::Relaxed);
    if sched.kernel_ep_region == Some(region) {
        KERNEL_CHUNK_RENDEZVOUS.fetch_add(1, Ordering::Relaxed);
    }
    Ok(name)
}

/// Create a rendezvous in `region`'s memory. `OutOfMemory` when the region is out of budget, and
/// `SystemTableFull` when the registry is full. The `RETYPE_OBJECT` system call's engine.
pub fn create_rendezvous_from(region: u64) -> Result<RendezvousId, moho_abi::Error> {
    try_create_rendezvous_from(region).map_err(|failure| match failure {
        RendezvousFailure::RegionFull => moho_abi::Error::OutOfMemory,
        RendezvousFailure::RegistryFull => moho_abi::Error::SystemTableFull,
    })
}

/// Create an IPC rendezvous on the kernel's own budget, from chunks carved lazily and grown on
/// demand, and return the name that goes inside an `Object::Rendezvous`.
///
/// Panics on the unrecoverable: the registry at [`MAXIMUM_RENDEZVOUS`], the chunk bound reached, or
/// no memory left to carve. `pub(crate)`, so the system tests cannot call it: the chunks are never
/// freed, so a test endpoint made here would cost the boot a page for good. A test carves from a
/// region it owns with [`create_rendezvous_from`]. See nifeos/record:notes/scheduler/rendezvous.md.
///
/// Takes `IPC_TABLES` (a new chunk is carved under it) and releases it before
/// `try_create_rendezvous_from` takes it again.
pub(crate) fn create_rendezvous() -> RendezvousId {
    loop {
        // Take, or lazily carve, the current chunk.
        let region = {
            let mut guard = IPC_TABLES.lock();
            let sched = guard.as_mut().expect("no scheduler");
            match sched.kernel_ep_region {
                Some(r) => r,
                None => {
                    assert!(
                        sched.kernel_ep_chunks < MAXIMUM_KERNEL_EP_CHUNKS,
                        "the kernel carved all {MAXIMUM_KERNEL_EP_CHUNKS} rendezvous chunks; \
                         with {MAXIMUM_RENDEZVOUS} registry slots this should be unreachable",
                    );
                    let r = crate::memory_region::create(KERNEL_EP_CHUNK_PAGES)
                        .expect("no memory for a kernel rendezvous chunk");
                    sched.kernel_ep_chunks += 1;
                    sched.kernel_ep_region = Some(r);
                    r
                }
            }
        };

        match try_create_rendezvous_from(region) {
            Ok(ep) => return ep,
            // The chunk is spent. Drop it and let the next pass carve a fresh one; the loop runs at
            // most twice per call, because a fresh chunk always has a page. Clearing the handle is
            // what "forgotten deliberately" means in the field's doc comment: the pages stay pinned
            // and the endpoints already in them stay live.
            Err(RendezvousFailure::RegionFull) => {
                let mut guard = IPC_TABLES.lock();
                let sched = guard.as_mut().expect("no scheduler");
                // Only clear the handle we just failed on. Another core may already have replaced it.
                if sched.kernel_ep_region == Some(region) {
                    sched.kernel_ep_region = None;
                }
            }
            Err(RendezvousFailure::RegistryFull) => {
                panic!(
                    "out of rendezvous points: {MAXIMUM_RENDEZVOUS} live at once, raise \
                    MAXIMUM_RENDEZVOUS"
                )
            }
        }
    }
}

// --- Notifications: milestone 151 (notification objects), DECISIONS §101 (notification objects)
//
// The asynchronous half of IPC: a word a signaller ORs into and a waiter takes. The decision core
// (what a signal, a wait and a poll do) is `inter_process_communication::notification`, proved
// there; what lives here is what the crate cannot see: the registry, the mailboxes, the wake, and
// the TCB binding, which reaches into another object's wait queue. See nifeos/record:notes/notification-objects.md.

/// Widen a three-word IPC message `m` into the five-word mailbox, with `badge` (the badge on the
/// endpoint capability the sender invoked, 0 when unbadged) in word 3 and zero in word 4. Only a
/// fault or exit message (DECISIONS §26 (the fault endpoint)) fills the top two otherwise, so the
/// fault path reuses the rendezvous machinery. A plain `SEND` carries its badge because §242 (a
/// system log) stamps every record from it; see nifeos/record:notes/scheduler/rendezvous.md.
pub(super) fn wide(m: [u64; 3], badge: u64) -> [u64; 5] {
    [m[0], m[1], m[2], badge, 0]
}

/// **Send three words `msg` to rendezvous `ep`, blocking until a receiver takes them.**
///
/// A receiver already waiting gets the message in its mailbox and is woken, and nobody blocks.
/// Otherwise the message is parked in our own mailbox, we join the sender queue and block, and a
/// later receiver collects it and wakes us. A user thread reaches this through the `SEND` method.
/// A stale `ep` sets the abort flag and an interrupt-carrying one the refusal flag, instead.
/// See nifeos/record:notes/scheduler/rendezvous.md.
///
/// Takes `IPC_TABLES`; may block.
#[inline(always)]
pub fn ipc_send(ep: RendezvousId, msg: [u64; 3]) {
    ipc_send_badged(ep, msg, 0);
}

/// **Sends that found no receiver waiting and blocked, since boot, in the bench build.**
///
/// `ipc_rtt`'s row is the receiver-first mode of its ping-pong, in which every send meets a waiting
/// receiver (calef, 2026-10-22 UTC, on milestone 939 (the icount bench runs without a preemption
/// tick in its windows)). `kernel/src/bench/ipc.rs` reads this across the row's window and fails
/// the run if it moved, so a change that flips the row to sender-first stops the bench rather
/// than reading as a step in the floor.
///
/// Name: provisional, minted 2026-10-22 (UTC) by milestone 939's lane.
#[cfg(feature = "bench")]
pub(crate) fn sends_blocked() -> u64 {
    SENDS_BLOCKED.load(core::sync::atomic::Ordering::Relaxed)
}

#[cfg(feature = "bench")]
static SENDS_BLOCKED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// [`ipc_send`] through a badged endpoint capability: the receiver's `RECEIVE` sees `badge` in word 3
/// (milestone 613 (a system log service), provisional; see [`wide`] for why a plain send carries
/// it). The system call layer passes the badge of the capability the sender invoked, so it is the
/// kernel's word and never the sender's. [`ipc_call_badged`] is the same split for `CALL`.
// In the pinned hot section: milestone 796 (pin the hot trap path's placement).
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".text.hot.sched.ipc_send_badged")
)]
pub fn ipc_send_badged(ep: RendezvousId, msg: [u64; 3], badge: u64) {
    round_trip_mark!(OperationEntered);
    // E3's footprint-perturbation experiment (milestone 134): reachable but never taken; see
    // `crate::fastpath_pad` for what this is and why it costs nothing when the feature is off.
    #[cfg(feature = "fastpath_pad")]
    crate::fastpath_pad::maybe_pad();
    let msg = wide(msg, badge);
    let block = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        let current = current_thread_id();

        // A stale rendezvous (its region was revoked): mark this send aborted and do not block. The
        // kernel-side `ipc_send` wrapper never hits this (its endpoints are never revoked); the
        // system call layer reads the flag and returns an error.
        let Some(rendezvous) = rendezvous_of(sched, ep) else {
            set_ipc_aborted(sched, current);
            return;
        };
        // The running thread's token: if it queues, it stays live, since a thread queued on a
        // rendezvous is Blocked, which the reaper never touches. Every verdict that did not queue
        // it hands it back, and it goes home to the thread (`hold_token`).
        match rendezvous.send(take_token(sched, current)) {
            inter_process_communication::SendVerdict::Rendezvous(receiver, me) => {
                hold_token(me);
                let receiver = hold_token(receiver);
                let r = sched.threads.get_mut(receiver).unwrap();
                r.mailbox = msg;
                r.handshake.serve(); // delivered: this wake passes the boot-8 gate
                trace::record(trace::Event::Served, receiver, 1);
                wake(sched, receiver);
                false
            }
            inter_process_communication::SendVerdict::Blocked => {
                #[cfg(feature = "bench")]
                SENDS_BLOCKED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                // `send` has already queued `current` as a sender; we record why it is parked.
                let me = sched.threads.get_mut(current).unwrap();
                me.mailbox = msg;
                me.handshake.park(Wait::Rendezvous(ep, WaitRole::Sender)); // only a collecting receiver may wake us
                trace::record(trace::Event::BlockSelf, current, ep as u8);
                true
            }
            // The rendezvous carries an interrupt (§101 ruling B): nothing was delivered or queued.
            inter_process_communication::SendVerdict::Refused(me) => {
                hold_token(me);
                set_ipc_refused(sched, current);
                false
            }
        }
    };

    // Block OUTSIDE the lock (rule 1), and only after we have already recorded ourselves as
    // blocked, so a timer-driven `schedule()` in the gap does the right thing either way.
    if block {
        schedule();
    }
}

/// **Receive three words from an rendezvous, blocking until one arrives.** The mirror of
/// [`ipc_send`].
// In the pinned hot section: milestone 796 (pin the hot trap path's placement).
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".text.hot.sched.ipc_receive")
)]
pub fn ipc_receive(ep: RendezvousId) -> [u64; 5] {
    round_trip_mark!(OperationEntered);
    let immediate = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        let current = current_thread_id();

        // A stale rendezvous (revoked): mark aborted and return a placeholder; the system call layer sees
        // the flag and errors. (A thread revoked *while blocked* below is handled the same way: the
        // reaper sets the flag and wakes it, and it returns its stale mailbox for the layer to drop.)
        let Some(rendezvous) = rendezvous_of(sched, ep) else {
            set_ipc_aborted(sched, current);
            return [0, 0, 0, 0, 0];
        };
        // One lookup serves both things this path needs from the running thread: whether it is
        // bound, and its token.
        let me = sched.threads.get_mut(current).expect("running thread");
        let bound = me.bound_notification.is_some();
        let Some(token) = me.own_token.take() else {
            missing_token()
        };
        // A bound notification's pending signal ends the receive before it can block, ahead of a
        // queued sender because it arrived earlier (DECISIONS §101). An arm of the decision, not an
        // early return, which would duplicate the unlock path.
        if bound && let Some(word) = take_bound_signal(sched, current) {
            hold_token(token);
            Some(bound_delivery(word))
        } else {
            // As in ipc_send: the running thread's token, and Blocked-while-queued keeps it live.
            match rendezvous.receive(token) {
                // An interrupt already fired while we were not waiting. Take it and do not block.
                inter_process_communication::ReceiveVerdict::Signal(me) => {
                    hold_token(me);
                    Some([1, 0, 0, 0, 0])
                }
                inter_process_communication::ReceiveVerdict::FromSender(sender, me) => {
                    hold_token(me);
                    let sender = hold_token(sender);
                    let msg = sched.threads.get(sender).unwrap().mailbox;
                    // A **dead sender** (a §26 corpse) and a **caller** (its outgoing cap is the
                    // one-shot Reply a CALL minted, §12 (call/reply IPC)) get their words delivered
                    // and are not woken as a completed send: the corpse never runs again, and the
                    // caller is answered `Gone` (§246 (a plain `RECEIVE` never takes a capability),
                    // PROVISIONAL number). See `collected_without_serving`.
                    let leave_blocked = matches!(
                        sched.threads.get(sender).unwrap().outgoing_capability,
                        Some(c) if matches!(*c.object(), crate::capability_object::Object::Reply(..))
                    ) || sched.threads.get(sender).unwrap().handshake.state
                        == State::Dead;
                    if !leave_blocked {
                        // A plain RECEIVE delivers no capability: drop the delegation a `SEND_CAPABILITY`
                        // sender parked, or it rides that sender's next plain `SEND` to another
                        // rendezvous. The sender keeps its own copy.
                        sched.threads.get_mut(sender).unwrap().outgoing_capability = None;
                        // Collected: the sender's rendezvous is complete, which is what lets its
                        // wake through the boot-8 gate.
                        sched.threads.get_mut(sender).unwrap().handshake.serve();
                        trace::record(trace::Event::Served, sender, 2);
                        wake(sched, sender);
                    } else {
                        // A corpse or a caller: neither is woken as a completed send. Out of line,
                        // because neither is on the fastpath, and keeping both arms here put
                        // x86_64's `ipc_send_receive` past `script/fastpath-footprint`'s band.
                        collected_without_serving(sched, sender);
                    }
                    Some(msg)
                }
                inter_process_communication::ReceiveVerdict::Blocked => {
                    // `receive` has already queued `current` as a receiver.
                    let me = sched.threads.get_mut(current).unwrap();
                    me.handshake.park(Wait::Rendezvous(ep, WaitRole::Receiver)); // only a delivering sender may wake us
                    trace::record(trace::Event::BlockSelf, current, ep as u8);
                    None
                }
            }
        }
    };

    match immediate {
        Some(msg) => msg,
        None => {
            schedule(); // blocks; a sender fills our mailbox and wakes us
            let guard = IPC_TABLES.lock();
            let sched = guard.as_ref().expect("no scheduler");
            let t = sched.threads.get(current_thread_id()).unwrap();
            // The boot-8 gate makes an undelivered resume unreachable; this is its tripwire,
            // loud in every QEMU test build, on the path where the strand was observed.
            debug_assert!(
                t.handshake.is_delivered(),
                "receive resumed with nothing delivered"
            );
            t.mailbox
        }
    }
}

/// The x1 value a `RECEIVE_CAPABILITY` returns when no capability accompanied the message. Mirrors
/// `moho_abi::rendezvous::NO_CAPABILITY`; kept here too so the scheduler names it without reaching into the ABI.
pub(super) const NO_CAPABILITY: u64 = u64::MAX;

/// The lowest slot a delivered capability is filed in. Slot 0 is left to the receiver, so `0` in a
/// `RECEIVE_CAPABILITY`'s word 1 is a refusal and never a delivered slot (nifeos/nife#4828).
pub(super) const FIRST_DELIVERY_SLOT: u64 = 1;

/// **A `CALL` met a receiver parked in plain `RECEIVE`** (§246 (a plain `RECEIVE` never takes a
/// capability), PROVISIONAL number; calef's ruling A, 2026-10-04 UTC). The receiver gets the
/// request's words exactly as it would had the caller parked first (`ipc_receive`'s collect), and
/// no capability: a plain `RECEIVE` has no slot it asked to have filled, and the Reply would be one
/// it never reads. The caller is answered `Gone`, since no Reply exists for anyone to send. Caller
/// holds `IPC_TABLES`; `caller` is the running thread and has not parked.
///
/// `#[cold]` and out of line for `set_ipc_aborted`'s reason: every `CALL` server in the tree
/// receives with `RECEIVE_CAPABILITY`, so the `CALL` fastpath pays one branch for this and none of its bytes.
#[cold]
#[inline(never)]
pub(super) fn call_meets_plain_receive(
    sched: &mut IpcTables,
    receiver: ThreadId,
    caller: ThreadId,
    msg: [u64; 2],
    badge: u64,
) {
    let r = sched.threads.get_mut(receiver).unwrap();
    r.mailbox = [msg[0], msg[1], 0, badge, 0];
    r.handshake.serve(); // delivered: this wake passes the boot-8 gate
    trace::record(trace::Event::Served, receiver, 5);
    wake(sched, receiver);
    set_ipc_aborted(sched, caller);
}

/// **A plain `RECEIVE` collected a `sender` it does not wake as a completed send**: a corpse or a
/// caller.
///
/// A dead sender (a DECISIONS §26 corpse) waits on nothing now and is never woken; its label goes
/// to the receiver, the running thread. A caller is answered `Gone` (§246 (a plain `RECEIVE` never
/// takes a capability), PROVISIONAL number), the sender-first half of [`call_meets_plain_receive`],
/// and `set_ipc_aborted` drops the Reply in its `outgoing_capability`, the only copy.
///
/// The caller holds `IPC_TABLES`; `rendezvous.receive` has already popped `sender`.
#[cold]
#[inline(never)]
pub(super) fn collected_without_serving(sched: &mut IpcTables, sender: ThreadId) {
    if sched.threads.get(sender).unwrap().handshake.state == State::Dead {
        let corpse = sched.threads.get_mut(sender).unwrap();
        corpse.handshake.wait_on = None;
        let label = corpse.fault_label;
        hand_over_label(sched.threads.get(current_thread_id()).unwrap(), label);
    } else {
        set_ipc_aborted(sched, sender);
        wake(sched, sender);
    }
}

/// **Hand a death message's `label` to the supervisor `receiver`**, in argument register 5 of
/// its saved user frame (`x5`, `a5` or `r9`; DECISIONS §148 (a supervisor restarts by asking),
/// ruling R3).
///
/// Beside the mailbox, so only a death pays for the sixth word. Only a plain `RECEIVE` by a user
/// thread gets it, and no ordinary message writes it there, so a child cannot forge one. A
/// `RECEIVE_CAPABILITY` gets the sender's word 2 in the same register instead (nifeos/nife#4889).
/// See nifeos/record:notes/scheduler/rendezvous.md.
///
/// The caller holds `IPC_TABLES`.
///
/// Name: provisional, milestone 105 (the two forks)'s lane, 2026-10-05 (UTC). An alternative, `deliver_fault_label`, was suggested
/// to match its siblings `deliver_death` and `deliver_capability`.
#[cold]
#[inline(never)]
pub(super) fn hand_over_label(receiver: &crate::thread::Thread, label: u64) {
    if receiver.receiving_capability || receiver.space.is_none() {
        return;
    }
    if let Some(stack) = receiver.stack.as_ref() {
        // SAFETY: `receiver` is a user thread (it has an address space) parked in, or running, a
        // plain RECEIVE it trapped into from user mode, so its frame is at its stack top; it is
        // blocked or is this core's current thread, and IPC_TABLES is held, so nothing else writes it.
        unsafe { crate::arch::exceptions::set_user_arg(stack.top(), 5, label) };
    }
}

/// **Refuse a parked `RECEIVE_CAPABILITY` whose table has no room for what a sender carries**
/// (architect ruling, 2026-12-09 UTC, option B): the receiver wakes to `TableFull`
/// ([`set_receive_table_full`]) and the sender, which met it in `send`, tries the next receiver or
/// queues as an ordinary sender, so a later receive that has made room collects it. Nothing is
/// dropped: neither the `CALL`'s Reply nor the delegated capability left the sender.
///
/// `#[cold]`: a server receiving into a full table is a fault in the server, never the round trip.
///
/// The caller holds `IPC_TABLES`; `send` has already popped `receiver` and its token is home.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane ipc-full-table-refuses.
#[cold]
#[inline(never)]
fn refuse_full_receiver(sched: &mut IpcTables, receiver: ThreadId) {
    set_receive_table_full(sched, receiver);
    wake(sched, receiver);
}

/// **A receiver whose capability table is full receives on `rendezvous`**: a pending signal or the
/// oldest sender that needs no slot, else it queues. `Err` gives its token back, with nothing
/// changed, when every sender here needs a slot (`Rendezvous::receive_slot_free`).
///
/// `#[cold]` for [`refuse_full_receiver`]'s reason: a server receiving into a full table is a fault
/// in the server, never the round trip.
///
/// Caller holds `IPC_TABLES`, which guards `rendezvous`.
///
/// Name: provisional, minted 2026-12-26 (UTC) by lane/5411-direct-map-typed-addresses.
#[cold]
#[inline(never)]
fn receive_with_full_table(
    rendezvous: &mut Rendezvous,
    receiver: Unqueued<Thread>,
) -> Result<inter_process_communication::ReceiveVerdict<Thread>, Unqueued<Thread>> {
    rendezvous.receive_slot_free(receiver)
}

/// **Send a `capability` the caller minted, plus one `data` word and `badge`, to `ep`.**
///
/// A receiver parked in `RECEIVE_CAPABILITY` gets the capability filed in its table and the slot in its
/// mailbox, and is woken; a plain `RECEIVE` gets the data word and no capability. Otherwise the
/// word and the capability are parked for a later receiver. A receiver whose table has no room is
/// refused with `TableFull` and the capability stays with the sender ([`refuse_full_receiver`]). A copy of a held capability goes through [`inter_process_communication_delegate_capability`]
/// ([`Delegation`]); only system tests call this, hence the `allow`.
///
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `inter_process_communication_send_capability` under the capability ruling of 2026-10-06 (UTC).
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub fn inter_process_communication_send_capability(
    ep: RendezvousId,
    data: u64,
    capability: crate::capability_object::Capability,
    badge: u64,
) {
    let sent =
        inter_process_communication_send_capability_from(ep, data, badge, |_, _| Ok(capability));
    debug_assert!(sent.is_ok(), "a minted capability has no source to lose");
}

/// **`SEND_CAPABILITY`'s body: send a narrowed copy of a capability the running thread holds.** The source
/// is read, checked and copied under the `IPC_TABLES` hold that delivers or parks the copy, so no
/// revocation sweep can fall between the read and the filing ([`Delegation`]). `Err` is the source's
/// answer (`NoSuchSlot`, `NotPermitted`), with nothing sent; a stale or refusing rendezvous is
/// reported as before, through `take_ipc_aborted`. Name provisional.
pub(crate) fn inter_process_communication_delegate_capability(
    ep: RendezvousId,
    data: u64,
    delegation: Delegation,
    badge: u64,
) -> Result<(), moho_abi::Error> {
    inter_process_communication_send_capability_from(ep, data, badge, |sched, current| {
        let table = sched
            .threads
            .capabilities(current)
            .ok_or(moho_abi::Error::NoSuchSlot)?;
        delegation.derive(&table.lock())
    })
}

/// The body [`inter_process_communication_send_capability`] and [`inter_process_communication_delegate_capability`] share. `source` runs first, under the hold,
/// and its error returns before the rendezvous is touched, which is the order the system call layer
/// answered in when it read the source itself.
pub(super) fn inter_process_communication_send_capability_from(
    ep: RendezvousId,
    data: u64,
    badge: u64,
    source: impl FnOnce(
        &IpcTables,
        ThreadId,
    ) -> Result<crate::capability_object::Capability, moho_abi::Error>,
) -> Result<(), moho_abi::Error> {
    let block = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        let current = current_thread_id();
        let capability = source(sched, current)?;

        let Some(rendezvous) = rendezvous_of(sched, ep) else {
            set_ipc_aborted(sched, current);
            return Ok(()); // stale rendezvous: aborted, system call layer errors
        };
        // As in ipc_send. A receiver whose table cannot take the capability is refused and the
        // next one tried, until one takes it or this sender queues (`refuse_full_receiver`). It
        // queues among the senders that need a slot, which a full receiver passes over
        // (architect ruling, 2026-12-12 UTC, option B).
        let mut token = take_token(sched, current);
        loop {
            match rendezvous.send_needing_slot(token) {
                inter_process_communication::SendVerdict::Rendezvous(receiver, me) => {
                    hold_token(me);
                    let receiver = hold_token(receiver);
                    let (r, capabilities) =
                        sched.threads.get_mut_with_capabilities(receiver).unwrap();
                    if r.receiving_capability {
                        let slot = deliver_capability(capabilities, capability);
                        if slot == NO_CAPABILITY {
                            refuse_full_receiver(sched, receiver);
                            token = take_token(sched, current);
                            continue;
                        }
                        // Word 3 carries the sender's badge (milestone 599 (a frame per filesystem client channel)): the same store that used to
                        // write a zero here, so RECEIVE_CAPABILITY surfaces it at no extra instruction on this path.
                        r.mailbox = [data, slot, 0, badge, 0];
                        // A capability was installed, so RECEIVE_CAPABILITY's x1 is a real slot (milestone 634 (a plain SEND
                        // received by RECEIVE_CAP never hands the receiver a sender-chosen slot)).
                        r.capability_delivered = true;
                    } else {
                        // A plain RECEIVE takes no capability (§246 (a plain `RECEIVE` never takes a
                        // capability), PROVISIONAL number): the data word arrives, the copy is dropped,
                        // and the sender keeps its own.
                        r.mailbox = [data, 0, 0, badge, 0];
                    }
                    r.handshake.serve(); // delivered: this wake passes the boot-8 gate
                    trace::record(trace::Event::Served, receiver, 3);
                    wake(sched, receiver);
                    break false;
                }
                inter_process_communication::SendVerdict::Blocked => {
                    // `send` queued `current`; we park the data word and the capability to hand over.
                    // Word 3 is the badge, read back by the eventual RECEIVE_CAPABILITY (milestone 599).
                    let me = sched.threads.get_mut(current).unwrap();
                    me.mailbox = [data, 0, 0, badge, 0];
                    me.outgoing_capability = Some(capability);
                    me.handshake.park(Wait::Rendezvous(ep, WaitRole::Sender)); // only a collecting receiver may wake us
                    trace::record(trace::Event::BlockSelf, current, ep as u8);
                    break true;
                }
                // As in `ipc_send`. The capability stays with the sender: it was never moved.
                inter_process_communication::SendVerdict::Refused(me) => {
                    hold_token(me);
                    set_ipc_refused(sched, current);
                    break false;
                }
            }
        }
    };

    if block {
        schedule();
    }
    Ok(())
}

/// **File a capability an IPC is delivering in the receiving thread's table**, or [`NO_CAPABILITY`] if the
/// table is full, in which case every caller refuses the delivery and the capability stays with its
/// sender (architect ruling, 2026-12-09 UTC, option B). Caller holds `IPC_TABLES`; this takes the
/// table's own lock beneath it (rank 60 then 57, `sync::rank::CAPABILITY_TABLE`).
///
/// **Out of line, one copy for the three delivering paths** (`inter_process_communication_send_capability`, `ipc_call`'s hand-off
/// to a waiting server, and `inter_process_communication_receive_capability`'s collect): inlined, the second lock's mask, rank
/// check and release grew both fastpath closures past their band. Name provisional.
///
/// **Never slot 0** (nifeos/nife#4828). A refusal answers its `moho_abi::Error` in word 0 and zeroes
/// words 1 to 5, so word 1 is `0` there; a delivery filed in slot 0 would answer the same `0` and
/// nothing reading the six words could tell the two apart, even though a delegation from an unbadged
/// sender whose first word is an error code is exactly that shape. Filing every delivery at or above
/// slot 1 makes `0` in word 1 mean a refusal for certain. A table with only slot 0 free is therefore
/// full for a delivery, and the refusal is the same `NO_CAPABILITY` a full table already answers.
#[inline(never)]
// In the pinned hot section: milestone 796 (pin the hot trap path's placement).
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".text.hot.sched.deliver_capability")
)]
pub(super) fn deliver_capability(
    table: &CapabilityTableLock,
    capability: crate::capability_object::Capability,
) -> u64 {
    table
        .lock()
        .insert_at_or_above(FIRST_DELIVERY_SLOT, capability)
        .map_or(NO_CAPABILITY, capability_table::Key::bits)
}

/// **File the capability the sender a receive on `rendezvous` would collect carries**, in
/// `receiver`'s table, before the receive collects it. Returns the slot, [`NO_CAPABILITY`] when that
/// sender carries none or no sender would be collected, and `Err` when the table is full, with
/// nothing changed: the sender stays queued and keeps its capability (architect rulings,
/// 2026-12-09 and 2026-12-12 UTC, both option B), and the caller tries the senders that need no
/// slot instead. The insert is the check, so a sibling thread sharing the table cannot fill it
/// between a check and the filing.
///
/// [`Rendezvous::next_sender`] names exactly the sender the next `receive` collects (its Kani
/// proof), so the copy filed here belongs to the sender the caller then collects.
///
/// Caller holds `IPC_TABLES`; takes `receiver`'s table lock beneath it.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane ipc-full-table-refuses.
#[inline(always)]
pub(super) fn file_next_senders_capability(
    sched: &mut IpcTables,
    rendezvous: &Rendezvous,
    receiver: ThreadId,
) -> Result<u64, ()> {
    let Some(head) = rendezvous.next_sender() else {
        return Ok(NO_CAPABILITY);
    };
    // SAFETY: a queued thread is live while its token is queued (`Threads::mint_token`'s first
    // obligation), `IPC_TABLES` (held by the caller) serializes access to every `Thread`, and
    // only the id is read, through a pointer no other live reference aliases mutably.
    let sender = unsafe { (*head.as_ptr()).id };
    let Some(capability) = sched
        .threads
        .get(sender)
        .and_then(|s| s.outgoing_capability)
    else {
        return Ok(NO_CAPABILITY);
    };
    let table = sched
        .threads
        .capabilities(receiver)
        .expect("running thread");
    match deliver_capability(table, capability) {
        NO_CAPABILITY => Err(()),
        slot => Ok(slot),
    }
}

/// **Finish a receive that collected `sender`**, whose capability (if it carried one) is already
/// filed at `slot` by [`file_next_senders_capability`]. Returns the six words as
/// `RECEIVE_CAPABILITY` returns them: `x0` word 0, `x1` the slot (never 0, nifeos/nife#4828),
/// `x2` word 1 (0 for a `SEND_CAPABILITY`), `x3` the sender's badge (milestone 599), and `x4`
/// `moho_abi::rendezvous::REPLY_DELIVERED` exactly when `x1` is this caller's Reply (milestone
/// 706), else 0. `x5` is the sender's word 2 when no capability came, and `0` when one did
/// (nifeos/nife#4889).
///
/// A caller's staged capability is the one-shot Reply the kernel minted for its `CALL` (§12), and
/// it stays blocked awaiting its answer. A `SEND_CAPABILITY` sender's send is complete, so it is
/// woken, unless it is a corpse, which waits on nothing now and is never woken (as in
/// [`collected_without_serving`]).
///
/// Caller holds `IPC_TABLES`; `rendezvous.receive` has already popped `sender`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane ipc-full-table-refuses.
#[inline(always)]
pub(super) fn collected_sender_delivery(
    sched: &mut IpcTables,
    sender: ThreadId,
    slot: u64,
) -> [u64; 6] {
    let s = sched.threads.get_mut(sender).unwrap();
    let msg = s.mailbox;
    let capability = s.outgoing_capability.take();
    debug_assert_eq!(
        capability.is_some(),
        slot != NO_CAPABILITY,
        "a collected sender's capability was not the one filed for it"
    );
    let is_reply = matches!(capability, Some(c) if matches!(*c.object(), crate::capability_object::Object::Reply(..)));
    if is_reply {
        return [
            msg[0],
            slot,
            msg[1],
            msg[3],
            moho_abi::rendezvous::REPLY_DELIVERED,
            0,
        ];
    }
    if s.handshake.state == State::Dead {
        s.handshake.wait_on = None;
    } else {
        // Collected: the sender's rendezvous is complete (the boot-8 gate).
        s.handshake.serve();
        trace::record(trace::Event::Served, sender, 4);
        wake(sched, sender);
    }
    debug_assert!(
        slot == NO_CAPABILITY || msg[2] == 0,
        "a capability-carrying sender parked a word 2"
    );
    [msg[0], slot, msg[1], msg[3], 0, msg[2]]
}

/// **Receive a data word and, if one was sent, a capability.** The mirror of [`inter_process_communication_send_capability`], and
/// the receiver's half of delegation. Returns `[data, received_slot, w1, badge, tag, w2]`, where
/// `received_slot` is where an incoming capability landed in *our* capability table (never 0, so a
/// refusal's 0 is unambiguous: nifeos/nife#4828), or [`NO_CAPABILITY`]
/// if the message carried none, and `badge` is the badge on the endpoint capability the sender
/// invoked (milestone 599, provisional; 0 when the sender's capability was unbadged). `w2` is the
/// sender's word 2 when the message carried no capability, and 0 otherwise (nifeos/nife#4889).
///
/// A capability-carrying send and this share the ordinary sender/receiver queues, so either side
/// may arrive first, exactly as with the plain path.
///
/// **A full table refuses the delivery, and sends that need no slot overtake it** (ruled
/// 2026-12-12 UTC, option B). With room, this takes the oldest sender. With none, it takes the
/// oldest that needs no slot, leaving the rest untouched; only when every sender needs a slot does
/// it return a placeholder with `take_ipc_aborted` and `take_receive_table_full` set (`TableFull`).
///
/// # BUGS
/// - The kernel's own callers (keyboard service, IPC bench, stack-depth probe) do not read
///   `take_ipc_aborted`; a refusal reaches them as placeholder words. None fills its table today.
///
// In the pinned hot section: milestone 796 (pin the hot trap path's placement).
/// Name: provisional, minted 2026-10-27 (UTC) by lane capability-sweep-3. Spelled out from
/// `inter_process_communication_receive_capability` under the capability ruling of 2026-10-06 (UTC).
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".text.hot.sched.ipc_receive_capability")
)]
pub fn inter_process_communication_receive_capability(ep: RendezvousId) -> [u64; 6] {
    round_trip_mark!(OperationEntered);
    let immediate = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        let current = current_thread_id();

        let Some(rendezvous) = rendezvous_of(sched, ep) else {
            set_ipc_aborted(sched, current);
            return [0, 0, 0, 0, 0, 0]; // stale rendezvous: aborted, system call layer errors
        };
        // One lookup for the binding test and the token, as in `ipc_receive`.
        let me = sched.threads.get_mut(current).expect("running thread");
        let bound = me.bound_notification.is_some();
        let Some(token) = me.own_token.take() else {
            missing_token()
        };
        // The binding's receive-side half, exactly as in `ipc_receive`.
        if bound && let Some(word) = take_bound_signal(sched, current) {
            hold_token(token);
            let b = bound_delivery(word);
            Some([b[0], b[1], b[2], b[3], b[4], 0])
        } else {
            // What the sender this receive would collect carries is filed first, and the insert
            // is the check (architect ruling, 2026-12-09 UTC, option B). A full table passes over
            // every sender that needs a slot, untouched, to the oldest that needs none (ruling of
            // 2026-12-12 UTC, option B), and refuses this receive with `TableFull` only when
            // none waits.
            let (verdict, slot) = match file_next_senders_capability(sched, rendezvous, current) {
                Ok(slot) => (rendezvous.receive(token), slot),
                Err(()) => match receive_with_full_table(rendezvous, token) {
                    Ok(verdict) => (verdict, NO_CAPABILITY),
                    Err(token) => {
                        hold_token(token);
                        set_receive_table_full(sched, current);
                        return [0, 0, 0, 0, 0, 0]; // refused: the system call layer answers TableFull
                    }
                },
            };
            match verdict {
                // An interrupt signal is not a delegation; it carries no capability and no badge.
                inter_process_communication::ReceiveVerdict::Signal(me) => {
                    hold_token(me);
                    Some([1, NO_CAPABILITY, 0, 0, 0, 0])
                }
                inter_process_communication::ReceiveVerdict::FromSender(sender, me) => {
                    hold_token(me);
                    let sender = hold_token(sender);
                    Some(collected_sender_delivery(sched, sender, slot))
                }
                inter_process_communication::ReceiveVerdict::Blocked => {
                    let me = sched.threads.get_mut(current).unwrap();
                    // Clear before parking: whoever wakes us sets this iff it installs a
                    // capability, so a plain SEND (which installs none) leaves it false (milestone 634).
                    me.capability_delivered = false;
                    // And say which receive this is, so a sender that meets us may install one
                    // (§246, PROVISIONAL number). Cleared when this receive resumes, below, so a
                    // later plain RECEIVE parks with it false.
                    me.receiving_capability = true;
                    me.handshake.park(Wait::Rendezvous(ep, WaitRole::Receiver)); // only a delivering sender may wake us
                    trace::record(trace::Event::BlockSelf, current, ep as u8);
                    None
                }
            }
        }
    };

    match immediate {
        Some(msg) => msg,
        None => {
            schedule(); // a capability-carrying sender fills our mailbox and wakes us
            let mut guard = IPC_TABLES.lock();
            let sched = guard.as_mut().expect("no scheduler");
            let t = sched.threads.get_mut(current_thread_id()).unwrap();
            debug_assert!(
                t.handshake.is_delivered(),
                "receive_capability resumed with nothing delivered"
            );
            // No longer parked in RECEIVE_CAPABILITY (§246, PROVISIONAL number). Cleared here rather than
            // at a plain RECEIVE's park, which keeps the store off `ipc_send_receive`'s closure:
            // with it there, x86_64's closure went over `script/fastpath-footprint`'s 5% band.
            t.receiving_capability = false;
            // The whole mailbox: RECEIVE_CAPABILITY's three words, the sender's badge at m[3] (milestone 599),
            // and `w4`, which is `moho_abi::notification::BOUND` when the bound notification ended this
            // receive, `moho_abi::rendezvous::REPLY_DELIVERED` when a CALL's Reply was installed
            // (milestone 706, written by `ipc_call_badged`), and `0` for every other delivery a
            // sender or the kernel's death path makes (milestone 151).
            // **x1 is NO_CAPABILITY unless a capability was installed for this delivery** (milestone 634,
            // fatal risk 7). A plain SEND that reached us parked drops its three words straight into
            // the mailbox, so m[1] is the sender's chosen word; returning it would hand a sender a
            // slot number where a CALL server reads a reply slot. A bound-notification delivery is
            // exempt: its x4 == BOUND and its m[1] is the notification word, not a sender's choice.
            let m = t.mailbox;
            if t.capability_delivered || m[4] == moho_abi::notification::BOUND {
                [m[0], m[1], m[2], m[3], m[4], 0]
            } else {
                [m[0], NO_CAPABILITY, m[1], m[3], 0, m[2]]
            }
        }
    }
}

/// **Call: send two words `msg` to `ep` and block until replied**, returning the reply's words.
///
/// The kernel mints a one-shot `Reply` naming this caller and hands it to the server through
/// [`inter_process_communication_receive_capability`], and the caller is reachable only through it (DECISIONS §12). See
/// nifeos/record:notes/scheduler/rendezvous.md.
///
/// # BUGS
/// - A live server that never replies blocks its caller forever: a `CALL` has no deadline. One that can no longer answer frees it ([`strand_reply_caller`]).
// Inlined so the unbadged fastpath (`ipc_call_reply`, the shape real services run and the one
// `script/icount` measures) gains no call frame: this forwards to `ipc_call_badged` with badge 0,
// which writes the same mailbox word 3 it always did.
#[inline(always)]
pub fn ipc_call(ep: RendezvousId, msg: [u64; 2]) -> [u64; 3] {
    ipc_call_badged(ep, msg, 0)
}

/// [`ipc_call`] carrying the invoked endpoint capability's `badge`, which reaches the server's
/// [`inter_process_communication_receive_capability`] in word 3; a plain [`ipc_call`] passes 0. A separate name, so the many
/// `ipc_call(ep, msg)` sites and the fastpath's shape are unchanged.
///
/// Takes `IPC_TABLES`, and the server's capability-table lock beneath it. Blocks until
/// replied, unless the call is refused or aborted.
// In the pinned hot section: milestone 796 (pin the hot trap path's placement).
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".text.hot.sched.ipc_call_badged")
)]
pub fn ipc_call_badged(ep: RendezvousId, msg: [u64; 2], badge: u64) -> [u64; 3] {
    round_trip_mark!(OperationEntered);
    // E3's footprint padding (`crate::fastpath_pad`), on the CALL side as well as the SEND side:
    // the CALL/reply closure is the shape real services run. One call site per shape.
    #[cfg(feature = "fastpath_pad")]
    crate::fastpath_pad::maybe_pad();
    {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        let current = current_thread_id();
        // A fresh identity, so no Reply from an earlier call answers this one.
        let call = sched.threads.get_mut(current).unwrap().call.advance();
        let reply = crate::capability_object::reply_capability(current, call);

        // `send_needing_slot` decides the rendezvous exactly as a plain SEND: a waiting server, or block. The
        // difference is the caller *always* blocks awaiting the reply, whether or not it met a server.
        let Some(rendezvous) = rendezvous_of(sched, ep) else {
            set_ipc_aborted(sched, current);
            return [0, 0, 0]; // stale rendezvous: aborted, system call layer errors
        };
        // As in ipc_send; a caller queued here is Blocked until its Reply arrives. A caller that
        // meets a server is blocked too, but on nothing, so its token goes home to its TCB, where
        // the reply's wake finds it.
        // A server whose table cannot take the Reply is refused and the next one tried, until one
        // takes it or this caller queues as a sender (`refuse_full_receiver`), among the senders
        // that need a slot, which a full server passes over (architect ruling, 2026-12-12 UTC,
        // option B).
        let mut token = take_token(sched, current);
        loop {
            match rendezvous.send_needing_slot(token) {
                inter_process_communication::SendVerdict::Rendezvous(receiver, me) => {
                    hold_token(me);
                    let receiver = hold_token(receiver);
                    // A server is parked in RECEIVE_CAPABILITY: hand it the reply cap and the two words now.
                    let (r, capabilities) =
                        sched.threads.get_mut_with_capabilities(receiver).unwrap();
                    if !r.receiving_capability {
                        // A plain RECEIVE cannot hold the Reply, so this CALL is answered `Gone`
                        // (§246, PROVISIONAL number). Out of line: no server in the tree does this.
                        call_meets_plain_receive(sched, receiver, current, msg, badge);
                        return [0, 0, 0];
                    }
                    let slot = deliver_capability(capabilities, reply);
                    if slot == NO_CAPABILITY {
                        refuse_full_receiver(sched, receiver);
                        token = take_token(sched, current);
                        continue;
                    }
                    // Word 3 is the caller's badge (milestone 599): the same store as before with a
                    // value instead of a zero, so the server's RECEIVE_CAPABILITY surfaces which client called.
                    // Word 4 says x1 is a Reply (milestone 706), which only this path and the collect
                    // in `inter_process_communication_receive_capability` may say; a SEND_CAPABILITY's delivery leaves it 0.
                    r.mailbox = [
                        msg[0],
                        slot,
                        msg[1],
                        badge,
                        moho_abi::rendezvous::REPLY_DELIVERED,
                    ];
                    // A Reply capability was installed, so RECEIVE_CAPABILITY's x1 is a real slot (milestone 634).
                    r.capability_delivered = true;
                    r.handshake.serve(); // delivered: this wake passes the boot-8 gate
                    trace::record(trace::Event::Served, receiver, 5);
                    wake(sched, receiver);
                    break;
                }
                inter_process_communication::SendVerdict::Blocked => {
                    // No server yet; `send` queued us as a sender. Park the words and ride the reply cap
                    // in `outgoing_capability` so the eventual RECEIVE_CAPABILITY hands it over and, seeing a Reply, leaves
                    // us blocked (see inter_process_communication_receive_capability).
                    // Park the words with the badge at word 3 (milestone 599), where the eventual
                    // RECEIVE_CAPABILITY reads it back out of this caller's mailbox.
                    let me = sched.threads.get_mut(current).unwrap();
                    me.mailbox = [msg[0], msg[1], 0, badge, 0];
                    me.outgoing_capability = Some(reply);
                    break;
                }
                // The rendezvous carries an interrupt (§101 ruling B). Return before parking: a caller
                // whose request was refused has no reply coming, and would otherwise wait for ever.
                inter_process_communication::SendVerdict::Refused(me) => {
                    hold_token(me);
                    set_ipc_refused(sched, current);
                    return [0, 0, 0];
                }
            }
        }
        // Either way we block until the reply arrives. We are NOT queued as a receiver; the Reply
        // capability, which carries our tid and this call, is the only thing that can wake us.
        let me = sched.threads.get_mut(current).unwrap();
        me.handshake.park(Wait::Rendezvous(ep, WaitRole::Reply)); // only the reply (or an abort) may wake us
        trace::record(trace::Event::BlockSelf, current, ep as u8);
    }

    schedule(); // returns once ipc_reply has filled our mailbox and woken us

    let guard = IPC_TABLES.lock();
    let sched = guard.as_ref().expect("no scheduler");
    let t = sched.threads.get(current_thread_id()).unwrap();
    debug_assert!(
        t.handshake.is_delivered(),
        "call resumed with nothing delivered"
    );
    let m = t.mailbox;
    [m[0], m[1], m[2]] // a reply is two words plus the pad; the fault path owns the top two
}

/// **Accept an answer through a `Reply` naming `presented`, for a thread waiting as `wait_on` in
/// `call`**: only a thread parked awaiting a reply, and only in the call that Reply was minted for.
/// An accepted answer ends the call, so a second one through the same `Reply` is refused.
///
/// Name: provisional (milestone 371 (a reply capability that names a call)'s lane, 2026-12-03 UTC).
#[inline(always)]
fn accept_answer(wait_on: Option<Wait>, call: &mut CallId, presented: CallId) -> bool {
    if !awaits_answer(wait_on, *call, presented) {
        return false;
    }
    call.advance();
    true
}

/// **Whether a thread waiting as `wait_on` in `call` awaits the answer a `Reply` naming
/// `presented` carries**: [`accept_answer`]'s test, without ending the call. For a reply that
/// must file a capability before it may consume anything ([`ipc_reply_capability`]).
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane ipc-full-table-refuses.
#[inline(always)]
fn awaits_answer(wait_on: Option<Wait>, call: CallId, presented: CallId) -> bool {
    call == presented && matches!(wait_on, Some(Wait::Rendezvous(_, WaitRole::Reply)))
}

/// **Reply: consume the running thread's `Reply` in `slot` and deliver two words to its caller**
/// (milestone 12 (call/reply IPC)). The other half of [`ipc_call`].
///
/// The capability leaves the table, and its answer is delivered, under one hold of `IPC_TABLES`
/// (milestone 959 (a reply is consumed and delivered under one hold)). Threads of one process share
/// a table, so of two that answer through one `Reply` the second finds the slot empty and gets
/// `NoSuchSlot`. A caller that is gone, or not parked awaiting this answer, gets nothing, and the
/// `Reply` is consumed all the same.
///
/// The slot must have been seen to hold a `Reply`: another kind of object is taken and answers
/// `WrongObject`. A key names one capability for as long as it names any, so a key seen to name a
/// `Reply` names that one or nothing.
///
/// Takes `IPC_TABLES`, then the running thread's own table lock beneath it.
// In the pinned hot section: milestone 796 (pin the hot trap path's placement).
#[cfg_attr(target_os = "none", unsafe(link_section = ".text.hot.sched.ipc_reply"))]
pub fn ipc_reply(slot: u64, msg: [u64; 2]) -> Result<(), moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    // The table's lock is released at the end of this statement.
    let taken = current_capabilities()
        .and_then(|mut table| table.remove(capability_table::Key::from_bits(slot)).ok())
        .ok_or(moho_abi::Error::NoSuchSlot)?;
    let crate::capability_object::Object::Reply(caller, call) = *taken.object() else {
        debug_assert!(false, "the slot was not seen to hold a Reply");
        return Err(moho_abi::Error::WrongObject);
    };
    deliver_answer(sched, caller, call, msg);
    Ok(())
}

/// **The delivery half of [`ipc_reply`]**, for a caller in `call`: nothing happens unless it is
/// parked awaiting that answer.
///
/// Name: provisional (milestone 959 (a reply is consumed and delivered under one hold)'s lane, 2026-12-03 UTC).
#[inline(always)]
fn deliver_answer(sched: &mut IpcTables, caller: ThreadId, call: CallId, msg: [u64; 2]) {
    if let Some(t) = sched.threads.get_mut(caller) {
        // Only a caller awaiting this answer is touched. A stale Reply must not complete a later
        // call, and a thread parked as a receiver is still linked on a wait queue, so waking it
        // would double-enqueue its one intrusive link.
        if !accept_answer(t.handshake.wait_on, &mut t.call, call) {
            return;
        }
        // Word 2 is `NO_CAPABILITY`: a plain `REPLY` carries no capability, and `CALL` returns word 2 in
        // `x2` so a caller of a `REPLY_CAPABILITY` server can tell "none" from slot 0 (§255
        // (each socket is its own capability)). The store was a zero; it costs the round trip nothing.
        t.mailbox = [msg[0], msg[1], NO_CAPABILITY, 0, 0];
        t.handshake.serve(); // delivered: this wake passes the boot-8 gate
        trace::record(trace::Event::Served, caller, 6);
        wake(sched, caller);
    }
}

/// [`deliver_answer`] with no `Reply` consumed: a stale answer injected by a test, or a caller the
/// confined fuzzer frees. No system call reaches it.
///
/// Takes `IPC_TABLES`.
///
/// Name: provisional (milestone 959 (a reply is consumed and delivered under one hold)'s lane, 2026-12-03 UTC).
#[cfg(any(test, feature = "system_tests"))]
pub fn answer_without_reply(caller: ThreadId, call: CallId, msg: [u64; 2]) {
    let mut guard = IPC_TABLES.lock();
    deliver_answer(guard.as_mut().expect("no scheduler"), caller, call, msg);
}

/// **Consume the running thread's `Reply` in `slot`, and reply with `msg` and a copy of its
/// capability in `carried`**, filed in the caller's table with the landing slot as word 2 (§255
/// (each socket is its own capability)).
///
/// One hold of `IPC_TABLES`, as [`ipc_reply`]: the source is read and checked (`GRANT`,
/// [`Delegation`]), the copy is filed, and only then is the `Reply` taken. The copy keeps its
/// rights, so a server narrows first. `Err` consumed nothing, so the server may retry:
/// `TableFull` when the caller's table has no room for the copy, and the caller is still waiting
/// (architect ruling, 2026-12-09 UTC, option B); `NoSuchSlot`, `WrongObject` or `NotPermitted` for
/// the slots. `Ok(true)`: the copy is in the caller's table and the caller is answered.
/// `Ok(false)`: the caller was not awaiting this answer, and the `Reply` is consumed. Out of line,
/// off the `REPLY` round trip.
///
/// `IPC_TABLES` stays held from the read of the source to the filing of the copy, and every
/// revocation sweep takes it for its whole pass, so none falls between them although the
/// table locks are taken one at a time ([`Delegation`]'s rule).
///
/// Takes `IPC_TABLES`, and capability-table locks beneath it, one at a time.
#[inline(never)]
pub(crate) fn ipc_reply_capability(
    slot: u64,
    msg: [u64; 2],
    carried: u64,
) -> Result<bool, moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    let reply = capability_table::Key::from_bits(slot);
    let (caller, call, capability) = {
        // Dropped before the caller's table is taken, which a caller in this process shares.
        let table = current_capabilities().ok_or(moho_abi::Error::NoSuchSlot)?;
        let held = table.get(reply).map_err(|_| moho_abi::Error::NoSuchSlot)?;
        let crate::capability_object::Object::Reply(caller, call) = *held.object() else {
            return Err(moho_abi::Error::WrongObject);
        };
        let src = table
            .get(capability_table::Key::from_bits(carried))
            .map_err(|_| moho_abi::Error::NoSuchSlot)?;
        let capability = Delegation {
            slot: carried,
            rights: src.rights(),
        }
        .derive(&table)?;
        (caller, call, capability)
    };
    // `deliver_answer`'s guard, for its reason: only a thread parked awaiting this answer is
    // touched. One that is not gets nothing, and the `Reply` is consumed all the same.
    let awaiting = sched
        .threads
        .get(caller)
        .is_some_and(|t| awaits_answer(t.handshake.wait_on, t.call, call));
    if !awaiting {
        take_reply(reply)?;
        return Ok(false);
    }
    // The insert is the check: a full table refuses here, before anything is consumed.
    let theirs = sched
        .threads
        .capabilities(caller)
        .expect("a waiting caller");
    let filed = theirs
        .lock()
        .insert(capability)
        .map_err(|_| moho_abi::Error::TableFull)?;
    if let Err(e) = take_reply(reply) {
        // A sibling thread consumed the `Reply` while no table lock was held: its answer
        // stands, and the copy filed for this one goes.
        let _ = theirs.lock().remove(filed);
        return Err(e);
    }
    let t = sched.threads.get_mut(caller).expect("a waiting caller");
    let accepted = accept_answer(t.handshake.wait_on, &mut t.call, call);
    debug_assert!(accepted, "a caller stopped awaiting under IPC_TABLES");
    t.mailbox = [msg[0], msg[1], filed.bits(), 0, 0];
    t.handshake.serve();
    trace::record(trace::Event::Served, caller, 6);
    wake(sched, caller);
    Ok(true)
}

/// **Remove the running thread's `Reply` at `reply`**, for [`ipc_reply_capability`] once nothing
/// can refuse the answer any more. `NoSuchSlot` when the slot no longer holds it: a sibling
/// thread sharing the table consumed or deleted it. A key names one capability for as long as it
/// names any, so a removal that succeeds took this `Reply`.
///
/// Takes the running thread's table lock.
fn take_reply(reply: capability_table::Key) -> Result<(), moho_abi::Error> {
    current_capabilities()
        .and_then(|mut table| table.remove(reply).ok())
        .map(|_| ())
        .ok_or(moho_abi::Error::NoSuchSlot)
}

/// **Delete every unconsumed `Reply` capability naming `caller`**, in every capability table and
/// every `outgoing_capability`, so a Reply nothing can use holds no slot. Garbage collection, not
/// the defense against a stale answer: that is the call identity [`accept_answer`] compares.
///
/// Run by [`strand_reply_caller`] before it wakes a caller, and by [`finish_blocked_resident`] on
/// a caller it ends. O(threads x slots), on teardown paths only. See nifeos/record:notes/scheduler/rendezvous.md.
///
/// Runs with `IPC_TABLES` held and takes each capability table's lock beneath it.
pub(super) fn delete_reply_capabilities_naming(sched: &mut IpcTables, caller: ThreadId) {
    let names_caller = |object: &crate::capability_object::Object| matches!(*object, crate::capability_object::Object::Reply(named, _) if named == caller);
    for (t, table) in sched.threads.iter_mut_with_capabilities() {
        table.lock().remove_matching(names_caller);
        if matches!(t.outgoing_capability, Some(c) if names_caller(c.object())) {
            drop_revoked_outgoing_capability(&sched.rendezvous_table, t);
        }
    }
}

/// **Free one `caller` its server can no longer answer, with `moho_abi::Error::Gone`.**
///
/// A `CALL` caller whose request was taken is linked on no wait queue, and only [`ipc_reply`] wakes
/// it. The call's identity advances and every `Reply` naming it is deleted, so no answer to this
/// call lands after it. Only a thread parked awaiting a reply is touched;
/// returns whether this did anything. `#[cold]` because every caller is a teardown, one of them
/// the top of [`schedule`]. See nifeos/record:notes/scheduler/rendezvous.md and nifeos/record:notes/blocked-thread-teardown.md.
///
/// Runs with `IPC_TABLES` held and takes capability-table locks beneath it.
#[cold]
#[inline(never)]
pub(super) fn strand_reply_caller(sched: &mut IpcTables, caller: ThreadId) -> bool {
    let parked = sched.threads.get(caller).is_some_and(|t| {
        matches!(
            t.handshake.wait_on,
            Some(Wait::Rendezvous(_, WaitRole::Reply))
        )
    });
    if !parked {
        return false;
    }
    if let Some(t) = sched.threads.get_mut(caller) {
        t.call.advance();
    }
    delete_reply_capabilities_naming(sched, caller);
    set_ipc_aborted(sched, caller);
    wake(sched, caller);
    true
}

/// **Free the callers nobody is left to answer once `tid` goes**: [`strand_callers_of`], unless
/// `tid` is a member of a process another member may still answer from.
///
/// A member's `Reply` capabilities are in the table it shares with the rest of its process, and
/// any member may answer through them, so one member's departure leaves them to the others
/// (`exit_thread`, a kill aimed at one thread, a member swept with its region). The callers are
/// freed once no member can answer: by [`process::end`], or by the departure of the last member
/// that runs. A thread with a table of its own frees its callers when it goes. Reached
/// from [`depart`], the forcible-teardown conversion at the top of [`schedule`], the parked branch
/// of [`process::reap_corpses`] and [`reap_region_objects`]'s removal phase.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/ipc-callers-on-thread-exit. Considered
/// `strand_callers_of_departing`, which reads as though every departure strands.
///
/// Runs with `IPC_TABLES` held and takes capability-table locks beneath it.
#[cold]
#[inline(never)]
pub(super) fn strand_callers_left_by(sched: &mut IpcTables, tid: ThreadId) {
    if !process::another_member_answers(sched, tid) {
        strand_callers_of(sched, tid);
    }
}

/// **Free every caller `tid`'s table holds a reply capability for**: the server-side trigger, for
/// a table nobody can answer from any more. [`strand_callers_left_by`] decides when that is for a
/// departing thread.
///
/// Runs with `IPC_TABLES` held and takes capability-table locks beneath it.
#[cold]
#[inline(never)]
pub(super) fn strand_callers_of(sched: &mut IpcTables, tid: ThreadId) {
    let Some(table) = sched.threads.capabilities(tid).map(core::ptr::from_ref) else {
        return;
    };
    // SAFETY: the table in a live thread's page or in its process's page. Neither page is freed
    // while `IPC_TABLES` is held, and stranding frees no page: it deletes capabilities and wakes
    // threads.
    strand_callers_in(sched, unsafe { &*table });
}

/// **Free every caller `table` holds a reply capability for**, the body of [`strand_callers_of`]
/// and the strand [`process::end`] makes over a process's shared table.
///
/// Reads the table once into an array of [`crate::capability_object::CAPABILITY_TABLE_SLOTS`]
/// victims in this `#[inline(never)]` frame, then acts. A caller already freed, or already
/// answered, is no longer parked in the call its `Reply` names, so freeing a table twice wakes
/// nobody twice. See nifeos/record:notes/scheduler/rendezvous.md.
///
/// Runs with `IPC_TABLES` held and takes capability-table locks beneath it. `table` must not be
/// freed while this runs.
#[cold]
#[inline(never)]
pub(super) fn strand_callers_in(sched: &mut IpcTables, table: &CapabilityTableLock) {
    let mut victims = [0 as ThreadId; crate::capability_object::CAPABILITY_TABLE_SLOTS];
    let mut found = 0;
    {
        let t = table.lock();
        // Overwhelmingly the common case on the `depart` path is a thread holding no reply
        // capability at all; an empty table is the case worth not paying for at all.
        if t.is_empty() {
            return;
        }
        for (_, c) in t.iter() {
            // A stale Reply is no reason to free a caller some other server is answering.
            if let crate::capability_object::Object::Reply(caller, call) = *c.object()
                && sched
                    .threads
                    .get(caller)
                    .is_some_and(|thread| thread.call == call)
            {
                victims[found] = caller;
                found += 1;
            }
        }
    }
    for &caller in &victims[..found] {
        strand_reply_caller(sched, caller);
    }
}

/// **Free every caller reply-parked on `ep`**: the rendezvous-side trigger, for a rendezvous being
/// torn down. `drain_waiters` cannot, because a reply park is linked on no queue; `wait_on` records
/// it.
///
/// Rescans the thread table rather than listing victims, because a list bounded by
/// `MAXIMUM_THREADS` would grow the deepest frame in the kernel. The scan ends on the abort flag,
/// not on `wait_on`, which a wake deferred behind `on_cpu` leaves in place. See
/// nifeos/record:notes/scheduler/rendezvous.md.
///
/// Runs with `IPC_TABLES` held and takes capability-table locks beneath it.
///
/// # BUGS
/// A caller already answered whose wake is deferred still shows the wait and no abort, so its answer
/// is overwritten with `moho_abi::Error::Gone`.
#[cold]
#[inline(never)]
pub(super) fn strand_callers_awaiting(sched: &mut IpcTables, ep: RendezvousId) {
    loop {
        let stranded = sched
            .threads
            .iter_mut()
            .find(|t| {
                matches!(t.handshake.wait_on, Some(Wait::Rendezvous(on, WaitRole::Reply)) if on == ep)
                    && !t.handshake.ipc_aborted
            })
            .map(|t| t.id);
        let Some(caller) = stranded else { break };
        if !strand_reply_caller(sched, caller) {
            break;
        }
    }
}

/// Kani proofs of `accept_answer`: which answers a parked caller accepts.
#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests;
