//! **`std_echo`: a `std` program that prints the words it was run with, and nothing else**
//! (milestone 205 (how a foreign program is told what to do)). It is the smallest `std` program
//! whose manifest note says it hears words; `std_exerciser` is too big to travel as an image (256
//! KiB, `spawn_protocol::IMAGE_MAXIMUM_PAGES`). `script/swish-check` runs it unvouched by path, so its
//! one line, `words [...]` in `{:?}` form, proves the shell sent the argv, the progenitor built the
//! `std` layout for an image, and `std::env::args_os()` read the page. See nifeos/record:notes/std/the-proof.md.
//!
//! Name: provisional (2026-09-27).

// The manifest the note carries: an unvouched program's grants are §219 (how the shell names an
// installed program to the spawner)'s whatever this says, so it declares the least that is true.
capability_manifest_note::carry!(moho_abi::grant::Manifest {
    program_argument: moho_abi::grant::ProgramArgumentDeclaration::Words(
        moho_abi::grant::WordGrant::ReadOnly
    ),
    startup: moho_abi::grant::StartupContract::Std,
    ..program_table::UNVOUCHED_MANIFEST
});

// **The interfaces it links, and the version of each** (milestone 956 (the linked interfaces carry
// checkable versions)): the progenitor refuses these bytes when their ABI entry is not the version
// it serves, and `helpers/interface_declarations_check.py` holds the list to the link graph.
// `moho_abi` is not a dependency edge here: `std`'s system calls are compiled from the farm's copy,
// taken from the main workspace's lock, and the check holds this workspace's lock to the same commit.
moho_abi::carry_interfaces!(&[
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::INTERFACE_ID,
        version: moho_abi::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: capability_manifest_note::INTERFACE_ID,
        version: capability_manifest_note::NOTE_SET_VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: domain_name_resolution_contract::INTERFACE_ID,
        version: domain_name_resolution_contract::VERSION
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
        id: moho_abi::interfaces_note::INTERFACE_ID,
        version: moho_abi::interfaces_note::VERSION
    },
]);

fn main() {
    println!("words {:?}", std::env::args_os().collect::<Vec<_>>());
}
