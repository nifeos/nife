//! `job_sleeper`: a program that waits for a given number of milliseconds, or for ever, and then
//! says so (milestone 933 (every job is built the way a supervised job is)).
//!
//! The prompt's job-control lines need an ordinary program that is still there when the next line
//! is typed, and that can be made to end on its own, blocked, or by a fault. This one is blocked in
//! the kernel on a timer, or on a notification nobody will signal, so a `kill -9` that tears it
//! down is tearing down a thread that cannot run, and a `wait` that sees it exit sees a clean exit
//! after a known delay. It is not interruptible and keeps no frame: it holds the report sink and
//! its budget, as every `--mem` program does.
//!
//! # What this program holds
//!
//! - slot 0: the output sink (`WRITE`, the sink contract's framing).
//! - slot 1: the delegated `--mem` budget, the pages its timer and notification are retyped from.
//!
//! The argument is the wait in milliseconds. `0` waits for ever. A wait too long to count in the timer's
//! ticks traps, which is what swish-check's `--fault-relay` mode types to fault a job on purpose.
//!
//! # EXAMPLES
//!
//! ```text
//! $ job_sleeper 50 --mem 4
//!   the sleeper woke
//! $ job_sleeper 0 --mem 4 &
//!   [1] job_sleeper running in the background
//! $ kill -9 %1
//! ```
//!
//! Name: provisional (milestone 933's lane, 2026-10-27 UTC). It names what it does, as `sleep` does.
//! Refused `sleep` for the program table because a fixture should not take the name a package may
//! want, and `blocker` because the timed case is the common one.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68 (code-quality gates: one
// lint policy)'s ratchet tracks (DECISIONS §107 (`missing_docs` moves to
// `workspace.lints.rust`)): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use user_mode_runtime::{
    counter_hertz, counter_ticks, exit, notification_wait, retype_sleeper, send, sleep_until, trap,
};

/// Slot 0: where the one line goes.
const REPORT: u64 = 0;
/// Slot 1: the budget the timer and notification come from.
const BUDGET: u64 = 1;

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, milliseconds: u64, _a2: u64) -> ! {
    // Slots 0 and 1 are held, which is what `retype_sleeper` checks before it retypes.
    let Some((timer, notification)) = retype_sleeper(BUDGET, 2) else {
        say(b"the sleeper has no budget to sleep on\n");
        done();
    };
    if milliseconds == 0 {
        // Nothing signals it and nothing arms the timer: blocked until its region is destroyed.
        let _ = notification_wait(notification);
    } else {
        // A wait too long to count in timer ticks is a mistake the program cannot report, so it
        // dies where the mistake was; swish-check's `--fault-relay` mode (nifeos/nife#4772) uses
        // exactly that as its job that faults on purpose.
        let Some(deadline) = (counter_hertz() / 1000)
            .checked_mul(milliseconds)
            .and_then(|ticks| counter_ticks().checked_add(ticks))
        else {
            trap();
        };
        let _ = sleep_until(timer, notification, deadline);
    }
    say(b"the sleeper woke\n");
    done();
}

/// Send `bytes` in the sink contract's framing.
fn say(bytes: &[u8]) {
    let mut off = 0usize;
    while off < bytes.len() {
        let (words, took) = moho_abi::byte_sink::pack(&bytes[off..]);
        if moho_abi::byte_sink::classify(send(
            REPORT,
            words.word_zero,
            words.word_one,
            words.word_two,
        ))
        .is_err()
        {
            return;
        }
        off += took;
    }
}

/// End the stream and exit.
fn done() -> ! {
    send(REPORT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    exit();
}

user_mode_runtime::panic_handler!();
