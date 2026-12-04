//! **What the block-driver restart probe types** (milestone 1202 (direct transports for the other
//! four virtio drivers)): a write the armed driver dies in, then a write and a read of it through
//! the same capabilities, which only a driver rebuilt on a reset disk can serve.
//!
//! Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.

use super::*;

/// The line whose write the armed driver dies in, which `boot.rs` looks for a rebuilt driver's
/// ready report after.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub(in crate::swish_check) const DRIVER_CRASHING_LINE: &str =
    "echo die-in-this-write > restart.txt";

/// The probe's script. `after` and its newline are six bytes.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub(in crate::swish_check) const BLOCK_DRIVER_RESTART_SCRIPT: &[Line] = &[
    line(0, DRIVER_CRASHING_LINE, &[]),
    line(0, "echo after > restarted.txt", &[]),
    line(1, "wc < restarted.txt", &["1 1 6"]),
];
