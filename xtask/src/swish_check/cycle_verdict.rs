//! **What the cycle window proves**: the hundred held jobs left the shell's budget as they found it,
//! and the `swish -c` lines after them gave back their budgets and their capability slots.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-interrupt.

use std::sync::Mutex;

use super::*;

/// **And a hundred jobs the shell held left its budget as they found it** (milestone 933 (every job
/// is built the way a supervised job is)). `free`'s `Yours:` row is the shell's budget as
/// `MemoryRegion::USAGE` sees it, read once before the hundred jobs of `script::CYCLES_BEFORE` and
/// once after `script::CYCLES_AFTER`; the second may not be larger than the first. `None` when the
/// script has no such pair, as on a leg that skips it.
pub(super) fn held_cycles_failure(filtered: &str) -> Option<String> {
    let (_, from_before) = filtered.split_once(CYCLES_BEFORE)?;
    let before = yours_used_kibibytes(from_before)?;
    let (_, from_after) = from_before.split_once(CYCLES_AFTER)?;
    let after = yours_used_kibibytes(from_after)?;
    (after > before).then(|| {
        format!(
            "`free` reports {after} KiB of the shell's budget in use after a hundred held jobs, \
             against {before} KiB before them. Something a held job cost was not given back: its \
             region (`held::collect`), or the pages a request carried (the argv and name-set pages \
             `release_argv` returns)."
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

#[cfg(test)]
mod tests;
