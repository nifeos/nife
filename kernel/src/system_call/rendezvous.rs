//! **The `Rendezvous` methods of the IPC round trip**: `SEND`, `RECEIVE`, `SEND_CAPABILITY`,
//! `RECEIVE_CAPABILITY` and `CALL`, with `SURVEY` beside them.
//!
//! Every function here is `#[inline(always)]`, and that is the point of the file: a child module
//! can land in another codegen unit, where a plain function is not inlined, and the round trip
//! would pay a call while its bytes left the `system_call_entry` `script/fastpath-footprint` counts.
//! `BADGE` and `REAP` are rare and live out of line in `object_methods`. See
//! nifeos/record:notes/system-call-boundary.md.
//!
//! Name: provisional (lane maintainer/long-function-paydown-invoke, 2026-10-12 UTC), for the
//! module, the file and each function in it. calef names things; expect these to change.

use super::*;
use crate::sched::RendezvousId;

/// `Rendezvous::SEND`. SEND takes WRITE, RECEIVE takes READ. The *same* endpoint, handed out with
/// different rights, is a one-way pipe in whichever direction each holder was trusted with.
#[inline(always)]
pub(super) fn rendezvous_send(
    rights: Rights,
    ep: RendezvousId,
    badge: u64,
    words: [u64; 3],
) -> Result<i64, Error> {
    if !rights.allows(Rights::WRITE) {
        return Err(Error::NotPermitted);
    }
    // The badge rides in word 3: a writer's identity is its capability's badge, never its claim.
    sched::ipc_send_badged(ep, words, badge);
    // An abort is a revoked endpoint (`Gone`, not `NoSuchSlot`: a pipe writer acts on the
    // difference, nifeos/record:notes/sink-protocol.md) or an interrupt's endpoint refusing the deposit
    // (`NotPermitted`, DECISIONS §101 (notification objects), the interrupt-endpoint amendment).
    // Asked only on abort.
    if sched::take_ipc_aborted() {
        return Err(aborted_send_error());
    }
    Ok(0)
}

/// `Rendezvous::RECEIVE`, which takes READ (see [`rendezvous_send`]).
#[inline(always)]
pub(super) fn rendezvous_receive(
    frame: &mut TrapFrame,
    rights: Rights,
    ep: RendezvousId,
) -> Result<i64, Error> {
    if !rights.allows(Rights::READ) {
        return Err(Error::NotPermitted);
    }
    let msg = sched::ipc_receive(ep);
    if sched::take_ipc_aborted() {
        return Err(Error::Gone); // endpoint revoked; the message is a placeholder
    }
    // Word 0 is the result; the other four go straight to their registers. Ordinary IPC fills
    // three words, a death message all five (§26 (the fault endpoint: thread death becomes a
    // message a supervisor holds)).
    frame.set_arg(1, msg[1]);
    frame.set_arg(2, msg[2]);
    frame.set_arg(3, msg[3]);
    frame.set_arg(4, msg[4]);
    Ok(msg[0] as i64)
}

/// `Rendezvous::SEND_CAPABILITY`: delegation. `slot` is the slot of the capability to pass on, `narrow`
/// the rights to narrow it to, `word` one data word. Two rights are in play and they are different
/// questions: WRITE on *this* endpoint (may I send here?) and GRANT on the *delegated* capability
/// (was I trusted to pass it on?). Without GRANT you may use a thing and not lend it.
#[inline(always)]
pub(super) fn rendezvous_send_capability(
    rights: Rights,
    ep: RendezvousId,
    badge: u64,
    [slot, narrow, word]: [u64; 3],
) -> Result<i64, Error> {
    if !rights.allows(Rights::WRITE) {
        return Err(Error::NotPermitted);
    }
    // The source is read, checked and copied inside `sched`, under the hold that files the
    // copy, so no revocation sweep falls between the read and the filing (`sched::Delegation`).
    #[cfg(feature = "system_tests")]
    crate::delegation_pause::here(); // no lock held
    sched::inter_process_communication_delegate_capability(
        ep,
        word,
        sched::Delegation {
            slot,
            rights: crate::capability_object::interface_rights(narrow),
        },
        badge, // the endpoint we send on may be badged (milestone 599 (a frame per filesystem client channel))
    )?;
    if sched::take_ipc_aborted() {
        // Revoked, or refused (§101 ruling B); either way the delegation did not happen and the
        // capability is still the sender's.
        return Err(aborted_send_error());
    }
    Ok(0)
}

/// `Rendezvous::RECEIVE_CAPABILITY`, which takes READ like `RECEIVE`.
/// `x5` is the sender's word 2 when no capability came, else 0 (nifeos/nife#4889).
#[inline(always)]
pub(super) fn rendezvous_receive_capability(
    frame: &mut TrapFrame,
    rights: Rights,
    ep: RendezvousId,
) -> Result<i64, Error> {
    if !rights.allows(Rights::READ) {
        return Err(Error::NotPermitted);
    }
    let msg = sched::inter_process_communication_receive_capability(ep);
    if sched::take_ipc_aborted() {
        return Err(received_capability_abort_error()); // the message is a placeholder
    }
    // x1 the slot the capability landed in or `NO_CAPABILITY`, x2 the second word, x3 the sender's
    // badge. x4 is `BOUND`, `REPLY_DELIVERED` (§245 (a `CALL` server tells a Reply from a
    // delegation)) or 0, and is the one register no sender can write.
    frame.set_arg(1, msg[1]);
    frame.set_arg(2, msg[2]);
    frame.set_arg(3, msg[3]);
    frame.set_arg(4, msg[4]);
    frame.set_arg(5, msg[5]);
    Ok(msg[0] as i64)
}

/// **Which error an aborted `RECEIVE_CAPABILITY` answers.** `TableFull` when the receiver's capability
/// table had no room for what the next sender carries, which stays queued for a later receive
/// (architect ruling, 2026-12-09 UTC, option B); `Gone` when the endpoint was stale or revoked.
/// `#[cold]`, off the receive fastpath.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane ipc-full-table-refuses.
#[cold]
#[inline(never)]
fn received_capability_abort_error() -> Error {
    if sched::take_receive_table_full() {
        Error::TableFull
    } else {
        Error::Gone
    }
}

/// `Rendezvous::CALL`: send two words and block until replied. The kernel mints a one-shot Reply
/// cap naming us into the server (delivered by its `RECEIVE_CAPABILITY`); we return here only when the
/// server invokes it. See §12 (Call/Reply IPC: a one-shot reply capability) and
/// notes/ipc-naming.md. Sending needs WRITE, like SEND.
#[inline(always)]
pub(super) fn rendezvous_call(
    frame: &mut TrapFrame,
    rights: Rights,
    ep: RendezvousId,
    badge: u64,
    words: [u64; 2],
) -> Result<i64, Error> {
    if !rights.allows(Rights::WRITE) {
        return Err(Error::NotPermitted);
    }
    let reply = sched::ipc_call_badged(ep, words, badge);
    if sched::take_ipc_aborted() {
        return Err(aborted_send_error()); // revoked or refused; no call, no reply
    }
    frame.set_arg(1, reply[1]); // r1; r0 returns in x0 below
    // Written on every CALL, so a caller reads the kernel's word (a filed slot or `NO_CAPABILITY`),
    // never what it left in x2 itself.
    frame.set_arg(2, reply[2]);
    Ok(reply[0] as i64)
}

/// `Rendezvous::SURVEY`: **one entry of the domain this endpoint supervises**, from `cursor` (0
/// to start), as the per-thread fact `record` selects. Writes the tid to x1 and the record's word
/// to x2, and returns the next cursor or `survey::DONE`.
///
/// Scoped by the relationship `REAP` uses, so a supervisor sees exactly the children whose deaths
/// arrive here. A holder without `ENUMERATE` is refused, never shown an empty domain. The
/// selector, the placement record's authority argument and what a placement leaks are in
/// nifeos/record:notes/system-call-boundary.md.
#[inline(always)]
pub(super) fn rendezvous_survey(
    frame: &mut TrapFrame,
    rights: Rights,
    ep: RendezvousId,
    cursor: u64,
    record: u64,
) -> Result<i64, Error> {
    // `ENUMERATE`, not `READ`: `READ` also unlocks `RECEIVE` and `REAP`, and a viewer must not
    // be able to reap a child.
    if !rights.allows(Rights::ENUMERATE) {
        return Err(Error::NotPermitted);
    }
    let (next, tid, word) = sched::survey_supervised(ep, cursor, record)?;
    frame.set_arg(1, tid);
    frame.set_arg(2, word);
    Ok(next as i64)
}
