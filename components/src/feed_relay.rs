//! **`feed_relay`**: the relay the shell puts between itself and a head stage it feeds
//! (nifeos/nife#5385). The shell sends each chunk only after the relay says it is ready, and the
//! relay forwards each chunk to the head; any line or relay death destroys the pipe region, which
//! ends the relay's blocked send with `Error::Gone` and returns the shell to its prompt.
//!
//! # What this program holds
//!
//! - slot 0: the READY output, a copy of the shell's exit endpoint badged with this job's label
//!   (`WRITE`, the byte-sink framing with the relay's control word).
//! - slot 1: the shell's GO and chunks (`READ`).
//! - slot 8: the head stage's source (`WRITE`), `moho_abi::grant::DIAGNOSTICS_SLOT`, the slot the
//!   manifest's declared second stream names.
//!
//! A change to `SEND` or a spawn-protocol word was considered and refused (ruling C on
//! nifeos/nife#5395); this program reuses the three words a `SEND` already carries.
//!
//! Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.

#![no_std]
#![allow(missing_docs)]
#![no_main]

use moho_abi::byte_sink::{self, Message, MessageWords};
use program_table::relay;
use user_mode_runtime::{exit, receive, send};

/// Slot 0: the READY output on the shell's exit endpoint, badged with this job's label.
const READY_OUT: u64 = 0;

/// Slot 1: the shell's GO and chunks.
const SOURCE: u64 = 1;

/// Slot 8: the head stage's source, through the manifest's declared second stream.
const HEAD: u64 = moho_abi::grant::DIAGNOSTICS_SLOT;

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    if !relay::is_go(receive(SOURCE)) {
        exit();
    }
    loop {
        let (w0, w1, w2) = relay::ready();
        if send(READY_OUT, w0, w1, w2) < 0 {
            exit();
        }
        let (w0, w1, w2) = receive(SOURCE);
        let mut buf = [0u8; byte_sink::MAXIMUM_INLINE_BYTES];
        match Message::decode(MessageWords::new(w0, w1, w2), &mut buf) {
            Ok(Message::Bytes(_)) => {
                if send(HEAD, w0, w1, w2) < 0 {
                    exit();
                }
            }
            Ok(Message::EndOfStream) => {
                let _ = send(HEAD, w0, w1, w2);
                exit();
            }
            Err(_) => exit(),
        }
    }
}

user_mode_runtime::panic_handler!();
