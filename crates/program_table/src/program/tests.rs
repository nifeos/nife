//! Tests of the program table: its wire ids, its names, the `const` checks that guard it, and
//! properties every row's manifest must keep.

use super::*;
use crate::*;

/// **The wire ids already shipped, pinned** (milestone 150, written before the bookkeeping was
/// generated so that the generation had something to be wrong against).
///
/// [`Program::id`] is a thing two programs agree on: the shell sends it and the progenitor decodes
/// it, so a renumbering is a flag day rather than a refactor. Two rules, both checked per row:
/// **a name keeps its id** while it exists, and **an id is never reused** by another name once
/// its program is gone. Removing a program therefore leaves this table alone and its id a hole;
/// a program added later needs no row here, because its id is a literal in its own declaration
/// and a change to that literal is visible in review. Rows are only ever appended.
#[test]
fn the_wire_ids_already_shipped_never_move() {
    const SHIPPED: [(&str, u64); 26] = [
        ("least_authority_demo", 0),
        ("memory_grant_depleter", 1),
        ("interrupt_heeder", 2),
        ("interrupt_ignorer", 3),
        ("date", 4),
        ("rm", 5),
        ("wc", 6),
        ("mdr", 7),
        ("ps", 8),
        ("pgrep", 9),
        ("uptime", 10),
        ("printenv", 11),
        ("uuid", 12),
        ("top", 13),
        ("network_echo_client", 14),
        ("unreachable_network_witness", 15),
        ("free", 17),
        ("vmstat", 18),
        ("slabtop", 19),
        ("reboot", 21),
        ("jig", 22),
        ("job_sleeper", 23),
        ("null_system_call", 24),
        ("sink_producer", 25),
        ("sink_consumer", 26),
        ("map_el0", 27),
    ];
    for (name, id) in SHIPPED {
        match Program::from_name(name.as_bytes()) {
            Some(p) => assert_eq!(p.id(), id, "`{name}` was renumbered from {id}"),
            None => {
                if let Some(other) = Program::from_id(id) {
                    panic!(
                        "wire id {id} belonged to `{name}` and is now reused by `{}`",
                        other.name()
                    );
                }
            }
        }
    }
}

/// **A `std` program declares only what the progenitor can place in the std layout** (milestone
/// 595 (provisional)), whose slots `std_runtime_contract` fixes: no file (no std slot carries
/// one), no `--mem` (slot 0 is the heap, and the progenitor's), no process domain (native
/// `DOMAIN_SLOT`, 7, is the std configuration page), no job frame, and one output byte stream
/// (native `DIAGNOSTICS_SLOT`, 8, is the std argv page). The network and an input stream it may
/// hold, at the std layout's own slots. The shell would plan any of the refused ones and the
/// progenitor would silently not deliver it, so a manifest declaring one fails here first.
#[test]
fn a_std_program_declares_only_what_the_std_layout_can_hold() {
    let mut std_programs = 0;
    for &p in Program::ALL {
        let m = p.manifest();
        if m.startup != StartupContract::Std {
            continue;
        }
        std_programs += 1;
        let name = p.name();
        assert_eq!(
            m.file,
            FileGrantDeclaration::Forbidden,
            "{name}: no std slot carries a file"
        );
        assert_eq!(
            m.memory_grant,
            MemoryGrantDeclaration::Forbidden,
            "{name}: slot 0 is the heap"
        );
        assert!(
            !m.domain,
            "{name}: DOMAIN_SLOT is the config page's in the std layout"
        );
        assert!(!m.interruptible, "{name}: no std slot carries a job frame");
        assert_eq!(
            m.output,
            OutputDeclaration::Bytes,
            "{name}: std's output is one byte stream"
        );
    }
    assert!(std_programs > 0, "a sweep over nothing proves nothing");
}

/// **No manifest declares both a file and an input** (milestone 150). Both take a bare name on
/// the command line, so a program declaring both would leave the parser two indistinguishable
/// positions and nothing but order to tell them apart; `plan_against_with_streams`'s input operand
/// relies on the combination never occurring. An argument together with an input is a different
/// case and is allowed (milestone 498 (whether a program may take an argument and an input
/// stream)).
#[test]
fn no_program_declares_both_a_file_and_an_input() {
    for &p in Program::ALL {
        let m = p.manifest();
        assert!(
            !(matches!(m.file, FileGrantDeclaration::Required { .. })
                && matches!(m.input, InputDeclaration::Required { .. })),
            "{} declares a file and an input, and the command line cannot tell them apart",
            p.name()
        );
    }
}

/// **Every program round trips through its id and its name, and every other id is a hole.**
///
/// The id, the name and [`PROGRAM_COUNT`] are generated from one declaration (`programs!`), so
/// this states the contract the progenitor relies on: it sizes its table by [`PROGRAM_COUNT`] and
/// indexes it by id, so every declared id must fit, and an id nothing declares must decode to
/// `None` rather than to a neighbor.
#[test]
fn prog_id_round_trips() {
    assert!(
        !Program::ALL.is_empty(),
        "a sweep over nothing proves nothing"
    );
    assert_eq!(PROGRAM_COUNT, 32);
    for &p in Program::ALL {
        assert!(
            (p.id() as usize) < PROGRAM_COUNT,
            "{p:?}'s id {} does not fit the progenitor's table of {PROGRAM_COUNT}",
            p.id()
        );
        assert_eq!(Program::from_id(p.id()), Some(p));
        assert_eq!(Program::from_name(p.name().as_bytes()), Some(p));
    }
    for id in 0..PROGRAM_COUNT as u64 + 8 {
        if let Some(p) = Program::from_id(id) {
            assert!(Program::ALL.contains(&p));
            assert_eq!(
                p.id(),
                id,
                "{p:?} does not answer to the id it decoded from"
            );
        }
    }
    assert_eq!(Program::from_id(PROGRAM_COUNT as u64), None);
    assert_eq!(Program::from_name(b"no_such_program"), None);
}

// ---- survivor triage of the 2026-10-03 census ---------------------------------------------

/// The const-evaluated checks the program table leans on, run on the cases they exist to refuse.
#[test]
fn duplicate_ids_and_names_are_found_wherever_they_sit() {
    assert!(all_distinct_ids(&[]) && all_distinct_ids(&[7]) && all_distinct_ids(&[1, 2, 3]));
    assert!(!all_distinct_ids(&[1, 1]));
    assert!(!all_distinct_ids(&[1, 2, 1]));
    assert!(!all_distinct_ids(&[1, 2, 3, 3]));
    assert!(all_distinct_names(&["a", "b", "ab"]));
    assert!(!all_distinct_names(&["a", "a"]));
    assert!(!all_distinct_names(&["a", "b", "a"]));
    assert!(!all_distinct_names(&["a", "b", "c", "c"]));
}

#[test]
fn same_bytes_is_equality_of_length_and_every_byte() {
    assert!(same_bytes(b"", b""));
    assert!(same_bytes(b"ab", b"ab"));
    assert!(!same_bytes(b"ab", b"ac"));
    assert!(!same_bytes(b"ab", b"abc"));
    assert!(!same_bytes(b"abc", b"ab"));
    assert!(!same_bytes(b"ba", b"aa"));
}

/// **`jig` resolves names in the root zone and no other program resolves any** (milestone 892 (a
/// std program at the prompt holds the network and a resolver), calef's ruling Q5 on #1884). The
/// table is the whole of who may resolve, since an installed manifest cannot carry a zone.
#[test]
fn only_jig_has_a_resolver_zone_and_it_is_the_root() {
    for &p in Program::ALL {
        let expected = if p == Program::Jig { Some("") } else { None };
        assert_eq!(p.resolver_zone(), expected, "{}", p.name());
    }
}

#[test]
fn map_el0_declares_the_budget_the_bench_contract_measured() {
    // The manifest cannot depend on the contract crate, so this holds the two numbers together.
    let MemoryGrantDeclaration::Required {
        minimum_pages: minimum,
        maximum_pages: maximum,
    } = Program::MapEl0.manifest().memory_grant
    else {
        panic!("map_el0 must require a memory grant");
    };
    assert_eq!(minimum, primitive_benchmark_contract::MAP_BUDGET_PAGES);
    assert!(maximum >= minimum);
}

/// Every manifest the tree compiles in has a spelling in the capability manifest note, and reads
/// back as itself. A program added to `Program` with a manifest the note's layout cannot carry
/// fails here rather than in a build that tries to carry it.
#[test]
fn every_compiled_in_manifest_round_trips() {
    use moho_abi::capability_manifest_note::{decode, encode};
    for p in Program::ALL {
        let m = p.manifest();
        // The manifests with no note, by design: see `encode`.
        if m.reboot
            || m.sync
            || m.installer
            || m.catalog
            || m.index_store != IndexStoreDeclaration::Forbidden
            || m.activation_directory
        {
            continue;
        }
        assert_eq!(decode(&encode(&m)), Ok(m), "{}", p.name());
    }
    let m = UNVOUCHED_MANIFEST;
    assert_eq!(decode(&encode(&m)), Ok(m));
    // Each word grant a program that hears words may declare.
    for g in [WordGrant::ReadOnly, WordGrant::ReadWrite, WordGrant::Create] {
        let m = Manifest {
            program_argument: ProgramArgumentDeclaration::Words(g),
            ..UNVOUCHED_STD_MANIFEST
        };
        assert_eq!(decode(&encode(&m)), Ok(m), "{g:?}");
    }
}

/// **A program that hears words places no positional grant** (milestone 205, DECISIONS §170).
/// Its words carry no authority and all of them go to its argv, so a positional file,
/// directory or input slot would have nothing left to fill, and an option letter the shell
/// validated would be one the program never sees. Only `std` reads an argv.
#[test]
fn a_program_that_hears_words_places_no_positional_grant() {
    let mut hearing = 0;
    for &p in Program::ALL {
        let m = p.manifest();
        if !m.program_argument.hears_words() {
            continue;
        }
        hearing += 1;
        let name = p.name();
        assert_eq!(
            m.startup,
            StartupContract::Std,
            "{name}: only std reads an argv"
        );
        assert_eq!(m.file, FileGrantDeclaration::Forbidden, "{name}");
        assert_eq!(m.directory, DirectoryGrantDeclaration::Forbidden, "{name}");
        assert_eq!(m.input, InputDeclaration::Forbidden, "{name}");
        assert!(
            m.short_options.letters().is_empty(),
            "{name}: its options are its own"
        );
    }
    assert!(hearing > 0, "a sweep over nothing proves nothing");
}

/// **No builtin is also a program**, so Tab never offers a word that would run something else:
/// `grant_plan::parse` matches [`grant_plan::BUILTINS`] before a name reaches this table, and a
/// row of a builtin's name could never be run. `jig` and `rm` are rows; `package` is neither.
#[test]
fn no_builtin_is_also_a_program() {
    for &b in grant_plan::BUILTINS {
        assert!(Program::from_name(b).is_none(), "{:?} is also a program", b);
    }
    assert_eq!(Program::from_name(b"jig"), Some(Program::Jig));
    assert_eq!(Program::from_name(b"rm"), Some(Program::Rm));
    assert_eq!(Program::from_name(b"package"), None);
}

/// **`date` declares its second stream at [`DIAGNOSTICS_SLOT`]**, and the programs that write
/// only one stream declare none, so they never need the slot.
#[test]
fn date_declares_the_diagnostics_slot_and_single_stream_programs_none() {
    assert_eq!(
        Program::Date.manifest().output.diagnostics_slot(),
        Some(DIAGNOSTICS_SLOT)
    );
    for p in [
        Program::LeastAuthorityDemo,
        Program::MemoryGrantDepleter,
        Program::InterruptHeeder,
        Program::InterruptIgnorer,
        Program::Rm,
        Program::Wc,
    ] {
        assert_eq!(p.manifest().output.diagnostics_slot(), None, "{p:?}");
    }
}

/// **`faulting_diagnostic` declares its second stream at [`DIAGNOSTICS_SLOT`]** and reads no
/// input, so the `--fault-relay` probe can drive it as a declaring pipeline stage.
#[test]
fn faulting_diagnostic_declares_the_diagnostics_slot_and_no_input() {
    assert_eq!(
        Program::FaultingDiagnostic
            .manifest()
            .output
            .diagnostics_slot(),
        Some(DIAGNOSTICS_SLOT)
    );
    assert_eq!(
        Program::FaultingDiagnostic.manifest().input,
        InputDeclaration::Forbidden
    );
}

/// **`feed_relay` declares its second stream at [`DIAGNOSTICS_SLOT`] and a required input**,
/// with no argument, memory, file or directory, so the shell can spawn it around a fed head.
#[test]
fn feed_relay_declares_the_diagnostics_slot_and_required_input() {
    let m = Program::FeedRelay.manifest();
    assert_eq!(m.output, OutputDeclaration::BytesAndDiagnostics);
    assert_eq!(m.output.diagnostics_slot(), Some(DIAGNOSTICS_SLOT));
    assert_eq!(
        m.input,
        InputDeclaration::Required {
            writes_while_reading: false
        }
    );
    assert!(m.reports);
    assert_eq!(m.startup, StartupContract::Native);
    assert_eq!(m.program_argument, ProgramArgumentDeclaration::Forbidden);
    assert_eq!(m.memory_grant, MemoryGrantDeclaration::Forbidden);
    assert_eq!(m.file, FileGrantDeclaration::Forbidden);
    assert_eq!(m.directory, DirectoryGrantDeclaration::Forbidden);
}

/// **`faulting_reader` declares a required input and one byte stream**, with no argument, memory,
/// file or directory, so `--fault-relay` can drive it as a fed head stage.
#[test]
fn faulting_reader_declares_bytes_and_required_input() {
    let m = Program::FaultingReader.manifest();
    assert_eq!(m.output, OutputDeclaration::Bytes);
    assert_eq!(
        m.input,
        InputDeclaration::Required {
            writes_while_reading: false
        }
    );
    assert!(m.reports);
    assert_eq!(m.startup, StartupContract::Native);
    assert_eq!(m.program_argument, ProgramArgumentDeclaration::Forbidden);
    assert_eq!(m.memory_grant, MemoryGrantDeclaration::Forbidden);
    assert_eq!(m.file, FileGrantDeclaration::Forbidden);
    assert_eq!(m.directory, DirectoryGrantDeclaration::Forbidden);
}

/// **The fast demonstrations take no interrupt**: they finish in one step, so the shell waits
/// for them with no `^C` tier.
#[test]
fn the_fast_demonstrations_take_no_interrupt() {
    assert!(!Program::LeastAuthorityDemo.manifest().interruptible);
    assert!(!Program::MemoryGrantDepleter.manifest().interruptible);
}

#[test]
fn every_program_counts_as_well_formed_and_an_empty_list_counts_none() {
    assert_eq!(
        manifests::well_formed_count(Program::ALL),
        Program::ALL.len()
    );
    assert_eq!(manifests::well_formed_count(&Program::ALL[..1]), 1);
    assert_eq!(manifests::well_formed_count(&[]), 0);
}
