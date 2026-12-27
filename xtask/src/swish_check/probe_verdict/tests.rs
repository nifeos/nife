//! Tests of the fault probe's verdict.

use super::*;

/// The kernel's aarch64 kill format, first line only: what the verdict reads.
const KILL: &str = "  user thread 41 killed: Synchronous exception";
const SECOND_KILL: &str = "  user thread 42 killed: Synchronous exception";
const THIRD_KILL: &str = "  user thread 43 killed: Synchronous exception";
const FOURTH_KILL: &str = "  user thread 44 killed: Synchronous exception";
const FIFTH_KILL: &str = "  user thread 45 killed: Synchronous exception";

/// A boot that typed [`FAULT_PROBE_LINES`] in order, with one interval of transcript before the
/// first line and one after each line.
fn boot(intervals: &[&str]) -> String {
    assert_eq!(
        intervals.len(),
        FAULT_PROBE_LINES.len() + 1,
        "one interval before and one after each faulting line"
    );
    let mut transcript = String::from("boot\n");
    transcript.push_str(intervals[0]);
    for (i, line) in FAULT_PROBE_LINES.iter().enumerate() {
        transcript.push_str(&format!("$ {line}\n"));
        transcript.push_str(intervals[i + 1]);
    }
    transcript.push_str("$ echo still answering\n");
    transcript
}

#[test]
fn one_kill_after_each_line_passes() {
    let transcript = boot(&[
        "",
        &format!("{KILL}\nthe kernel is fine.\nfailed\n"),
        &format!("{SECOND_KILL}\nthe kernel is fine.\nfailed\n"),
        &format!("{THIRD_KILL}\nthe kernel is fine.\nfailed\n"),
        &format!("{FOURTH_KILL}\nthe kernel is fine.\nfailed\n"),
        &format!("{FIFTH_KILL}\nthe kernel is fine.\n1 3 15\n"),
    ]);
    assert_eq!(fault_relay_failure(&transcript), None);
}

#[test]
fn no_kill_fails_as_an_unexercised_probe() {
    let failure = fault_relay_failure(&boot(&[
        "",
        "failed\n",
        "failed\n",
        "failed\n",
        "failed\n",
        "1 3 15\n",
    ]))
    .expect("a failure");
    assert!(failure.contains("killed 0 user threads"), "{failure}");
    assert!(
        failure.contains(&format!("expects exactly {}", FAULT_PROBE_LINES.len())),
        "{failure}"
    );
}

#[test]
fn a_missing_kill_fails_naming_the_count() {
    let transcript = boot(&[
        "",
        &format!("{KILL}\nfailed\n"),
        "failed\n",
        &format!("{THIRD_KILL}\nfailed\n"),
        &format!("{FOURTH_KILL}\nfailed\n"),
        &format!("{FIFTH_KILL}\nfailed\n"),
    ]);
    let failure = fault_relay_failure(&transcript).expect("a failure");
    assert!(failure.contains("killed 4 user threads"), "{failure}");
    assert!(
        failure.contains(&format!("expects exactly {}", FAULT_PROBE_LINES.len())),
        "{failure}"
    );
    assert!(failure.contains("0 after line 2"), "{failure}");
}

#[test]
fn two_kills_in_one_interval_fail_naming_the_extra() {
    let transcript = boot(&[
        "",
        &format!("{KILL}\nfailed\n"),
        &format!("{KILL}\n{SECOND_KILL}\nfailed\n"),
        &format!("{THIRD_KILL}\nfailed\n"),
        &format!("{FOURTH_KILL}\nfailed\n"),
        &format!("{FIFTH_KILL}\nfailed\n"),
    ]);
    let failure = fault_relay_failure(&transcript).expect("a failure");
    assert!(failure.contains("killed 6 user threads"), "{failure}");
    assert!(failure.contains("2 after line 2"), "{failure}");
    assert!(failure.contains(SECOND_KILL), "{failure}");
}

#[test]
fn a_kill_before_the_line_fails() {
    let transcript = boot(&[
        &format!("{KILL}\n"),
        &format!("{SECOND_KILL}\nfailed\n"),
        &format!("{KILL}\nfailed\n"),
        &format!("{THIRD_KILL}\nfailed\n"),
        &format!("{FOURTH_KILL}\nfailed\n"),
        &format!("{FIFTH_KILL}\nfailed\n"),
    ]);
    let failure = fault_relay_failure(&transcript).expect("a failure");
    assert!(failure.contains("killed 6 user threads"), "{failure}");
    assert!(failure.contains("1 before the first"), "{failure}");
    assert!(failure.contains(KILL), "{failure}");
}

#[test]
fn a_boot_that_never_typed_the_line_fails() {
    let failure = fault_relay_failure(&format!("{KILL}\n")).expect("a failure");
    assert!(failure.contains("never ran"), "{failure}");
    for missing in 0..FAULT_PROBE_LINES.len() {
        let mut transcript = String::from("boot\n");
        for (i, line) in FAULT_PROBE_LINES.iter().enumerate() {
            if i != missing {
                transcript.push_str(&format!("$ {line}\n$ "));
            }
        }
        let failure = fault_relay_failure(&transcript).expect("a failure");
        assert!(failure.contains("never ran"), "{failure}");
    }
}
