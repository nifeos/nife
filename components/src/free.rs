//! **`free`: the machine's memory, and this session's share of it** (milestone 126 (the `procps` package), DECISIONS §225
//! (`free` sees the machine and your share), `crates/free`).
//!
//! Two reads and two sinks; what to print, with examples, is `crates/free`. Slot 0 is the output
//! sink and slot 8 the diagnostics sink (both `WRITE`). Slot 11 is the machine statistics page
//! (`READ`, also mapped read-only at `moho_abi::machine_statistics::PAGE_VIRTUAL_ADDRESS`, written by the kernel
//! alone) for the `Mem:` line. Slot 19 (`program_table::ledger_page::SLOT`) is the session's ledger
//! page behind `Yours:` (`READ`, mapped read-only at `ledger_page_contract::PAGE_VIRTUAL_ADDRESS`), which the
//! spawn service writes from the session's budget and the shell passes on. Neither page can change
//! anything.

//! # BUGS
//!
//! `crates/free`'s, all of them: no cache columns because the kernel keeps none, no `Swap:` line
//! because nife refuses paging out (pull request #1356), `Yours:` counts `free` itself, the two
//! lines are read at slightly different moments, and `Yours:` is as fresh as the spawn that started
//! `free`.
//!
//! Name: ratified 2026-09-27 (calef, #1360's table), as milestone 126's `free` lane minted it.

#![no_std]
// Program entry points, not the crates/ library surface the ratchet of milestone 68 (code-quality
// gates: one lint policy) tracks (DECISIONS §107 (`missing_docs` moves to `workspace.lints.rust`)).
#![allow(missing_docs)]
#![no_main]

use core::sync::atomic::{AtomicBool, Ordering};

use free::{MachineRefusal, ShareRefusal};
use moho_abi::machine_statistics::Snapshot;
use program_table::ledger_page;
use user_mode_runtime::{exit, is_granted, send};

const REPORT: u64 = 0;
const DIAG_SLOT: u64 = moho_abi::grant::DIAGNOSTICS_SLOT;
const MACHINE_SLOT: u64 = moho_abi::grant::MACHINE_SLOT;

static HAS_DIAG: AtomicBool = AtomicBool::new(false);

// **The interfaces it links, and the version of each** (milestone 956 (the linked interfaces carry
// checkable versions)): the progenitor refuses these bytes when their ABI entry is not the version
// it serves, and `helpers/interface_declarations_check.py` holds the list to the link graph.
moho_abi::carry_interfaces!(&[
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::INTERFACE_ID,
        version: moho_abi::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::machine_statistics::INTERFACE_ID,
        version: moho_abi::machine_statistics::VERSION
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
    HAS_DIAG.store(is_granted(DIAG_SLOT), Ordering::Relaxed);

    let page = if is_granted(MACHINE_SLOT) {
        // SAFETY: the capability at `MACHINE_SLOT` is granted only alongside a read-only mapping of
        // the same frame at `moho_abi::machine_statistics::PAGE_VIRTUAL_ADDRESS`
        // (`system_initializer`'s spawn service does both from one declaration), and that mapping
        // lives as long as this process.
        unsafe { Snapshot::read_mapped() }.map_err(|_| MachineRefusal::Unrecognized)
    } else {
        Err(MachineRefusal::Withheld)
    };
    let machine = page.as_ref().map_err(|e| *e);
    let session = if !is_granted(ledger_page::SLOT) {
        Err(ShareRefusal::NotHeld)
    } else {
        // SAFETY: the capability at `ledger_page::SLOT` is placed only alongside a read-only
        // mapping of the same frame at `ledger_page_contract::PAGE_VIRTUAL_ADDRESS` (`system_initializer`'s spawn service
        // does both from the one page the shell passed), and that mapping lives as long as this
        // process.
        unsafe { ledger_page_contract::read_mapped() }.map_err(|_| ShareRefusal::Unreadable)
    };

    free::write_diagnostics(machine, session, &mut |b| write_on(diag_slot(), b));
    if HAS_DIAG.load(Ordering::Relaxed) {
        send(DIAG_SLOT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    }
    free::write_report(machine, session, &mut |b| write_on(REPORT, b));
    send(REPORT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    exit();
}

fn diag_slot() -> u64 {
    if HAS_DIAG.load(Ordering::Relaxed) {
        DIAG_SLOT
    } else {
        REPORT
    }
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
