//! **What the cycle window proves**: the hundred held jobs left the console session's ledger as
//! they found it, and the `swish -c` lines after them, each asking the service for a slice charged
//! to that ceiling, gave back their slices and their capability slots.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-interrupt.

use std::sync::Mutex;

use super::*;

/// **And a hundred jobs the shell held left the console's ledger as they found it** (milestone 933
/// (every job is built the way a supervised job is)). `free`'s `Yours:` row is the console
/// session's arena as `MemoryRegion::USAGE` sees it, read once before the hundred jobs of
/// `script::CYCLES_BEFORE` and once after `script::CYCLES_AFTER`; the second may not be larger than
/// the first. `None` when the script has no such pair, as on a leg that skips it.
pub(super) fn held_cycles_failure(filtered: &str) -> Option<String> {
    let (_, from_before) = filtered.split_once(CYCLES_BEFORE)?;
    let before = yours_used_kibibytes(from_before)?;
    let (_, from_after) = from_before.split_once(CYCLES_AFTER)?;
    let after = yours_used_kibibytes(from_after)?;
    (after > before).then(|| {
        format!(
            "`free` reports {after} KiB of the console session's ledger in use after a hundred \
             held jobs, against {before} KiB before them. Something a held job cost was not given \
             back: its region (`held::collect`), or the pages a request carried (the argv and \
             name-set pages `release_argv` returns)."
        )
    })
}

/// **And `swish -c` gave back every capability slot it used** (nifeos/nife#4780, #4811). The
/// kernel prints the slot gauge only when the boot's peak rises, so a gauge taken out between the
/// third child line's echo and `CYCLES_AFTER`'s echo means the child lines kept slots. `None` when
/// the script has no cycles.
pub(super) fn child_cycles_slot_failure(
    gauges: &Mutex<Vec<(usize, String)>>,
    filtered: &str,
) -> Option<String> {
    let start = filtered.find(CYCLES_BEFORE)?;
    let from = filtered[start..]
        .match_indices(CHILD_CYCLE_LINE)
        .nth(2)
        .map(|(offset, _)| start + offset)?;
    let to = from + filtered[from..].find(CYCLES_AFTER)?;
    // A gauge printed before the third line's echo has `at == from` and belongs to the second line.
    let readings: Vec<String> = gauges
        .lock()
        .expect("gauge lock")
        .iter()
        .filter(|(at, line)| line.contains(SLOT_GAUGE) && from < *at && *at <= to)
        .map(|(_, line)| line.trim().to_string())
        .collect();
    (!readings.is_empty()).then(|| {
        format!(
            "the boot's capability-slot peak rose while `swish -c` lines ran after their footprint \
             was already counted: {readings:?}. A `swish -c` line kept slots it did not give back; \
             `wait_for_child` in components/src/swish/isolation.rs is where the child's region slot \
             is deleted."
        )
    })
}

/// **And a `^C` inside an isolated child left the console's ledger as it was** (nifeos/nife#4824,
/// J9). The script reads `free`'s `Yours:` row once after [`CONSOLE_LEDGER_BEFORE`] and once after
/// [`CONSOLE_LEDGER_AFTER`], and the whole trimmed row has to match: the ceiling, the charged pages
/// and the free figure. The child's slice and its process region are charged to the console's
/// ceiling while it runs, and `free`'s own region is charged in both readings, so equality is
/// exact. `None` when the script has no such pair, as on a leg that skips it.
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
pub(super) fn interrupted_child_ledger_failure(filtered: &str) -> Option<String> {
    let before = yours_row_after(filtered, CONSOLE_LEDGER_BEFORE)?;
    let after = yours_row_after(filtered, CONSOLE_LEDGER_AFTER)?;
    (before != after).then(|| {
        format!(
            "`free` reports `{after}` after an interrupted child, against `{before}` before it. \
             The child's slice and its process region are charged to the console's ceiling while \
             it runs, so a `^C` that leaves either behind keeps its pages charged: `end_child` in \
             components/src/swish/isolation.rs is where they are reclaimed."
        )
    })
}

/// **The first `Yours:` row after `marker`**, trimmed, or `None` when the marker or a row after it
/// is absent (the line's own expectation already fails a run that lost it).
///
/// Name: provisional, minted 2026-12-18 (UTC) by lane/spawn-memory-broker.
fn yours_row_after(transcript: &str, marker: &str) -> Option<String> {
    let (_, after) = transcript.split_once(marker)?;
    after
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("Yours:"))
        .map(str::to_string)
}

#[cfg(test)]
mod tests;
