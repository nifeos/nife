#![no_std]
// `Result<_, ()>` is deliberate: every failure here is a system call that already returned its own
// error through the ABI, so the unit means "the system call said no". Per-crate because it is one
// decision about one calling convention. §38 (a suppression is scoped to an item and carries a
// reason)'s rule that a dead-code suppression is an item attribute, never an inner one (milestone
// 41 (dead code: triage the suppressions)), does not reach a style lint about an error type.
#![allow(clippy::result_unit_err)]
//! **The process builder: the runtime half of supervision.** The tree's only userspace ELF
//! loader, and the scratch window a builder fills child pages through. `spawner`,
//! `system_initializer` and the fixtures' builders call these; the protocol words they exchange
//! stay in `supervision_contract`, which this crate depends on and never the other way round
//! (DECISIONS §235 (the OS is built and updated from packages, and its source divides by purpose) P3: a contract never links the runtime).
//!
//! The examples run under `cargo test --doc -p process_builder` on an aarch64 host.
//!
//! Name: provisional, minted 2026-10-29 (UTC) by lane
//! `milestone/607-item-3-contracts-drop-the-runtime`. It splits `supervision_contract`, whose own
//! name was ratified 2026-10-28 and whose doc named this split as open
//! (`nifeos/record:design/naming/convention-rulings.md`). calef names it.

mod child_start;
pub mod device_reset;
mod loader;
mod memory_regions;
mod scratch_window;
pub mod supervision_tree;

pub use child_start::*;
pub use loader::*;
pub use memory_regions::*;
pub use scratch_window::*;
