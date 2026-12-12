//!
//! Name: ratified 2026-08-01 (calef, milestone 63 (directory and package names: one spelling per thing)), replacing `capsh`. Refused `capsh` (Linux's
//! `capsh(1)` is a different tool). Refused `designation`, `designate` and `designator` (the user
//! designates; this crate's work starts after that). Refused `endow`, `award`, `confer`, `bestow`,
//! `allot` and `furnish` (grant is already this tree's word, and `endow` is taken by
//! `supervision_contract::ChildEndowment`). Not named for `swish`: seven things use it.
#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]

pub mod expansion;
pub mod line;
pub mod navigation;
pub mod word;

mod command;
mod escalation;
mod parsing;
mod planning;
mod refusal;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

pub use command::{
    CommandLine, DirectoryGrant, Endowment, FileGrant, MAXIMUM_SHORT_OPTIONS, MountedTree,
    ShellHoldings, TouchOperands,
};
pub use escalation::{COOPERATIVE_GRACE_POLLS, Escalation, InterruptAction};
// The declarations a line is planned against, in scope under the names the modules here always
// used. Not re-exported: each item has one public path, in `moho_abi::grant`.
pub(crate) use moho_abi::grant::*;
pub use parsing::{
    BUILTINS, MAXIMUM_POSITIONALS, NoJobNamed, ParsedInvocation, Tokens, UserVerb, Words,
    check_words, isolate_operand, isolate_tail, job_operand, kill_operands, line_verb, parse,
    parse_invocation, user_verb, vouch_operand, vouched_name, write_argument_page,
};
pub(crate) use planning::nav_refusal;
pub use planning::{
    Streams, check_chain, input_file_grant, output_file_grant, plan_against,
    plan_against_with_streams,
};
pub use refusal::{CapabilityKind, Error};
// The rows the tests plan against, as a caller would pass them.
#[cfg(test)]
use test_support::rows;

mod lexing;

use lexing::*;
pub use lexing::{MAXIMUM_FILE_NAME_BYTES, MAXIMUM_WORDS_NAME_BYTES, is_valid_file_name};

// ---- small byte helpers (no_std, no alloc) ----
