//! **What the fault probes type** (nifeos/nife#4772, nifeos/nife#5383, nifeos/nife#5385): a setup
//! line, a refusal line, five lines that make a held job, a held head stage, a builtin-fed head, a
//! file-fed head and a stage declaring a second stream inside `swish -c` trap, then a line that
//! reads the diagnostics file the declaring stage left, then a line that proves the prompt still
//! answers.
//!
//! The main script cannot carry a job that traps, because `kernel_fault_failure` (milestone 233
//! (`login` dies on every boot, and the boot says it is ready)) fails any boot in which the kernel
//! kills a user thread, and that rule stays. This script runs on its own boot, whose verdict
//! (`fault_relay_failure`) wants exactly five kills, one for each faulting line. The setup line
//! creates `probe_input`; the refusal line asks the shell for `2>` on a line naming `feed_relay`,
//! which it refuses with `declares no second output` and creates nothing. Every redirected and
//! pipeline job in a child is held now (milestone 933 (every job is built the way a supervised job
//! is)), so the child shell reports each fault on its own exit endpoint: the first fault line
//! redirects the held job to a file; the second makes the held head stage feed `wc`; the third
//! feeds a builtin's output through the relay to `faulting_reader`, which traps before reading; the
//! fourth feeds the setup line's file through the relay to `faulting_reader`; and the fifth is a
//! single-stage `2>` line: a declaring stage writes one diagnostic chunk and traps.
//! `faulting_reader` traps before reading its input so a fed head faults while the relay still
//! holds the shell's bytes, the case nifeos/nife#5385 fixed. The fifth line is single-stage because
//! only the pipeline tail may carry `2>`, `wc` declares no second stream, and `faulting_diagnostic`
//! forbids input, so no two-stage line carrying its `2>` is legal; a single-stage line with `2>` is
//! not plain and still goes through `run_pipeline` and `drain_diagnostics`. All five faults reach
//! the child shell's exit endpoint.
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

/// The setup line that creates the file the file-fed head reads: `echo feed me > probe_input`,
/// which answers nothing and spawns no job.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub(in crate::swish_check) const FEED_INPUT_LINE: &str = "echo feed me > probe_input";

/// The line that faults a builtin-fed head on purpose: `echo feed me` heads a pipeline through the
/// shell's relay into `faulting_reader`, which traps before reading, so the head's fault ends the
/// line with the fault sentence and `failed` (nifeos/nife#5385).
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub(in crate::swish_check) const BUILTIN_FEED_FAULT_LINE: &str =
    "swish -c 'echo feed me | faulting_reader' || echo failed";

/// The line that faults a file-fed head on purpose: `faulting_reader < probe_input` reads the
/// setup line's file through the shell's relay and traps before reading, so the head's fault ends
/// the line with the fault sentence and `failed` (nifeos/nife#5385).
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub(in crate::swish_check) const FILE_FEED_FAULT_LINE: &str =
    "swish -c 'faulting_reader < probe_input' || echo failed";

/// The line that faults a stage declaring a second stream on purpose: a single-stage line with
/// `faulting_diagnostic` and its diagnostics redirected to `diag_probe`. The fixture writes one
/// diagnostic chunk and traps before end of stream, so the stage's fault on the child shell's exit
/// endpoint ends the diagnostics drain and the line with the fault sentence and `failed`
/// (nifeos/nife#5383). The line is single-stage because only the pipeline tail may carry `2>`, `wc`
/// declares no second stream, and `faulting_diagnostic` forbids input, so no two-stage line
/// carrying its `2>` is legal; a single-stage line with `2>` is not plain and still goes through
/// `run_pipeline` and `drain_diagnostics`.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5383-5385-swish-faulting-stages.
pub(in crate::swish_check) const DIAGNOSTIC_FAULT_LINE: &str =
    "swish -c 'faulting_diagnostic 2> diag_probe' || echo failed";

/// The line that reads the diagnostic file the previous line left: `faulting_diagnostic` sent
/// `about to fault\n` before it trapped, so `wc diag_probe` answers `1 3 15`.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5383-5385-swish-faulting-stages.
pub(in crate::swish_check) const DIAGNOSTIC_FILE_CHECK_LINE: &str = "wc diag_probe";

/// **The faulting lines, in the order the script types them**: each must run and each must have
/// exactly one kernel kill after it, before the next faulting line or the transcript's end.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5383-5385-swish-faulting-stages.
pub(in crate::swish_check) const FAULT_PROBE_LINES: &[&str] = &[
    FAULT_RELAY_LINE,
    FAULTING_STAGE_LINE,
    BUILTIN_FEED_FAULT_LINE,
    FILE_FEED_FAULT_LINE,
    DIAGNOSTIC_FAULT_LINE,
];

/// The probe's script. Every line but the check line is tagged with zero jobs: `scope.rs` tags
/// every `swish -c` line zero, and a line with jobs that answers "faulted" fails `answer_failures`
/// by design. The check line spawns one `wc`.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.
pub(in crate::swish_check) const FAULT_RELAY_SCRIPT: &[Line] = &[
    line(0, FEED_INPUT_LINE, &[]),
    line(
        0,
        "swish -c 'feed_relay < probe_input 2> relay_probe'",
        &["declares no second output"],
    ),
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
        BUILTIN_FEED_FAULT_LINE,
        &[
            "that command faulted and was killed before it answered",
            "failed",
        ],
    ),
    line(
        0,
        FILE_FEED_FAULT_LINE,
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
