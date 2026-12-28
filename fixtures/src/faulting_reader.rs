//! **`faulting_reader`**: a fixture that traps immediately before reading its input, so
//! `swish-check --fault-relay` proves a head stage the shell feeds ends the line when it faults
//! (nifeos/nife#5385).
//!
//! # What this program holds
//!
//! - slot 0: the output sink (`WRITE`, the sink contract's framing); it writes nothing to it.
//! - slot 1: the input source (`READ`); it traps before receiving a byte.
//!
//! A head stage that read then faulted was considered and refused; trapping before reading is what
//! leaves the relay holding bytes for a head that can no longer take them.
//!
//! Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.

#![no_std]
#![allow(missing_docs)]
#![no_main]

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    user_mode_runtime::trap();
}

user_mode_runtime::panic_handler!();
