//! **`program_table`: the programs nife's shell can spawn, and how a spawn is carried** (milestone
//! 1094 (an outside review of `grant_plan`), its first decision). The planner in `grant_plan` knows
//! only manifests; this crate is nife's side of it. [`Program`] is the 32-program catalog and what
//! each row declares, [`relay`] the shell's three-word relay protocol, [`spawn_protocol`] the spawn protocol's word layout, [`job_windows`] the shell's
//! window pool, and [`budgets`] the region budgets the shell sizes its jobs with and its job mix,
//! and [`root_growth`] what the processes built in the progenitor's root can still cost it.
//! [`plan`] and [`plan_stage`] resolve a typed name against the catalog and plan the line against
//! its manifest, returning the row beside the endowment, because the shell and the progenitor speak
//! about a program by its row. See `nifeos/record:notes/grant-expression.md` and `nifeos/record:notes/program-manifest.md`.
//!
//! Name: provisional (it waits on the naming-layers decision), minted 2026-11-14 (UTC) by lane
//! milestone/1094-grant-plan-split.

#![no_std]

pub mod budgets;
pub mod image;
pub mod image_build;
pub mod isolated_child;
pub mod job_channel_page;
pub mod job_windows;
pub mod region_request;
pub mod relay;
pub mod root_growth;
pub mod spawn_protocol;

mod delegated_identity;
pub mod ledger_page;
mod planning;
mod program;
#[cfg(test)]
mod tests;

pub use budgets::{
    DIRECTORY_JOB_REGION_PAGES, JOB_POOL_PAGES, JOB_REGION_PAGES, PACKAGE_MANAGER_PACKAGE_PAGES,
    STD_REGION_PAGES, image_region_pages, isolated_child_region_pages, job_region_pages,
    named_std_region_pages,
};
pub use delegated_identity::delegated_identity;
pub(crate) use grant_plan::{
    Endowment, Error, ParsedInvocation, ShellHoldings, Streams, expansion,
};
pub use image::{
    IMAGE_ROW, ImageRefusal, NO_NOTE_MANIFEST, UNVOUCHED_MANIFEST, UNVOUCHED_STD_MANIFEST, Vouch,
    image_can_carry, image_hears_words, image_manifest, image_request_fits,
};
// The vocabulary the rows are written in, in scope under the names the modules here always used.
// Not re-exported: each item has one public path, in the crate that defines it.
pub(crate) use moho_abi::grant::*;
pub use planning::{plan, plan_stage};
pub use program::{PROGRAM_COUNT, Program};
