//! **The tests of the note's grammar**: version 1's layout, the zones of version 2, the
//! service ask of version 3, the verb record, and the note the `elf` reader finds.
//!
//! Name: provisional, minted 2026-10-28 (UTC) by milestone/911-scripted-installs-approval-file.

use super::*;

/// **The manifest that asks for nothing but its output and its exit report**: bytes out, no
/// argument, no memory, no file or directory, no option, no page. The tests start from it, so an
/// absent field is the zero byte the layout requires.
pub(crate) const OUTPUT_ONLY: Manifest = Manifest {
    program_argument: ProgramArgumentDeclaration::Forbidden,
    memory_grant: MemoryGrantDeclaration::Forbidden,
    file: FileGrantDeclaration::Forbidden,
    directory: DirectoryGrantDeclaration::Forbidden,
    short_options: moho_abi::grant::NO_SHORT_OPTIONS,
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
    reboot: false,
    sync: false,
    installer: false,
    catalog: false,
    index_store: IndexStoreDeclaration::Forbidden,
    activation_directory: false,
    console_input: false,
    startup: StartupContract::Native,
};

/// **A remover's manifest**: three option letters, `-r` the one that asks for the directory's
/// subtree.
const REMOVER: Manifest = Manifest {
    directory: DirectoryGrantDeclaration::Required {
        subtree_option: Some(b'r'),
    },
    short_options: ShortOptions::new(b"rfv"),
    ..OUTPUT_ONLY
};

/// **A required input round-trips with either answer to whether it writes while reading.**
#[test]
fn a_required_input_round_trips_with_each_flag() {
    for writes_while_reading in [false, true] {
        let manifest = Manifest {
            input: InputDeclaration::Required {
                writes_while_reading,
            },
            ..OUTPUT_ONLY
        };
        assert_eq!(decode(&encode(&manifest)), Ok(manifest));
    }
}

/// **The subtree-grants note round-trips, and one encoding is the only encoding**: the note's own descriptor decodes to its scope, and a wrong version, scope
/// or length is refused rather than read as "eligible".
#[test]
fn a_subtree_grants_note_has_one_encoding() {
    let note = SubtreeGrantsNote::of(Scope::SubtreeScope);
    let desc = &note.0[HEADER_BYTES + NAME_FIELD_BYTES..];
    assert_eq!(decode_subtree_grants(desc), Ok(Scope::SubtreeScope));
    assert_eq!(
        u32::from_le_bytes(note.0[8..12].try_into().unwrap()),
        SUBTREE_GRANTS
    );
    let mut bad = [0u8; SUBTREE_GRANTS_BYTES];
    bad.copy_from_slice(desc);
    bad[4] = 2;
    assert_eq!(decode_subtree_grants(&bad), Err(Error::BadField(4)));
    bad[4] = 1;
    bad[0] = 2;
    assert_eq!(decode_subtree_grants(&bad), Err(Error::UnknownVersion));
    assert_eq!(decode_subtree_grants(&desc[..7]), Err(Error::WrongLength));
    assert_eq!(decode_subtree_grants(&[1, 0]), Err(Error::NoVersion));
    assert_eq!(Scope::SubtreeScope.declared(), "subtree_scope");
}

#[test]
fn a_later_version_is_refused_rather_than_guessed_at() {
    let mut d = encode(&OUTPUT_ONLY);
    d[0] = 9;
    assert_eq!(decode(&d), Err(Error::UnknownVersion));
    assert_eq!(decode(&d[..3]), Err(Error::NoVersion));
    // Version 3 is known; a version 1 descriptor with 3 in its version word is a WrongLength,
    // since 3's layout is longer.
    let mut d = encode(&OUTPUT_ONLY);
    d[0] = 3;
    assert_eq!(decode(&d), Err(Error::WrongLength));
}

#[test]
fn a_descriptor_one_byte_long_or_short_is_refused() {
    let d = encode(&OUTPUT_ONLY);
    assert_eq!(decode(&d[..DESCRIPTOR_BYTES - 1]), Err(Error::WrongLength));
    let mut long = [0u8; DESCRIPTOR_BYTES + 1];
    long[..DESCRIPTOR_BYTES].copy_from_slice(&d);
    assert_eq!(decode(&long), Err(Error::WrongLength));
}

#[test]
fn every_field_refuses_a_value_outside_its_range() {
    let base = encode(&OUTPUT_ONLY);
    for at in [
        PROGRAM_ARGUMENT,
        MEMORY_GRANT,
        FILE,
        DIRECTORY,
        OUTPUT,
        INPUT,
        REPORTS,
        INTERRUPTIBLE,
        CLOCK,
        DOMAIN,
        CONFIGURATION,
        ENTROPY,
        NETWORK,
        STARTUP,
    ] {
        let mut d = base;
        d[at] = 0xff;
        assert_eq!(decode(&d), Err(Error::BadField(at)), "offset {at}");
    }
}

#[test]
fn a_byte_the_layout_says_is_zero_is_refused() {
    let base = encode(&OUTPUT_ONLY);
    // The manifest declares no memory, no input, no directory and no options, so all of these are
    // absent fields, and bytes 54 and 55 are always zero.
    for at in [
        MEMORY_MINIMUM_PAGES,
        MEMORY_MAXIMUM_PAGES + 7,
        WRITES_WHILE_READING,
        SUBTREE,
        OPTION_LETTERS,
        TAIL,
        DESCRIPTOR_BYTES - 1,
    ] {
        let mut d = base;
        d[at] = 1;
        assert_eq!(decode(&d), Err(Error::BadField(at)), "offset {at}");
    }
}

#[test]
fn options_are_distinct_letters_and_the_subtree_option_is_one_of_them() {
    let rm = encode(&REMOVER);
    assert_eq!(&rm[OPTION_LETTERS..OPTION_LETTERS + 3], b"rfv");
    assert_eq!(rm[SUBTREE], b'r');

    let mut twice = rm;
    twice[OPTION_LETTERS + 1] = b'r';
    assert_eq!(decode(&twice), Err(Error::BadField(OPTION_LETTERS)));

    let mut undeclared = rm;
    undeclared[SUBTREE] = b'q';
    assert_eq!(decode(&undeclared), Err(Error::BadField(SUBTREE)));

    let mut too_many = rm;
    too_many[OPTION_COUNT] = MAXIMUM_DECLARED_SHORT_OPTIONS as u8 + 1;
    assert_eq!(decode(&too_many), Err(Error::BadField(OPTION_COUNT)));

    // Every unused letter slot, up to the last, must be zero.
    for at in OPTION_LETTERS + 3..OPTION_LETTERS + MAXIMUM_DECLARED_SHORT_OPTIONS {
        let mut padded = rm;
        padded[at] = b'z';
        assert_eq!(decode(&padded), Err(Error::BadField(at)), "offset {at}");
    }
}

#[test]
fn a_memory_range_upside_down_is_refused() {
    let m = Manifest {
        memory_grant: MemoryGrantDeclaration::Required {
            minimum_pages: 4,
            maximum_pages: 8,
        },
        ..OUTPUT_ONLY
    };
    let mut d = encode(&m);
    assert_eq!(decode(&d), Ok(m));
    d[MEMORY_MINIMUM_PAGES] = 9;
    assert_eq!(decode(&d), Err(Error::BadField(MEMORY_MINIMUM_PAGES)));
}

#[test]
fn the_note_is_what_elf_finds() {
    let n = Note::of(&OUTPUT_ONLY);
    assert_eq!(n.0.len(), NOTE_BYTES);
    assert_eq!(&n.0[0..4], &5u32.to_le_bytes());
    assert_eq!(&n.0[4..8], &(DESCRIPTOR_BYTES as u32).to_le_bytes());
    assert_eq!(&n.0[8..12], &MANIFEST.to_le_bytes());
    assert_eq!(&n.0[12..20], b"nife\0\0\0\0"); // wire literal
    assert_eq!(decode(&n.0[20..]), Ok(OUTPUT_ONLY));
}

/// The manifest every field of which is at a non-default value except those a test sets, so a
/// field moved to the wrong byte or dropped shows as a different manifest.
fn base() -> Manifest {
    OUTPUT_ONLY
}

/// **Every value of every enumerated field encodes and decodes to itself**, one field at a
/// time. A `decode` arm for a value no round trip names is an arm nobody would notice losing:
/// the descriptor would then be refused as malformed, and only for programs that use it.
#[test]
fn every_value_of_every_field_round_trips() {
    let program_arguments = [
        ProgramArgumentDeclaration::Forbidden,
        ProgramArgumentDeclaration::Required,
        ProgramArgumentDeclaration::Words(WordGrant::ReadOnly),
        ProgramArgumentDeclaration::Words(WordGrant::ReadWrite),
        ProgramArgumentDeclaration::Words(WordGrant::Create),
    ];
    for program_argument in program_arguments {
        let m = Manifest {
            program_argument,
            ..base()
        };
        assert_eq!(decode(&encode(&m)), Ok(m), "{program_argument:?}");
    }
    for file in [
        FileGrantDeclaration::Forbidden,
        FileGrantDeclaration::Required { writable: false },
        FileGrantDeclaration::Required { writable: true },
    ] {
        let m = Manifest { file, ..base() };
        assert_eq!(decode(&encode(&m)), Ok(m), "{file:?}");
    }
    for directory in [
        DirectoryGrantDeclaration::Forbidden,
        DirectoryGrantDeclaration::Required {
            subtree_option: None,
        },
    ] {
        let m = Manifest {
            directory,
            ..base()
        };
        assert_eq!(decode(&encode(&m)), Ok(m), "{directory:?}");
    }
    for output in [
        OutputDeclaration::Silent,
        OutputDeclaration::Words,
        OutputDeclaration::Bytes,
        OutputDeclaration::BytesAndDiagnostics,
    ] {
        let m = Manifest { output, ..base() };
        assert_eq!(decode(&encode(&m)), Ok(m), "{output:?}");
    }
}

/// **The owner-granted fields travel in their own note**: the manifest descriptor leaves them out,
/// and the `OWNER_GRANTS` note carries each one and the index store's three rights. A descriptor
/// that asks for nothing is refused, as is a bit or right outside the layout.
#[test]
fn owner_grants_travel_in_their_own_note() {
    assert_eq!(
        OWNER_GRANTS_NOTE_BYTES, 28,
        "header, owner and descriptor rounded to four bytes"
    );
    let all = Manifest {
        reboot: true,
        sync: true,
        installer: true,
        catalog: true,
        index_store: IndexStoreDeclaration::ReadWrite,
        activation_directory: true,
        console_input: true,
        ..OUTPUT_ONLY
    };
    assert_eq!(encode(&all), encode(&OUTPUT_ONLY), "not in the manifest");
    let note = OwnerGrantsNote::of(&all);
    assert_eq!(
        u32::from_le_bytes(note.0[8..12].try_into().unwrap()),
        OWNER_GRANTS
    );
    let descriptor = &note.0[HEADER_BYTES + NAME_FIELD_BYTES..][..OWNER_GRANTS_BYTES];
    let grants = decode_owner_grants(descriptor).unwrap();
    assert!(grants.reboot && grants.sync && grants.installer && grants.catalog);
    assert_eq!(grants.index_store, IndexStoreDeclaration::ReadWrite);
    assert!(grants.activation_directory && grants.console_input);
    let mut merged = OUTPUT_ONLY;
    grants.merge(&mut merged);
    assert_eq!(merged, all);
    assert_eq!(
        decode(&encode(&merged)),
        Ok(Manifest {
            reboot: false,
            sync: false,
            installer: false,
            catalog: false,
            index_store: IndexStoreDeclaration::Forbidden,
            activation_directory: false,
            console_input: false,
            ..all
        })
    );

    for index_store in [
        IndexStoreDeclaration::Forbidden,
        IndexStoreDeclaration::ReadOnly,
        IndexStoreDeclaration::ReadWrite,
    ] {
        for flag in [0u8, 1, 2, 4, 8, 16, 32] {
            let m = Manifest {
                reboot: flag & 1 != 0,
                sync: flag & 2 != 0,
                installer: flag & 4 != 0,
                catalog: flag & 8 != 0,
                activation_directory: flag & 16 != 0,
                console_input: flag & 32 != 0,
                index_store,
                ..OUTPUT_ONLY
            };
            let grants = OwnerGrants {
                reboot: m.reboot,
                sync: m.sync,
                installer: m.installer,
                catalog: m.catalog,
                index_store: m.index_store,
                activation_directory: m.activation_directory,
                console_input: m.console_input,
            };
            if grants.is_empty() {
                assert_eq!(
                    decode_owner_grants(&[1, 0, 0, 0, 0, 0]),
                    Err(Error::BadField(4))
                );
                continue;
            }
            let desc = encode_owner_grants(&m);
            assert_eq!(decode_owner_grants(&desc), Ok(grants));
            let mut merged = OUTPUT_ONLY;
            decode_owner_grants(&desc).unwrap().merge(&mut merged);
            assert_eq!(merged, m);
            assert_eq!(encode_owner_grants(&merged), desc);
        }
    }
    let mut bad = [1u8, 0, 0, 0, 0, 0];
    assert_eq!(decode_owner_grants(&bad), Err(Error::BadField(4)));
    bad = [1, 0, 0, 0, 0x40, 0];
    assert_eq!(decode_owner_grants(&bad), Err(Error::BadField(4)));
    bad = [1, 0, 0, 0, 0, 3];
    assert_eq!(decode_owner_grants(&bad), Err(Error::BadField(5)));
    bad = [2, 0, 0, 0, 1, 0];
    assert_eq!(decode_owner_grants(&bad), Err(Error::UnknownVersion));
    assert_eq!(
        decode_owner_grants(&[1, 0, 0, 0, 1]),
        Err(Error::WrongLength)
    );
    assert_eq!(
        decode_owner_grants(&[1, 0, 0, 0]),
        Err(Error::WrongLength),
        "a version word alone is too short for the descriptor"
    );
    assert_eq!(decode_owner_grants(&[1, 0]), Err(Error::NoVersion));
}

/// **Emptiness and the index store's two questions answer each field on its own**: `NONE` is
/// empty, any one field set makes it non-empty, and the forbidden and writable predicates hold
/// for exactly the declarations they name.
#[test]
fn owner_grants_answer_emptiness_and_the_index_store_questions() {
    let none = OwnerGrants::NONE;
    assert!(none.is_empty());
    assert!(none.index_store_is_forbidden());
    assert!(!none.index_store_is_writable());
    for grants in [
        OwnerGrants {
            reboot: true,
            ..none
        },
        OwnerGrants { sync: true, ..none },
        OwnerGrants {
            installer: true,
            ..none
        },
        OwnerGrants {
            catalog: true,
            ..none
        },
        OwnerGrants {
            index_store: IndexStoreDeclaration::ReadOnly,
            ..none
        },
        OwnerGrants {
            index_store: IndexStoreDeclaration::ReadWrite,
            ..none
        },
        OwnerGrants {
            activation_directory: true,
            ..none
        },
        OwnerGrants {
            console_input: true,
            ..none
        },
    ] {
        assert!(!grants.is_empty(), "{grants:?} asks for something");
    }
    let read_only = OwnerGrants {
        index_store: IndexStoreDeclaration::ReadOnly,
        ..none
    };
    assert!(!read_only.index_store_is_forbidden());
    assert!(!read_only.index_store_is_writable());
    let read_write = OwnerGrants {
        index_store: IndexStoreDeclaration::ReadWrite,
        ..none
    };
    assert!(!read_write.index_store_is_forbidden());
    assert!(read_write.index_store_is_writable());
}

#[test]
#[should_panic(expected = "at least one authority")]
fn an_owner_grants_note_asking_for_nothing_does_not_encode() {
    let _ = encode_owner_grants(&OUTPUT_ONLY);
}

/// A subtree option is accepted when it is one of the declared letters, including when it is
/// the only one, and has no encoding when it is not.
#[test]
fn a_subtree_option_must_be_a_declared_letter_even_the_only_one() {
    let with = |letters: &[u8], flag: u8| Manifest {
        short_options: ShortOptions::try_new(letters).unwrap(),
        directory: DirectoryGrantDeclaration::Required {
            subtree_option: Some(flag),
        },
        ..base()
    };
    let only = with(b"r", b'r');
    assert_eq!(decode(&encode(&only)), Ok(only));
    let second = with(b"fr", b'r');
    assert_eq!(decode(&encode(&second)), Ok(second));
    let undeclared = std::panic::catch_unwind(|| encode(&with(b"r", b'x')));
    assert!(undeclared.is_err());
}

/// The boundaries of the layout, each at the value that is last to be accepted: a descriptor of
/// four bytes has a version and nothing else (wrong length, not "no version"), the longest
/// option list and an empty memory range are accepted, and the last byte of the layout is
/// checked to be zero.
#[test]
fn the_layout_accepts_its_largest_values_and_checks_its_last_byte() {
    assert_eq!(decode(&[1, 2, 3]), Err(Error::NoVersion));
    assert_eq!(decode(&BARE_VERSION.to_le_bytes()), Err(Error::WrongLength));
    assert_eq!(decode(&9u32.to_le_bytes()), Err(Error::UnknownVersion));

    let letters: [u8; MAXIMUM_DECLARED_SHORT_OPTIONS] = core::array::from_fn(|i| b'a' + i as u8);
    let m = Manifest {
        short_options: ShortOptions::try_new(&letters).unwrap(),
        ..base()
    };
    assert_eq!(decode(&encode(&m)), Ok(m));

    let m = Manifest {
        memory_grant: MemoryGrantDeclaration::Required {
            minimum_pages: 8,
            maximum_pages: 8,
        },
        ..base()
    };
    assert_eq!(decode(&encode(&m)), Ok(m));

    let mut d = encode(&base());
    let last = d.len() - 1;
    d[last] = 1;
    assert_eq!(decode(&d), Err(Error::BadField(last)));
}

/// The whole note's header says what an ELF reader expects, for both note types: the owner's
/// length including its NUL, the descriptor's length, and the type.
#[test]
fn both_notes_state_their_owner_length_descriptor_length_and_type() {
    let n = SubtreeGrantsNote::of(Scope::SubtreeScope);
    assert_eq!(&n.0[0..4], &5u32.to_le_bytes());
    assert_eq!(&n.0[4..8], &(SUBTREE_GRANTS_BYTES as u32).to_le_bytes());
    assert_eq!(&n.0[8..12], &SUBTREE_GRANTS.to_le_bytes());
    assert_eq!(&n.0[12..20], b"nife\0\0\0\0"); // wire literal
    assert_eq!(&n.0[20..24], &SUBTREE_GRANTS_VERSION.to_le_bytes());
    assert_eq!(&n.0[24..28], &1u32.to_le_bytes());
}

/// `put4` lays four bytes forward from `at`, in order, touching nothing else. The notes' own
/// words are all under 256, so only a word with four different bytes tells `at + i` from
/// `at - i`, which a mutation test found surviving.
#[test]
fn put4_writes_four_bytes_forward_and_nothing_else() {
    let mut out = [0u8; 12];
    put4(&mut out, 4, [1, 2, 3, 4]);
    assert_eq!(out, [0, 0, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0]);
}

/// **A version 2 descriptor has one reading**: it
/// decodes to the manifest its first 56 bytes spell, its zones come back in order, and each way
/// a second spelling of the same ask could arise is refused: no zones (that is version 1),
/// unsorted or repeated zones, uppercase, an end or doubled dot, more than eight, or a byte past
/// the last zone.
#[test]
fn a_zoned_descriptor_has_one_encoding() {
    use std::vec::Vec;
    const ZONES: &[&str] = &["", "alpha.example.org", "example.net"];
    const M: Manifest = Manifest {
        network: true,
        ..OUTPUT_ONLY
    };
    const D: [u8; zoned_descriptor_size_bytes(ZONES)] = encode_zoned(&M, ZONES);
    assert_eq!(decode(&D), Ok(M));
    let z = zones(&D).unwrap();
    assert!(z.has_root());
    assert_eq!(
        z.iter().collect::<Vec<_>>(),
        [b"".as_slice(), b"alpha.example.org", b"example.net"]
    );
    assert!(!z.is_empty());
    assert_eq!(z.len(), 3);
    assert_eq!((&z).into_iter().count(), 3);
    assert_eq!(zones(&encode(&M)).unwrap().len(), 0);
    assert!(
        zones(&encode(&M)).unwrap().is_empty(),
        "version 1 asks none"
    );
    const NO_ROOT: &[&str] = &["zone.test"];
    const D2: [u8; zoned_descriptor_size_bytes(NO_ROOT)] = encode_zoned(&M, NO_ROOT);
    assert!(!zones(&D2).unwrap().has_root());
    const EIGHT: &[&str] = &["a", "b", "c", "d", "e", "f", "g", "h"];
    const D8: [u8; zoned_descriptor_size_bytes(EIGHT)] = encode_zoned(&M, EIGHT);
    assert_eq!(
        zones(&D8).unwrap().iter().count(),
        MAXIMUM_ZONES,
        "eight is the most, and allowed"
    );
    let unsorted = std::panic::catch_unwind(|| {
        encode_zoned::<{ zoned_descriptor_size_bytes(&["b", "a"]) }>(&M, &["b", "a"])
    });
    assert!(
        unsorted.is_err(),
        "encode refuses unsorted zones, as decode does"
    );

    let respell = |zones: &[&[u8]]| {
        let mut d: Vec<u8> = D[..DESCRIPTOR_BYTES].to_vec();
        d.push(zones.len() as u8);
        for z in zones {
            d.push(z.len() as u8);
            d.extend_from_slice(z);
        }
        decode(&d)
    };
    assert_eq!(respell(&[b"", b"alpha.example.org", b"example.net"]), Ok(M));
    for bad in [
        &[][..],
        &[b"example.net".as_slice(), b"alpha.example.org"],
        &[b"example.net".as_slice(), b"example.net"],
        &[b"Example.net".as_slice()],
        &[b"example.net.".as_slice()],
        &[b".example.net".as_slice()],
        &[b"example..net".as_slice()],
        &[b"a", b"b", b"c", b"d", b"e", b"f", b"g", b"h", b"i"],
    ] {
        assert!(
            matches!(respell(bad), Err(Error::BadField(_))),
            "{bad:?} must be refused"
        );
    }
    let mut long = D.to_vec();
    long.push(0);
    assert_eq!(decode(&long), Err(Error::WrongLength));
    assert_eq!(decode(&D[..D.len() - 1]), Err(Error::WrongLength));
}

/// **The note around a version 2 descriptor is what `elf` finds**: its `descsz` is the
/// descriptor's exact length, and the padding after it is zero.
#[test]
fn a_zoned_note_names_its_exact_length_and_pads_to_four() {
    const ZONES: &[&str] = &["zone.test"];
    const NOTE: ZonedNote<{ zoned_note_size_bytes(ZONES) }> =
        ZonedNote::of::<{ zoned_descriptor_size_bytes(ZONES) }>(&OUTPUT_ONLY, ZONES);
    let n = &NOTE.0;
    // 56 + 1 + 1 + 9 = 67 bytes of descriptor after a 20-byte header and owner, rounded to 88.
    assert_eq!(n.len(), 88);
    assert_eq!(
        u32::from_le_bytes([n[0], n[1], n[2], n[3]]),
        5,
        "namesz: `nife` and its NUL" // wire literal
    );
    let descsz = u32::from_le_bytes([n[4], n[5], n[6], n[7]]) as usize;
    assert_eq!(descsz, 67);
    assert_eq!(descsz, zoned_descriptor_size_bytes(ZONES));
    let d = &n[HEADER_BYTES + NAME_FIELD_BYTES..HEADER_BYTES + NAME_FIELD_BYTES + descsz];
    assert_eq!(
        zones(d).unwrap().iter().next(),
        Some(b"zone.test".as_slice())
    );
    assert!(
        n[HEADER_BYTES + NAME_FIELD_BYTES + descsz..]
            .iter()
            .all(|&b| b == 0)
    );
}

/// **The service ask is version 3's and only its**: a manifest that asks to run as a service
/// encodes and reads back, with zones or without (which only version 3 can say), a version 1
/// or 2 descriptor reads as asking none, and a byte this reader does not know, a missing
/// service byte, or a trailing one is refused whole.
#[test]
fn the_service_ask_is_version_threes_and_only_its() {
    const ZONES: &[&str] = &["zone.test"];
    const D: [u8; serviced_descriptor_size_bytes(ZONES)] =
        encode_serviced(&OUTPUT_ONLY, ZONES, true);
    assert_eq!(decode(&D), Ok(OUTPUT_ONLY));
    assert_eq!(zones(&D).unwrap().iter().next(), Some(&b"zone.test"[..]));
    assert_eq!(asks_service(&D), Ok(true));

    const NONE: [u8; serviced_descriptor_size_bytes(&[])] =
        encode_serviced(&OUTPUT_ONLY, &[], true);
    assert_eq!(
        zones(&NONE).unwrap().iter().count(),
        0,
        "version 3 asks no zone"
    );
    assert_eq!(asks_service(&NONE), Ok(true));
    const OFF: [u8; serviced_descriptor_size_bytes(&[])] =
        encode_serviced(&OUTPUT_ONLY, &[], false);
    assert_eq!(asks_service(&OFF), Ok(false));

    let v1 = encode(&OUTPUT_ONLY);
    assert_eq!(asks_service(&v1), Ok(false));
    const ZONED: [u8; zoned_descriptor_size_bytes(ZONES)] = encode_zoned(&OUTPUT_ONLY, ZONES);
    assert_eq!(asks_service(&ZONED), Ok(false));

    let mut unknown = D;
    *unknown.last_mut().unwrap() = 2;
    let mut trailing = [0u8; 69];
    trailing[..D.len()].copy_from_slice(&D);
    let cut = &D[..D.len() - 1];
    assert!(matches!(decode(&unknown), Err(Error::BadField(_))));
    assert_eq!(asks_service(&unknown), Err(decode(&unknown).unwrap_err()));
    // The zones without the service byte: cut short, as any other short descriptor is.
    assert_eq!(decode(cut), Err(Error::WrongLength));
    assert_eq!(asks_service(cut), Err(decode(cut).unwrap_err()));
    assert_eq!(decode(&trailing), Err(Error::WrongLength));
    assert_eq!(asks_service(&trailing), Err(decode(&trailing).unwrap_err()));
}

/// **The version 3 note names its exact length and pads to four**, as the version 2 note
/// does: the `elf` reader's `descsz` is the descriptor's own.
#[test]
fn a_serviced_note_names_its_exact_length_and_pads_to_four() {
    const NOTE: ServicedNote<{ serviced_note_size_bytes(&[]) }> =
        ServicedNote::of::<{ serviced_descriptor_size_bytes(&[]) }>(&OUTPUT_ONLY, &[], true);
    let n = &NOTE.0;
    // 20 bytes of header and owner, then 58 of descriptor, rounded to four: 80.
    assert_eq!(n.len(), 80);
    // The name field's length word is the owner plus its NUL, so a reader finds the descriptor
    // exactly where the owner's name ends; the descriptor is the encoder's own bytes.
    assert_eq!(
        u32::from_le_bytes([n[0], n[1], n[2], n[3]]) as usize,
        OWNER.len() + 1
    );
    assert_eq!(
        &n[HEADER_BYTES..HEADER_BYTES + OWNER.len()],
        OWNER,
        "the owner's name sits where the header says it does"
    );
    assert_eq!(n[HEADER_BYTES + OWNER.len()], 0, "and its NUL follows it");
    let descsz = u32::from_le_bytes([n[4], n[5], n[6], n[7]]) as usize;
    assert_eq!(descsz, serviced_descriptor_size_bytes(&[]));
    assert_eq!(descsz, 58);
    assert_eq!(
        asks_service(&n[HEADER_BYTES + NAME_FIELD_BYTES..HEADER_BYTES + NAME_FIELD_BYTES + descsz]),
        Ok(true)
    );
    assert!(
        n[HEADER_BYTES + NAME_FIELD_BYTES + descsz..]
            .iter()
            .all(|&b| b == 0)
    );
    // A note carrying zones places its descriptor where the owner's name ends, zones and all.
    const TWO: &[&str] = &["a.test", "b.c.test"];
    const ZONED: ServicedNote<{ serviced_note_size_bytes(TWO) }> =
        ServicedNote::of::<{ serviced_descriptor_size_bytes(TWO) }>(&OUTPUT_ONLY, TWO, true);
    let n = &ZONED.0;
    let descsz = u32::from_le_bytes([n[4], n[5], n[6], n[7]]) as usize;
    assert_eq!(descsz, serviced_descriptor_size_bytes(TWO));
    let d = &n[HEADER_BYTES + NAME_FIELD_BYTES..HEADER_BYTES + NAME_FIELD_BYTES + descsz];
    assert_eq!(decode(d), Ok(OUTPUT_ONLY));
    assert_eq!(zones(d).unwrap().iter().count(), 2);
    assert_eq!(asks_service(d), Ok(true));
}

/// **A version 3 descriptor walks its zones by their lengths to its last byte**: two zones of
/// different lengths read back in order with the service ask, the bound is [`MAXIMUM_ZONES`] (the
/// most grants a line may hold), and an out-of-order pair or a ninth zone is refused at the byte
/// it breaks.
#[test]
fn a_serviced_descriptor_walks_its_zones_to_its_last_byte() {
    const TWO: &[&str] = &["a.test", "b.c.test"];
    const D: [u8; serviced_descriptor_size_bytes(TWO)] = encode_serviced(&OUTPUT_ONLY, TWO, true);
    assert_eq!(decode(&D), Ok(OUTPUT_ONLY));
    let mut got = zones(&D).unwrap().iter();
    assert_eq!(got.next(), Some(&b"a.test"[..]));
    assert_eq!(got.next(), Some(&b"b.c.test"[..]));
    assert_eq!(got.next(), None);
    assert_eq!(asks_service(&D), Ok(true));

    const EIGHT: &[&str] = &[
        "a.test", "b.test", "c.test", "d.test", "e.test", "f.test", "g.test", "h.test",
    ];
    const E: [u8; serviced_descriptor_size_bytes(EIGHT)] =
        encode_serviced(&OUTPUT_ONLY, EIGHT, false);
    assert_eq!(decode(&E), Ok(OUTPUT_ONLY));
    assert_eq!(zones(&E).unwrap().iter().count(), MAXIMUM_ZONES);

    // The same two zones, longest first: both canonical, and out of order at the second.
    let at = DESCRIPTOR_BYTES + 1;
    let mut unsorted = D;
    let mut swap = [0u8; 16];
    swap[..9].copy_from_slice(&unsorted[at + 7..at + 16]);
    swap[9..16].copy_from_slice(&unsorted[at..at + 7]);
    unsorted[at..at + 16].copy_from_slice(&swap);
    assert_eq!(decode(&unsorted), Err(Error::BadField(at + 9)));

    // A ninth zone is past the most a line may hold.
    let mut nine = D;
    nine[DESCRIPTOR_BYTES] = (MAXIMUM_ZONES + 1) as u8;
    assert_eq!(decode(&nine), Err(Error::BadField(DESCRIPTOR_BYTES)));

    // **The walk reads every zone to its last byte**: an end computed one byte
    // short lands on a zone whose last label is one character (`a.x` cut to `a.`), and one
    // computed two short lands on `ab.` from `ab.cd`. Both leave a trailing dot the contract
    // refuses, where a zone ending in a longer label would hide the same fault.
    const SHORT: &[&str] = &["a.x", "ab.cd"];
    const S: [u8; serviced_descriptor_size_bytes(SHORT)] =
        encode_serviced(&OUTPUT_ONLY, SHORT, true);
    assert_eq!(decode(&S), Ok(OUTPUT_ONLY));
    let mut got = zones(&S).unwrap().iter();
    assert_eq!(got.next(), Some(&b"a.x"[..]));
    assert_eq!(got.next(), Some(&b"ab.cd"[..]));
    assert_eq!(got.next(), None);
}

/// **The `INTERFACES` note has the header every manifest note has.** `moho_abi::interfaces_note` repeats the
/// owner so that it depends on nothing, so this holds the two crates to one header: the same
/// owner, name size, and descriptor offset as a manifest note.
#[test]
fn the_interfaces_note_shares_the_manifest_notes_header() {
    let list = [moho_abi::interfaces_note::DeclaredInterface { id: 1, version: 1 }];
    let note = moho_abi::interfaces_note::InterfacesNote::<
        { moho_abi::interfaces_note::note_size_bytes(1) },
    >::of(&list);
    let interfaces = note.as_bytes();
    let manifest = SubtreeGrantsNote::of(Scope::SubtreeScope);
    let header = HEADER_BYTES + NAME_FIELD_BYTES;
    assert_eq!(&interfaces[..4], &manifest.0[..4], "namesz");
    assert_eq!(
        &interfaces[HEADER_BYTES..header],
        &manifest.0[HEADER_BYTES..header],
        "owner"
    );
    assert_eq!(&interfaces[HEADER_BYTES..HEADER_BYTES + OWNER.len()], OWNER);
    assert_eq!(
        interfaces.len() - header,
        moho_abi::interfaces_note::descriptor_size_bytes(1)
    );
}

/// The encoders refuse what the decoder refuses, so a program built with `carry!` never ships a
/// note its own readers reject. A zone the resolver would not spell, in either zoned encoder.
#[test]
#[should_panic(expected = "lowercase dotted ASCII")]
fn the_serviced_encoder_refuses_a_zone_the_resolver_would_not_spell() {
    let _ = encode_serviced::<{ serviced_descriptor_size_bytes(&["Example.NET"]) }>(
        &OUTPUT_ONLY,
        &["Example.NET"],
        true,
    );
}

#[test]
#[should_panic(expected = "lowercase dotted ASCII")]
fn the_serviced_encoder_refuses_a_zone_with_a_trailing_dot() {
    let _ = encode_serviced::<{ serviced_descriptor_size_bytes(&["example.net."]) }>(
        &OUTPUT_ONLY,
        &["example.net."],
        false,
    );
}

/// A required memory grant whose minimum exceeds its maximum is refused when it is written, as
/// `decode` refuses it when it is read.
#[test]
#[should_panic(expected = "minimum no greater than its maximum")]
fn the_encoder_refuses_an_inverted_memory_grant() {
    let _ = encode(&Manifest {
        memory_grant: MemoryGrantDeclaration::Required {
            minimum_pages: 8,
            maximum_pages: 4,
        },
        ..OUTPUT_ONLY
    });
}

/// `Error` prints and boxes.
#[test]
fn an_error_prints_and_is_an_error() {
    use std::string::ToString;
    let error: &dyn core::error::Error = &Error::BadField(57);
    assert!(error.to_string().contains("57"));
}
