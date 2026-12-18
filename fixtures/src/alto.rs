//! One of two programs in one package, named unlike it (milestone 919 (a package carries several
//! programs)).
//!
//! The package `duet` (`packages/duet.recipe.toml`) carries this and `tenor` as `bin/alto` and
//! `bin/tenor`, so a bare `alto` at the prompt reaches this only if `jig install` wrote a row per
//! program and not one for the package. `fixtures` lists both in `packaged_only`, so no archive
//! packs them. `solo` (`packages/solo.recipe.toml`) carries the same bytes as `bin/alto`: it is
//! refused whole while `duet` is installed, naming `alto` and `duet`, and installs once
//! `jig remove duet` has run. nifeos/record:notes/packages/several-programs.md has the transcript.

//! # What this program holds
//!
//! Slot 0, its output, and slot 1, the clock page, because [`MANIFEST`] asks for one. `tenor`'s
//! note does not, so the two programs of one package are endowed differently, each from its own
//! note, and the second line each prints is the proof.
//!
//! # BUGS
//!
//! It proves the path, and nothing about the program: it does not read the clock it holds.
//!
//! Name: provisional, milestone 919's lane, 2026-10-14 (UTC). Two voices in one duet.

#![no_std]
#![allow(missing_docs)]
#![no_main]

use user_mode_runtime::{exit, is_granted, send};

/// Slot 0: where the line goes.
const OUT: u64 = 0;

/// Slot 1: the clock page, where a native child's clock lands when its manifest asks.
const CLOCK: u64 = 1;

/// **What this program asks for**: `uptime`'s output and nothing else, plus the clock.
const MANIFEST: moho_abi::grant::Manifest = moho_abi::grant::Manifest {
    clock: true,
    ..program_table::Program::Uptime.manifest()
};

moho_abi::carry!(MANIFEST);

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
        id: moho_abi::capability_manifest_note::INTERFACE_ID,
        version: moho_abi::capability_manifest_note::NOTE_SET_VERSION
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
        id: moho_abi::domain_name_resolution::INTERFACE_ID,
        version: moho_abi::domain_name_resolution::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::entropy::INTERFACE_ID,
        version: moho_abi::entropy::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::file_system::INTERFACE_ID,
        version: moho_abi::file_system::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::grant::INTERFACE_ID,
        version: moho_abi::grant::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::program_argument::INTERFACE_ID,
        version: moho_abi::program_argument::VERSION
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
    say(b"alto: one of two programs in the package duet\n");
    say(if is_granted(CLOCK) {
        b"clock: held at slot 1, as its manifest note asked\n"
    } else {
        b"clock: not held; slot 1 is empty\n"
    });
    send(OUT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    exit();
}

fn say(mut rest: &[u8]) {
    while !rest.is_empty() {
        let (words, n) = moho_abi::byte_sink::pack(rest);
        send(OUT, words.word_zero, words.word_one, words.word_two);
        rest = &rest[n..];
    }
}

user_mode_runtime::panic_handler!();
