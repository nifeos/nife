//! Machine-checked proofs, run with `cargo kani`.
//!
//! The unit tests sample the timing arithmetic at a few rates; these cover every `u64` and `u32`
//! the functions take, which is where a stranger's rate or a misread counter lands.

use super::*;

/// Falsification: replayable `crates/jh7110_watchdog/falsifications/verification.the_count_never_resets_later_than_asked.patch`
/// **The count `load_for` answers resets no later than asked, and no more than one tick early.**
/// For every time and rate, an answer is not zero and its two countdowns together fill the ticks
/// asked for, rounded down to an even count.
#[kani::proof]
fn the_count_never_resets_later_than_asked() {
    let seconds: u64 = kani::any();
    let hertz: u64 = kani::any();
    if let Some(load) = load_for(seconds, hertz) {
        let ticks = seconds * hertz;
        let both_countdowns = 2 * u64::from(load);
        assert!(load != 0);
        assert!(both_countdowns <= ticks);
        assert!(ticks - both_countdowns <= 1);
    }
}

/// Falsification: replayable `crates/jh7110_watchdog/falsifications/verification.the_longest_reset_can_always_be_armed.patch`
/// **`maximum_reset_after_seconds` is a time `load_for` accepts.** For every rate at which the
/// block can count at least one second, arming for that longest time answers a count.
#[kani::proof]
fn the_longest_reset_can_always_be_armed() {
    let hertz: u64 = kani::any();
    let seconds = maximum_reset_after_seconds(hertz);
    kani::assume(seconds != 0);
    assert!(load_for(seconds, hertz).is_some());
}

/// Falsification: replayable `crates/jh7110_watchdog/falsifications/verification.a_measured_rate_never_overflows.patch`
/// **A measurement never overflows, and a counter that did not fall measures zero.** For every
/// pair of readings, every elapsed time and every timer rate, `measured_hertz` answers without
/// overflow; a counter that stood still or reloaded answers zero.
#[kani::proof]
fn a_measured_rate_never_overflows() {
    let before: u32 = kani::any();
    let after: u32 = kani::any();
    let elapsed: u64 = kani::any();
    let timer_hertz: u64 = kani::any();
    let hertz = measured_hertz(before, after, elapsed, timer_hertz);
    if after >= before {
        assert!(hertz == 0);
    }
}

/// Falsification: replayable `crates/jh7110_watchdog/falsifications/verification.the_exact_rate_always_agrees.patch`
/// **The rate a count was computed for always agrees with itself, and a halted counter never
/// agrees with a running one.** For every expected rate, `rate_agrees` answers without overflow,
/// accepts the expected rate, and refuses zero once the rate is 20 hertz or more.
#[kani::proof]
fn the_exact_rate_always_agrees() {
    let expected: u64 = kani::any();
    assert!(rate_agrees(expected, expected));
    if expected >= 20 {
        assert!(!rate_agrees(0, expected));
    }
}

/// Falsification: replayable `crates/jh7110_watchdog/falsifications/verification.arming_starts_the_count_only_after_loading_it.patch`
/// **Arming starts the counter only after the count is loaded, and inside the unlock.** For every
/// count, the sequence unlocks first and locks last, writes that count to `LOAD`, and sets
/// `CONTROL_ENABLE` only after the write.
#[kani::proof]
fn arming_starts_the_count_only_after_loading_it() {
    let load: u32 = kani::any();
    let sequence = arm_sequence(load);
    assert!(sequence[0] == UNLOCK);
    assert!(sequence[sequence.len() - 1] == RELOCK);
    let mut loaded = false;
    for access in sequence {
        match access {
            Access::Write { offset, value } if offset == LOAD => {
                assert!(value == load);
                loaded = true;
            }
            Access::Set { offset, mask } if offset == CONTROL && mask & CONTROL_ENABLE != 0 => {
                assert!(loaded);
            }
            _ => {}
        }
    }
    assert!(loaded);
}
