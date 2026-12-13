//! **What the fault-relay probe types** (nifeos/nife#4772): one line that makes a job inside
//! `swish -c` trap, then a line that proves the prompt still answers.
//!
//! The main script cannot carry a job that traps, because `kernel_fault_failure` (milestone 233
//! (`login` dies on every boot, and the boot says it is ready)) fails any boot in which the kernel kills a user thread, and that rule stays. This script runs on
//! its own boot, whose verdict (`fault_relay_failure`) wants exactly one kill. The job that traps
//! is `job_sleeper` with a wait too long to count in timer ticks, its output redirected so that the
//! relay carries its fault.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.

use super::*;

/// The line that faults a job on purpose: `18446744073709551615` is `u64::MAX`, which
/// `grant_plan::parse_u64` accepts and which overflows the sleeper's deadline on every
/// architecture's counter, so the sleeper traps. The child shell prints the fault sentence and
/// fails its line, and `|| echo failed` shows that.
///
/// **The redirection is the point.** A job the child shell holds (milestone 933 (every job is built the way a supervised job is)) reports its own
/// death to the child and never reaches the relay, so a plain `job_sleeper` line passes with the
/// relay deleted. A redirected job is one the progenitor builds, whose fault the undertaker reports
/// to the boot shell, which relays it. The file `relay_probe` is left in the child's standing
/// directory of a fresh image, which no later line reads.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.
pub(in crate::swish_check) const FAULT_RELAY_LINE: &str =
    "swish -c 'job_sleeper 18446744073709551615 --mem 4 > relay_probe' || echo failed";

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
