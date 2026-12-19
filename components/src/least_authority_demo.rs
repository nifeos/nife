//! The least-authority demo: a whole program in one job.
//!
//! The progenitor loads it out of the initial ramdisk archive by the name `"least_authority_demo"`
//! (nifefs), builds a child address space and TCB at this ELF's own entry, and `START`s it with `n`
//! in `x1`. It squares `n`, `SEND`s the answer on the one endpoint it holds ([`RESULT`]) and exits:
//! no role byte and no capability beyond the one it needs, because the program *is* its authority
//! and the squaring is arbitrary. It links with `components`' linker script
//! (the `user_mode_runtime` crate's `link.ld`, at `moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS`), which is no conflict
//! in its own address space, and shares not one line of code with `hello`.
//!
//! Name: ratified 2026-09-13 (calef, working the unratified worklist). Refused `worker` (a generic
//! word of the kind AGENTS.md flags beside `compose` and `measure`: in a kernel tree it could name
//! a thread-pool member, a scheduler entity or a job, and this tree spends the English word on all
//! three), `demo_square` (the header above says the squaring is arbitrary and the authority is the
//! point, so naming it after the arithmetic drops the point; `demo` is also a generic word with no
//! precedent here, and `square` is a verb where the noun rule wants a thing), `squarer` (a noun and
//! honest, but it is the fixture reading this ruling rejected), `least_authority` (the same name one
//! word shorter; calef took the longer form, which says it is a demonstration rather than a claim
//! about the program's own authority). The ruling also settled a classification three records had
//! made by repetition rather than by ruling (`nifeos/record:design/naming.md`, milestones 39 and 175 all listed it
//! as a fixture): it is the canonical minimal program, so milestone 175 moved it into `components/`
//! rather than `fixtures/`, and performed the rename in the same change.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use user_mode_runtime::{exit, send};

/// The endpoint the progenitor grants the `least_authority_demo` as its only capability (slot 0). Its one `SEND` goes here,
/// straight to whoever is waiting (the kernel test, or the shell behind the progenitor's spawn service).
const RESULT: u64 = 0;

// **Its manifest, carried in its own bytes** (milestone 597 (a program carries its manifest in an
// ELF note), provisional). Run by name, the shell and the progenitor read
// `Program::LeastAuthorityDemo`'s compiled-in manifest and never this note. Run as a file
// (`script/swish-check` stages a copy nobody vouched for), the note is the only manifest there is,
// and it asks for an argument: which unvouched bytes may not be given, so that line is refused.
moho_abi::carry!(program_table::Program::LeastAuthorityDemo.manifest());

// **The interfaces it links, and the version of each** (milestone 956 (the linked interfaces carry
// checkable versions)): the progenitor refuses these bytes when their ABI entry is not the version
// it serves, and `helpers/interface_declarations_check.py` holds the list to the link graph.
moho_abi::carry_interfaces!(&[
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::INTERFACE_ID,
        version: moho_abi::VERSION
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

/// The `least_authority_demo`'s entry. `START` (milestone 19e) hands it three registers: `x0` is unused here (a
/// standalone binary needs no role selector), the input `n` arrives in `x1`, `x2` is unused.
fn start(_x0: u64, n: u64, _x2: u64) -> ! {
    let result = n.wrapping_mul(n);
    send(RESULT, result, 0, 0);
    // Exit rather than spin: this is a whole process lifecycle (spawn, run, report, exit). The
    // kernel reaps the thread and frees the address space.
    exit();
}

user_mode_runtime::panic_handler!();
