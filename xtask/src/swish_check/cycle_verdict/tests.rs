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
