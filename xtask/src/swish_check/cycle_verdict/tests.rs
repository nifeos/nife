//! Tests of the cycle window's verdicts.

use super::*;

/// A transcript of the cycle window: `CYCLES_BEFORE`, four child lines (each a typed echo and
/// its answer), then `CYCLES_AFTER`. Returns the text and the offset of the third echo.
fn child_cycle_transcript() -> (String, usize) {
    let mut text = format!("{CYCLES_BEFORE}\nYours: 1 KiB\n");
    let mut third = 0;
    for n in 0..4 {
        if n == 2 {
            third = text.len();
        }
        text.push_str(&format!("{CHILD_CYCLE_LINE}\nbudget back\n"));
    }
    text.push_str(&format!("{CYCLES_AFTER}\nYours: 1 KiB\n"));
    (text, third)
}

fn gauge_at(at: usize) -> Mutex<Vec<(usize, String)>> {
    Mutex::new(vec![(at, format!("{SLOT_GAUGE} 40 of 64 at peak"))])
}

#[test]
fn a_slot_gauge_inside_the_child_cycles_fails() {
    let (text, third) = child_cycle_transcript();
    let failure = child_cycles_slot_failure(&gauge_at(third + 1), &text).unwrap();
    assert!(failure.contains("wait_for_child"), "{failure}");
    assert!(failure.contains("40 of 64"), "{failure}");
}

#[test]
fn a_slot_gauge_at_the_third_echo_belongs_to_the_second_line() {
    let (text, third) = child_cycle_transcript();
    assert_eq!(child_cycles_slot_failure(&gauge_at(third), &text), None);
}

#[test]
fn no_slot_gauge_in_the_child_cycles_passes() {
    let (text, _) = child_cycle_transcript();
    assert_eq!(
        child_cycles_slot_failure(&Mutex::new(Vec::new()), &text),
        None
    );
}

#[test]
fn a_transcript_without_the_cycles_has_no_slot_verdict() {
    let (_, third) = child_cycle_transcript();
    let text =
        format!("{CHILD_CYCLE_LINE}\n{CHILD_CYCLE_LINE}\n{CHILD_CYCLE_LINE}\n{CYCLES_AFTER}\n");
    assert_eq!(child_cycles_slot_failure(&gauge_at(third + 1), &text), None);
}

/// **A transcript of the console's two ledger readings around an interrupted child**, with `after`
/// as the row following `CONSOLE_LEDGER_AFTER`.
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
fn interrupted_child_transcript(before: &str, after: &str) -> String {
    format!(
        "{CONSOLE_LEDGER_BEFORE}\nchild-ledger-before\n              total        used        free\n{before}\n\
         swish -c 'job_sleeper 0 --mem 8'\n  running a child shell in the foreground. ^C interrupts it.\n  the child shell was torn down and its memory reclaimed.\n\
         {CONSOLE_LEDGER_AFTER}\nchild-ledger-after\n              total        used        free\n{after}\n"
    )
}

/// **Two matching ledger rows pass.**
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
#[test]
fn an_interrupted_child_leaves_the_console_ledger_unchanged() {
    let row = "Yours:        1792         120        1672";
    assert_eq!(
        interrupted_child_ledger_failure(&interrupted_child_transcript(row, row)),
        None
    );
}

/// **A changed second ledger row is named.**
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
#[test]
fn an_interrupted_child_that_changes_the_console_ledger_fails() {
    let text = interrupted_child_transcript(
        "Yours:        1792         120        1672",
        "Yours:        1792         568        1224",
    );
    let failure = interrupted_child_ledger_failure(&text).unwrap();
    assert!(
        failure.contains("Yours:        1792         568"),
        "{failure}"
    );
    assert!(
        failure.contains("Yours:        1792         120"),
        "{failure}"
    );
}

/// **A transcript without the markers has no verdict.**
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
#[test]
fn a_transcript_without_the_ledger_markers_has_no_child_ledger_verdict() {
    let text =
        "Yours:        1792         120        1672\nYours:        1792         568        1224\n";
    assert_eq!(interrupted_child_ledger_failure(text), None);
}
