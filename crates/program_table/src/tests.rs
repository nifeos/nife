//! Tests of what this crate holds beside the rows: the region budgets, the unvouched manifests,
//! who is sent a share view, and `jig`'s verbs narrowed the way the shell and the progenitor narrow
//! them. Moved here from `grant_plan` with the items they test (milestone 1094 (an outside review of
//! `grant_plan`)).
//!
//! Name: provisional, minted 2026-11-14 (UTC) by lane milestone/1094-grant-plan-split.

extern crate std;

use std::format;

use grant_plan::{line_verb, write_argument_page};
use moho_abi::grant::{Manifest, ShortOptions};

use crate::spawn_protocol::{
    ALL_PASSABLE, PASSABLE, PassList, SHELL_CHILD_BUDGET_PAGES, SHELL_CHILD_MINIMUM_PAGES,
    SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD, SPAWN_CATALOG_NOT_IN_A_CHILD,
    SPAWN_CHILD_BELOW_ROOT, SPAWN_INDEX_STORE_NOT_IN_A_CHILD, SPAWN_INSTALLER_NOT_IN_A_CHILD,
    SPAWN_NOT_IN_A_CHILD, is_isolated_child_slice, is_not_passed, pass_bit, pass_list,
};
use crate::*;

/// **The region sizes the shell splits and the progenitor counts are exactly these pages**
/// (milestone 933 (every job is built the way a supervised job is)): a native job, a
/// directory-granted one, a `std` one, and the pool of six native regions and one `std` region. A
/// size that drifted on one side would make the progenitor refuse a region the shell split, or the
/// shell split one the progenitor wasted.
#[test]
fn the_region_a_job_is_held_in_has_exactly_the_pages_both_sides_count() {
    assert_eq!(JOB_REGION_PAGES, 60);
    assert_eq!(DIRECTORY_JOB_REGION_PAGES, 98);
    assert_eq!(STD_REGION_PAGES, 384);
    assert_eq!(JOB_POOL_PAGES, 6 * 60 + 384);
    let native = Program::LeastAuthorityDemo.manifest();
    assert_eq!(job_region_pages(&native, false), 60);
    assert_eq!(job_region_pages(&native, true), 98);
    let std = Program::StdExerciser.manifest();
    assert_eq!(job_region_pages(&std, false), 384);
    assert_eq!(job_region_pages(&std, true), 384);
}

/// The `std` unvouched manifest is in the `std` layout, which is what makes it that manifest.
#[test]
fn the_std_unvouched_manifest_is_a_std_manifest() {
    assert_eq!(UNVOUCHED_STD_MANIFEST.startup, StartupContract::Std);
    assert_eq!(UNVOUCHED_MANIFEST.startup, StartupContract::Native);
}

/// A file's region is the image's own pages and the runtime's region, added.
#[test]
fn an_image_region_is_its_pages_plus_its_runtimes() {
    assert_eq!(STD_REGION_PAGES, 384);
    assert_eq!(image_region_pages(10, StartupContract::Std, 99), 10 + 384);
    assert_eq!(image_region_pages(10, StartupContract::Native, 99), 10 + 99);
    assert_eq!(image_region_pages(0, StartupContract::Native, 0), 0);
}

/// **An isolated child's region is a directory-granted file's plus its taller stack**: the image,
/// a directory job's region and the stack pages beyond a job's, added.
#[test]
fn an_isolated_child_region_is_a_directory_files_plus_its_stack() {
    assert_eq!(DIRECTORY_JOB_REGION_PAGES, 98);
    assert_eq!(isolated_child_region_pages(225, 16), 225 + 98 + 16);
    assert_eq!(isolated_child_region_pages(0, 0), 98);
    assert_eq!(isolated_child_region_pages(7, 3), 108);
}

/// **A package manager's region carries two packages more**: a named `std` program's region is
/// `STD_REGION_PAGES`, and one declaring the installer adds the largest package it reads and the
/// progenitor's copy of it, which it pays for.
#[test]
fn an_installer_region_holds_one_more_package() {
    let jig = Program::Jig.manifest();
    assert!(jig.installer);
    assert_eq!(
        named_std_region_pages(&jig),
        STD_REGION_PAGES + 2 * PACKAGE_MANAGER_PACKAGE_PAGES
    );
    let plain = Manifest {
        installer: false,
        ..jig
    };
    assert_eq!(named_std_region_pages(&plain), STD_REGION_PAGES);
}

/// **A verb narrows and never widens** (milestone 809, option V2). `jig list` holds the catalog
/// alone, `jig remove` the installer alone, `jig install` all three, and a word that is no verb
/// nothing; and no verb names an authority the manifest does not declare. A program with a verb
/// table declares no `machine_statistics`, the one such field the shell delivers rather than the
/// progenitor, so a shell that read the unnarrowed manifest could not send it a page.
#[test]
fn a_verb_narrows_and_never_widens() {
    let jig = Program::Jig.manifest();
    let as_typed = |line: &[u8]| {
        let mut buf = [0u8; MAXIMUM_VERB_BYTES];
        Program::Jig.narrowed_by_verb(&jig, line_verb(line, &mut buf))
    };
    let list = as_typed(b"jig list");
    assert!(list.catalog && !list.installer && !list.network);
    let install = as_typed(b"jig install greeting@0.1.0");
    assert!(install.catalog && install.installer && install.network);
    let remove = as_typed(b"jig 'remove' noteless");
    assert!(remove.installer && !remove.catalog && !remove.network);
    // Milestone 801: only `update` writes the index store; `list` and `install` read it, and
    // `remove` holds none of it.
    assert_eq!(
        as_typed(b"jig update").index_store,
        IndexStoreDeclaration::ReadWrite
    );
    assert!(!as_typed(b"jig update").installer);
    assert_eq!(list.index_store, IndexStoreDeclaration::ReadOnly);
    assert_eq!(install.index_store, IndexStoreDeclaration::ReadOnly);
    assert_eq!(remove.index_store, IndexStoreDeclaration::Forbidden);
    // The progenitor's reading of the page the shell assembles agrees with the shell's.
    let mut page = [0u8; moho_abi::program_argument::PAGE_BYTES];
    write_argument_page(b"jig 'install' greeting", &mut page).unwrap();
    let mut read = [0u8; MAXIMUM_VERB_BYTES];
    assert_eq!(page_verb(&page, &mut read), Some(&b"install greeting"[..]));
    // **`list -u` holds the activation directory and nothing else** (milestone 809), and
    // only typed as two words: quoted as one, it is no verb at all.
    let outdated = as_typed(b"jig list -u");
    assert!(outdated.activation_directory && !outdated.catalog);
    assert_eq!(outdated.index_store, IndexStoreDeclaration::Forbidden);
    assert!(!list.activation_directory && !install.activation_directory);
    assert!(!as_typed(b"jig list --upgradable").activation_directory);
    assert_eq!(as_typed(b"jig 'list -u'"), as_typed(b"jig upgrade"));
    let mut page = [0u8; moho_abi::program_argument::PAGE_BYTES];
    write_argument_page(b"jig list -u", &mut page).unwrap();
    let mut read = [0u8; MAXIMUM_VERB_BYTES];
    assert_eq!(page_verb(&page, &mut read), Some(&b"list -u"[..]));
    let nothing = as_typed(b"jig upgrade");
    assert!(!nothing.installer && !nothing.catalog && !nothing.network);
    assert_eq!(nothing.index_store, IndexStoreDeclaration::Forbidden);
    assert_eq!(as_typed(b"jig"), nothing);
    // Everything else about the manifest is untouched.
    assert_eq!(list.program_argument, jig.program_argument);
    assert_eq!(list.startup, jig.startup);
    for &p in Program::ALL {
        let m = p.manifest();
        for v in p.verbs().unwrap_or(&[]) {
            // Everything the verb names survives the narrowing: it names only what the
            // manifest declares.
            let narrowed = p.narrowed_by_verb(&m, Some(v.verb.as_bytes()));
            let kept = [
                (narrowed.clock, ManifestAuthorities::CLOCK),
                (narrowed.configuration, ManifestAuthorities::CONFIGURATION),
                (narrowed.entropy, ManifestAuthorities::ENTROPY),
                (narrowed.network, ManifestAuthorities::NETWORK),
                (narrowed.domain, ManifestAuthorities::DOMAIN),
                (narrowed.machine_statistics, ManifestAuthorities::MACHINE),
                (narrowed.job_budget, ManifestAuthorities::SHARE),
                (narrowed.installer, ManifestAuthorities::INSTALLER),
                (narrowed.catalog, ManifestAuthorities::CATALOG),
                (
                    narrowed.index_store != IndexStoreDeclaration::Forbidden,
                    ManifestAuthorities::INDEXES,
                ),
                (
                    narrowed.index_store == IndexStoreDeclaration::ReadWrite,
                    ManifestAuthorities::INDEXES_WRITE,
                ),
                (
                    narrowed.activation_directory,
                    ManifestAuthorities::ACTIVATION,
                ),
            ]
            .into_iter()
            .filter(|(held, _)| *held)
            .fold(ManifestAuthorities::NONE, |g, (_, bit)| g.union(bit));
            assert_eq!(kept, v.authorities, "{} {:?}", p.name(), v.verb);
            assert!(!narrowed.machine_statistics, "{}", p.name());
            // The `std` layout has one directory slot: a verb holds the activation directory
            // or the index store, never both.
            assert!(
                !(narrowed.activation_directory
                    && narrowed.index_store != IndexStoreDeclaration::Forbidden),
                "{} {:?}",
                p.name(),
                v.verb
            );
        }
        if p.verbs().is_none() {
            assert_eq!(p.narrowed_by_verb(&m, Some(b"x")), m);
        }
    }
    assert_eq!(
        ManifestAuthorities::from_bits(ManifestAuthorities::ALL.bits()),
        Some(ManifestAuthorities::ALL)
    );
    assert_eq!(ManifestAuthorities::from_bits(1 << 15), None);
}

/// **Exactly one program holds the installer endpoint, and it is a `std` program** (milestone
/// 809 (the package client becomes a program), the 2026-10-06 ruling: by default only
/// `jig` holds the installer endpoint). The progenitor places the endpoint, its reply
/// endpoint and the catalog page in the `std` layout only, so a native program declaring
/// either would be planned and not delivered; and no image may declare them.
#[test]
fn only_jig_holds_the_installer_and_the_catalog() {
    for &p in Program::ALL {
        let m = p.manifest();
        assert_eq!(m.installer, p == Program::Jig, "{}", p.name());
        assert_eq!(
            m.index_store != IndexStoreDeclaration::Forbidden,
            p == Program::Jig,
            "{}",
            p.name()
        );
        assert_eq!(m.activation_directory, p == Program::Jig, "{}", p.name());
        if m.installer || m.catalog || m.index_store != IndexStoreDeclaration::Forbidden {
            assert_eq!(m.startup, StartupContract::Std, "{}", p.name());
        }
    }
    let jig = Program::Jig.manifest();
    assert!(!image_can_carry(&jig));
    assert!(!image_can_carry(&Manifest {
        installer: false,
        ..jig
    }));
    // Milestone 801: the index store alone is enough to refuse an image.
    assert!(!image_can_carry(&Manifest {
        installer: false,
        catalog: false,
        network: false,
        ..jig
    }));
    // Milestone 809: so is the activation directory.
    assert!(!image_can_carry(&Manifest {
        installer: false,
        catalog: false,
        index_store: IndexStoreDeclaration::Forbidden,
        network: false,
        ..jig
    }));
    assert!(image_can_carry(&Manifest {
        installer: false,
        catalog: false,
        index_store: IndexStoreDeclaration::Forbidden,
        activation_directory: false,
        console_input: false,
        network: false,
        ..jig
    }));
}

/// **A typed name resolves to its row, and the row comes back beside the endowment** planned against
/// that row's manifest. A name with no row is no such program; the isolated child's row is not
/// planned at all, because the shell reads that form before it splits the line
/// ([`grant_plan::isolate_tail`]), so reaching the planner is itself a refusal.
#[test]
fn a_typed_name_is_planned_against_its_row() {
    let run = |line: &'static [u8]| {
        let grant_plan::CommandLine::Run(r) = grant_plan::parse(line) else {
            panic!("not an invocation")
        };
        r
    };
    let (program, endowment) = plan(
        &run(b"least_authority_demo 9"),
        &ShellHoldings::default(),
        &expansion::Expansion::none(),
    )
    .unwrap();
    assert_eq!(program, Program::LeastAuthorityDemo);
    assert_eq!(endowment.manifest, Program::LeastAuthorityDemo.manifest());
    assert_eq!(endowment.program_argument, 9);
    assert_eq!(
        plan(
            &run(b"swish -c date"),
            &ShellHoldings::default(),
            &expansion::Expansion::none()
        ),
        Err(Error::NoSuchOption),
        "the child is built by the shell's own request, so the planner refuses the option"
    );
    assert_eq!(
        plan(
            &run(b"no_such_thing"),
            &ShellHoldings::default(),
            &expansion::Expansion::none()
        ),
        Err(Error::NoSuchProgram)
    );
}

/// **Every shipped manifest agrees with itself**: a widening option a directory grant names is one
/// the manifest declares, so the planner's narrow reading of an undeclared one never happens to a
/// program of ours; and its verb table names only what it declares, each verb once.
#[test]
fn every_shipped_manifest_is_well_formed() {
    for &p in Program::ALL {
        assert!(
            p.manifest().is_well_formed(p.verbs().unwrap_or(&[])),
            "{p:?}"
        );
    }
}

/// **A manifest naming a widening option it does not declare is not well formed**, and declaring
/// the option makes it so.
#[test]
fn a_widening_option_must_be_declared() {
    let remove_manifest = Program::Rm.manifest();
    assert!(remove_manifest.is_well_formed(&[]));
    let undeclared = Manifest {
        short_options: ShortOptions::new(b"f"),
        ..remove_manifest
    };
    assert!(!undeclared.is_well_formed(&[]));
    let declared = Manifest {
        short_options: ShortOptions::new(b"fr"),
        ..remove_manifest
    };
    assert!(declared.is_well_formed(&[]));
}

/// **The rights a word grant asks for are the filesystem contract's bits**.
/// `moho_abi::grant::WordGrant::rights` spells them as numbers because `moho_abi::grant` does not link the
/// contract, so the pin lives here, in a crate that links both.
#[test]
fn word_rights_are_the_file_system_contracts() {
    use moho_abi::file_system::directory;
    let read = directory::rights::ENUMERATE | directory::rights::READ | directory::rights::DESCEND;
    assert_eq!(moho_abi::grant::WordGrant::ReadOnly.rights(), read);
    assert_eq!(
        moho_abi::grant::WordGrant::ReadWrite.rights(),
        read | directory::rights::WRITE
    );
    assert_eq!(
        moho_abi::grant::WordGrant::Create.rights(),
        read | directory::rights::WRITE | directory::rights::CREATE
    );
}

/// **The index store opens its directory with exactly a word grant's rights**: none when
/// forbidden, read-only's for `jig list` and `jig install`, and create's for `jig update`, whose
/// first run makes the copy. Pinned against the filesystem contract's bits, so a reading verb
/// that could write, or a writing one that could not create, fails here.
#[test]
fn the_index_store_opens_with_a_word_grants_rights() {
    use moho_abi::file_system::directory;
    let read = directory::rights::ENUMERATE | directory::rights::READ | directory::rights::DESCEND;
    assert_eq!(
        moho_abi::grant::IndexStoreDeclaration::Forbidden.rights(),
        None
    );
    assert_eq!(
        moho_abi::grant::IndexStoreDeclaration::ReadOnly.rights(),
        Some(read)
    );
    assert_eq!(
        moho_abi::grant::IndexStoreDeclaration::ReadWrite.rights(),
        Some(read | directory::rights::WRITE | directory::rights::CREATE)
    );
}

/// **The seven not-passed words are the run from fifteen to twenty-two below `u64::MAX`, less the
/// retired twenty**
/// (milestone 52 (subshells without `fork`), ruled 2026-12-12 (UTC)): the words on either side are
/// other refusals, [`isolated_child::SPAWN_NOT_IN_A_CHILD`] above the run, and
/// [`spawn_protocol::SPAWN_AT_CEILING`] and the four `SPAWN_*_NOT_IN_A_CHILD` words below it, so a
/// range that slipped by one would name the wrong authority, or none.
#[test]
fn the_not_passed_words_are_one_run_of_seven_and_a_retired_hole() {
    use isolated_child::*;
    for word in [
        SPAWN_CLOCK_NOT_PASSED,
        SPAWN_DOMAIN_NOT_PASSED,
        SPAWN_CONFIGURATION_NOT_PASSED,
        SPAWN_ENTROPY_NOT_PASSED,
        SPAWN_NETWORK_NOT_PASSED,
        SPAWN_REBOOT_NOT_PASSED,
        SPAWN_SYNC_NOT_PASSED,
    ] {
        assert!(is_not_passed(word), "{word:#x}");
    }
    assert!(
        !is_not_passed(u64::MAX - 20),
        "the retired word is never an answer"
    );
    assert!(!is_not_passed(SPAWN_NOT_IN_A_CHILD));
    assert!(!is_not_passed(SPAWN_SYNC_NOT_PASSED - 1));
    assert!(!is_not_passed(0));
    assert!(!is_not_passed(u64::MAX));
}

/// **A child's answer to its parent is a status code and nothing else** (milestone 52): `0` ran,
/// `1` failed, `2` refused. The words the parent waits past on the same endpoint, a faulted job
/// and the child's started word, are not one, nor is the first number above the codes.
#[test]
fn only_a_status_code_is_a_childs_answer() {
    use isolated_child::*;
    for code in [0, SHELL_CHILD_FAILED, 2] {
        assert!(is_shell_child_answer(code), "{code}");
    }
    for word in [3, spawn_protocol::JOB_FAULTED, SHELL_CHILD_STARTED] {
        assert!(!is_shell_child_answer(word), "{word:#x}");
    }
}

/// **An isolated child's default slice is its fixed cost, one `std` region and its headroom**
/// (nifeos/nife#4773, ruled 2026-12-12 (UTC)): 46 + 384 + 18. Every region a named program is held
/// in fits beside the fixed cost except an installer verb's, which the child refuses before it
/// splits anything.
#[test]
fn an_isolated_child_holds_one_std_job_but_not_an_install() {
    use isolated_child::*;
    assert_eq!(SHELL_CHILD_FIXED_PAGES, 46);
    assert_eq!(SHELL_CHILD_BUDGET_PAGES, 46 + STD_REGION_PAGES + 18);
    assert_eq!(SHELL_CHILD_BUDGET_PAGES, 448);
    assert_eq!(SHELL_CHILD_JOB_PAGES, 402);
    assert_eq!(
        isolated_child_job_pages(SHELL_CHILD_BUDGET_PAGES),
        SHELL_CHILD_JOB_PAGES
    );
    let jig = Program::Jig.manifest();
    let list = Program::Jig.narrowed_by_verb(&jig, Some(b"list"));
    let install = Program::Jig.narrowed_by_verb(&jig, Some(b"install"));
    assert!(fits_in_isolated_child(
        SHELL_CHILD_BUDGET_PAGES,
        job_region_pages(&list, false)
    ));
    let update = Program::Jig.narrowed_by_verb(&jig, Some(b"update"));
    let list_u = Program::Jig.narrowed_by_verb(&jig, Some(b"list -u"));
    assert!(fits_in_isolated_child(
        SHELL_CHILD_BUDGET_PAGES,
        job_region_pages(&update, false)
    ));
    assert!(fits_in_isolated_child(
        SHELL_CHILD_BUDGET_PAGES,
        job_region_pages(&list_u, false)
    ));
    assert!(!fits_in_isolated_child(
        SHELL_CHILD_BUDGET_PAGES,
        job_region_pages(&install, false)
    ));
    assert!(fits_in_isolated_child(
        SHELL_CHILD_BUDGET_PAGES,
        DIRECTORY_JOB_REGION_PAGES
    ));
    assert!(fits_in_isolated_child(
        SHELL_CHILD_BUDGET_PAGES,
        SHELL_CHILD_JOB_PAGES
    ));
    assert!(!fits_in_isolated_child(
        SHELL_CHILD_BUDGET_PAGES,
        SHELL_CHILD_JOB_PAGES + 1
    ));
    assert!(fits_in_isolated_child(600, 554));
    assert!(!fits_in_isolated_child(600, 555));
    assert!(fits_in_isolated_child(
        SHELL_CHILD_MINIMUM_PAGES,
        DIRECTORY_JOB_REGION_PAGES
    ));
    assert!(!fits_in_isolated_child(10, 1));
    // A `std` file run by its path pays its image twice, once for its region and once for the
    // frames it is staged through, so only a tiny one fits.
    let small = image_region_pages(9, StartupContract::Std, JOB_REGION_PAGES) + 9;
    let larger = image_region_pages(10, StartupContract::Std, JOB_REGION_PAGES) + 10;
    assert!(fits_in_isolated_child(SHELL_CHILD_BUDGET_PAGES, small));
    assert!(!fits_in_isolated_child(SHELL_CHILD_BUDGET_PAGES, larger));
}

/// **Each part alone is refused a child with its own word**, on a hand-made manifest, because
/// `ManifestAuthorities::INSTALLER` carries the console's input with it, so a `jig` verb never
/// shows the installer word on its own.
fn each_part_alone_is_refused_by_its_word(child: u64, base: Manifest) {
    use isolated_child::*;
    for (m, word) in [
        (
            Manifest {
                console_input: true,
                ..base
            },
            SPAWN_NOT_IN_A_CHILD,
        ),
        (
            Manifest {
                installer: true,
                ..base
            },
            SPAWN_INSTALLER_NOT_IN_A_CHILD,
        ),
        (
            Manifest {
                catalog: true,
                ..base
            },
            SPAWN_CATALOG_NOT_IN_A_CHILD,
        ),
        (
            Manifest {
                index_store: IndexStoreDeclaration::ReadOnly,
                ..base
            },
            SPAWN_INDEX_STORE_NOT_IN_A_CHILD,
        ),
        (
            Manifest {
                index_store: IndexStoreDeclaration::ReadWrite,
                ..base
            },
            SPAWN_INDEX_STORE_NOT_IN_A_CHILD,
        ),
        (
            Manifest {
                activation_directory: true,
                ..base
            },
            SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD,
        ),
    ] {
        assert_eq!(owners_console_refusal(child, false, Some(&m)), Some(word));
    }
}

/// **Each part only the owner's console holds is refused a child with its own word, read from the
/// narrowed manifest**.
///
/// Falsification: replayable `crates/program_table/falsifications/tests.a_child_is_refused_each_owners_console_part_by_name.patch`
#[test]
fn a_child_is_refused_each_owners_console_part_by_name() {
    use isolated_child::*;
    let child = shell_request_badge(7);
    let base = Program::Date.manifest();
    let jig = Program::Jig.manifest();
    let install = Program::Jig.narrowed_by_verb(&jig, Some(b"install"));
    let list = Program::Jig.narrowed_by_verb(&jig, Some(b"list"));
    let list_u = Program::Jig.narrowed_by_verb(&jig, Some(b"list -u"));
    let update = Program::Jig.narrowed_by_verb(&jig, Some(b"update"));
    each_part_alone_is_refused_by_its_word(child, base);
    // **The first part the manifest declares is the one named**: `install` carries the console's
    // input above the installer, and `list` the catalog above the index store.
    assert_eq!(
        owners_console_refusal(child, false, Some(&install)),
        Some(SPAWN_NOT_IN_A_CHILD)
    );
    assert_eq!(
        owners_console_refusal(child, false, Some(&list)),
        Some(SPAWN_CATALOG_NOT_IN_A_CHILD)
    );
    // **What item 7's lines rely on**, asserted before they are read.
    assert!(list.catalog && !list.console_input);
    assert!(!update.catalog && !update.installer && !update.console_input);
    assert_ne!(update.index_store, IndexStoreDeclaration::Forbidden);
    assert!(list_u.activation_directory && !list_u.catalog && !list_u.console_input);
    assert_eq!(
        owners_console_refusal(child, false, Some(&update)),
        Some(SPAWN_INDEX_STORE_NOT_IN_A_CHILD)
    );
    assert_eq!(
        owners_console_refusal(child, false, Some(&list_u)),
        Some(SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD)
    );
    // **A manifest that holds none of them is refused nothing**, and a graphical session is
    // refused a child whatever the manifest says.
    assert_eq!(owners_console_refusal(child, false, Some(&base)), None);
    assert_eq!(owners_console_refusal(child, false, None), None);
    assert_eq!(
        owners_console_refusal(child, true, None),
        Some(SPAWN_NOT_IN_A_CHILD)
    );
    assert_eq!(
        owners_console_refusal(child, true, Some(&list)),
        Some(SPAWN_NOT_IN_A_CHILD)
    );
    // **The owner's console (badge 0) holds every part**, so it is refused none of them.
    for m in [base, install, list, list_u, update] {
        for graphical in [false, true] {
            assert_eq!(owners_console_refusal(0, graphical, Some(&m)), None);
        }
    }
    // **Any badge but 0 is refused, fail closed**, including a badge no route names.
    assert_eq!(
        owners_console_refusal(shell_status_badge(7), false, Some(&install)),
        Some(SPAWN_NOT_IN_A_CHILD)
    );
    the_refusal_words_are_one_family();
}

/// **Every word `owners_console_refusal` answers is one of the family, and none is a not-passed
/// word**.
fn the_refusal_words_are_one_family() {
    use isolated_child::*;
    for word in [
        SPAWN_NOT_IN_A_CHILD,
        SPAWN_INSTALLER_NOT_IN_A_CHILD,
        SPAWN_CATALOG_NOT_IN_A_CHILD,
        SPAWN_INDEX_STORE_NOT_IN_A_CHILD,
        SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD,
    ] {
        assert!(is_not_in_a_child(word), "{word:#x}");
        assert!(!is_not_passed(word), "{word:#x}");
    }
    for word in [
        SPAWN_CHILD_BELOW_ROOT,
        spawn_protocol::SPAWN_AT_CEILING,
        0,
        u64::MAX,
    ] {
        assert!(!is_not_in_a_child(word), "{word:#x}");
    }
    for (_, refusal) in PASSABLE {
        assert!(!is_not_in_a_child(refusal), "{refusal:#x}");
    }
}

/// **What a request may be granted is read from its badge** (decision 339): the owner's console
/// holds every passable authority, a child holds its route's pass set, and a badge no route names
/// holds nothing.
///
/// Falsification: replayable `crates/program_table/falsifications/tests.the_pass_ceiling_is_read_from_the_badge.patch`
#[test]
fn the_pass_ceiling_is_read_from_the_badge() {
    use isolated_child::*;
    assert_eq!(pass_ceiling(0, None), ALL_PASSABLE);
    assert_eq!(pass_ceiling(0, Some(0)), ALL_PASSABLE);
    assert_eq!(pass_ceiling(shell_request_badge(3), Some(1)), 1);
    assert_eq!(pass_ceiling(shell_request_badge(3), None), 0);
    assert_eq!(pass_ceiling(shell_status_badge(3), None), 0);
    assert_eq!(
        pass_ceiling(shell_request_badge(3), Some(u64::MAX)),
        ALL_PASSABLE
    );
}

/// **The job pool holds one `std` stage of a pipeline** (nifeos/nife#4773): two `std` regions, or
/// an installer's, are past it, and the answer names the first stage that does not fit and what the
/// pool had left for it. Native stages count 0 here. A stage that takes exactly what the pool has
/// left fits.
#[test]
fn a_pipeline_holds_one_std_stage() {
    let std = STD_REGION_PAGES;
    assert_eq!(first_std_stage_past_job_pool(&[]), None);
    assert_eq!(first_std_stage_past_job_pool(&[0, std, 0]), None);
    assert_eq!(
        first_std_stage_past_job_pool(&[std, 0, std]),
        Some((2, JOB_POOL_PAGES - std))
    );
    let install_region = named_std_region_pages(&Program::Jig.manifest());
    assert_eq!(
        first_std_stage_past_job_pool(&[0, install_region]),
        Some((1, JOB_POOL_PAGES))
    );
    assert_eq!(
        first_std_stage_past_job_pool(&[JOB_POOL_PAGES - std, std]),
        None
    );
    assert_eq!(first_std_stage_past_job_pool(&[JOB_POOL_PAGES]), None);
    assert_eq!(
        first_std_stage_past_job_pool(&[JOB_POOL_PAGES - std, std + 1]),
        Some((1, std))
    );
}

/// **A region word names its child and nothing else does** (nifeos/nife#4774): the label rides in
/// the low half and comes back out, while a status code, the started word, a faulted job and every
/// sentinel near `u64::MAX`, whose high bits include the marker's, read as no region word.
#[test]
fn a_region_word_carries_its_label_and_nothing_else_is_one() {
    use isolated_child::*;
    for label in [0, 1, 7, 0xffff_ffff] {
        assert_eq!(
            shell_child_region_label(shell_child_region_word(label)),
            Some(label)
        );
    }
    assert_eq!(
        shell_child_region_label(shell_child_region_word(0x1_0000_0003)),
        Some(3)
    );
    for word in [
        0,
        SHELL_CHILD_FAILED,
        2,
        SHELL_CHILD_STARTED,
        SPAWN_CHILD_BELOW_ROOT,
        SPAWN_NOT_IN_A_CHILD,
        SPAWN_SYNC_NOT_PASSED,
        spawn_protocol::JOB_FAULTED,
        u64::MAX,
        SHELL_REQUEST_BADGE | 5,
        SHELL_STATUS_BADGE | 5,
    ] {
        assert_eq!(shell_child_region_label(word), None, "{word:#x}");
        assert!(!is_shell_child_answer(shell_child_region_word(
            word & 0xffff_ffff
        )));
    }
}

/// **A `--pass` list names a set of the seven authorities**, one bit each in the order the service
/// checks them, and anything else names none. A list with no `memory=` entry gives the default
/// slice.
#[test]
fn a_pass_list_names_a_set_of_passable_authorities() {
    assert_eq!(pass_list(b"clock").map(|p| p.authorities), Some(1));
    assert_eq!(
        pass_list(b"clock,network").map(|p| p.authorities),
        Some(0b1_0001)
    );
    assert_eq!(
        pass_list(b"sync,clock").map(|p| p.authorities),
        Some(0b100_0001)
    );
    assert_eq!(pass_list(b"clock,clock").map(|p| p.authorities), Some(1));
    assert_eq!(
        pass_list(b"clock").map(|p| p.slice_pages),
        Some(SHELL_CHILD_BUDGET_PAGES)
    );
    let mut all = [0_u8; 128];
    let mut len = 0;
    for (name, _) in PASSABLE {
        if len > 0 {
            all[len] = b',';
            len += 1;
        }
        all[len..len + name.len()].copy_from_slice(name);
        len += name.len();
    }
    assert_eq!(
        pass_list(&all[..len]).map(|p| p.authorities),
        Some(ALL_PASSABLE)
    );
    for bad in [
        &b""[..],
        b",",
        b"clock,",
        b",clock",
        b"clock,,sync",
        b"installer",
        b"job_budget",
        b"console_input",
        b"machine_statistics",
        b"Clock",
        b"clock network",
        b"'clock'",
    ] {
        assert_eq!(pass_list(bad), None, "{bad:?}");
    }
}

/// **A `memory=<pages>` entry sets the child's slice**, in either position and beside any authority,
/// and a size out of bounds or a list that marks it twice names nothing.
#[test]
fn a_pass_list_sets_the_childs_slice() {
    assert_eq!(
        pass_list(b"memory=600"),
        Some(PassList {
            authorities: 0,
            slice_pages: 600
        })
    );
    for list in [&b"clock,memory=600"[..], b"memory=600,clock"] {
        assert_eq!(
            pass_list(list),
            Some(PassList {
                authorities: 1,
                slice_pages: 600
            }),
            "{list:?}"
        );
    }
    assert_eq!(
        pass_list(b"memory=144"),
        Some(PassList {
            authorities: 0,
            slice_pages: 144
        })
    );
    assert_eq!(
        pass_list(b"memory=4294967295"),
        Some(PassList {
            authorities: 0,
            slice_pages: 4294967295
        })
    );
    for bad in [
        &b"memory=143"[..],
        b"memory=105",
        b"memory=0",
        b"memory=4294967296",
        b"memory=99999999999",
        // An entry past 10 digits is refused even when its value is in bounds.
        b"memory=00000000600",
        b"memory=",
        b"memory",
        b"memory=6x0",
        b"memory=+600",
        b"memory=-1",
        b"memory= 600",
        b"memory=600,memory=600",
        b"memory=600,memory=700",
        b"Memory=600",
        b"memory:600",
        b"memory=600,",
    ] {
        assert_eq!(pass_list(bad), None, "{bad:?}");
    }
}

/// **A slice is in bounds and the size of its region** (nifeos/nife#4784, fork 2 A): the service
/// accepts a size from the least slice to `u32::MAX`, and only when the delegated region is exactly
/// that size.
#[test]
fn a_slice_is_in_bounds_and_the_size_of_its_region() {
    for (count, size) in [
        (448, 448),
        (144, 144),
        (u64::from(u32::MAX), u64::from(u32::MAX)),
    ] {
        assert!(is_isolated_child_slice(count, size), "{count}");
    }
    for (count, size) in [
        (143, 143),
        (448, 447),
        (448, 449),
        (0, 0),
        (u64::from(u32::MAX) + 1, u64::from(u32::MAX) + 1),
    ] {
        assert!(!is_isolated_child_slice(count, size), "({count}, {size})");
    }
}

/// **Each refusal word has one bit**, the entry's own, and the words for what no child can be
/// passed have none.
#[test]
fn each_refusal_has_the_bit_of_its_entry() {
    for (i, (_, refusal)) in PASSABLE.iter().enumerate() {
        assert_eq!(pass_bit(*refusal), 1 << i);
        assert!(is_not_passed(*refusal));
        for (_, other) in &PASSABLE[..i] {
            assert_ne!(refusal, other);
        }
    }
    assert_eq!(pass_bit(SPAWN_CHILD_BELOW_ROOT), 0);
    assert_eq!(pass_bit(SPAWN_NOT_IN_A_CHILD), 0);
    assert_eq!(pass_bit(SPAWN_INSTALLER_NOT_IN_A_CHILD), 0);
    assert_eq!(pass_bit(SPAWN_CATALOG_NOT_IN_A_CHILD), 0);
    assert_eq!(pass_bit(SPAWN_INDEX_STORE_NOT_IN_A_CHILD), 0);
    assert_eq!(pass_bit(SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD), 0);
}

/// **The refusal that teaches the names lists every one of them**, so a name added to `PASSABLE`
/// without the sentence is caught here. It names the one entry that is not an authority too, and the
/// least slice it takes, so the figure in the sentence follows the constant.
#[test]
fn the_malformed_sentence_names_every_passable_authority() {
    let sentence = grant_plan::Error::IsolateMalformed.message();
    for (name, _) in PASSABLE {
        let name = core::str::from_utf8(name).expect("names are ascii");
        assert!(
            sentence.contains(name),
            "{name} is missing from: {sentence}"
        );
    }
    assert!(sentence.contains("memory=<pages>"), "{sentence}");
    assert!(
        sentence.contains(&format!("{SHELL_CHILD_MINIMUM_PAGES} pages or more")),
        "{sentence}"
    );
}
