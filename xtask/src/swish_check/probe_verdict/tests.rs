//! Tests of the fault probe's verdict.

use super::*;

/// The kernel's aarch64 kill format, first line only: what the verdict reads.
const KILL: &str = "  user thread 41 killed: Synchronous exception";
const SECOND_KILL: &str = "  user thread 42 killed: Synchronous exception";
const THIRD_KILL: &str = "  user thread 43 killed: Synchronous exception";

fn boot(before: &str, between: &str, after: &str) -> String {
    format!(
        "boot\n{before}$ {FAULT_RELAY_LINE}\n{between}$ {FAULTING_STAGE_LINE}\n{after}$ echo still answering\n"
    )
}

#[test]
fn one_kill_after_each_line_passes() {
    let transcript = boot(
        "",
        &format!("{KILL}\nthe kernel is fine.\nfailed\n"),
        &format!("{SECOND_KILL}\nthe kernel is fine.\nfailed\n"),
    );
    assert_eq!(fault_relay_failure(&transcript), None);
}

#[test]
fn no_kill_fails_as_an_unexercised_probe() {
    let failure = fault_relay_failure(&boot("", "failed\n", "failed\n")).expect("a failure");
    assert!(failure.contains("did not both fault"), "{failure}");
    assert!(failure.contains("killed 0 user threads"), "{failure}");
}

#[test]
fn one_kill_fails_naming_the_count() {
    let transcript = boot("", &format!("{KILL}\nfailed\n"), "failed\n");
    let failure = fault_relay_failure(&transcript).expect("a failure");
    assert!(failure.contains("killed 1 user threads"), "{failure}");
    assert!(failure.contains("expects exactly two"), "{failure}");
}

#[test]
fn three_kills_fail_naming_the_extra() {
    let transcript = boot(
        "",
        &format!("{KILL}\nfailed\n"),
        &format!("{SECOND_KILL}\n{THIRD_KILL}\nfailed\n"),
    );
    let failure = fault_relay_failure(&transcript).expect("a failure");
    assert!(failure.contains("killed 3 user threads"), "{failure}");
    assert!(failure.contains(THIRD_KILL), "{failure}");
}

#[test]
fn a_kill_before_the_line_fails() {
    let transcript = boot(
        &format!("{KILL}\n"),
        &format!("{SECOND_KILL}\nfailed\n"),
        &format!("{THIRD_KILL}\nfailed\n"),
    );
    let failure = fault_relay_failure(&transcript).expect("a failure");
    assert!(failure.contains("killed 3 user threads"), "{failure}");
    assert!(failure.contains(KILL), "{failure}");
}

#[test]
fn a_boot_that_never_typed_the_line_fails() {
    let failure = fault_relay_failure(&format!("{KILL}\n")).expect("a failure");
    assert!(failure.contains("never ran"), "{failure}");
}
