//! A program that asks for the network and two resolver zones, and holds them once installed
//! with the owner's yes (milestone 892 (a std program at the prompt holds the network and a
//! resolver)).
//!
//! The package is `dialer` (`packages/dialer.recipe.toml`). Its manifest note is version 2
//! (`moho_abi::capability_manifest_note`'s zoned layout): the network, the zone `nife.test`, and the root
//! zone. Installing it with the owner's yes vouches for its bytes, and the vouch grants what the
//! note asks, so run at the prompt it holds the network (slot 10).
//! nifeos/record:notes/packages/the-test-programs.md has the transcript.

//! Name: provisional, milestone 892's lane, 2026-10-19 (UTC).

#![no_std]
#![allow(missing_docs)]
#![no_main]

use user_mode_runtime::{exit, send};

/// Slot 0: where the line goes.
const OUT: u64 = 0;

/// **What this program asks for**: `uptime`'s output and the network.
const MANIFEST: moho_abi::grant::Manifest = moho_abi::grant::Manifest {
    network: true,
    ..program_table::Program::Uptime.manifest()
};

moho_abi::carry!(MANIFEST, zones = &["", "nife.test"]);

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

// The line below names the slot in prose; this keeps the prose honest if the constant moves.
const _: () = assert!(moho_abi::grant::NETWORK_SLOT == 10);

user_mode_runtime::program_entry!(start);

/// The entry point: says whether the network slot is held.
///
/// Name: provisional, minted 2026-10-19 (UTC) by milestone/892-installed-programs-hold-the-network-and-zones.
fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    say(
        if user_mode_runtime::is_granted(moho_abi::grant::NETWORK_SLOT) {
            b"dialer: ran, holding the network (slot 10)\n"
        } else {
            b"dialer: ran, without the network\n"
        },
    );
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
