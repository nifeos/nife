//! **The tests of the one reading**: the asks a note yields, in the record's order, and the
//! refusals that leave a program asking nothing.
//!
//! Name: provisional, minted 2026-10-29 (UTC) by lane
//! milestone/909-item-3-composition-checks-the-approval.

extern crate std;

use std::vec;
use std::vec::Vec;

use installed_programs::Granted;

use super::*;

/// The manifest every fixture program carries, with the asks a test adds on top. Two consts,
/// because the note constructors are `const fn` and their bindings' types pin the notes' lengths.
const MANIFEST_NETWORK: moho_abi::grant::Manifest = moho_abi::grant::Manifest {
    network: true,
    ..program_table::Program::Uptime.manifest()
};
const MANIFEST_PLAIN: moho_abi::grant::Manifest = moho_abi::grant::Manifest {
    network: false,
    ..program_table::Program::Uptime.manifest()
};

/// A one-`PT_LOAD` ELF whose one `PT_NOTE` segment carries `whole_note`: the bytes
/// `moho_abi::capability_manifest_note`'s note constructors produce, which are the segment's content, an
/// ELF note record whole (header, owner, descriptor).
fn elf_image(whole_note: &[u8]) -> Vec<u8> {
    let segment = whole_note;
    let phnum = 2usize;
    let mut body_off = 64 + phnum * 56;
    let mut v = vec![0u8; 64];
    v[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    v[4] = 2;
    v[5] = 1;
    v[6] = 1;
    v[20..24].copy_from_slice(&1u32.to_le_bytes());
    v[16..18].copy_from_slice(&2u16.to_le_bytes());
    v[18..20].copy_from_slice(&static_elf::NATIVE_MACHINE.to_le_bytes());
    v[24..32].copy_from_slice(&0x40_0000u64.to_le_bytes());
    v[32..40].copy_from_slice(&64u64.to_le_bytes());
    v[54..56].copy_from_slice(&56u16.to_le_bytes());
    v[56..58].copy_from_slice(&(phnum as u16).to_le_bytes());
    let code = [0xaau8; 16];
    let mut ph = vec![0u8; 56];
    ph[0..4].copy_from_slice(&1u32.to_le_bytes());
    ph[4..8].copy_from_slice(&(static_elf::READABLE | static_elf::EXECUTABLE).to_le_bytes());
    ph[8..16].copy_from_slice(&(body_off as u64).to_le_bytes());
    ph[16..24].copy_from_slice(&0x40_0000u64.to_le_bytes());
    ph[24..32].copy_from_slice(&0x40_0000u64.to_le_bytes());
    ph[32..40].copy_from_slice(&(code.len() as u64).to_le_bytes());
    ph[40..48].copy_from_slice(&(code.len() as u64).to_le_bytes());
    v.extend_from_slice(&ph);
    body_off += code.len();
    let mut ph = vec![0u8; 56];
    ph[0..4].copy_from_slice(&4u32.to_le_bytes());
    ph[8..16].copy_from_slice(&(body_off as u64).to_le_bytes());
    ph[32..40].copy_from_slice(&(segment.len() as u64).to_le_bytes());
    ph[40..48].copy_from_slice(&(segment.len() as u64).to_le_bytes());
    ph[48..56].copy_from_slice(&4u64.to_le_bytes());
    v.extend_from_slice(&ph);
    v.extend_from_slice(&code);
    v.extend_from_slice(segment);
    v
}

/// A packaged program over `bytes`, an image [`elf_image`] built. The test owns the image and the
/// `Program` borrows it, so nothing outlives the test frame and Miri's leak check stays clean.
fn program(bytes: &[u8]) -> package_archive::Program<'_> {
    package_archive::Program {
        name: "seeker",
        bytes,
        digest: [7u8; 32],
        member: 0,
    }
}

#[test]
fn a_note_asking_the_network_and_one_zone_yields_both_in_record_order() {
    const ZONES: &[&str] = &["nife.test"];
    const DESC: moho_abi::capability_manifest_note::ServicedNote<
        { moho_abi::capability_manifest_note::serviced_note_size_bytes(ZONES) },
    > = moho_abi::capability_manifest_note::ServicedNote::of::<
        { moho_abi::capability_manifest_note::serviced_descriptor_size_bytes(ZONES) },
    >(&MANIFEST_NETWORK, ZONES, false);
    let image = elf_image(&DESC.0);
    let p = program(&image);
    let asks: Vec<Granted<'_>> = asked_grants_of(&p).collect();
    assert_eq!(
        asks,
        [Granted::Network, Granted::Zone("nife.test")],
        "the network, then the zones, as the record spells them"
    );
}

#[test]
fn a_service_ask_yields_the_service_grant() {
    const DESC: moho_abi::capability_manifest_note::ServicedNote<
        { moho_abi::capability_manifest_note::serviced_note_size_bytes(&[]) },
    > = moho_abi::capability_manifest_note::ServicedNote::of::<
        { moho_abi::capability_manifest_note::serviced_descriptor_size_bytes(&[]) },
    >(&MANIFEST_PLAIN, &[], true);
    let image = elf_image(&DESC.0);
    let p = program(&image);
    let asks: Vec<Granted<'_>> = asked_grants_of(&p).collect();
    assert_eq!(asks, [Granted::Service]);
}

#[test]
fn a_serviced_note_yields_the_network_the_service_and_each_zone() {
    const ZONES: &[&str] = &["a.test", "b.c.test"];
    const DESC: moho_abi::capability_manifest_note::ServicedNote<
        { moho_abi::capability_manifest_note::serviced_note_size_bytes(ZONES) },
    > = moho_abi::capability_manifest_note::ServicedNote::of::<
        { moho_abi::capability_manifest_note::serviced_descriptor_size_bytes(ZONES) },
    >(&MANIFEST_NETWORK, ZONES, true);
    let image = elf_image(&DESC.0);
    let p = program(&image);
    let asks: Vec<Granted<'_>> = asked_grants_of(&p).collect();
    assert_eq!(
        asks,
        [
            Granted::Network,
            Granted::Service,
            Granted::Zone("a.test"),
            Granted::Zone("b.c.test"),
        ],
        "the network, then the service, then the zones, as the record walks them"
    );
}

/// **The owner-granted fields travel in their own note and yield their asks after the manifest's**
/// (decision 339, F2 A): each flag and the index store's rights become the matching grant, in the
/// manifest's field order.
#[test]
fn an_owner_grants_note_yields_its_asks_after_the_manifest_asks() {
    const OWNED: moho_abi::grant::Manifest = moho_abi::grant::Manifest {
        reboot: true,
        sync: true,
        catalog: true,
        index_store: moho_abi::grant::IndexStoreDeclaration::ReadWrite,
        console_input: true,
        ..MANIFEST_NETWORK
    };
    const MANIFEST_NOTE: moho_abi::capability_manifest_note::Note =
        moho_abi::capability_manifest_note::Note::of(&OWNED);
    const OWNER_NOTE: moho_abi::capability_manifest_note::OwnerGrantsNote =
        moho_abi::capability_manifest_note::OwnerGrantsNote::of(&OWNED);
    let mut segment = Vec::new();
    segment.extend_from_slice(&MANIFEST_NOTE.0);
    segment.extend_from_slice(&OWNER_NOTE.0);
    let image = elf_image(&segment);
    let p = program(&image);
    let asks: Vec<Granted<'_>> = asked_grants_of(&p).collect();
    assert_eq!(
        asks,
        [
            Granted::Network,
            Granted::Reboot,
            Granted::Sync,
            Granted::Catalog,
            Granted::IndexStore(installed_programs::DirectoryRights::RW),
            Granted::ConsoleInput,
        ]
    );
    let checked: Vec<Granted<'_>> = checked_asked_grants_of(&p).unwrap().collect();
    assert_eq!(checked, asks);
    let note = moho_abi::capability_manifest_note::encode_owner_grants(&OWNED);
    let owner_asks: Vec<Granted<'static>> = checked_asked_grants_of_owner_grants(&note)
        .unwrap()
        .collect();
    assert_eq!(owner_asks, asks[1..]);
}

#[test]
fn a_program_without_a_readable_note_asks_for_nothing() {
    // Not an ELF at all, and an ELF with no PT_NOTE: the loader's bytes, no manifest. Both run
    // with no grants, which is the same rule `endowed_image` applies at spawn.
    let mut bare_elf = [0u8; 64];
    bare_elf[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    bare_elf[4] = 2;
    bare_elf[5] = 1;
    for bytes in [&b"not an elf"[..], &bare_elf[..]] {
        let p = package_archive::Program {
            name: "noteless",
            bytes,
            digest: [0u8; 32],
            member: 0,
        };
        assert_eq!(asked_grants_of(&p).count(), 0);
    }
}

#[test]
fn a_program_built_for_another_machine_still_has_its_note_read() {
    const DESC: moho_abi::capability_manifest_note::ServicedNote<
        { moho_abi::capability_manifest_note::serviced_note_size_bytes(&[]) },
    > = moho_abi::capability_manifest_note::ServicedNote::of::<
        { moho_abi::capability_manifest_note::serviced_descriptor_size_bytes(&[]) },
    >(&MANIFEST_NETWORK, &[], false);
    let mut bytes = elf_image(&DESC.0);
    let foreign = if static_elf::NATIVE_MACHINE == static_elf::MACHINE_X86_64 {
        static_elf::MACHINE_AARCH64
    } else {
        static_elf::MACHINE_X86_64
    };
    bytes[18..20].copy_from_slice(&foreign.to_le_bytes());
    assert!(matches!(
        static_elf::Elf::parse(&bytes),
        Err(static_elf::Error::WrongMachine { .. })
    ));
    let p = package_archive::Program {
        name: "abroad",
        bytes: &bytes,
        digest: [0u8; 32],
        member: 0,
    };
    let asks: Vec<Granted<'_>> = checked_asked_grants_of(&p).unwrap().collect();
    assert_eq!(asks, [Granted::Network]);
}

#[test]
fn the_checked_reading_refuses_what_the_lenient_one_reads_as_nothing() {
    let bare_image = elf_image(&[]);
    let bare = package_archive::Program {
        name: "bare",
        bytes: &bare_image,
        digest: [0u8; 32],
        member: 0,
    };
    // No note: asks for nothing, in both readings.
    assert_eq!(checked_asked_grants_of(&bare).unwrap().count(), 0);
    // Not an ELF, and a truncated note: refused by the checked reading, nothing by the other.
    let cut = elf_image(&[1, 0, 0, 0, 200, 0, 0, 0, 1, 0, 0, 0]);
    for bytes in [&b"not an elf"[..], &cut[..]] {
        let p = package_archive::Program {
            name: "broken",
            bytes,
            digest: [0u8; 32],
            member: 0,
        };
        assert!(checked_asked_grants_of(&p).is_err());
        assert_eq!(asked_grants_of(&p).count(), 0);
    }
}

#[test]
fn a_descriptor_asking_the_network_and_two_zones_yields_three_asks_in_order() {
    const ZONES: &[&str] = &["a.test", "b.c.test"];
    const DESCRIPTOR: [u8; moho_abi::capability_manifest_note::serviced_descriptor_size_bytes(
        ZONES,
    )] = moho_abi::capability_manifest_note::encode_serviced(&MANIFEST_NETWORK, ZONES, false);
    let asks: Vec<Granted<'_>> = checked_asked_grants_of_note(&DESCRIPTOR).unwrap().collect();
    assert_eq!(
        asks,
        [
            Granted::Network,
            Granted::Zone("a.test"),
            Granted::Zone("b.c.test")
        ]
    );
}

#[test]
fn a_zone_byte_that_is_not_canonical_is_a_manifest_error() {
    const ZONES: &[&str] = &["a.test"];
    const LENGTH_BYTES: usize =
        moho_abi::capability_manifest_note::serviced_descriptor_size_bytes(ZONES);
    let mut desc: [u8; LENGTH_BYTES] =
        moho_abi::capability_manifest_note::encode_serviced(&MANIFEST_PLAIN, ZONES, false);
    // The service byte is last, so the last byte of the zone text is the one before; 0xff is
    // never UTF-8.
    desc[LENGTH_BYTES - 2] = 0xff;
    assert!(matches!(
        checked_asked_grants_of_note(&desc),
        Err(UnreadableNote::Manifest(_))
    ));
}

#[test]
fn a_truncated_descriptor_is_a_manifest_error() {
    const ZONES: &[&str] = &["a.test"];
    const DESCRIPTOR: [u8; moho_abi::capability_manifest_note::serviced_descriptor_size_bytes(
        ZONES,
    )] = moho_abi::capability_manifest_note::encode_serviced(&MANIFEST_NETWORK, ZONES, false);
    assert!(matches!(
        checked_asked_grants_of_note(&DESCRIPTOR[..10]),
        Err(UnreadableNote::Manifest(_))
    ));
}
