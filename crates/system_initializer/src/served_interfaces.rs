//! **The interfaces the progenitor and the kernel provide a program at start, and the version of
//! each**: the table the progenitor judges a program's `INTERFACES` note against
//! (`image_request::serves_declared_interfaces`). Ruled 2026-12-09 (UTC): the loader refuses only
//! what the kernel or the progenitor itself provides, so that clients and services each adopt a
//! new version of a service's interface when they choose. A row is an interface a program meets
//! before it connects to anything: the entry registers and link layout, the pages the loader maps
//! (startup, current CPU, counter frequency, arguments, environment, boot information, base
//! digest, the session ledger page), the grant slots its spawner fills, and the two notes the
//! progenitor reads. Each row is read from the constants of the crate or `moho_abi` module that
//! owns it, so it moves when the contract's version does. The system call interface (`moho_abi`, id 1) has no row: the
//! progenitor judges it by the running kernel's version word, not by the copy of `moho_abi` this
//! crate was built with.
//!
//! An interface a user-space service speaks (the file system, sockets, the terminal, machine
//! statistics, name resolution, the clock page and the rest) has no row, and the progenitor passes
//! it at start, as it passes an id it does not know, which may be a service interface newer than
//! this build. Only an id the record has retired ([`RETIRED`]) is refused as unknown: no build
//! speaks it any more.
//!
//! `helpers/interface_declarations_check.py` holds both tables to the record's table of interface
//! ids: every row here must be a live interface the tree builds, and `RETIRED` must be exactly the
//! retired numbers.
//!
//! # BUGS
//!
//! - A service's interface is not checked at load, and nothing yet checks it at connect: a program
//!   built for another breaking version of the file system wire starts and misreads its replies.
//!   Milestone 1000 (the message contracts carry bind-time version checks) checks it at connect.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/loader-checks-every-interface.

use moho_abi::interfaces_note::DeclaredInterface;

/// **Each interface the progenitor or the kernel provides a program at start**, as the pair of its
/// id and the version provided, in strictly ascending id order with no row for `moho_abi` itself.
/// The order and the bounds are checked when this crate compiles.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/loader-checks-every-interface.
pub(super) const SERVED: [DeclaredInterface; 12] = [
    DeclaredInterface {
        id: moho_abi::capability_manifest_note::INTERFACE_ID,
        version: moho_abi::capability_manifest_note::NOTE_SET_VERSION,
    },
    DeclaredInterface {
        id: moho_abi::counter_frequency::INTERFACE_ID,
        version: moho_abi::counter_frequency::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::current_cpu::INTERFACE_ID,
        version: moho_abi::current_cpu::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::environment::INTERFACE_ID,
        version: moho_abi::environment::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::grant::INTERFACE_ID,
        version: moho_abi::grant::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::program_argument::INTERFACE_ID,
        version: moho_abi::program_argument::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::program_start::INTERFACE_ID,
        version: moho_abi::program_start::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::interfaces_note::INTERFACE_ID,
        version: moho_abi::interfaces_note::VERSION,
    },
    DeclaredInterface {
        id: base_digest_contract::INTERFACE_ID,
        version: base_digest_contract::VERSION,
    },
    DeclaredInterface {
        id: startup_page_contract::INTERFACE_ID,
        version: startup_page_contract::VERSION,
    },
    DeclaredInterface {
        id: boot_information_contract::INTERFACE_ID,
        version: boot_information_contract::VERSION,
    },
    DeclaredInterface {
        id: ledger_page_contract::INTERFACE_ID,
        version: ledger_page_contract::VERSION,
    },
];

/// **The interface ids the record has retired**: 2 (`address_space_layout`) and 3 (`byte_glob`).
/// No build speaks them, so bytes that declare one are refused as built for an interface this
/// system does not serve.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/loader-checks-every-interface.
pub(super) const RETIRED: [u64; 2] = [2, 3];

// The walk in `served` and the refusal's packed word both lean on these: ids strictly ascend, none
// is the system call interface's (the kernel's word judges that one) or a retired one, and each
// fits the 32 bits `spawn_protocol::interface_not_served` gives it.
const _: () = {
    let mut i = 0;
    while i < SERVED.len() {
        assert!(SERVED[i].id != moho_abi::INTERFACE_ID);
        assert!(SERVED[i].id <= u32::MAX as u64);
        assert!(i == 0 || SERVED[i - 1].id < SERVED[i].id);
        let mut r = 0;
        while r < RETIRED.len() {
            assert!(SERVED[i].id != RETIRED[r]);
            r += 1;
        }
        i += 1;
    }
};

/// **How the progenitor judges a declared interface `id`.** `kernel_version` is the running
/// kernel's version word, which answers for `moho_abi` itself.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/loader-checks-every-interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Judged {
    /// The kernel or the progenitor provides it: the id, narrowed to the 32 bits a refusal
    /// carries, and the version provided.
    Provided(u32, u32),
    /// The record retired it, so no build serves it.
    Retired,
    /// A service's interface, or one newer than this build: judged at connect, not here.
    AtConnect,
}

/// **How the progenitor judges interface `id`** (see [`Judged`]).
pub(super) fn judge(id: u64, kernel_version: u32) -> Judged {
    let version = if id == moho_abi::INTERFACE_ID {
        kernel_version
    } else if let Some(row) = SERVED.iter().find(|row| row.id == id) {
        row.version
    } else if RETIRED.contains(&id) {
        return Judged::Retired;
    } else {
        return Judged::AtConnect;
    };
    // Every id here fits: the constant block checks the table's, and the system call
    // interface's is 1.
    match u32::try_from(id) {
        Ok(id) => Judged::Provided(id, version),
        Err(_) => Judged::AtConnect,
    }
}
