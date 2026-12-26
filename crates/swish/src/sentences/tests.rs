//! Tests of the fixed sentences, `help`, and the outcome of a spawn.

use grant_plan::navigation::DirectoryPath;

use super::*;
use crate::test_support::{endowment, shown, spec_of};

/// **A vouch's answer names what is live afterwards** (DECISIONS §221), and a refusal says
/// nothing changed in words distinct from a success. `script/swish-check` asserts the first.
#[test]
fn a_vouch_answer_says_what_is_live() {
    use spawn_protocol::ActivationStatus as S;
    assert_eq!(
        shown(|o| write_vouch(S::Done, 3, o)),
        "  vouched; generation 3 is live\n"
    );
    assert_eq!(
        shown(|o| write_vouch(S::NotExecutable, 0, o)),
        "  refused: those bytes are not a program this machine runs; nothing is installed\n"
    );
    assert_eq!(
        shown(|o| write_vouch(S::StoreFailed, 2, o)),
        "  could not write the installed programs; generation 2 is live\n"
    );
    assert_eq!(
        shown(|o| write_vouch(S::TooLarge, 2, o)),
        "  refused: that file is larger than this system takes; generation 2 is live\n"
    );
    assert_eq!(
        shown(|o| write_vouch(S::NoMemory, 0, o)),
        "  this shell could not lend the progenitor room for its copy; nothing is installed\n"
    );
    // An isolated child's vouch is answered `NotServedHere` with nothing read, so its sentence
    // names no generation (milestone 52 (subshells without `fork`)).
    assert_eq!(
        shown(|o| write_vouch(S::NotServedHere, 0, o)),
        "  refused: an isolated child cannot vouch; only the owner's console edits the installed programs\n"
    );
}

#[test]
fn pwd_prints_the_position_relative_to_this_shells_own_root() {
    // The leading slash is this shell's root, not the system's. A shell holding one directory
    // capability has no name for anything above it, so `/` at depth zero is the honest answer
    // rather than a borrowed one, and `pwd` is the only place a user sees it.
    assert_eq!(shown(|o| write_pwd(&ShellHoldings::default(), o)), "  /\n");

    let mut working_directory = DirectoryPath::root();
    assert!(working_directory.descend(b"docs").is_ok());
    assert!(working_directory.descend(b"drafts").is_ok());
    let holdings = {
        let mut h = ShellHoldings::with_directory();
        h.set_working_directory(working_directory);
        h
    };
    assert_eq!(shown(|o| write_pwd(&holdings, o)), "  /docs/drafts\n");
}

#[test]
fn an_unresolvable_name_is_repeated_back_and_a_flag_only_line_is_not() {
    let named = shown(|o| write_refusal(&spec_of(b"cat 7"), Error::NoSuchProgram, o));
    assert!(named.starts_with("  cat: "), "{named}");

    // `--mem 16` names no program, and "  : the named program does not exist" would be worse
    // than the bare sentence.
    let flags_only = shown(|o| write_refusal(&spec_of(b"--mem 16"), Error::NoSuchProgram, o));
    assert!(!flags_only.contains(": "), "{flags_only}");
    assert!(flags_only.ends_with('\n'));
}

#[test]
fn a_refusal_about_a_real_program_uses_the_canonical_name() {
    // The name the manifest carries, not the bytes typed, because the manifest is what refused.
    let missing = Error::ProgramArgumentRequired;
    let s = shown(|o| write_refusal(&spec_of(b"least_authority_demo"), missing, o));
    assert!(s.starts_with("  least_authority_demo: "), "{s}");
    // Nothing to prefix when the program did not resolve, whatever the refusal.
    let s = shown(|o| write_refusal(&spec_of(b"nope x"), Error::FileForbidden, o));
    assert!(!s.contains("nope"), "{s}");
}

#[test]
fn a_spawn_that_failed_says_so_whatever_the_program_was() {
    // The sentinel is checked before the program is looked at, which matters: `least_authority_demo`'s arm
    // would otherwise report that a process computed `u64::MAX`.
    for prog in [
        Program::LeastAuthorityDemo,
        Program::MemoryGrantDepleter,
        Program::Date,
    ] {
        let s = shown(|o| write_outcome(prog, &endowment(prog), spawn_protocol::SPAWN_FAILED, o));
        assert!(s.contains("could not spawn"), "{prog:?}: {s}");
    }
}

/// A program the image was built without is named as that, not as the job pool running dry: the
/// sentence an image without `jig` answered `jig` with sent a person after the wrong cause.
#[test]
fn a_program_missing_from_the_image_is_not_reported_as_out_of_memory() {
    let s = shown(|o| {
        write_outcome(
            Program::Date,
            &endowment(Program::Date),
            spawn_protocol::SPAWN_NOT_IN_IMAGE,
            o,
        );
    });
    assert_eq!(
        s,
        "  could not spawn (this image was built without that program)\n"
    );
    assert_eq!(
        spawn_failure_sentence(spawn_protocol::SPAWN_FAILED),
        b"  could not spawn (the progenitor is out of memory)\n"
    );
}

/// **An image too large to build, and one the held region could not hold, read as refusals of
/// their own** (the image-bound ruling of 2026-12-09 UTC) through every drain, rather than as a
/// program's answer.
#[test]
fn too_large_and_no_memory_are_spawns_not_built() {
    let program = Program::LeastAuthorityDemo;
    for (answer, said) in [
        (
            spawn_protocol::SPAWN_TOO_LARGE,
            "  could not spawn (that program is larger than this system builds)\n",
        ),
        (
            spawn_protocol::SPAWN_NO_MEMORY,
            "  could not spawn (the region this shell held for it is too small)\n",
        ),
    ] {
        assert!(was_not_spawned(answer));
        assert_eq!(
            shown(|o| write_outcome(program, &endowment(program), answer, o)),
            said
        );
    }
    assert!(!was_not_spawned(spawn_protocol::SPAWN_UNVOUCHED));
    assert!(!was_not_spawned(49));
}

/// **A child's refused job names the authority not passed to it** (milestone 52 (subshells without
/// `fork`), ruled 2026-12-12 (UTC)): each word is a spawn that was not built, with its own
/// sentence.
#[test]
fn a_refusal_in_a_child_names_what_was_not_passed() {
    let program = Program::LeastAuthorityDemo;
    for (answer, what) in [
        (spawn_protocol::SPAWN_CLOCK_NOT_PASSED, "clock"),
        (
            spawn_protocol::SPAWN_DOMAIN_NOT_PASSED,
            "supervision domain",
        ),
        (
            spawn_protocol::SPAWN_CONFIGURATION_NOT_PASSED,
            "configuration",
        ),
        (spawn_protocol::SPAWN_ENTROPY_NOT_PASSED, "entropy"),
        (spawn_protocol::SPAWN_NETWORK_NOT_PASSED, "network"),
        (spawn_protocol::SPAWN_REBOOT_NOT_PASSED, "reboot"),
        (spawn_protocol::SPAWN_SYNC_NOT_PASSED, "sync"),
    ] {
        assert!(was_not_spawned(answer));
        assert_eq!(
            shown(|o| write_outcome(program, &endowment(program), answer, o)),
            std::format!("  could not spawn ({what} not passed to this child)\n")
        );
    }
}

/// **A child's other refusals are spawns not built too** (milestone 52 (subshells without
/// `fork`)): a directory grant below the namespace root, a request for the console's keyboard or a
/// graphical session, the installer, the package catalog, the index store and the activation
/// directory each read as the progenitor's refusal, with the sentence that names it, at every
/// drain.
#[test]
fn the_child_refusals_are_spawns_not_built() {
    let program = Program::LeastAuthorityDemo;
    for (answer, said) in [
        (
            spawn_protocol::SPAWN_CHILD_BELOW_ROOT,
            "  could not spawn (an isolated child below the namespace root cannot grant a directory)\n",
        ),
        (
            spawn_protocol::SPAWN_NOT_IN_A_CHILD,
            "  could not spawn (an isolated child is not given the console's keyboard or a graphical session)\n",
        ),
        (
            spawn_protocol::SPAWN_INSTALLER_NOT_IN_A_CHILD,
            "  could not spawn (an isolated child is not given the installer)\n",
        ),
        (
            spawn_protocol::SPAWN_CATALOG_NOT_IN_A_CHILD,
            "  could not spawn (an isolated child is not given the package catalog)\n",
        ),
        (
            spawn_protocol::SPAWN_INDEX_STORE_NOT_IN_A_CHILD,
            "  could not spawn (an isolated child is not given the index store)\n",
        ),
        (
            spawn_protocol::SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD,
            "  could not spawn (an isolated child is not given the activation directory)\n",
        ),
    ] {
        assert!(was_not_spawned(answer));
        assert_eq!(
            shown(|o| write_outcome(program, &endowment(program), answer, o)),
            said
        );
    }
    assert!(!was_not_spawned(spawn_protocol::SHELL_CHILD_STARTED));
}

/// **A job too large for an isolated child, and a pipeline the job pool cannot hold, are refused
/// with the program named and the two numbers** (nifeos/nife#4773).
#[test]
fn a_job_that_does_not_fit_is_refused_by_name() {
    assert_eq!(
        shown(|o| write_too_large_for_child(b"jig", 2432, 402, o)),
        "  refused: jig needs 2432 pages and an isolated child has 402 for a job; nothing was run\n"
    );
    assert_eq!(
        shown(|o| write_too_large_for_child(b"jig", 2432, 554, o)),
        "  refused: jig needs 2432 pages and an isolated child has 554 for a job; nothing was run\n"
    );
    assert_eq!(
        shown(|o| write_past_job_pool(b"mdr", 384, 360, o)),
        "  refused: mdr needs 384 pages for its std region and the job pool has 360 left for this line; nothing was run\n"
    );
}

/// **A pipeline line too large for an isolated child is refused by its page counts, and names no
/// program; a job too large for one keeps its own sentence** (nifeos/nife#4773).
#[test]
fn a_line_that_does_not_fit_is_refused_by_its_page_counts() {
    assert_eq!(
        shown(|o| write_line_too_large_for_child(452, 402, o)),
        "  refused: this line's stages need 452 pages and an isolated child has 402 for a line; nothing was run\n"
    );
    assert_eq!(
        shown(|o| write_line_too_large_for_child(554, 402, o)),
        "  refused: this line's stages need 554 pages and an isolated child has 402 for a line; nothing was run\n"
    );
    assert_eq!(
        shown(|o| write_too_large_for_child(b"jig", 2432, 402, o)),
        "  refused: jig needs 2432 pages and an isolated child has 402 for a job; nothing was run\n"
    );
}

/// **A region refused at the ceiling names the ceiling, the pages left and the pages asked**
/// (fork 6 A). `script/swish-check` shows it on a real transcript.
#[test]
fn a_region_refused_at_the_ceiling_names_the_pages_left_and_asked() {
    assert_eq!(
        shown(|o| write_at_ceiling(120, 384, o)),
        "  this session is at its memory ceiling: 120 pages left, 384 asked\n"
    );
}

#[test]
fn the_two_programs_that_answer_with_a_number_report_it_in_their_own_terms() {
    let mut e = endowment(Program::LeastAuthorityDemo);
    e.program_argument = 7;
    assert_eq!(
        shown(|o| write_outcome(Program::LeastAuthorityDemo, &e, 49, o)),
        "  a process at EL0 computed 7*7 = 49\n"
    );

    let mut e = endowment(Program::MemoryGrantDepleter);
    e.memory_grant_pages = 16;
    let s = shown(|o| write_outcome(Program::MemoryGrantDepleter, &e, 14, o));
    // Both numbers, because the gap between them is the page tables the grant paid for, and a
    // reader who sees only one of them cannot tell that the grant was honored.
    assert!(s.contains("mapped 14 pages"), "{s}");
    assert!(s.contains("16-page budget"), "{s}");
}

#[test]
fn a_program_that_reports_elsewhere_prints_nothing_here() {
    // Text-answering and supervised programs are drained by other readers. A line printed here
    // would be a second, empty report for the same run.
    for prog in [
        Program::Date,
        Program::Wc,
        Program::Rm,
        Program::InterruptHeeder,
        Program::InterruptIgnorer,
    ] {
        assert_eq!(shown(|o| write_outcome(prog, &endowment(prog), 0, o)), "");
    }
}

/// **A program that answers in a register gets a sentence here, or the answer is lost**
/// (milestone 150). [`write_outcome`]'s match ends in a wildcard, because byte-stream programs
/// have nothing to render there; this is what keeps that wildcard from swallowing the one case
/// where it would be wrong. A new `OutputDeclaration::Words` program with no arm prints nothing at the
/// prompt, which is the silence this fails on.
#[test]
fn every_program_that_answers_in_words_renders_its_answer() {
    let mut checked = 0;
    for &p in Program::ALL {
        if p.manifest().output != OutputDeclaration::Words {
            continue;
        }
        let s = shown(|o| write_outcome(p, &endowment(p), 441, o));
        assert!(
            s.contains("441"),
            "{} answers in a register and write_outcome has no arm to print it:\n{s:?}",
            p.name()
        );
        checked += 1;
    }
    assert!(checked > 0, "a sweep over nothing proves nothing");
}

#[test]
fn help_names_every_verb_the_parser_accepts() {
    // The drift this catches is the cheap one to introduce and the expensive one to notice: a
    // builtin added to the parser and not to the help, which is then a feature nobody at the
    // prompt can find.
    let text = shown(write_help);
    for verb in [
        "help", "echo", "caps", "time", "xargs", "cd", "pwd", "ls", "mkdir", "touch", "bind",
    ] {
        assert!(text.contains(verb), "help does not mention {verb}");
        // And it really is a verb this shell answers, rather than a word in a sentence.
        assert!(
            !matches!(grant_plan::parse(verb.as_bytes()), CommandLine::Run(_)),
            "{verb} is not a builtin any more; the help is stale"
        );
    }
    for op in ["a | b", "a > name", "a >> name", "a < name", "a 2> name"] {
        assert!(text.contains(op), "help does not mention {op}");
    }
}

/// An interface refusal names the interface, the bytes' version and the system's as
/// breaking.additions, so a person reads which interface and which side is older instead of being
/// sent to the manifest.
#[test]
fn an_interface_refusal_names_the_interface_and_both_versions() {
    assert_eq!(
        shown(|o| write_interface_not_served(0x4_0001_0000, 0x0002_0001, o)),
        "  refused: built for interface 4 at 1.0, this system serves 2.1\n"
    );
}

/// An interface the system does not serve at all is named with the bytes' version of it.
#[test]
fn an_unknown_interface_names_the_interface_and_the_declared_version() {
    assert_eq!(
        shown(|o| write_interface_unknown(27, 0x0001_0002, o)),
        "  refused: built for interface 27 at 1.2, which this system does not serve\n"
    );
}

/// Bytes with no interface declared get a sentence that names the kernel's version alone, so the
/// person is not told of a version the bytes never stated.
#[test]
fn an_undeclared_interface_names_the_kernels_version() {
    assert_eq!(
        shown(|o| write_interface_undeclared(0x0002_0000, o)),
        "  refused: declares no interface; this kernel serves 2.0\n"
    );
}
