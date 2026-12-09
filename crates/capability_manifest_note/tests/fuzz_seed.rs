//! The committed fuzz seeds are the descriptors this crate encodes, and each decodes.
//!
//! `fuzz/fuzz_targets/capability_manifest_note_decode` starts from `fuzz/seeds/
//! capability_manifest_note_decode/`. A seed that stops decoding leaves the fuzzer starting from
//! refusals while it still reports no crashes, and Kani stops at 57 bytes, so the seeds are what
//! put the fuzzer inside the version 2 and 3 zone walk. They are written by the encoders here, not
//! by hand: this test fails when a committed file differs from what the crate encodes now.
//!
//! Regenerate them, after a deliberate change to the layout, with
//! `cargo test -p capability_manifest_note --test fuzz_seed -- --ignored write_the_seeds`.

use std::path::PathBuf;

use capability_manifest_note::{
    Scope, SubtreeGrantsNote, asks_service, decode, decode_subtree_grants, decode_verbs, encode,
    encode_serviced, encode_verbs, encode_zoned, serviced_descriptor_size_bytes,
    verbs_descriptor_size_bytes, zoned_descriptor_size_bytes, zones,
};
use moho_abi::grant::{
    DirectoryGrantDeclaration, FileGrantDeclaration, IndexStoreDeclaration, InputDeclaration,
    Manifest, ManifestAuthorities, MemoryGrantDeclaration, NO_SHORT_OPTIONS, OutputDeclaration,
    ProgramArgumentDeclaration, StartupContract, Verb, VerbGrant, WordGrant,
};

/// What a program that asks for nothing but its output and its exit report declares.
const OUTPUT_ONLY: Manifest = Manifest {
    program_argument: ProgramArgumentDeclaration::Forbidden,
    memory_grant: MemoryGrantDeclaration::Forbidden,
    file: FileGrantDeclaration::Forbidden,
    directory: DirectoryGrantDeclaration::Forbidden,
    short_options: NO_SHORT_OPTIONS,
    output: OutputDeclaration::Bytes,
    input: InputDeclaration::Forbidden,
    reports: true,
    interruptible: false,
    clock: false,
    domain: false,
    configuration: false,
    entropy: false,
    network: false,
    machine_statistics: false,
    job_budget: false,
    reboot: false,
    sync: false,
    installer: false,
    catalog: false,
    index_store: IndexStoreDeclaration::Forbidden,
    activation_directory: false,
    console_input: false,
    startup: StartupContract::Native,
};

/// A program built against a `std` that hears its line's words read-only and reads the clock and
/// configuration pages.
const STD_WORDS_CLOCK_CONFIGURATION: Manifest = Manifest {
    program_argument: ProgramArgumentDeclaration::Words(WordGrant::ReadOnly),
    clock: true,
    configuration: true,
    startup: StartupContract::Std,
    ..OUTPUT_ONLY
};

/// The longest zone a descriptor may hold: 63 + 1 + 63 + 1 + 63 + 1 + 61 = 253 bytes.
const LONGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.\
    bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.\
    ccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc.\
    ddddddddddddddddddddddddddddddddddddddddddddddddddddd";

const EIGHT: &[&str] = &[
    "",
    "a",
    "ab",
    "example.com",
    "nifeos.org",
    "org",
    "x.org",
    "zz.example.com",
];
const ONE: &[&str] = &["basalt.nifeos.org"];
const TWO: &[&str] = &["", "basalt.nifeos.org"];
const LONG: &[&str] = &[LONGEST];

const VERBS: &[VerbGrant] = &[
    VerbGrant {
        verb: Verb::new(b"install"),
        authorities: ManifestAuthorities::ALL,
    },
    VerbGrant {
        verb: Verb::new(b"list"),
        authorities: ManifestAuthorities::from_bits(1).unwrap(),
    },
    VerbGrant {
        verb: Verb::new(b"list -u"),
        authorities: ManifestAuthorities::from_bits(3).unwrap(),
    },
];
const ONE_VERB: &[VerbGrant] = &[VerbGrant {
    verb: Verb::new(b"0123456789abcdef"),
    authorities: ManifestAuthorities::from_bits(0).unwrap(),
}];

/// Every seed: its file name and its bytes.
fn seeds() -> Vec<(&'static str, Vec<u8>)> {
    let m = OUTPUT_ONLY;
    vec![
        ("manifest_v1_uptime", encode(&m).to_vec()),
        (
            "manifest_v1_unvouched_std",
            encode(&STD_WORDS_CLOCK_CONFIGURATION).to_vec(),
        ),
        (
            "manifest_v2_one_zone",
            encode_zoned::<{ zoned_descriptor_size_bytes(ONE) }>(&m, ONE).to_vec(),
        ),
        (
            "manifest_v2_root_and_one",
            encode_zoned::<{ zoned_descriptor_size_bytes(TWO) }>(&OUTPUT_ONLY, TWO).to_vec(),
        ),
        (
            "manifest_v2_eight_zones",
            encode_zoned::<{ zoned_descriptor_size_bytes(EIGHT) }>(
                &STD_WORDS_CLOCK_CONFIGURATION,
                EIGHT,
            )
            .to_vec(),
        ),
        (
            "manifest_v2_longest_zone",
            encode_zoned::<{ zoned_descriptor_size_bytes(LONG) }>(&m, LONG).to_vec(),
        ),
        (
            "manifest_v3_no_zones_service",
            encode_serviced::<{ serviced_descriptor_size_bytes(&[]) }>(&m, &[], true).to_vec(),
        ),
        (
            "manifest_v3_no_zones_plain",
            encode_serviced::<{ serviced_descriptor_size_bytes(&[]) }>(&m, &[], false).to_vec(),
        ),
        (
            "manifest_v3_zones_service",
            encode_serviced::<{ serviced_descriptor_size_bytes(TWO) }>(
                &STD_WORDS_CLOCK_CONFIGURATION,
                TWO,
                true,
            )
            .to_vec(),
        ),
        (
            "manifest_v3_eight_zones",
            encode_serviced::<{ serviced_descriptor_size_bytes(EIGHT) }>(&m, EIGHT, false).to_vec(),
        ),
        ("subtree_grants", subtree_descriptor()),
        (
            "verbs_three",
            encode_verbs::<{ verbs_descriptor_size_bytes(3) }>(VERBS).to_vec(),
        ),
        (
            "verbs_one_longest_word",
            encode_verbs::<{ verbs_descriptor_size_bytes(1) }>(ONE_VERB).to_vec(),
        ),
        (
            "verbs_none",
            encode_verbs::<{ verbs_descriptor_size_bytes(0) }>(&[]).to_vec(),
        ),
    ]
}

fn subtree_descriptor() -> Vec<u8> {
    let note = SubtreeGrantsNote::of(Scope::SubtreeScope);
    note.0[note.0.len() - capability_manifest_note::SUBTREE_GRANTS_BYTES..].to_vec()
}

fn directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/seeds/capability_manifest_note_decode")
}

#[test]
#[cfg_attr(
    miri,
    ignore = "lists and reads fuzz/seeds/ off disk, which Miri isolates; the zone-walk test decodes the same seeds in memory"
)]
fn the_committed_seeds_are_what_the_crate_encodes_and_each_decodes() {
    let want = seeds();
    let mut files: Vec<String> = std::fs::read_dir(directory())
        .expect("fuzz/seeds/capability_manifest_note_decode/ must exist")
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    let mut names: Vec<String> = want.iter().map(|(n, _)| format!("{n}.bin")).collect();
    names.sort();
    assert_eq!(
        files, names,
        "the directory holds exactly the seeds listed here"
    );
    for (name, bytes) in want {
        let on_disk = std::fs::read(directory().join(format!("{name}.bin"))).unwrap();
        assert_eq!(on_disk, bytes, "{name}.bin is stale: regenerate the seeds");
        let accepted = decode(&bytes).is_ok()
            || decode_subtree_grants(&bytes).is_ok()
            || decode_verbs(&bytes).is_ok();
        assert!(
            accepted,
            "{name}.bin must decode, or the fuzzer starts from nothing"
        );
    }
}

#[test]
fn the_seeds_reach_the_zone_walk_past_the_count_byte() {
    let zoned = seeds()
        .into_iter()
        .filter(|(n, _)| n.starts_with("manifest_v2") || n.starts_with("manifest_v3"))
        .filter(|(_, b)| b.len() > 57)
        .count();
    assert!(
        zoned >= 6,
        "Kani stops at 57 bytes; the seeds must go past it"
    );
    for (name, bytes) in seeds() {
        if name.starts_with("manifest_v3") {
            decode(&bytes).unwrap();
            assert_eq!(asks_service(&bytes), Ok(bytes[bytes.len() - 1] == 1));
        }
        if name == "manifest_v2_eight_zones" {
            assert_eq!(zones(&bytes).unwrap().iter().count(), 8);
        }
    }
}

#[test]
#[ignore = "writes the committed seeds; run it by name after a deliberate layout change"]
fn write_the_seeds() {
    std::fs::create_dir_all(directory()).unwrap();
    for (name, bytes) in seeds() {
        std::fs::write(directory().join(format!("{name}.bin")), bytes).unwrap();
    }
}
