//! The second copy of the package (milestone 614 (two installed versions of one program, each
//! runnable, and a caller granted the one it needs)): bytes that differ from `greeting`'s,
//! packaged as `greeting` at 0.2.0 by `packages/greeting-0.2.0.recipe.toml` (the `as` key renames
//! the member; the program keeps its own name so the two ELFs cannot be confused on the host).
//!
//! Rows key on the digest (ruling 2), so a second version carrying the same bytes would be the same
//! row relabelled. This one's line differs, so `script/swish-check` can tell which copy ran, and
//! its digest differs, so the table holds two rows for `greeting`.
//! nifeos/record:notes/packages/the-test-programs.md has the transcript.

//! # What this program holds
//!
//! Slot 0, its output: the sink contract (`moho_abi::byte_sink`). No manifest note, so a
//! vouched copy is endowed as `program_table::NO_NOTE_MANIFEST`, its output alone.
//!
//! # BUGS
//!
//! It proves the second row and nothing about the program.
//!
//! Name: ratified 2026-10-07 (calef, §258 (names for two installed versions of one program)).
//! Refused `greeting_two` (says "second", not what differs), `greeting_0_2_0` (noisy, and stale if
//! the test version changes). It is `greeting` at 0.2.0 as far as any machine that installs the
//! package is concerned; the name says what it is on the host. Minted as `greeting_two` on
//! 2026-09-29.

#![no_std]
#![allow(missing_docs)]
#![no_main]

use user_mode_runtime::{exit, send};

/// Slot 0: where the line goes.
const OUT: u64 = 0;

/// The line. Different from `greeting`'s, so a transcript can tell which copy ran; the gate
/// asserts it.
const LINE: &[u8] = b"hello from the second copy of the package\n";

// **The interfaces it links, and the version of each** (milestone 956 (the linked interfaces carry
// checkable versions)): the progenitor refuses these bytes when their ABI entry is not the version
// it serves, and `helpers/interface_declarations_check.py` holds the list to the link graph.
moho_abi::carry_interfaces!(&[
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::INTERFACE_ID,
        version: moho_abi::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::byte_sink::INTERFACE_ID,
        version: moho_abi::byte_sink::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::clock::INTERFACE_ID,
        version: moho_abi::clock::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::counter_frequency::INTERFACE_ID,
        version: moho_abi::counter_frequency::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::current_cpu::INTERFACE_ID,
        version: moho_abi::current_cpu::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::entropy::INTERFACE_ID,
        version: moho_abi::entropy::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::socket::INTERFACE_ID,
        version: moho_abi::socket::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::program_start::INTERFACE_ID,
        version: moho_abi::program_start::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::interfaces_note::INTERFACE_ID,
        version: moho_abi::interfaces_note::VERSION
    },
]);

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    let mut rest = LINE;
    while !rest.is_empty() {
        let (words, n) = moho_abi::byte_sink::pack(rest);
        send(OUT, words.word_zero, words.word_one, words.word_two);
        rest = &rest[n..];
    }
    send(OUT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    exit();
}

user_mode_runtime::panic_handler!();
