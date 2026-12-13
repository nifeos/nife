//! **`installed_programs`**: what is installed, as a table that is never edited, only succeeded (§208
//! (installing a package is granting it, and the installed programs are versioned)). The progenitor reads
//! the live generation on every image spawn and looks the executable's digest up ([`lookup_digest`]);
//! the shell reads it to resolve a bare word and preview `caps`. Both take the location from here
//! (rule 7): a directory [`DIRECTORY`] holding [`CURRENT`] and one file per generation
//! ([`generation_name`]). Install and remove write the next generation ([`with_entries`],
//! [`with_entry`], [`without_package`]); a one-line `current` names the live one
//! ([`parse_current`], [`format_current`]). Any malformed line makes the whole table
//! [`Error::Malformed`]: a half-parsed table would vouch for whatever survived. The line format,
//! rows keyed on digest, pointers, `grant` lines and the `answered` line, is in
//! notes/packages/installed-programs.md. [`approval`] is the compiled approval: what `jig approve`
//! sends, what the progenitor stores beside the generations, and what a delegated holder's
//! requests are checked against (milestone 911 (scripted installs grant only what the owner's
//! approval file allows)).

//! # BUGS
//!
//! - Nothing collects old generations; a retention rule is owed before frequent installs.
//! - A table is read whole into the caller's buffer, about 140 bytes a row.
//! - A generation holds at most [`GENERATION_MAXIMUM_BYTES`], 64 KiB: about 650 rows with their
//!   pointers. Past it every reader refuses the table and every writer refuses to write it.
//! - Nothing makes the `current` write atomic; a torn write on RedoxFS was not checked.
//! - A table or approval holding a `domain` or `machine_statistics` word (#4830) is malformed to a
//!   reader from before that change, which then vouches nothing. Rolling the progenitor back across
//!   one therefore runs no installed program until the owner reinstalls. It fails closed, as every
//!   earlier new grant word did.
//!
//! Name: ratified 2026-10-18 (calef, "`installed_programs`"). Each row is a program, keyed by its
//! executable's digest, that may run, and vouching goes through the same installer as install and
//! remove, so "installed" covers every row.

#![no_std]

pub use measured_boot::Digest;

mod answered;
pub mod approval;
mod generation;
mod grants;
pub use answered::{Answered, answered, record, records_agree};
pub use generation::*;
pub use grants::{
    DirectoryRights, Grant, Granted, ROOT_ZONE, covers, extras, grants, network_granted,
};
