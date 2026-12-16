//! **The capabilities a request delegated and the order both sides read them in** (milestone 52
//! (subshells without `fork`), DECISIONS §160 (what a subshell copies)): the child shell's build made
//! [`spawn_loop`](crate::spawn_loop) pass the file-length ceiling, and this is the seam that split
//! them out of [`spawn_loop`](crate::spawn_loop), which passed the file-length ceiling
//! with the isolated child's build added): what the shell promised with a request, and the one
//! `receive` sequence that takes every promise in protocol order so the two sides stay in lockstep.
//!
//! A child file of [`spawn_loop`](crate::spawn_loop), not a module of its own, for the reason that
//! module's header gives.
//!
//! Name: provisional (milestone 52's lane, 2026-12-11 UTC).

use super::*;

/// The capabilities the shell delegated with a request, each `None` when it was not promised or
/// did not arrive.
pub(super) struct Delegated {
    pub(super) job_ut: Option<u64>,
    pub(super) job_fr: Option<u64>,
    /// A held job's region and the endpoint its exit arrives on (milestone 933 (every job is built the way a supervised job is)), both the shell's
    /// own; `None` when the request did not promise them or they did not arrive.
    pub(super) held: Option<(u64, u64)>,
    pub(super) sink: Option<u64>,
    pub(super) source: Option<u64>,
    pub(super) diagnostics: Option<u64>,
    pub(super) screen: Option<u64>,
    pub(super) budget: Option<u64>,
    pub(super) machine_page: Option<u64>,
    /// The session ledger page the shell passed (`spawn_protocol::Wiring::ledger`, nifeos/nife#4824,
    /// fork 9a), received last, after the machine page.
    pub(super) ledger_page: Option<u64>,
    /// **Whether the budget is now a route's** (nifeos/nife#4824, fork 9a): an isolated child's
    /// budget stays in this service's table as the capability its ledger page is read from, so
    /// [`release`](Delegated::release) leaves it for [`SpawnEndpoint::forget_child`].
    pub(super) budget_kept: core::cell::Cell<bool>,
    /// **Whether the held region is now a held label's** (nifeos/nife#4884): the endpoint keeps
    /// it as the capability that proves the job gone, so [`release`](Delegated::release) leaves
    /// it for [`SpawnEndpoint::release_from`] and its reap.
    pub(super) region_kept: core::cell::Cell<bool>,
}

impl Delegated {
    /// Every capability that arrived, in protocol order.
    pub(super) fn arrived(&self) -> impl Iterator<Item = u64> {
        [
            self.job_ut,
            self.job_fr,
            self.held.map(|(region, _)| region),
            self.held.map(|(_, exit)| exit),
            self.sink,
            self.source,
            self.diagnostics,
            self.screen,
            self.budget,
            self.machine_page,
            self.ledger_page,
        ]
        .into_iter()
        .flatten()
    }

    /// Delete the progenitor's copy of each, built or not: the child and the shell hold their
    /// own, and the progenitor's table must not fill across a long session.
    pub(super) fn release(&self) {
        for s in self.arrived() {
            if self.budget_kept.get() && Some(s) == self.budget {
                continue;
            }
            if self.region_kept.get() && Some(s) == self.held.map(|(region, _)| region) {
                continue;
            }
            capability_delete(s);
        }
    }
}

/// Receive the capabilities a request delegated, in protocol order (the interrupt pair, sink,
/// source, diagnostics, the screen-narrowed tail's completion endpoint of §106, the `--mem` budget,
/// the machine page, the ledger page), each only if it was promised, so both sides stay in lockstep.
pub(super) fn receive_delegated(
    spawn: &mut SpawnEndpoint,
    wiring: spawn_protocol::Wiring,
    mem_pages: u64,
) -> Delegated {
    let interruptible = wiring.interruptible;
    let (job_ut, job_fr) = if interruptible {
        (
            opt_capability(spawn.receive_capability().1),
            opt_capability(spawn.receive_capability().1),
        )
    } else {
        (None, None)
    };
    // A held job's region and exit come right after the interrupt pair (milestone 933), and a share
    // view after them for a program that declares one.
    let held = if wiring.held {
        let region = opt_capability(spawn.receive_capability().1);
        let exit = opt_capability(spawn.receive_capability().1);
        match (region, exit) {
            (Some(r), Some(e)) => Some((r, e)),
            (r, e) => {
                // Half a pair is a malformed request: give back what arrived, build nothing.
                for c in [r, e].into_iter().flatten() {
                    capability_delete(c);
                }
                None
            }
        }
    } else {
        None
    };
    let sink = if wiring.sink {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let source = if wiring.source {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let diagnostics = if wiring.diagnostics {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    // A held job's `SCREEN_BIT` only picks its output; its exit endpoint is the held one.
    let screen = if wiring.screen && !wiring.held {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let budget = if mem_pages > 0 {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let machine_page = if wiring.machine {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    let ledger_page = if wiring.ledger {
        opt_capability(spawn.receive_capability().1)
    } else {
        None
    };
    Delegated {
        job_ut,
        job_fr,
        held,
        sink,
        source,
        diagnostics,
        screen,
        budget,
        machine_page,
        ledger_page,
        budget_kept: core::cell::Cell::new(false),
        region_kept: core::cell::Cell::new(false),
    }
}

/// **A capability receive's message as the spawn endpoint keeps it**: the four words a stash holds,
/// `(w0, w1, w2, badge)` in the order [`SpawnEndpoint::receive`] stashes them, and the slot the
/// capability landed in, [`moho_abi::rendezvous::NO_CAPABILITY`] when none came, a refusal included.
pub(crate) fn kept_and_slot(message: Message) -> ((u64, u64, u64, u64), u64) {
    let Message {
        w0,
        w1,
        w2,
        badge,
        delivered,
        ..
    } = message;
    let slot = match delivered {
        Delivered::Delegation(slot) => slot,
        Delivered::Reply(reply) => reply.slot(),
        Delivered::Nothing => moho_abi::rendezvous::NO_CAPABILITY,
    };
    ((w0, w1, w2, badge), slot)
}

/// **What one capability receive gave the spawn endpoint** (nifeos/nife#4928): a message, or the
/// kernel's refusal, which is never a message and is never kept as a request.
///
/// Name: provisional.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CapabilityReceipt {
    /// A sender's message: the four words a stash holds and the slot, as [`kept_and_slot`] gives
    /// them.
    Message((u64, u64, u64, u64), u64),
    /// `TableFull`: every waiting sender carries a capability this table has no room for, and the
    /// kernel keeps them queued, so the oldest is taken with a plain receive.
    NoRoom,
    /// Any other refusal, with its error word: nothing was taken off the endpoint.
    Refused(u64),
}

/// **Read one capability receive's message as the spawn endpoint must**: a refusal (an error in
/// `w0`, every other word 0, no badge and nothing delivered) apart from a message.
///
/// Name: provisional.
pub(crate) fn capability_receipt(message: Message) -> CapabilityReceipt {
    // A refusal's words, as `user_mode_runtime` leaves them: an error in `w0` and nothing else.
    // `Message` does not keep `x1`, so an unbadged plain `SEND` of `(error code, 0, 0)` has the
    // same words and reads as a refusal (nifeos/nife#4828).
    if message.badge == 0
        && message.w1 == 0
        && message.w2 == 0
        && message.label == 0
        && message.delivered == Delivered::Nothing
        && let Ok(error) = moho_abi::Error::try_from(message.w0 as i64)
    {
        if error == moho_abi::Error::TableFull {
            return CapabilityReceipt::NoRoom;
        }
        return CapabilityReceipt::Refused(message.w0);
    }
    let (kept, slot) = kept_and_slot(message);
    CapabilityReceipt::Message(kept, slot)
}

/// **Whether the kernel no longer resolves `region`**: `true` for [`moho_abi::Error::Gone`], the
/// answer a capability whose region was reclaimed gives, and for [`moho_abi::Error::NoSuchSlot`],
/// and `false` for a live region or any other answer. A release is believed only on `true`, so a
/// probe refused for another reason (a right the capability lacks, a call the kernel faults)
/// keeps the job's window, grants and reply held rather than freeing what a live job still uses.
///
/// Name: provisional, minted 2026-12-16 (UTC) by lane/4884-release-believed.
pub(crate) fn is_region_gone(region: u64) -> bool {
    let answer = user_mode_runtime::memory_region_usage(region, moho_abi::usage::SIZE_PAGES);
    answer == moho_abi::Error::Gone as i64 || answer == moho_abi::Error::NoSuchSlot as i64
}
