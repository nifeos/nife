//! **What the fault probes type** (nifeos/nife#4772): two lines that make a held job and a held
//! head stage inside `swish -c` trap, then a line that proves the prompt still answers.
//!
//! The main script cannot carry a job that traps, because `kernel_fault_failure` (milestone 233
//! (`login` dies on every boot, and the boot says it is ready)) fails any boot in which the kernel
//! kills a user thread, and that rule stays. This script runs on its own boot, whose verdict
//! (`fault_relay_failure`) wants exactly two kills. Every redirected and pipeline job in a child
//! is held now (milestone 933 (every job is built the way a supervised job is)), so the child
//! shell reports each fault on its own exit endpoint; the first line redirects the held job to a
//! file, and the second makes the held head stage feed `wc`, so both faults reach that endpoint.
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

/// The probe's script. Every line is tagged with zero jobs: `scope.rs` tags every `swish -c` line
/// zero, and a line with jobs that answers "faulted" fails `answer_failures` by design.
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
    line(0, "echo still answering", &["still answering"]),
];
