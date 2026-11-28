#![no_std]
// `ChildEndowment::new(retention)` is the one spelling of an empty endowment, and it takes the
// retention declaration so nothing supplies one silently (§142 (what a spawner retains over a child
// after `START`)).
#![allow(clippy::new_without_default)]
//! **The supervision tree: the shared half.** The protocol words `root_supervisor`, `spawner`,
//! `sub_server_supervisor` and `first_attempt_crasher` speak. A [`ChildEndowment`] states a child's
//! complete authority in both directions (§142). See `nifeos/record:notes/supervision.md`.
//!
//! The loader these words drive is `process_builder`, a separate crate, so this one carries no
//! `user_mode_runtime` edge (DECISIONS §235 (the OS is built and updated from packages, and its source divides by purpose) P3: a contract never links the runtime). Its examples
//! run in `script/test`'s host pass, which the loader's dependency kept them out of until the
//! split.
//!
//! Name: ratified 2026-10-28 (calef, relayed by the maintainer), replacing
//! `supervision_protocol`. Refused keeping `_protocol` under the standard's exception
//! (`network_time_protocol`): supervision is nife's own protocol, not an external standard's.
//! The split that lifted `process_builder` out of this crate landed 2026-10-29 (UTC), in lane
//! `milestone/607-item-3-contracts-drop-the-runtime`; `process_builder`'s own name is provisional.

mod child_endowment;
mod construction_protocol;
mod report_protocol;
pub mod tree_plan;

pub use child_endowment::*;
pub use construction_protocol::*;
pub use report_protocol::*;
