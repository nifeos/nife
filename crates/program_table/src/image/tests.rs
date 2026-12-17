//! Tests of what an image's bytes are bound and endowed with.

use super::*;
use crate::*;

/// Vouched: a row of the live generation has the bytes' digest.
const VOUCHED: Vouch = Vouch::Vouched;

/// **The unvouched manifest is §219's ruling and nothing wider** (gate D2, calef 2026-09-26).
/// The two read-only pages are allowed; the process domain, entropy and the network are not;
/// nothing a line could designate is accepted either, which is the no-note manifest's shape.
#[test]
fn the_unvouched_manifest_allows_the_two_pages_and_nothing_of_the_progenitors() {
    let m = UNVOUCHED_MANIFEST;
    assert!(m.clock && m.configuration, "the ruling allows both pages");
    assert!(!m.domain, "never the process domain");
    assert!(!m.entropy, "never entropy");
    assert!(!m.network, "never the network");
    assert!(!m.reboot, "never the reboot object");
    assert!(!m.sync, "never a sync");
    let bound = NO_NOTE_MANIFEST;
    assert_eq!(
        (
            m.program_argument,
            m.memory_grant,
            m.file,
            m.directory,
            m.input,
            m.output,
            m.startup
        ),
        (
            bound.program_argument,
            bound.memory_grant,
            bound.file,
            bound.directory,
            bound.input,
            bound.output,
            bound.startup
        ),
        "an unvouched child is endowed exactly what the shell bound the line against",
    );
}

/// **Exactly one built-in program declares the reboot object or a sync alone**, and an image may
/// now ask for either (decision 339, F2 A): the vouch grants what the note asks, and the
/// spawner's holdings decide. The built-in table keeps its own shape until the distribution's
/// manifests take over.
#[test]
fn only_reboot_declares_reboot_and_an_image_may_ask() {
    for sync in [false, true] {
        let mut declarers = Program::ALL.iter().filter(|p| {
            let m = p.manifest();
            if sync { m.sync } else { m.reboot }
        });
        assert_eq!(declarers.next(), Some(&Program::Reboot));
        assert_eq!(
            declarers.next(),
            None,
            "a second program declares it (sync: {sync})"
        );
        let asks = Manifest {
            reboot: !sync,
            sync,
            ..NO_NOTE_MANIFEST
        };
        assert!(image_can_carry(&asks));
        assert_eq!(image_manifest(Some(asks), VOUCHED), Ok(asks));
    }
}

/// **Vouched bytes asking for any authority get it**: every field only the owner's console's own
/// parts named before decision 339 is carried and granted by the vouch. Unvouched bytes still get
/// the unvouched manifest.
#[test]
fn vouched_bytes_asking_for_any_authority_get_it() {
    use moho_abi::grant::IndexStoreDeclaration;
    let all = Manifest {
        reboot: true,
        sync: true,
        installer: true,
        catalog: true,
        index_store: IndexStoreDeclaration::ReadWrite,
        activation_directory: true,
        console_input: true,
        ..NO_NOTE_MANIFEST
    };
    assert!(image_can_carry(&all));
    assert_eq!(image_manifest(Some(all), VOUCHED), Ok(all));
    assert_eq!(
        image_manifest(Some(all), Vouch::Unvouched),
        Ok(UNVOUCHED_MANIFEST)
    );
}

/// **Vouched bytes get their note; unvouched bytes get the ruling, whatever the note says.**
/// The progenitor-endowed authorities an unvouched note asks for are simply not there (§219);
/// a line-designated one is a refusal, because the shell already bound it.
#[test]
fn an_image_is_endowed_from_its_note_only_when_vouched() {
    let asks_everything = Manifest {
        network: true,
        entropy: true,
        domain: true,
        clock: true,
        ..NO_NOTE_MANIFEST
    };
    let asks_all_but_the_network = Manifest {
        network: false,
        ..asks_everything
    };
    assert_eq!(
        image_manifest(Some(asks_all_but_the_network), VOUCHED),
        Ok(asks_all_but_the_network)
    );
    assert_eq!(
        image_manifest(Some(asks_everything), Vouch::Unvouched),
        Ok(UNVOUCHED_MANIFEST),
        "an unvouched note grants nothing"
    );
    assert_eq!(
        image_manifest(None, VOUCHED),
        Ok(NO_NOTE_MANIFEST),
        "no note, the default"
    );
    assert_eq!(
        image_manifest(None, Vouch::Unvouched),
        Ok(UNVOUCHED_MANIFEST)
    );

    let asks_an_argument = Program::LeastAuthorityDemo.manifest();
    assert_eq!(
        image_manifest(Some(asks_an_argument), VOUCHED),
        Ok(asks_an_argument)
    );
    assert_eq!(
        image_manifest(Some(asks_an_argument), Vouch::Unvouched),
        Err(ImageRefusal::ExceedsVouch),
        "a note that asks more than its vouch allows is refused"
    );
    let asks_memory = Manifest {
        memory_grant: MemoryGrantDeclaration::Required {
            minimum_pages: 1,
            maximum_pages: 4,
        },
        ..NO_NOTE_MANIFEST
    };
    assert_eq!(
        image_manifest(Some(asks_memory), Vouch::Unvouched),
        Err(ImageRefusal::ExceedsVouch)
    );
}

/// Every shape the image wire cannot carry is refused before the verdict matters.
#[test]
fn an_image_manifest_the_request_cannot_carry_is_refused_vouched_or_not() {
    for p in [Program::Wc, Program::Rm, Program::Uuid, Program::Date] {
        let m = p.manifest();
        if image_can_carry(&m) {
            continue;
        }
        assert_eq!(
            image_manifest(Some(m), VOUCHED),
            Err(ImageRefusal::NotCarried),
            "{}",
            p.name()
        );
        assert_eq!(
            image_manifest(Some(m), Vouch::Unvouched),
            Err(ImageRefusal::NotCarried)
        );
    }
    assert!(
        !image_can_carry(&Program::Wc.manifest()),
        "wc reads an input"
    );
    assert!(
        !image_can_carry(&Program::Rm.manifest()),
        "rm takes a directory and options"
    );
    assert!(
        !image_can_carry(&Program::Uuid.manifest()),
        "uuid is a std program"
    );
    assert!(
        !image_can_carry(&Program::Date.manifest()),
        "date declares a second stream"
    );
    assert!(
        image_can_carry(&Program::LeastAuthorityDemo.manifest()),
        "an argument and a word in a register"
    );
}

#[test]
fn an_image_request_that_does_not_fit_its_manifest_is_refused() {
    let none = NO_NOTE_MANIFEST;
    assert!(image_request_fits(&none, 0, 0, false));
    assert!(
        !image_request_fits(&none, 5, 0, false),
        "an argument the manifest forbids"
    );
    assert!(
        !image_request_fits(&none, 0, 2, false),
        "memory the manifest forbids"
    );
    let mem = Manifest {
        memory_grant: MemoryGrantDeclaration::Required {
            minimum_pages: 2,
            maximum_pages: 4,
        },
        ..none
    };
    assert!(image_request_fits(&mem, 0, 2, false));
    assert!(!image_request_fits(&mem, 0, 5, false));
    assert!(
        !image_request_fits(&mem, 0, 0, false),
        "required memory not sent"
    );
    assert!(image_request_fits(
        &Program::LeastAuthorityDemo.manifest(),
        7,
        0,
        false
    ));
    // **The argv bit sized the region, so it must match the note** (milestone 205): a request
    // that carried words for a native manifest, or none for a `std` one, is refused.
    assert!(!image_request_fits(&none, 0, 0, true));
    let std = UNVOUCHED_STD_MANIFEST;
    assert!(image_request_fits(&std, 0, 0, true));
    assert!(!image_request_fits(&std, 0, 0, false));
}

/// **A `std` image is carried exactly when it hears words** (milestone 205), and unvouched it
/// gets the unvouched grants in the `std` layout whatever its note asks.
#[test]
fn a_std_image_is_carried_when_it_hears_words_and_unvouched_gets_two_pages() {
    let ex = Program::StdExerciser.manifest();
    assert!(image_can_carry(&ex));
    assert!(image_hears_words(&ex));
    assert_eq!(image_manifest(Some(ex), VOUCHED), Ok(ex));
    // Unvouched, its note's entropy grants nothing (§219 (how the shell names an installed
    // program to the spawner)): the unvouched `std` manifest differs from the native one only
    // in the runtime and the words.
    assert_eq!(
        image_manifest(Some(ex), Vouch::Unvouched),
        Ok(UNVOUCHED_STD_MANIFEST)
    );
    assert_eq!(
        Manifest {
            program_argument: ProgramArgumentDeclaration::Forbidden,
            startup: StartupContract::Native,
            ..UNVOUCHED_STD_MANIFEST
        },
        UNVOUCHED_MANIFEST
    );
    // Either half without the other is not carried.
    assert!(!image_can_carry(&Manifest {
        program_argument: ProgramArgumentDeclaration::Forbidden,
        ..ex
    }));
    assert!(!image_can_carry(&Manifest {
        program_argument: ProgramArgumentDeclaration::Words(WordGrant::ReadOnly),
        ..NO_NOTE_MANIFEST
    }));
}

// ---- survivor triage of the 2026-10-03 census ---------------------------------------------

/// What an image can carry in the `std` layout: bytes out, nothing a `std` layout cannot hold.
/// Each variant takes away one allowance and is refused for that alone.
#[test]
fn a_std_image_is_refused_for_each_thing_its_layout_cannot_hold() {
    let ok = Manifest {
        output: OutputDeclaration::Bytes,
        ..UNVOUCHED_STD_MANIFEST
    };
    assert!(image_can_carry(&ok), "the baseline must be carriable");
    assert!(!image_can_carry(&Manifest {
        output: OutputDeclaration::Words,
        ..ok
    }));
    assert!(!image_can_carry(&Manifest {
        memory_grant: Program::MemoryGrantDepleter.manifest().memory_grant,
        ..ok
    }));
    assert!(!image_can_carry(&Manifest { domain: true, ..ok }));
}

/// **Vouched bytes asking for the network get it** (decision 339): the digest that
/// vouched covers the note, so the vouch grants what the note asks, native or `std`. Unvouched
/// bytes that ask still run, granted nothing, since §219 says their note is not asked.
///
/// Falsification: replayable `crates/program_table/falsifications/image.tests.vouched_bytes_asking_for_the_network_get_it.patch`
#[test]
fn vouched_bytes_asking_for_the_network_get_it() {
    let std = Manifest {
        output: OutputDeclaration::Bytes,
        network: true,
        ..UNVOUCHED_STD_MANIFEST
    };
    let native = Manifest {
        network: true,
        ..NO_NOTE_MANIFEST
    };
    for asks in [std, native] {
        assert_eq!(image_manifest(Some(asks), Vouch::Vouched), Ok(asks));
        assert!(
            !image_manifest(Some(asks), Vouch::Unvouched)
                .unwrap()
                .network
        );
    }
}
