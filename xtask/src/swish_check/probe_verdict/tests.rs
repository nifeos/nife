//! Tests of the fault-relay probe's verdict.

use super::*;

/// The kernel's aarch64 kill format, first line only: what the verdict reads.
const KILL: &str = "  user thread 41 killed: Synchronous exception";

fn boot(before: &str, after: &str) -> String {
    format!("boot\n{before}$ {FAULT_RELAY_LINE}\n{after}$ echo still answering\n")
}

#[test]
fn one_kill_after_the_line_passes() {
    let transcript = boot("", &format!("{KILL}\nthe kernel is fine.\nfailed\n"));
    assert_eq!(fault_relay_failure(&transcript), None);
}

#[test]
fn no_kill_fails_as_an_unexercised_relay() {
    let failure = fault_relay_failure(&boot("", "failed\n")).expect("a failure");
    assert!(failure.contains("did not fault"), "{failure}");
}

#[test]
fn two_kills_after_the_line_fail_naming_the_count_and_the_extra() {
    let second = "  user thread 42 killed: Synchronous exception";
    let failure =
        fault_relay_failure(&boot("", &format!("{KILL}\n{second}\nfailed\n"))).expect("a failure");
    assert!(failure.contains("killed 2 user threads"), "{failure}");
    assert!(failure.contains("user thread 42"), "{failure}");
}

#[test]
fn a_kill_before_the_line_fails() {
    let failure = fault_relay_failure(&boot(&format!("{KILL}\n"), "failed\n")).expect("a failure");
    assert!(failure.contains("did not fault"), "{failure}");
    let both = fault_relay_failure(&boot(&format!("{KILL}\n"), &format!("{KILL}\nfailed\n")))
        .expect("a failure");
    assert!(both.contains("killed 2 user threads"), "{both}");
}

#[test]
fn a_boot_that_never_typed_the_line_fails() {
    let failure = fault_relay_failure(&format!("{KILL}\n")).expect("a failure");
    assert!(failure.contains("never ran"), "{failure}");
}
