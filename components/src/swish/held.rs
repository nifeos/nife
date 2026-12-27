//! **Jobs whose region and exit this shell holds** (milestone 933 (every job is built the way a
//! supervised job is), ruled 2026-10-27 UTC): the shell's one exit endpoint, the deaths it has
//! heard but not yet matched to a job, and the collect that tears a job down and tells the
//! progenitor its file-service window is free.
//!
//! A held job is built by the progenitor out of a region this shell splits off its own budget, and
//! is supervised on [`exit_endpoint`], badged with a label the progenitor mints. A job that answers
//! in the foreground answers on the same endpoint through a copy with the same label, so its output
//! and its death arrive in order on one endpoint, and a job that faults before it answers ends the
//! read instead of hanging it. The kernel stamps the label on a death message's sixth word and on
//! nothing else, so a message with a label is a death and any other is the job's own. A stage whose
//! `2>` stream the shell backs writes it through a badged copy of [`exit_endpoint`], which the shell
//! mints for that stage.
//!
//! # BUGS
//!
//! - A foreground job that answers and then does not exit holds the prompt: the shell reads for its
//!   death after its output, and `^C` cannot reach a blocked receive. The cooperative tier (a `std`
//!   program's `SIGINT`) is a question of its own, and milestone 933 leaves it unbuilt; `kill -9
//!   %N` and `^C` under `fg` reach a job that went to the background.
//! - At most [`STASHED`] deaths wait for their job to be asked about, and the table holds the eight
//!   background jobs, the foreground one, a pipeline line's four stages and its relay (at most
//!   fourteen of sixteen, counting a fed line's relay); a ninth background job is not started.
//! - [`read_stage_line`] ignores a message's badge, so it reads second-stream chunks that the
//!   diagnostics drain left after `MAXIMUM_OUTPUT_CHUNKS` as the line's output. They count against
//!   the output ceiling, so a tail stage that never ends its second stream is still cut off. A
//!   quiet tail's drain has no ceiling; no shipped program makes a quiet tail.
//!
//! Name: provisional (milestone 933's lane, 2026-10-27 UTC).

use core::sync::atomic::Ordering::Relaxed;
use core::sync::atomic::{AtomicBool, AtomicU64};

use super::*;

/// This shell's exit endpoint once it has minted one, else `0`: slot 0 is the terminal in every
/// wiring, so no endpoint is ever there.
static EXIT: AtomicU64 = AtomicU64::new(0);

/// **The endpoint every held job's death arrives on**, retyped out of [`BUDGET`] on first use and
/// kept for the session. `None` when the budget cannot back it.
pub(super) fn exit_endpoint() -> Option<u64> {
    let held = EXIT.load(Relaxed);
    if held != 0 {
        return Some(held);
    }
    let ep = retype_rendezvous(BUDGET)?;
    EXIT.store(ep, Relaxed);
    Some(ep)
}

/// How many deaths wait, heard from the endpoint while this shell was asking after another job.
const STASHED: usize = 16;

/// The label of each stashed death, `0` for an empty entry.
static STASH_LABEL: [AtomicU64; STASHED] = [const { AtomicU64::new(0) }; STASHED];

/// Whether each stashed death was a fault rather than a clean exit.
static STASH_FAULT: [AtomicBool; STASHED] = [const { AtomicBool::new(false) }; STASHED];

/// Keep a death heard while asking after another job. Dropped when the table is full, which the
/// shell's jobs cannot reach: the eight background jobs, the foreground one, a pipeline line's four
/// stages and its relay are at most fourteen of the sixteen entries, not only the eight-job table
/// above it.
pub(super) fn stash(label: u64, fault: bool) {
    for (l, f) in STASH_LABEL.iter().zip(&STASH_FAULT) {
        if l.load(Relaxed) == 0 {
            f.store(fault, Relaxed);
            l.store(label, Relaxed);
            return;
        }
    }
}

/// Whether `label` has a stashed death, and whether it was a fault.
pub(super) fn stashed_death(label: u64) -> Option<bool> {
    STASH_LABEL
        .iter()
        .zip(&STASH_FAULT)
        .find(|(l, _)| l.load(Relaxed) == label)
        .map(|(_, f)| f.load(Relaxed))
}

/// Forget `label`'s stashed death, if it has one.
fn unstash(label: u64) {
    for l in &STASH_LABEL {
        if l.load(Relaxed) == label {
            l.store(0, Relaxed);
        }
    }
}

/// How many deaths are stashed.
fn stashed() -> usize {
    STASH_LABEL.iter().filter(|l| l.load(Relaxed) != 0).count()
}

/// What one receive on the exit endpoint heard.
pub(super) enum Heard {
    /// A job's own message: its three words, and the badge on the endpoint it wrote through.
    Message { words: (u64, u64, u64), badge: u64 },
    /// A death: the job's label, and whether it was a fault.
    Died { label: u64, fault: bool },
}

/// Receive once on `exit`, and say which of the two it was. A death carries the label in its sixth
/// word, which the kernel writes on a death alone, so a label is never a job's forgery.
pub(super) fn hear(exit: u64) -> Heard {
    let Message {
        w0,
        w1,
        w2,
        badge,
        label,
        ..
    } = receive_message(exit).into_message();
    if label != 0 {
        Heard::Died {
            label,
            fault: matches!(
                w0,
                moho_abi::fault::EVENT_FAULT | moho_abi::fault::EVENT_ARGUMENT
            ),
        }
    } else {
        Heard::Message {
            words: (w0, w1, w2),
            badge,
        }
    }
}

/// **The next message job `label` sent, or how it died instead**: `Err(true)` for a fault and
/// `Err(false)` for an exit. Other jobs' deaths heard on the way are kept for their own asking.
pub(super) fn read_job(label: u64) -> Result<(u64, u64, u64), bool> {
    if let Some(fault) = stashed_death(label) {
        return Err(fault);
    }
    // No endpoint means no held job was ever started, so this is only a refusal to hang.
    let Some(exit) = exit_endpoint() else {
        return Err(true);
    };
    loop {
        match hear(exit) {
            Heard::Message { words, .. } => return Ok(words),
            Heard::Died { label: l, fault } if l == label => return Err(fault),
            Heard::Died { label: l, fault } => stash(l, fault),
        }
    }
}

/// What [`read_stage_line`] heard from a pipeline line's stages.
pub(super) enum StageHeard {
    /// A stage's own message: its three words.
    Message(u64, u64, u64),
    /// A stage died: its index in the line, and whether it was a fault.
    Died { stage: usize, fault: bool },
}

/// **The next message any stage of a pipeline line sent, or one of their deaths**: `labels` is the
/// line's labels by stage index. Deaths of jobs that are not this line's are kept for their own
/// asking, and a stashed death of one of these stages is taken before another receive.
pub(super) fn read_stage_line(exit: u64, labels: &[u64]) -> StageHeard {
    loop {
        for (l, f) in STASH_LABEL.iter().zip(&STASH_FAULT) {
            let label = l.load(Relaxed);
            if label != 0
                && let Some(stage) = labels.iter().position(|&known| known == label)
            {
                unstash(label);
                return StageHeard::Died {
                    stage,
                    fault: f.load(Relaxed),
                };
            }
        }
        match hear(exit) {
            Heard::Message {
                words: (a, b, c), ..
            } => return StageHeard::Message(a, b, c),
            Heard::Died { label, fault } => {
                if label != 0
                    && let Some(stage) = labels.iter().position(|&known| known == label)
                {
                    return StageHeard::Died { stage, fault };
                }
                stash(label, fault);
            }
        }
    }
}

/// **Block until job `label` has died**, and say whether it faulted. Output it sent after the
/// caller stopped reading is dropped.
pub(super) fn await_death(label: u64) -> bool {
    loop {
        if let Err(fault) = read_job(label) {
            return fault;
        }
    }
}

/// How many threads of this shell's held jobs are dead on the exit endpoint, which is the number of
/// deaths that arrived there, parked or already heard: a corpse stays in the domain until its
/// region is destroyed (`rendezvous::SURVEY`, nifeos/record:notes/process-view.md).
fn dead_threads(exit: u64) -> usize {
    let mut cursor = moho_abi::survey::DONE;
    let mut dead = 0;
    // Bounded by the thread table's size in practice; the bound only keeps a misbehaving walk finite.
    for _ in 0..4096 {
        let (next, _tid, state) = user_mode_runtime::survey(exit, cursor);
        if next <= 0 {
            break;
        }
        if state == moho_abi::survey::DEAD {
            dead += 1;
        }
        cursor = next as u64;
    }
    dead
}

/// **Whether job `label` has died, without waiting**: `Some(true)` for a fault and `Some(false)`
/// for an exit. The ABI has no non-blocking receive, so this asks the survey how many threads are
/// dead and hears from the endpoint only when that is more than the deaths already heard: then a
/// death is parked there and the receive returns at once.
pub(super) fn has_died(label: u64) -> Option<bool> {
    let exit = exit_endpoint()?;
    for _ in 0..=STASHED {
        if let Some(fault) = stashed_death(label) {
            return Some(fault);
        }
        if dead_threads(exit) <= stashed() {
            return None;
        }
        if let Heard::Died { label: l, fault } = hear(exit) {
            stash(l, fault);
        }
    }
    None
}

/// **Tear down a job this shell held, and tell the progenitor it is gone.** The whole region
/// subtree goes (decision 0321), taking the job, its corpse, a `std` heap split and anything built
/// beside it (a directory grant's caretaker); the progenitor then frees the job's window, resolver
/// grants and installer reply on the release message, which is sent only when the region came
/// back, since a job that is still there could still use them. Returns whether the region came back.
pub(super) fn collect(region: u64, label: u64) -> bool {
    let back = reclaim_subtree(region);
    unstash(label);
    capability_delete(region);
    if back {
        let (w0, w1, w2) = spawn_protocol::release(label);
        send(SPAWN, w0, w1, w2);
    }
    back
}
