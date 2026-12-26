//! Tests of reading a transcript two writers shuffled: the boot claim and `free`'s row.

use super::*;

#[test]
fn the_job_pool_check_reads_free_as_ci_printed_it() {
    // Run 37110045386's riscv64 transcript, verbatim: two stranded regions beside `free`'s own.
    // The figure was the progenitor's pool then; the console session's arena carries the shell's
    // held regions and static pages now.
    let leaked = "$ free\n                total        used        free\n\
                  Mem:        262144       84292      177852\n\
                  Yours:        2688         960        1728\n";
    assert_eq!(super::yours_used_kibibytes(leaked), Some(960));
    assert!(super::yours_used_kibibytes(leaked).unwrap() > super::YOURS_CEILING_KIBIBYTES);
    // The same line after the fix, measured locally on aarch64 on 2026-10-27 (UTC): the shell's
    // static pages and `free` alone.
    let whole = "Yours:        7296         268        7028\n";
    assert!(super::yours_used_kibibytes(whole).unwrap() <= super::YOURS_CEILING_KIBIBYTES);
    assert_eq!(super::yours_used_kibibytes("no such row\n"), None);
}

/// **The transcript milestone 230's first CI step produced**, copied out of run 33702132439
/// rather than reconstructed, because the exact shape of the shuffle is the whole point.
///
/// Two writers on one UART with nothing arbitrating: the kernel's user-fault printer and the
/// userspace `console` server. `progenitor: construction budget dropped...` is spliced through the
/// kernel's register line one and two characters at a time. Every byte of both is present and
/// in order.
const INTERLEAVED_CI_TRANSCRIPT: &str = "\
  user thread 17 killed: scause 0x3 (code 3)
pc 0x0000000000406aa0   stval 0x000000000i0406aa0   usern sp 0x0000000000500da0
it:   cthe kernel is fine.
onstruction budget dropped; retype answers NoSuchSlot
progenitor: every program measured against the archive table

nife capability shell. naming a resource in a command IS granting it.
";

/// **The shuffle that defeated the second attempt**, from run 33707574930, the same code that
/// had passed run 33705237435 half an hour earlier. Evidence that the severity is
/// nondeterministic: `construction budget dropped` survives here only as a longest run of
/// `const`, and the kernel's own `the kernel is fine.` is destroyed in the same breath, which is
/// what left a tolerance keyed on the kernel's signature with nothing to key on. Dropping that
/// signature is what lets this one read again; the signature was never the safety, the ordering
/// in [`boot_claim`] is.
const SHREDDED_CI_TRANSCRIPT: &str = "\
  user thread 17 killed: scause 0x3 (code 3)
pc 0x0000000000406aa0   stval 0x0000000000406aa0   user sp 0x0000000000500da0
  the kernel iis fnit: constiner.
uction budget dropped; retype answers NoSuchSlot
progenitor: every program measured against the archive table

nife capability shell. naming a resource in a command IS granting it.
";

/// A clean boot reads exactly; a mildly shuffled one still reads, and says what it stepped over.
#[test]
fn a_claim_survives_being_interleaved_with_another_writer() {
    let clean = "progenitor: construction budget dropped; retype answers NoSuchSlot\n";
    assert!(matches!(
        boot_claim(
            clean,
            "construction budget dropped; retype answers NoSuchSlot",
            "construction budget NOT dropped"
        ),
        BootClaim::Affirmed(None)
    ));
    assert!(matches!(
        boot_claim(
            INTERLEAVED_CI_TRANSCRIPT,
            "construction budget dropped; retype answers NoSuchSlot",
            "construction budget NOT dropped"
        ),
        BootClaim::Affirmed(Some(_))
    ));
}

/// The run that failed CI reads again, and the fix is a deletion rather than an addition.
#[test]
fn the_shuffle_that_failed_ci_reads_again() {
    assert!(matches!(
        boot_claim(
            SHREDDED_CI_TRANSCRIPT,
            "construction budget dropped; retype answers NoSuchSlot",
            "construction budget NOT dropped"
        ),
        BootClaim::Affirmed(Some(_))
    ));
}

/// **The one that matters: a shuffle too severe to read is not a failure.** What passes is not
/// a cleverer match: neither sentence is readable AND the kernel was demonstrably writing during
/// the boot, the only condition under which a line can go missing without the progenitor going
/// quiet. Synthetic, and said so: no CI run has produced a shuffle this bad, and nothing rules one
/// out. Every character of the marker is present and in order, spread through far more foreign
/// text than one fault report accounts for.
#[test]
fn a_shuffle_too_severe_to_read_is_reported_rather_than_failed() {
    let mut shredded = String::from("  user thread 17 killed: scause 0x3 (code 3)\n");
    for c in "construction budget dropped; retype answers NoSuchSlot".chars() {
        shredded.push(c);
        shredded.push_str("    pc 0x0000000000406aa0   stval 0x0000000000406aa0\n");
    }
    shredded.push_str("\nnife capability shell. naming a resource in a command IS granting it.\n");
    let BootClaim::Unreadable { longest_run } = boot_claim(
        &shredded,
        "construction budget dropped; retype answers NoSuchSlot",
        "construction budget NOT dropped",
    ) else {
        panic!("a transcript this badly shuffled cannot be read and must not be failed");
    };
    // "co", from `code 3` in the fault line rather than from the progenitor: with the marker spread this
    // thin, the longest surviving run of it is noise. Which is the fact worth reporting.
    assert!(
        longest_run.len() <= 3,
        "the longest surviving run is reported so a reader can judge the damage, got \
         {longest_run:?}"
    );
}

/// **The teeth.** The progenitor printing the failing answer is the thing this check exists to catch, and
/// it survives every amount of shuffling elsewhere in the transcript, because the search for it
/// is exact and interleaving can destroy a string but never create one.
#[test]
fn the_progenitor_reporting_the_failing_answer_is_a_failure_however_shuffled_the_rest_is() {
    let denied = format!(
        "{}progenitor: construction budget NOT dropped; it can still build\n",
        SHREDDED_CI_TRANSCRIPT
    );
    assert!(matches!(
        boot_claim(
            &denied,
            "construction budget dropped; retype answers NoSuchSlot",
            "construction budget NOT dropped"
        ),
        BootClaim::Denied
    ));
}

/// **And the vacuity guard.** A boot where the progenitor simply stopped reporting, with nothing else
/// writing the UART, has nothing that could have shuffled the line away, so its absence is real
/// and this fails. Without this, "cannot read it" would be a way to pass against a check that
/// had quietly stopped checking anything.
#[test]
fn a_silent_progenitor_fails_when_nothing_else_was_writing() {
    let quiet = "\
  uart interrupt   : 10 (machine description)
progenitor: every program measured against the archive table

nife capability shell. naming a resource in a command IS granting it.
";
    assert!(matches!(
        boot_claim(
            quiet,
            "construction budget dropped; retype answers NoSuchSlot",
            "construction budget NOT dropped"
        ),
        BootClaim::Silent
    ));
}

/// A fault **after** the prompt is out cannot explain a boot line that was read before it, so it
/// does not license [`BootClaim::Unreadable`]. Otherwise any typed command that traps on purpose
/// would switch the boot checks off for the rest of the run.
#[test]
fn a_fault_after_the_prompt_does_not_excuse_a_missing_boot_line() {
    let late = "\
progenitor: every program measured against the archive table

nife capability shell. naming a resource in a command IS granting it.
$ kernel_test_subject
  user thread 22 killed: scause 0x3 (code 3)
  the kernel is fine.
";
    assert!(matches!(
        boot_claim(
            late,
            "construction budget dropped; retype answers NoSuchSlot",
            "construction budget NOT dropped"
        ),
        BootClaim::Silent
    ));
}

/// **The answer run 40640221952's aarch64 leg read, verbatim** (2026-10-28, the job's failure
/// line): the kernel's capability-slot gauge spliced through `std_exerciser`'s greeting one byte
/// at a time, on the counted fallback, while the six background jobs the line exists to run
/// beside pushed the boot's peak to 36. Every byte of the greeting is present and in order; no
/// byte of it survives contiguously past the first word.
const GAUGE_SPLICED_ANSWER: &str = "h  capellability so from stld oots: 36 of 64 at peak\n\
     n nife\nos nife\nargs [\"std_exerciser\", \"beside\", \"six\"]\nvec sum 149985000\n\
     string len 500\nmap lookup 1369\nfs honestly unsupported\nnet honestly unsupported\n\
     instant monotonic ok\nwall clock ok\nentropy ok\nconfig seeded\nenv ok\npaths ok\n\
     exiting through process::exit";

/// The greeting the CI run wanted and the splice destroyed.
const GREETING: &str = "hello from std on nife";

/// **The run that failed CI reads again**: the phrase is interleaved, the intruding bytes carry
/// the gauge's own words, and the evidence gate accepts it. Red before the fix with CI's own
/// `wanted "hello from std on nife"`; green after.
#[test]
fn the_gauge_spliced_answer_reads_again() {
    assert!(!GAUGE_SPLICED_ANSWER.contains(GREETING));
    let Marker::Interleaved(intruder) = find_marker(GAUGE_SPLICED_ANSWER, GREETING) else {
        panic!("every byte of the greeting is present and in order; the splice must read");
    };
    assert!(
        kernel_wrote_the_intruder(&intruder),
        "the intruding text is the gauge's own bytes: {intruder:?}"
    );
    assert!(intruder.contains("capability slots:"));
}

/// **A userspace intruder is not excused.** A background job's line wedged into the same greeting
/// is the same destruction without the kernel's words, so the gate refuses it and the answer
/// fails as before.
#[test]
fn a_userspace_splice_does_not_read_as_the_kernel() {
    let spliced = "h  [1] job_sleeper running in the background\nello from std on nife";
    let Marker::Interleaved(intruder) = find_marker(spliced, GREETING) else {
        panic!("the greeting's bytes are present and in order");
    };
    assert!(!kernel_wrote_the_intruder(&intruder));
}

/// **And a phrase the program never wrote stays missing**, however much kernel vocabulary
/// surrounds it: nothing is present to read, so [`find_marker`] finds nothing and there is no
/// intruder for [`kernel_wrote_the_intruder`] to excuse. The answer fails.
#[test]
fn a_missing_greeting_stays_missing_beside_kernel_vocabulary() {
    let silent = "  capability slots: 36 of 64 at peak\nargs [\"std_exerciser\"]\n";
    assert!(matches!(
        find_marker(silent, GREETING),
        Marker::Absent { .. }
    ));
}

/// **A boot whose only kills are the self-test's named subjects**, in the shape aarch64 prints:
/// the kernel's reports first, as they happen, and the progenitor's buffered transcript after.
const NAMED_KILLS: &str = "\
nife: handing the system to the userspace progenitor.

  user thread 19 killed: Data abort from a lower EL
    pc 0x0000000060000054   far 0xffff0000403961e0   user sp 0x000000007ffeff60   esr 0x9200000f
  the kernel is fine.

  user thread 8589934611 killed: Data abort from a lower EL
    pc 0x0000000060000054   far 0x0000000000a50000   user sp 0x000000007ffeff60   esr 0x92000005
  the kernel is fine.
nife self-test subject: thread 19, which the userspace check kills on purpose
  self-test       : userspace  ok      a program at user level read 0xffff0000403961e0: killed, and the kernel survived
nife self-test subject: thread 8589934611, which the supervised check kills on purpose
nife self-test: v1 12 of 15 passed, 3 absent: device_interrupt clock true_random_number_generator
nife capability shell. naming a resource in a command IS granting it.
";

/// The self-test's named kills leave nothing behind for the kill check or the shuffle test.
#[test]
fn the_self_tests_named_kills_are_excluded_and_nothing_else_is() {
    assert_eq!(
        killed_thread("  user thread 19 killed: Data abort"),
        Some(19)
    );
    assert_eq!(
        killed_thread("  user thread 16 killed: vector 14 (page fault)"),
        Some(16)
    );
    assert_eq!(killed_thread("a user thread is killed: not a report"), None);
    let kept = without_deliberate_kills(NAMED_KILLS);
    assert!(!kept.contains("killed: Data abort"), "{kept}");
    assert!(
        !KERNEL_FAULT_TOKENS.iter().any(|t| kept.contains(t)),
        "a named kill's whole report goes: {kept}"
    );
    assert!(!kernel_wrote_during_boot(&kept));
    assert!(kept.contains("nife self-test: v1 12 of 15 passed"));
}

/// **The login-dies shape** (milestone 233 (`login` dies on every boot, and the boot says it is
/// ready)): a kill of a thread the self-test did not name stays in the transcript beside the named
/// ones, so the killed-thread check still fails the boot.
#[test]
fn a_kill_of_an_unnamed_thread_still_fails_beside_the_named_ones() {
    let login_dies = NAMED_KILLS.replace(
        "nife capability shell.",
        "\n  user thread 23 killed: Data abort from a lower EL\n    pc 0x0000000060001000   far 0x0000000000000000   user sp 0x000000007ffeff60   esr 0x92000006\n  the kernel is fine.\nnife capability shell.",
    );
    let kept = without_deliberate_kills(&login_dies);
    assert!(kept.contains("user thread 23 killed: "), "{kept}");
    assert!(!kept.contains("user thread 19 killed: "), "{kept}");
    let failure = crate::swish_check::boot::kernel_fault_failure(&kept)
        .expect("an unnamed kill fails the gate");
    assert!(failure.contains("user thread 23 killed"), "{failure}");
    assert!(kernel_wrote_during_boot(&kept));
}

/// A named thread whose report another writer shredded loses its first line alone, and a report
/// whose first line names nothing the self-test named is left whole.
#[test]
fn a_shredded_named_report_loses_only_its_first_line() {
    let shredded = "\
  user thread 19 killed: Data abort from a lower EL
pc 0x0000000060000054   far 0xffff0000403961e0   user sp 0x000000007ffeff60   esr 0x9200000f
the kernel iis fnit: constiner.
nife self-test subject: thread 19, which the userspace check kills on purpose
";
    let kept = without_deliberate_kills(shredded);
    assert!(!kept.contains("user thread 19 killed: "), "{kept}");
    assert!(kept.contains("esr 0x9200000f"), "{kept}");
    assert_eq!(
        without_deliberate_kills(INTERLEAVED_CI_TRANSCRIPT),
        INTERLEAVED_CI_TRANSCRIPT
    );
}
