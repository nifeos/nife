//! **What the fault probes type** (nifeos/nife#4772, nifeos/nife#5383): three lines that make a held
//! job, a held head stage and a stage declaring a second stream inside `swish -c` trap, then a line
//! that reads the diagnostics file the third left, then a line that proves the prompt still answers.
//!
//! The main script cannot carry a job that traps, because `kernel_fault_failure` (milestone 233
//! (`login` dies on every boot, and the boot says it is ready)) fails any boot in which the kernel
//! kills a user thread, and that rule stays. This script runs on its own boot, whose verdict
//! (`fault_relay_failure`) wants exactly three kills, one for each faulting line. Every redirected
//! and pipeline job in a child is held now (milestone 933 (every job is built the way a supervised
//! job is)), so the child shell reports each fault on its own exit endpoint; the first line
//! redirects the held job to a file, the second makes the held head stage feed `wc`, and the third
//! makes a declaring stage write one diagnostic chunk and trap in its `2>` pipeline, so all three
//! faults reach that endpoint.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.

use super::*;

/// The line that faults a redirected held job on purpose: `18446744073709551615` is `u64::MAX`,
/// which `grant_plan::parse_u64` accepts and which overflows the sleeper's deadline on every
/// architecture's counter, so the sleeper traps. The child shell prints the fault sentence and
/// fails its line, and `|| echo failed` shows that. The file `relay_probe` is left in the child's
/// standing directory of a fresh image, which no later line reads.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.
pub(in crate::swish_check) const FAULT_RELAY_LINE: &str =
    "swish -c 'job_sleeper 18446744073709551615 --mem 4 > relay_probe' || echo failed";

/// The line that faults a held head stage on purpose: `job_sleeper` heads a pipeline into `wc`,
/// both stages held from the child shell's budget, and the head stage's fault arrives on the
/// child shell's exit endpoint and ends the line with the fault sentence and `failed`.
///
/// Name: provisional, minted 2026-12-26 (UTC) by lane/5364-held-pipeline-stages.
pub(in crate::swish_check) const FAULTING_STAGE_LINE: &str =
    "swish -c 'job_sleeper 18446744073709551615 --mem 4 | wc' || echo failed";

/// The line that faults a stage declaring a second stream on purpose: `faulting_diagnostic` heads
/// a pipeline into `wc` with its diagnostics redirected to `diag_probe`, writes one diagnostic chunk
/// and traps before end of stream, so the stage's fault on the child shell's exit endpoint ends the
/// diagnostics drain and the line with the fault sentence and `failed` (nifeos/nife#5383).
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5383-5385-swish-faulting-stages.
pub(in crate::swish_check) const DIAGNOSTIC_FAULT_LINE: &str =
    "swish -c 'faulting_diagnostic 2> diag_probe | wc' || echo failed";

/// The line that reads the diagnostic file the previous line left: `faulting_diagnostic` sent
/// `about to fault\n` before it trapped, so `wc diag_probe` answers `1 3 15`.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5383-5385-swish-faulting-stages.
pub(in crate::swish_check) const DIAGNOSTIC_FILE_CHECK_LINE: &str = "wc diag_probe";

/// **The faulting lines, in the order the script types them**: each must run and each must have
/// exactly one kernel kill after it, before the next faulting line or the transcript's end.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5383-5385-swish-faulting-stages.
pub(in crate::swish_check) const FAULT_PROBE_LINES: &[&str] =
    &[FAULT_RELAY_LINE, FAULTING_STAGE_LINE, DIAGNOSTIC_FAULT_LINE];

/// The probe's script. Every line is tagged with zero jobs: `scope.rs` tags every `swish -c` line
/// zero, and a line with jobs that answers "faulted" fails `answer_failures` by design. The check
/// line spawns one `wc`.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.
pub(in crate::swish_check) const FAULT_RELAY_SCRIPT: &[Line] = &[
    line(
        0,
        FAULT_RELAY_LINE,
        &[
            "that command faulted and was killed before it answered",
            "failed",
        ],
    ),
    line(
        0,
        FAULTING_STAGE_LINE,
        &[
            "that command faulted and was killed before it answered",
            "failed",
        ],
    ),
    line(
        0,
        DIAGNOSTIC_FAULT_LINE,
        &[
            "that command faulted and was killed before it answered",
            "failed",
        ],
    ),
    line(1, DIAGNOSTIC_FILE_CHECK_LINE, &["1 3 15"]),
    line(0, "echo still answering", &["still answering"]),
];
