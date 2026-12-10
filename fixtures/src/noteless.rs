//! **A packaged program with no manifest note** (milestone 47 (navigation and naming)'s bare-name
//! lane, 2026-09-27).
//!
//! It prints one line and exits. DECISIONS §229 (how a bare name at the prompt reaches an installed
//! program) refuses to install a package whose program has a name the image carries, so
//! `script/swish-check` proves the installed path and the no-note default with this program. Like
//! `greeting` it is listed in `fixtures`' `packaged_only`, so no archive packs it and only its
//! package (`packages/noteless.recipe.toml`) puts it on a machine; unlike `greeting` it carries no
//! manifest note, so a vouched copy is bound and endowed as `program_table::NO_NOTE_MANIFEST`, its
//! output alone. It does carry an `INTERFACES` note, as every program run as bytes does, which
//! endows nothing.

//! # EXAMPLES
//!
//! ```text
//! $ cd downloads
//! $ jig install ./noteless.nifepkg
//!   installed; generation 1 is live
//! $ noteless
//! noteless: installed, and carrying no manifest note
//! ```

//! # What this program holds
//!
//! Slot 0, its output: the sink contract (`moho_abi::byte_sink`). Nothing else, which is the
//! no-note default and the thing the gate's `caps` line checks.

//! # BUGS
//!
//! It proves the path and the default, and nothing about the program.
//!
//! Name: provisional (2026-09-27). Says the one thing that distinguishes it from `greeting`.

#![no_std]
#![allow(missing_docs)]
#![no_main]

use user_mode_runtime::{exit, send};

/// Slot 0: where the line goes.
const OUT: u64 = 0;

/// The line. The gate asserts it, so a copy of any program the image carries could not print it.
const LINE: &[u8] = b"noteless: installed, and carrying no manifest note\n";

// **The interfaces it links, and the version of each** (milestone 956 (the linked interfaces carry
// checkable versions)): the progenitor refuses these bytes when their ABI entry is not the version
// it serves, and `helpers/interface_declarations_check.py` holds the list to the link graph.
// It is an `INTERFACES` note and not a manifest note: `endowed_image` reads the two by type, so this
// program still has no `MANIFEST` note and is still endowed as `program_table::NO_NOTE_MANIFEST`,
// which is what it exists to show.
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
