//! **`slabtop`: where this session's memory went, by kind of kernel object** (milestone 126 (the `procps` package),
//! DECISIONS §225 (`free` sees the machine and your share), `crates/slabtop`).
//!
//! One read of the session's ledger page, and a table. Why this is what `slabtop`
//! became on a kernel with no slab is `crates/slabtop`'s module docs.

//! # Capability contract
//!
//! | slot | what | why |
//! |---|---|---|
//! | 0 | the output sink, `WRITE` | where the table goes |
//! | 8 | the diagnostics sink, `WRITE` | where a refusal is said |
//! | 19 (`program_table::ledger_page::SLOT`) | this session's ledger page, `READ`, mapped read-only at `ledger_page_contract::PAGE_VIRTUAL_ADDRESS` | every figure; it holds no authority over the budget it describes |
//!
//! No machine page, which is the difference from `free`: this program describes a session, not a
//! machine.

//! # EXAMPLES
//! ```text
//! $ slabtop
//! session: 80 of 512 pages spent
//!    PAGES      KIB  SPENT ON
//!       60      240  frames
//!        4       16  threads
//!        4       16  address spaces
//!        2        8  rendezvous
//! ```

//! # BUGS
//!
//! `crates/slabtop`'s: the counts say where pages went rather than what is alive, and the table
//! counts `slabtop` itself.
//!
//! Name: ratified 2026-09-27 (calef, #1360's table), as milestone 126's `free` lane minted it.

#![no_std]
// Program entry points, not the crates/ library surface the ratchet of milestone 68 (code-quality
// gates: one lint policy) tracks (DECISIONS §107 (`missing_docs` moves to `workspace.lints.rust`)).
#![allow(missing_docs)]
#![no_main]

use program_table::ledger_page;
use user_mode_runtime::{exit, is_granted, send};

const REPORT: u64 = 0;
const DIAG_SLOT: u64 = moho_abi::grant::DIAGNOSTICS_SLOT;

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
    moho_abi::interfaces_note::DeclaredInterface {
        id: ledger_page_contract::INTERFACE_ID,
        version: ledger_page_contract::VERSION
    },
]);

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    let has_diag = is_granted(DIAG_SLOT);
    let diag = if has_diag { DIAG_SLOT } else { REPORT };
    let found = if is_granted(ledger_page::SLOT) {
        // SAFETY: the capability at `ledger_page::SLOT` is placed only alongside a read-only mapping
        // of the same frame at `ledger_page_contract::PAGE_VIRTUAL_ADDRESS` (`system_initializer`'s spawn service does both
        // from the one page the shell passed), and that mapping lives as long as this process.
        unsafe { ledger_page_contract::read_mapped() }.map_err(|_| Some(()))
    } else {
        Err(None)
    };
    match found {
        Ok(_) => {}
        Err(None) => write_on(diag, slabtop::NO_PAGE_SENTENCE),
        Err(Some(())) => write_on(diag, slabtop::UNREADABLE_SENTENCE),
    }
    if has_diag {
        send(DIAG_SLOT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    }
    if let Ok(s) = found {
        slabtop::write_report(&s, &mut |b| write_on(REPORT, b));
    }
    send(REPORT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    exit();
}

/// Write bytes to an endpoint under the sink contract, sixteen at a time.
fn write_on(slot: u64, bytes: &[u8]) {
    let mut rest = bytes;
    while !rest.is_empty() {
        let (words, n) = moho_abi::byte_sink::pack(rest);
        send(slot, words.word_zero, words.word_one, words.word_two);
        rest = &rest[n..];
    }
}

user_mode_runtime::panic_handler!();
