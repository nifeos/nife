//! The capability shell, at EL0: designation is authorization (nifeos/record:notes/grant-expression.md). Naming
//! a resource on the command line grants it, a program that names nothing gets only the report
//! channel every spawn carries, and `caps <command>` previews exactly what a line would grant.
//! `grant_plan` parses and checks the line on the host; this program turns a checked grant into
//! delegated capabilities from only what it holds ([`holdings`]). It holds its clock `READ`
//! without `GRANT`, so it can read one and cannot hand one on. See nifeos/record:notes/shell/the-program.md.

//! # Capability contract
//!
//! - slot 0: the terminal rendezvous (CALL: `Operation::WRITE` / `Operation::READ_LINE`).
//! - slot 1: a spawn rendezvous (direct the progenitor to start a program; `program_table::spawn_protocol`).
//! - slot 2: a result rendezvous (receive a spawned program's answer).
//! - slot 3: the interactive shell's own region (see `SHELL_OWN_REGION_PAGES`), which it retypes
//!   from and splits nothing from; in an isolated child and the test roles, an untyped budget,
//!   the memory they grant with `--mem`.
//! - `OUT_VA` (text out) and `LINE_VA` (lines in): pages shared with the terminal. The directory
//!   ([`DIR_TERMINAL`], slot 4) and the clock page ([`CLOCK_SLOT`], from `x2`) move with the
//!   boot's wiring, so their numbers are not constants.

//! # BUGS
//!
//! - A child holding the result endpoint can send `SPAWN_FAILED`, `SPAWN_NO_DISPLAY` or a wrong
//!   exit status about itself, never another job; a badged copy per sender would close it.
//! - A job that faults reaches the prompt as [`swish::FAULTED_SENTENCE`] with `$?` 1, but one that
//!   hangs without faulting hangs the prompt, and only an interruptible spawn ends with `^C`.
//! - A fault reported while watching a screen-narrowed tail arrives one command late
//!   (`job_undertaker`'s `BUGS`).
//!
//! Name: ratified 2026-08-01 (calef), replacing `shell`. Refused `shell` (a category, where `bash`
//! and `fish` are identities), `capsh` (Linux's libcap ships one) and `sheesh` (dated, and an
//! interjection). A swish goes through the net touching nothing: least authority in one word.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]
// `Vec::push_within_capacity`: the only way this shell adds to a `Vec`, because it cannot allocate
// behind the caller's back (see [`heap`]).
#![feature(vec_push_within_capacity)]

use grant_plan::expansion::{BatchExpander, Expander, NameSet, Resume};
use grant_plan::line::{self, Line, Source};
use grant_plan::navigation::{self as grant_navigation, DirectoryPath, PathError, Step};
use grant_plan::{
    CommandLine, DirectoryGrant as GrantDir, Endowment, Error, Escalation, InterruptAction,
    ParsedInvocation, Streams, TouchOperands,
};
use moho_abi::file_system::directory_entry;
use moho_abi::{file_system, terminal as proto};
use program_table::{Program, job_channel_page, spawn_protocol};
use swish::{Route, Say, Status, Untimed, sequence};
use user_mode_runtime::mapped_window::MappedWindow;
use user_mode_runtime::{
    Message, call, capability_delete, counter_hertz, counter_ticks, destroy_memory_region, exit,
    monotonic_nanoseconds, reap_thread, receive, receive_capability, receive_message,
    retype_into_kernel_object, retype_sleeper, send, sleep_until, split_memory_region,
    thread_control_block_resume, thread_control_block_suspend, yield_now,
};

// **The shell is a directory of modules** (milestone 844 (the shell program is split along its
// seams), §273 (the shell program becomes a directory of modules)), and this file is their index
// (§282 (when a file is split, the parent becomes an index)). What four or more of the modules
// use has children of its own: `wiring`, `terminal`, `directory` and `status`. The globs below
// are how a module names what a sibling lends it with `pub(super)`.
mod capabilities;
mod held;
mod isolation;
mod jobs;
mod navigation;
mod pipeline;
mod prompt;
mod running;
mod scope;
mod vouch_confirmation;
mod witness;

use capabilities::*;
use jobs::*;
use navigation::*;
use pipeline::*;
use prompt::*;
use scope::*;
use witness::*;

mod commands;
mod directory;
mod entry;
mod status;
mod terminal;
mod wiring;

use commands::*;
use directory::*;
use isolation::*;
use running::*;
use status::*;
use terminal::*;
use wiring::*;

/// **Every allocation this shell makes, and every one of them can fail.** calef's first condition:
/// the boot shell is the owner's root console, so running out of heap is a refusal with a sentence
/// ([`Say::HeapFull`]) and never a panic. Nothing outside this module names `alloc`, and nothing in
/// it calls an allocating method that panics on failure: capacity is reserved with
/// `try_reserve_exact`, and elements go in with `push_within_capacity`, which cannot allocate.
/// The compiler holds the first half, and `script/lint` holds that the declaration stays in
/// `heap.rs`.
mod heap;

use heap::initialize_heap;

user_mode_runtime::panic_handler!();
