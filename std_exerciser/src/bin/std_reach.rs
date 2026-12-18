//! **`std_reach`: an installed `std` program that holds the network and a resolver because the
//! owner granted them at install** (milestone 892 (a std program at the prompt holds the network
//! and a resolver)). `script/swish-check` installs it as `reach`, granting the network and the
//! zone `nife.test`; at the prompt it connects by address to the echo peer and looks up a name
//! outside its zone, which the resolver refuses without sending a packet. Without the grant the
//! prompt refuses it by name of the network; with the network and no resolver the lookup reads
//! `Unsupported`.

//! # EXAMPLES
//!
//! ```text
//! $ reach
//! reach: echo ok
//! reach: lookup example.com: PermissionDenied
//! ```
//!
//! Name: provisional, minted 2026-10-19 (UTC) by milestone/892-installed-programs-hold-the-network-and-zones.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};

use socket_fixture::{ECHO_PEER_ADDRESS, ECHO_PEER_PORT};

// What it asks the owner for: its words (every `std` image hears them), its output, the network,
// and names in `nife.test`.
moho_abi::carry!(
    moho_abi::grant::Manifest {
        program_argument: moho_abi::grant::ProgramArgumentDeclaration::Words(
            moho_abi::grant::WordGrant::ReadOnly
        ),
        network: true,
        startup: moho_abi::grant::StartupContract::Std,
        ..program_table::NO_NOTE_MANIFEST
    },
    zones = &["nife.test"]
);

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
        id: moho_abi::capability_manifest_note::INTERFACE_ID,
        version: moho_abi::capability_manifest_note::NOTE_SET_VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::domain_name_resolution::INTERFACE_ID,
        version: moho_abi::domain_name_resolution::VERSION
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
    const MSG: &[u8] = b"nife-reach";
    let peer = SocketAddr::from((Ipv4Addr::from(ECHO_PEER_ADDRESS), ECHO_PEER_PORT));
    let echoed = TcpStream::connect(peer).and_then(|mut s| {
        s.write_all(MSG)?;
        let mut back = [0u8; MSG.len()];
        s.read_exact(&mut back)?;
        Ok(back == *MSG)
    });
    match echoed {
        Ok(true) => println!("reach: echo ok"),
        Ok(false) => println!("reach: echo came back altered"),
        Err(e) => println!("reach: echo: {:?}", e.kind()),
    }
    match ("example.com", ECHO_PEER_PORT).to_socket_addrs() {
        Ok(_) => println!("reach: lookup example.com: resolved, outside the granted zone"),
        Err(e) => println!("reach: lookup example.com: {:?}", e.kind()),
    }
}
