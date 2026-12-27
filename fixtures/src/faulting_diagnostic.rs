//! **`faulting_diagnostic`**: a fixture that declares a second stream, writes one diagnostic chunk
//! and traps before end of stream, so `swish-check --fault-relay` proves a declaring stage's fault
//! ends the diagnostics drain (nifeos/nife#5383).
//!
//! # What this program holds
//!
//! - slot 0: the output sink (`WRITE`, the sink contract's framing); it writes nothing to it.
//! - slot 8: the diagnostics sink (`WRITE`), `moho_abi::grant::DIAGNOSTICS_SLOT`, where it sends
//!   `about to fault\n` and then traps without end of stream.
//!
//! Name: provisional (minted 2026-12-27 (UTC) by lane/5383-5385-swish-faulting-stages).

#![no_std]
#![allow(missing_docs)]
#![no_main]

/// The declared second stream: slot 8 is `moho_abi::grant::DIAGNOSTICS_SLOT`.
const DIAG_SLOT: u64 = moho_abi::grant::DIAGNOSTICS_SLOT;

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    let chunk = b"about to fault\n";
    let (words, _) = moho_abi::byte_sink::pack(chunk);
    user_mode_runtime::send(DIAG_SLOT, words.word_zero, words.word_one, words.word_two);
    user_mode_runtime::trap();
}

user_mode_runtime::panic_handler!();
