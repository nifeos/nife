//! A program no boot image carries (milestone 198 (a package manager) rung 3a).
//!
//! It prints one line and exits. `fixtures` lists it in `packaged_only`, so no archive packs it
//! (`script/swish-check` reads the archive to make sure), and the only way onto a machine is the
//! package `packages/greeting.recipe.toml` builds. So when it runs at the prompt, the image's
//! catalogue, the fetch, the digest check and the installed-programs table are the only things that
//! could have put it there. nifeos/record:notes/packages/fetching.md has the transcript.

//! # What this program holds
//!
//! Slot 0, its output: the sink contract (`moho_abi::byte_sink`). Slot 1, the clock page,
//! because [`MANIFEST`] asks for one, carried as an ELF note (milestone 597 (a program carries its
//! manifest in an ELF note), provisional; DECISIONS §197 (a package is one archive file) option
//! M2). No boot image has a row for this program, so a vouched copy holding slot 1, the second line
//! it prints, proves the note was read. nifeos/record:notes/packages/the-test-programs.md has the transcript.

//! # BUGS
//!
//! It proves the path and a manifest's travel, and nothing about the program: a line of text is
//! the least a program can do, and it does not read the clock it holds.
//!

//! Name: provisional (2026-09-26). Says what it prints; GNU `hello`, which exists to demonstrate
//! packaging, would be the prior art, and `hello` is already a fixture here.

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

/// The line. The gate asserts it, so a copy of any program the image carries could not print it.
const LINE: &[u8] = b"hello from a package this image never carried\n";

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    say(LINE);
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
