//! The crate's tests: the host counts of one sweep's work, and the loom models of a sweep racing a
//! bind, which run only under `--cfg loom` (`script/interleaving-check`).
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/region-sweep-bind-race.

#[cfg(not(loom))]
mod counts;

#[cfg(loom)]
mod interleavings;
