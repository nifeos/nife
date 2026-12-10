//! **The terminal, as a sink** (milestone 50 (pipes and redirection: one sink protocol, and `|`
//! turns out to be an endpoint)'s last remainder; DECISIONS §67 (a program's second stream is a
//! declaration)). A caretaker: it holds the terminal endpoint and hands out a sink, speaking the
//! sink contract to its clients and `Operation::PRINT` `CALL`s to `line_editor`, so a program whose
//! output slot holds this process writes to the screen and cannot tell. It keeps the endpoint back
//! because it also carries `Operation::READ_LINE`, and a sink capability that can read the keyboard
//! is not a sink capability. `Operation::PRINT` carries the bytes in the request's own words, so it
//! maps no page. See nifeos/record:notes/sink-protocol.md, "The terminal's sink adapter", for why it is a process
//! and why it needed that opcode.

//! # BUGS
//!
//! - Eight bytes per call (the terminal contract's request shape), so a sixteen-byte sink
//!   message is two round trips.
//! - No back pressure of its own: flow control is the chain of rendezvous, with nothing buffered.
//! - `Operation::END_OF_STREAM` ends a writer, not the terminal; nothing notices a client dead mid-message.
//!
//! Name: ratified 2026-08-03 (calef), replacing `terminal_sink`. It holds the terminal endpoint,
//! which also carries `Operation::READ_LINE`, and hands out a sink that cannot read, which is the caretaker
//! shape exactly; naming it one also proves that shape generalizes beyond `fs_`, where every other
//! member lives, so a reader stops taking caretaker for a filesystem concept. The full form keeps
//! both facts a shorter name would have forced a choice between: the client learns it gets a sink,
//! the auditor learns what it holds.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use moho_abi::terminal as proto;
use user_mode_runtime::{call, receive};

/// Slot 0: the sink endpoint, held `READ`. Its clients hold `WRITE` on the same object and nothing
/// else, which is the whole point: what they can reach is this process, and this process only ever
/// prints.
const SINK: u64 = 0;

/// Slot 1: the terminal, held `WRITE` (which on an endpoint is the right to `CALL`). **Never
/// delegated onward**, and that is what a caretaker is for.
const TERM: u64 = 1;

user_mode_runtime::program_entry!(start);

fn start(_x0: u64, _x1: u64, _x2: u64) -> ! {
    loop {
        let (w0, w1, w2) = receive(SINK);
        let mut buf = [0u8; moho_abi::byte_sink::MAXIMUM_INLINE_BYTES];
        match moho_abi::byte_sink::Message::decode(
            moho_abi::byte_sink::MessageWords::new(w0, w1, w2),
            &mut buf,
        ) {
            Ok(moho_abi::byte_sink::Message::Bytes(n)) => print(&buf[..n]),
            // One endpoint serves every client in turn, so a writer's end is not the terminal's.
            Ok(moho_abi::byte_sink::Message::EndOfStream) => {}
            // Said aloud, or the client believes it printed.
            Err(_) => {
                print(b"terminal_sink_caretaker: unreadable message\n");
            }
        }
    }
}

/// Print through the terminal, eight bytes a call. The reply means the bytes are on the wire.
fn print(bytes: &[u8]) {
    for chunk in bytes.chunks(8) {
        let mut w1 = 0u64;
        for (i, &b) in chunk.iter().enumerate() {
            w1 |= (b as u64) << (8 * i);
        }
        call(
            TERM,
            proto::request(proto::Operation::PRINT, chunk.len())
                .expect("a count the operation takes"),
            w1,
        );
    }
}

user_mode_runtime::panic_handler!();
