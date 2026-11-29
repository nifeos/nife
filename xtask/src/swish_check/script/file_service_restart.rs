//! **What the file-service restart probe types** (milestone 811 (the boot services leave the
//! kernel)): a write, then a second, which the armed filesystem server dies in, then a read of the
//! first through the same capability, which only a rebuilt server can answer.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.

use super::*;

/// The line whose append the injector crashes the filesystem server on, which `boot.rs` looks for
/// a rebuilt server's ready report after.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
pub(in crate::swish_check) const CRASHING_LINE: &str = "echo during >> restart.txt";

/// The probe's script. `before` and its newline are seven bytes; the second write never
/// committed, so the file holds only the first.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
pub(in crate::swish_check) const FILE_SERVICE_RESTART_SCRIPT: &[Line] = &[
    line(0, "echo before > restart.txt", &[]),
    line(0, CRASHING_LINE, &[]),
    line(1, "wc < restart.txt", &["1 1 7"]),
];
