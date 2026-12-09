//! **The interfaces this system serves, and the version of each**: the table the progenitor judges
//! a program's `INTERFACES` note against (`image_request::serves_declared_interfaces`). One row per
//! interface id the record assigns, read from the constants of the crate or `moho_abi` module that
//! owns it, so the row moves when the contract's version does. The system call interface
//! (`moho_abi`, id 1) has no row: the progenitor judges it by the running kernel's version word,
//! not by the copy of `moho_abi` this crate was built with.
//!
//! "Served" means served by this build: every server in the image links the same contract crates
//! this crate does, so the version compiled here is the version each server speaks. A row does not
//! say the server is running on this machine (no network stack on a board without a network, no
//! clock and reset server off the JH7110); a program that needs one finds out at its first request,
//! as before.
//!
//! `helpers/interface_declarations_check.py` holds this table to the record's table of interface
//! ids: a live row whose crate the tree builds must be here, and nothing else may be.
//!
//! # BUGS
//!
//! - The versions are the ones compiled into the progenitor. A server shipped in its own package
//!   at another version of its contract is not seen here, so the progenitor would start a program
//!   built for the server's version and refuse one built for its own.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/loader-checks-every-interface.

use moho_abi::interfaces_note::DeclaredInterface;

/// **Each interface this system serves**, as the pair of its id and the version served, in
/// strictly ascending id order with no row for `moho_abi` itself. The order and the bounds are
/// checked when this crate compiles.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/loader-checks-every-interface.
pub(super) const SERVED: [DeclaredInterface; 23] = [
    DeclaredInterface {
        id: machine_statistics_contract::INTERFACE_ID,
        version: machine_statistics_contract::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::block_roster::INTERFACE_ID,
        version: moho_abi::block_roster::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::byte_sink::INTERFACE_ID,
        version: moho_abi::byte_sink::VERSION,
    },
    DeclaredInterface {
        id: capability_manifest_note::INTERFACE_ID,
        version: capability_manifest_note::NOTE_SET_VERSION,
    },
    DeclaredInterface {
        id: moho_abi::clock::INTERFACE_ID,
        version: moho_abi::clock::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::counter_frequency::INTERFACE_ID,
        version: moho_abi::counter_frequency::VERSION,
    },
    DeclaredInterface {
        id: current_cpu_contract::INTERFACE_ID,
        version: current_cpu_contract::VERSION,
    },
    DeclaredInterface {
        id: domain_name_resolution_contract::INTERFACE_ID,
        version: domain_name_resolution_contract::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::entropy::INTERFACE_ID,
        version: moho_abi::entropy::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::environment::INTERFACE_ID,
        version: moho_abi::environment::VERSION,
    },
    DeclaredInterface {
        id: file_system_contract::block::INTERFACE_ID,
        version: file_system_contract::block::VERSION,
    },
    DeclaredInterface {
        id: file_system_contract::file_system::INTERFACE_ID,
        version: file_system_contract::file_system::VERSION,
    },
    DeclaredInterface {
        id: moho_abi::blank_disk::INTERFACE_ID,
        version: moho_abi::blank_disk::VERSION,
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
        id: socket_contract::INTERFACE_ID,
        version: socket_contract::VERSION,
    },
    DeclaredInterface {
        id: user_mode_runtime::INTERFACE_ID,
        version: user_mode_runtime::VERSION,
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
        id: jh7110_clock_and_reset_contract::INTERFACE_ID,
        version: jh7110_clock_and_reset_contract::VERSION,
    },
    DeclaredInterface {
        id: terminal_contract::INTERFACE_ID,
        version: terminal_contract::VERSION,
    },
    DeclaredInterface {
        id: boot_information_contract::INTERFACE_ID,
        version: boot_information_contract::VERSION,
    },
];

// The walk in `served` and the refusal's packed word both lean on these: ids strictly ascend, none
// is the system call interface's (the kernel's word judges that one), and each fits the 32 bits
// `spawn_protocol::interface_not_served` gives it.
const _: () = {
    let mut i = 0;
    while i < SERVED.len() {
        assert!(SERVED[i].id != moho_abi::INTERFACE_ID);
        assert!(SERVED[i].id <= u32::MAX as u64);
        assert!(i == 0 || SERVED[i - 1].id < SERVED[i].id);
        i += 1;
    }
};

/// **The version this system serves of interface `id`, with the id narrowed to the 32 bits a
/// refusal carries**, or `None` when it serves no version of it. `kernel_version` is the running
/// kernel's version word, which answers for `moho_abi` itself.
pub(super) fn served(id: u64, kernel_version: u32) -> Option<(u32, u32)> {
    let version = if id == moho_abi::INTERFACE_ID {
        kernel_version
    } else {
        SERVED.iter().find(|row| row.id == id)?.version
    };
    // Every id above fits: the constant block checks the table's, and the system call
    // interface's is 1.
    Some((u32::try_from(id).ok()?, version))
}
