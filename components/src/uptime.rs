//! **`uptime`**: print how long the machine has been counting (milestone 126 (the `procps` package),
//! nifeos/record:design/roadmap/0126-who-else-is-running.md, nifeos/record:notes/process-view.md).
//!
//! The whole program is: read the ambient monotonic counter, hand the nanoseconds to
//! [`uptime::format`], send the bytes. It holds one capability (the output sink) and cannot
//! change anything: the counter is granted to every process unconditionally, so the manifest is
//! `least_authority_demo`'s. That it needs no kernel-side accounting, which milestone 126 (the
//! `procps` package) assumed, is in nifeos/record:notes/process-view/the-machine-and-your-share.md.

//! # Capability contract
//!
//! | slot | what | why |
//! |---|---|---|
//! | 0 | the output sink, `WRITE` | where the one line goes |

//! # EXAMPLES
//!
//! ```text
//! $ uptime
//! up 00:12:34
//! $ uptime > when.txt
//! $ caps uptime
//!   uptime would grant the new process, and nothing else:
//!     cap 0  endpoint  result   report its answer back
//! ```

//! # BUGS
//!
//! See `crates/uptime`'s module docs: no load average, no logged-in-user count, one-second
//! resolution, and the counter's own zero predates this kernel's init by an unmeasured amount.
//!
//! Name: ratified 2026-09-13 (calef, working the unratified worklist), with `crates/uptime` in
//! one ruling, which is what the crate-and-program pair means. See that crate's module docs
//! for the argument and the refusals.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use user_mode_runtime::{exit, monotonic_nanoseconds, send};

/// Slot 0: where the line goes. An endpoint with `WRITE`, the sink contract's framing.
const REPORT: u64 = 0;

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
    let line = uptime::format(monotonic_nanoseconds());
    write_bytes(line.as_bytes());
    send(REPORT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    exit();
}

/// Write `bytes` to [`REPORT`] in the sink contract's framing, then return without announcing
/// end-of-stream: the caller does that once, after every producer (here, one line) is done.
///
/// A failed send is not recoverable and not reportable, the same posture `wc`'s `report` takes:
/// `Gone` means the reader stopped caring, which is exactly when there is nothing left to say.
fn write_bytes(bytes: &[u8]) {
    let mut off = 0usize;
    while off < bytes.len() {
        let (words, took) = moho_abi::byte_sink::pack(&bytes[off..]);
        if !matches!(
            moho_abi::byte_sink::classify(send(
                REPORT,
                words.word_zero,
                words.word_one,
                words.word_two
            )),
            Ok(())
        ) {
            return;
        }
        off += took;
    }
}

user_mode_runtime::panic_handler!();
