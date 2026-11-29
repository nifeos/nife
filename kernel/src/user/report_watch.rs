//! **Receiving a report while watching the programs that write it**: a kernel thread that waits
//! on a rendezvous for a user program's words learns at once, and by the program's name, that the
//! program faulted or exited before sending them, instead of waiting forever.
//!
//! Each watched program runs in a kernel thread that called [`crate::sched::supervise_current_thread`]
//! on the report rendezvous before [`super::run`], so its death message (§26 (the fault endpoint))
//! arrives on the same rendezvous as its report. The words alone cannot tell the two apart (a
//! byte-sink message carrying one or two bytes begins with the same word as a death message), so
//! after every receive [`receive`] asks the scheduler whether a watched program's death has just
//! been taken ([`crate::sched::take_delivered_death`]). That holds only while the caller is the one
//! receiver on the rendezvous, which is how the benchmark boot's rows use it.
//!
//! A watched program's corpse is freed when its death is taken, so every watched program must be
//! collected: by [`receive`] if it dies first, or by [`collect_exits`] once the report is complete.
//!
//! # BUGS
//!
//! - Only `bench::el0`'s rows wait through it. The filesystem rows (`bench::filesystem`, whose
//!   programs `fs_service` spawns) and the keyboard rows (`keyboard_service`) still wait in a bare
//!   `RECEIVE`, so a program of theirs that dies hangs the boot as `relay_row` once did. Both run
//!   only on `--real` or `--keyboard` boots, never on the gating icount boot; watching them means
//!   supervising inside those services' spawns.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.

use crate::sched::{self, RendezvousId};
use crate::thread::ThreadId;

/// One program a report's receiver watches.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
pub struct Watched {
    /// The program's name, for the failure message.
    pub name: &'static str,
    /// The kernel thread that runs it, supervised on the report rendezvous.
    pub tid: ThreadId,
    /// Whether an exit before the report is complete is expected: a producer that writes a pipe
    /// another watched program reads, and is done before the reader is. A fault is never expected.
    pub may_exit_first: bool,
    /// Set once its death has been taken and its corpse freed.
    dead: bool,
}

impl Watched {
    /// Watch `name`, running in `tid`, which must not exit before the report is complete.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
    pub const fn new(name: &'static str, tid: ThreadId) -> Self {
        Self {
            name,
            tid,
            may_exit_first: false,
            dead: false,
        }
    }

    /// Watch `name`, running in `tid`, which may exit before the report is complete.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
    pub const fn may_exit_first(name: &'static str, tid: ThreadId) -> Self {
        Self {
            may_exit_first: true,
            ..Self::new(name, tid)
        }
    }
}

/// How a watched program ended before its report was complete.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Died {
    /// It faulted at `pc`, on `address` (the death message's third and fourth words).
    Faulted {
        name: &'static str,
        pc: u64,
        address: u64,
    },
    /// It exited, or was killed, without faulting.
    Exited { name: &'static str },
}

impl core::fmt::Display for Died {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            Self::Faulted { name, pc, address } => write!(
                f,
                "{name} faulted (pc {pc:#x}, address {address:#x}) before its report was complete"
            ),
            Self::Exited { name } => write!(f, "{name} exited before its report was complete"),
        }
    }
}

/// Take the death of any watched program that has just died, and say whether it was expected.
/// `Ok(true)` means the words just received were an expected exit and carry no report.
fn took_a_death(watched: &mut [Watched]) -> Result<bool, Died> {
    for program in watched.iter_mut().filter(|p| !p.dead) {
        let Some([event, _tid, pc, address, _]) = sched::take_delivered_death(program.tid) else {
            continue;
        };
        program.dead = true;
        let name = program.name;
        return if event == moho_abi::fault::EVENT_FAULT {
            Err(Died::Faulted { name, pc, address })
        } else if program.may_exit_first {
            Ok(true)
        } else {
            Err(Died::Exited { name })
        };
    }
    Ok(false)
}

/// **Receive the next report message on `report`**, or the reason it will never come: a watched
/// program faulted, or exited when it was not expected to. An expected exit is consumed and the
/// wait goes on.
///
/// Context: blocks in `RECEIVE`; the caller must be the only receiver on `report`.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
pub fn receive(report: RendezvousId, watched: &mut [Watched]) -> Result<[u64; 5], Died> {
    loop {
        let words = sched::ipc_receive(report);
        if !took_a_death(watched)? {
            return Ok(words);
        }
    }
}

/// **Wait for every watched program to end, once the report is complete**, freeing each corpse. A
/// fault is still a failure, since a program that faults after its report has a bug the report
/// hides; an exit is what is expected. A message that is not a death (a late byte from a program
/// that has already sent its end of stream) is dropped.
///
/// Context: blocks in `RECEIVE` until each watched program has exited; the caller must be the only
/// receiver on `report`.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
pub fn collect_exits(report: RendezvousId, watched: &mut [Watched]) -> Result<(), Died> {
    for program in watched.iter_mut() {
        program.may_exit_first = true;
    }
    while watched.iter().any(|p| !p.dead) {
        let _ = sched::ipc_receive(report);
        took_a_death(watched)?;
    }
    Ok(())
}
