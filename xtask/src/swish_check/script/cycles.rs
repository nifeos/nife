//! **A hundred spawn-and-reap cycles of a job the shell holds** (milestone 933 (every job is built
//! the way a supervised job is)): `free`'s `Yours:` row, the console session's arena as
//! `MemoryRegion::USAGE` sees it, before and after, which `boot.rs` requires to be the same. A
//! region the console's arena gave out and did not get back, or a window the progenitor did not
//! free, would show as pages used that a hundred jobs only grow: one leaked region fails the
//! comparison, and so does a smaller leak.
//!
//! [`CHILD_CYCLES`] isolated children run in the same window (nifeos/nife#4785): each `swish -c`
//! asks the service for its child's slice, charged to the console's ceiling, and a slice not
//! destroyed once the child answers is stranded for the rest of the boot. One stranded slice fails
//! the comparison, and once the ceiling is spent the next line fails with "cannot give a child its
//! memory".
//!
//! The capability-slot gauge must not rise from the third child line to `CYCLES_AFTER`
//! (nifeos/nife#4780, #4811).
//!
//! Name: provisional (milestone 933's lane, 2026-10-27 UTC).

use super::*;

/// How many jobs run between the two readings.
pub(super) const CYCLES: usize = 100;

/// How many `swish -c` lines run between the two readings, after the jobs. A leak of about two
/// slots per three lines raises the boot's slot peak only once the table's free holes are spent;
/// in nifeos/nife#4811's measurement 36 lines raised it by 4, so forty lines show it.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/swish-c-interrupt.
pub(super) const CHILD_CYCLES: usize = 40;

/// The line the child cycles repeat, which [`CYCLES_BEFORE`]'s window counts by.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-interrupt.
pub(in crate::swish_check) const CHILD_CYCLE_LINE: &str = "swish -c 'echo budget back'";

/// What is typed before the first of the jobs and after the last: `free`'s row, with a marker the
/// gate finds it by (`CYCLES_BEFORE`, `CYCLES_AFTER`).
pub(in crate::swish_check) const CYCLES_BEFORE: &str = "echo cycles-before; free";
pub(in crate::swish_check) const CYCLES_AFTER: &str = "echo cycles-after; free";

/// The lines of the cycle, in table order.
pub(super) fn lines() -> Vec<Line> {
    let mut all = vec![line(0, CYCLES_BEFORE, &["cycles-before", "Yours:"])];
    all.extend(std::iter::repeat_n(
        line(0, "job_sleeper 1 --mem 4", &["the sleeper woke"]),
        CYCLES,
    ));
    all.extend(std::iter::repeat_n(
        line(0, CHILD_CYCLE_LINE, &["budget back"]),
        CHILD_CYCLES,
    ));
    all.push(line(0, CYCLES_AFTER, &["cycles-after", "Yours:"]));
    all
}
