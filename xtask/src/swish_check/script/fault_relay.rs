//! **What the fault-relay probe types** (nifeos/nife#4772): one line that makes a job inside
//! `swish -c` trap, then a line that proves the prompt still answers.
//!
//! The main script cannot carry a job that traps, because `kernel_fault_failure` (milestone 233
//! (`login` dies on every boot, and the boot says it is ready)) fails any boot in which the kernel kills a user thread, and that rule stays. This script runs on
//! its own boot, whose verdict (`fault_relay_failure`) wants exactly one kill. The job that traps
//! is `job_sleeper` with a wait too long to count in timer ticks.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.

use super::*;

/// The line that faults a job on purpose: `18446744073709551615` is `u64::MAX`, which
/// `grant_plan::parse_u64` accepts and which overflows the sleeper's deadline on every
/// architecture's counter, so the sleeper traps. The child shell prints the fault sentence and
/// fails its line, and `|| echo failed` shows that.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.
pub(in crate::swish_check) const FAULT_RELAY_LINE: &str =
    "swish -c 'job_sleeper 18446744073709551615 --mem 4' || echo failed";

/// The probe's script. Both lines are tagged with zero jobs: `scope.rs` tags every `swish -c` line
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
    line(0, "echo still answering", &["still answering"]),
];
