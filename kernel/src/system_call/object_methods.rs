//! **The methods of the smaller objects**: `Notification`, `Reboot`, `Timer`, `Process`, the
//! interrupt and virtio capabilities, `PortRange`, the rendezvous badge and reap, and the two helpers
//! [`invoke`] leaves its rare Reply and abort paths to. Each is out of line; see
//! nifeos/record:notes/system-call-boundary.md.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use memory_address_kinds::VirtualCpuAddress;

use super::*;

/// **A Reply method other than `REPLY`**: `REPLY_CAPABILITY` answers with `a0`, `a1` and the
/// capability in our slot `carried` (§255 (each socket is its own capability)). `GRANT` on it is
/// checked under the hold that files it, and a refused source consumes nothing, so this Reply can
/// still answer. A caller whose table has no room is `TableFull`, and consumes nothing either
/// (architect ruling, 2026-12-09 UTC, option B). Returns 0, or 1 when the caller was no longer
/// waiting, so nothing reached it and the server can undo what it minted.
///
/// Out of line, handed the system call's own registers, and looking the Reply up again, so the arm in
/// [`invoke`] is a jump; plain `REPLY` stays inline. Any other method the interface defines is
/// `WrongObject`: it names another kind of object.
#[inline(never)]
pub(super) fn reply_other(
    slot: u64,
    method: u64,
    a0: u64,
    a1: u64,
    carried: u64,
) -> Result<i64, Error> {
    if method != moho_abi::reply::REPLY_CAPABILITY {
        return Err(Error::WrongObject);
    }
    let reply = sched::current_capability(slot).map_err(|_| Error::NoSuchSlot)?;
    if !matches!(reply.object(), Object::Reply(..)) {
        return Err(Error::WrongObject);
    }
    // As for `REPLY`: minted WRITE-only and without GRANT.
    if !reply.rights().allows(Rights::WRITE) {
        return Err(Error::NotPermitted);
    }
    // One-shot, as for `REPLY`: consumed with the delivery, and a refused source consumes nothing.
    let filed = sched::ipc_reply_capability(slot, [a0, a1], carried)?;
    Ok(if filed { 0 } else { 1 })
}

/// **Which error an aborted `SEND`, `SEND_CAPABILITY` or `CALL` answers.** `NotPermitted` when the
/// endpoint carries an interrupt and refused the deposit (DECISIONS §101 (notification objects),
/// its amendment "an endpoint bound to an interrupt refuses every send"), `Gone` when it was stale
/// or revoked. `#[cold]`, because the three arms that call it are on the IPC fastpath.
///
/// Name: provisional (milestone 603 (provisional)): calef names public items.
#[cold]
#[inline(never)]
pub(super) fn aborted_send_error() -> Error {
    if sched::take_ipc_refused() {
        Error::NotPermitted
    } else {
        Error::Gone
    }
}

/// The four `Notification` methods (milestone 151, DECISIONS §101). Rights are §101's: `WRITE` to
/// signal and to bind, `READ` to wait and to poll. `BIND` also needs `WRITE` on the thread it names,
/// because binding changes what that thread's receives return. See `moho_abi::notification`.
#[inline(never)]
pub(super) fn notification_invoke(
    rights: Rights,
    id: sched::NotificationId,
    method: u64,
    a0: u64,
) -> Result<i64, Error> {
    match method {
        moho_abi::notification::SIGNAL => {
            if !rights.allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            sched::notification_signal(id, a0)?;
            Ok(0)
        }
        moho_abi::notification::WAIT => {
            if !rights.allows(Rights::READ) {
                return Err(Error::NotPermitted);
            }
            sched::notification_wait(id).map(|w| w as i64)
        }
        moho_abi::notification::POLL => {
            if !rights.allows(Rights::READ) {
                return Err(Error::NotPermitted);
            }
            sched::notification_poll(id).map(|w| w as i64)
        }
        moho_abi::notification::BIND => {
            if !rights.allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            let thread = sched::current_capability(a0).map_err(|_| Error::NoSuchSlot)?;
            let Object::ThreadControlBlock(tid) = *thread.object() else {
                return Err(Error::WrongObject);
            };
            if !thread.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            sched::notification_bind(id, tid)?;
            Ok(0)
        }
        _ => Err(Error::WrongObject),
    }
}

/// `Reboot::REBOOT` (DECISIONS §251 (restarting the machine is a kernel object the progenitor
/// hands out)): restart the machine, or answer 0 with one of the four `moho_abi::reboot` reasons
/// for not in word 1. See kernel/src/reboot.rs.
#[inline(never)]
pub(super) fn reboot_invoke(frame: &mut TrapFrame, method: u64) -> Result<i64, Error> {
    match method {
        moho_abi::reboot::REBOOT => {
            frame.set_arg(1, crate::reboot::restart());
            Ok(0)
        }
        _ => Err(Error::WrongObject),
    }
}

/// The two `Timer` methods (milestone 106, DECISIONS §147). `WRITE` on the timer for both, and
/// for `ARM` also `WRITE` on the notification it names, because arming is signalling later and
/// `SIGNAL` takes `WRITE`. See `moho_abi::timer`.
#[inline(never)]
pub(super) fn timer_invoke(
    rights: Rights,
    id: sched::TimerId,
    method: u64,
    a0: u64,
    a1: u64,
    a2: u64,
) -> Result<i64, Error> {
    if !rights.allows(Rights::WRITE) {
        return Err(Error::NotPermitted);
    }
    match method {
        moho_abi::timer::ARM => {
            let target = sched::current_capability(a1).map_err(|_| Error::NoSuchSlot)?;
            let Object::Notification(notification) = *target.object() else {
                return Err(Error::WrongObject);
            };
            if !target.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            sched::timer_arm(id, a0, notification, a2)?;
            Ok(0)
        }
        moho_abi::timer::CANCEL => sched::timer_cancel(id).map(i64::from),
        _ => Err(Error::WrongObject),
    }
}

/// `Rendezvous::BADGE`: **mint a badged copy of an endpoint**. The copy names `ep` with the
/// holder's own `rights` and `new_badge`, in a free slot of the caller's table, and returns the
/// slot; `TableFull` when the table is full.
///
/// `NotPermitted` without `GRANT` (minting a delegatable view is delegation, the gate
/// `SEND_CAPABILITY` uses), `InvalidArgument` for a zero badge, and `WrongState` for an
/// already-badged source: a badge is set once and never changed, seL4's rule, so a server can trust
/// the badge it is delivered.
#[inline(never)]
pub(super) fn rendezvous_badge(
    ep: sched::RendezvousId,
    rights: Rights,
    held_badge: u64,
    new_badge: u64,
) -> Result<i64, Error> {
    if !rights.allows(Rights::GRANT) {
        return Err(Error::NotPermitted);
    }
    if new_badge == 0 {
        return Err(Error::InvalidArgument);
    }
    if held_badge != 0 {
        return Err(Error::WrongState);
    }
    let slot = sched::grant(crate::capability_object::rendezvous_capability_badged(
        ep, rights, new_badge,
    ))
    .map_err(|_| Error::TableFull)?;
    Ok(slot as i64)
}

/// `Rendezvous::REAP`: collect the corpse of `tid`, a thread this rendezvous supervises (DECISIONS
/// §32 (a supervisor may collect a corpse without being able to build one)). The control half
/// `rendezvous::SURVEY` is the view half of; the caller checked `READ`.
#[inline(never)]
pub(super) fn rendezvous_reap(ep: crate::sched::RendezvousId, tid: u64) -> Result<i64, Error> {
    sched::reap_supervised(ep, tid)?;
    Ok(0)
}

/// `Process::DESTROY` (milestone 812): end the process and every thread in it. `WRITE`.
/// `Process::CAPABILITY_INSERT`: copy a narrowed capability into the table the process's threads
/// share. `BIND` on the process and `GRANT` on the source.
#[inline(never)]
pub(super) fn process_invoke(
    rights: Rights,
    pid: crate::sched::ProcessId,
    method: u64,
    [a0, a1, a2]: [u64; 3],
) -> Result<i64, Error> {
    match method {
        moho_abi::process::DESTROY => {
            if !rights.allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            sched::destroy_process(pid)?;
            Ok(0)
        }
        moho_abi::process::CAPABILITY_INSERT => {
            if !rights.allows(Rights::BIND) {
                return Err(Error::NotPermitted);
            }
            let target = (a2 != 0).then(|| a2 - 1);
            #[cfg(feature = "system_tests")]
            crate::delegation_pause::here(); // no lock held
            let slot = sched::delegate_capability(
                pid,
                sched::Delegation {
                    slot: a0,
                    rights: crate::capability_object::interface_rights(a1),
                },
                target,
            )?;
            Ok(slot as i64)
        }
        _ => Err(Error::WrongObject),
    }
}

/// `Interrupt::WAIT`: block on the endpoint the kernel routed this interrupt to; the interrupt
/// arrives
/// as a message (`sched::interrupt_notify`). `WrongState` when the line has no route.
#[inline(never)]
#[doc(alias = "irq")]
pub(super) fn interrupt_wait(frame: &mut TrapFrame, intid: u32) -> Result<i64, Error> {
    let ep = sched::interrupt_route(intid).ok_or(Error::WrongState)?;
    let m = sched::ipc_receive(ep);
    // Unconditional: a bound notification's wake carries `BOUND` and its word here, and an
    // interrupt's mailbox has zeros in both, which an unbound driver reads as before.
    frame.set_arg(1, m[1]);
    frame.set_arg(4, m[4]);
    Ok(m[0] as i64)
}

/// `Interrupt::ACKNOWLEDGE`: unmask the interrupt at the controller, which masked it when it fired, once
/// the
/// driver has serviced the device.
#[inline(never)]
#[doc(alias = "irq")]
pub(super) fn interrupt_acknowledge(intid: u32) -> Result<i64, Error> {
    crate::arch::interrupt_controller::enable(intid);
    Ok(0)
}

/// `VirtualIo`'s four register-level methods (`READ_REGISTER`, `WRITE_REGISTER`, `SETUP_QUEUE`,
/// `NOTIFY`). `DeviceRefused` for a DMA address outside the device's confinement, `WrongState` for
/// a queue that was never set up, and `InvalidArgument` for any other argument the device refuses.
#[inline(never)]
pub(super) fn virtual_io_invoke(id: u64, method: u64, a0: u64, a1: u64) -> Result<i64, Error> {
    use crate::virtual_io::TransportError;
    let map = |e: TransportError| match e {
        TransportError::DmaEscape => Error::DeviceRefused,
        TransportError::QueueNotSetUp => Error::WrongState,
        TransportError::NoDevice | TransportError::BadQueue => Error::InvalidArgument,
    };
    match method {
        moho_abi::virtual_io::READ_REGISTER => crate::virtual_io::read_register(id, a0)
            .map(|v| v as i64)
            .ok_or(Error::InvalidArgument),
        moho_abi::virtual_io::WRITE_REGISTER => {
            crate::virtual_io::write_register(id, a0, a1 as u32)
                .map(|_| 0)
                .map_err(map)
        }
        moho_abi::virtual_io::SETUP_QUEUE => {
            crate::virtual_io::setup_queue(id, a0 as u16, a1 as u16)
                .map(|_| 0)
                .map_err(map)
        }
        moho_abi::virtual_io::NOTIFY => crate::virtual_io::notify(id, a0 as u16)
            .map(|_| 0)
            .map_err(map),
        _ => Err(Error::WrongObject),
    }
}

/// `PortRange::REVOKE`: take the port range back from every other holder (DECISIONS §121 (what a
/// device capability is when the device has no page: x86 port I/O)). Needs `GRANT`. The only
/// method a port capability answers; enforcement is at the context switch (the TSS I/O bitmap).
///
/// `#[cold]` as well as out of line, which keeps it out of the closure `script/fastpath-footprint`
/// measures (nifeos/record:notes/system-call-boundary.md).
#[cfg(target_arch = "x86_64")]
#[cold]
#[inline(never)]
pub(super) fn port_range_invoke(
    capability: Capability,
    slot: u64,
    base: u16,
    count: u16,
    method: u64,
) -> Result<i64, Error> {
    match method {
        moho_abi::port_range::REVOKE => {
            if !capability.rights().allows(Rights::GRANT) {
                return Err(Error::NotPermitted);
            }
            #[cfg(feature = "system_tests")]
            crate::delegation_pause::here(); // no lock held
            let authority = crate::sched::RevokeAuthority {
                slot,
                object: *capability.object(),
            };
            crate::revoke::revoke_port_range_from_others(base, count, Some(authority))?;
            Ok(0)
        }
        _ => Err(Error::WrongObject),
    }
}

/// **`invoke` on a frame or a device**: `PageFrame`, `DeviceFrame`, `VirtualIo` and `Interrupt`,
/// with the method's arguments `a0` to `a2`. Any other object is `WrongObject`, though `invoke`
/// sends none here.
///
/// Out of line, and not in [`invoke`]'s match, because none of the four is on the IPC round trip:
/// inline, their arms were bytes on every system call's path, the room decision 1128 step 10's
/// argument check took in `system_call_entry` (`script/fastpath-footprint`).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1128-step-10-numbers-and-refusals.
#[inline(never)]
pub(super) fn frame_or_device_invoke(
    frame: &mut TrapFrame,
    capability: Capability,
    slot: u64,
    method: u64,
    [a0, a1, a2]: [u64; 3],
) -> Result<i64, Error> {
    match *capability.object() {
        Object::PageFrame(phys, count) => match method {
            // `MAP` checks its rights inside `page_frame_map`, because they depend on `a1`.
            moho_abi::page_frame::MAP => page_frame_map(slot, VirtualCpuAddress::new(a0), a1, a2),
            // Both `REVOKE` arms test `GRANT` here rather than through `Capability::delegate`,
            // because a revoke takes authority back and mints nothing. No harness covers the arm:
            // `allows` is proved in `capability_table`, and proving the arm itself would mean
            // stubbing the current thread, its table and the frame revoke, which the kernel
            // proofs do not stub. Its shape is the one-line rights test of every arm around it.
            moho_abi::page_frame::REVOKE => {
                if !capability.rights().allows(Rights::GRANT) {
                    return Err(Error::NotPermitted);
                }
                page_frame_revoke(slot, phys.get(), count)
            }
            moho_abi::page_frame::SLICE => page_frame_slice(slot, a0, a1),
            _ => Err(Error::WrongObject),
        },

        Object::DeviceFrame(phys, count) => match method {
            // Spares the invoker's own capability and mapping, unlike a frame revoke: the kernel
            // mints a `DeviceFrame` once (DECISIONS §41 (the endpoint is the broker, and a device
            // is revoked by taking it back); `revoke::revoke_device_from_others` has why).
            moho_abi::page_frame::REVOKE => {
                if !capability.rights().allows(Rights::GRANT) {
                    return Err(Error::NotPermitted);
                }
                // The seam holds the invoker after its rights check, so a test can take its
                // capability away before the sweep runs.
                #[cfg(feature = "system_tests")]
                crate::delegation_pause::here(); // no lock held
                let authority = crate::sched::RevokeAuthority {
                    slot,
                    object: *capability.object(),
                };
                crate::revoke::revoke_device_from_others(phys, count, Some(authority))?;
                Ok(0)
            }
            _ => Err(Error::WrongObject),
        },

        Object::VirtualIo(id) => {
            if !capability.rights().allows(Rights::WRITE) {
                return Err(Error::NotPermitted);
            }
            virtual_io_invoke(id, method, a0, a1)
        }

        Object::Interrupt(intid) => match method {
            moho_abi::interrupt::WAIT => {
                if !capability.rights().allows(Rights::READ) {
                    return Err(Error::NotPermitted);
                }
                interrupt_wait(frame, intid)
            }
            moho_abi::interrupt::ACKNOWLEDGE => {
                if !capability.rights().allows(Rights::READ) {
                    return Err(Error::NotPermitted);
                }
                interrupt_acknowledge(intid)
            }
            _ => Err(Error::WrongObject),
        },

        _ => Err(Error::WrongObject),
    }
}
