#![no_std]
// `Result<_, ()>` throughout the build path, for `supervision_contract`'s reason: every failure here is
// a system call that already returned its own error through the ABI, and a second, richer error would be
// inventing detail the kernel did not provide. See that crate's head comment.
#![allow(clippy::result_unit_err)]
//! **The interactive system, built once**: everything the progenitor does, from the table of slot
//! numbers its kernel granted ([`BootEndowment`]) to serving the shell's last `run`.
//! `components/src/progenitor.rs`, the first process on every architecture, calls [`boot`]. No
//! host test can run this crate (it reaches `user_mode_runtime`'s EL0 `asm!`); `script/swish-check`
//! proves it by booting and typing at the prompt.
//!
//! It grants nothing of its own to what it cannot vouch for (§219 (how the shell names an installed
//! program to the spawner)). What [`boot`] builds, the measured load, the spawn service and the
//! full account of each BUGS entry are in `nifeos/record:notes/system-initializer.md`.

//! # BUGS
//! - A refused `console` or `line_editor`, or an absent core component, traps silently.
//! - Measurement is checked once, at load; nothing re-measures a running process.
//! - Pages return LIFO: a reclaimed job region below a live one is a hole until that job ends.
//! - A `graphical_terminal` session takes its 648 pages from the remainder pool, and `^C`
//!   cannot end it.
//! - A kernel that grants no slot 28 leaves every scratch window mapped.
//! - Exhausting the capability table inside `build_child` halts in silence.
//! - A screen-narrowed child or a `graphical_terminal` session is outside `deaths`'s domain, so a
//!   concurrent `ps` does not show it.
//! - Native slot 1 is the source or the `--mem` budget, safe only while no manifest has both.
//! - No boot shows a base digest refusal's UART line: the kernel halts first; host tests cover it.
//! - `refusal_console` copies `console`'s polled transmit per architecture rather than sharing it.
//! - A root with fewer pages left than its growth margin halts in silence: `start_keystroke_sources`
//!   deleted both UARTs, so `refusal_console::say` has nothing to write, and the boot prints no
//!   reason. `script/swish-check` sees it as a boot that never printed its claims.
//! - A grant the resolver refuses fails the spawn without saying why: nothing writes a line here.
//!
//! Name: ratified 2026-08-04 (calef). `BootEndowment` ratified the same day.

mod activation;
mod announcement;
mod base_digest;
mod boot_sequence;
mod boot_steps;
mod child_endowment;
mod children;
mod client_windows;
mod clock_tree;
mod delegated;
mod devices;
mod endowment;
mod fault;
mod file_service_tree;
mod generation_pages;
mod image_loader;
mod image_request;
mod job_grants;
mod job_spawn;
mod layout;
mod ledger_page_source;
mod measurement;
mod non_volatile_memory_express_tree;
#[cfg(test)]
mod receive_tests;
mod refusal_console;
mod region_grant;
#[cfg(test)]
mod release_tests;
mod self_test;
mod served_interfaces;
mod session_end;
#[cfg(test)]
mod session_end_tests;
mod session_ledger;
mod shell_child;
mod spawn_loop;
mod std_layout;
mod wants;

use core::sync::atomic::AtomicU16;
use core::sync::atomic::Ordering::Relaxed;

use activation::{Activating, activate, copy_text, drain, package_manager_parts, serve_installer};
use announcement::*;
pub use boot_sequence::boot;
use children::*;
use client_windows::*;
use clock_tree::*;
use delegated::*;
use devices::{DeviceGrant, Devices, DirectGrant, Endowed};
pub use endowment::{BootEndowment, MountedTreeGrant};
use fault::*;
use file_service_tree::*;
use generation_pages::*;
use image_loader::*;
use image_request::*;
use layout::*;
pub use layout::{
    CHILD_STACK_PAGES, GRANT_MACHINE_PAGE, IMAGE_BUILD_CEILING_PAGES, JOBS_BUDGET_PAGES,
    PROGENITOR_RESERVED_PAGES, SHELL_STACK_PAGES, TABLE_GENERATIONS_PAGES,
};
use ledger_page_source::LedgerSource;
use measurement::*;
use moho_abi::file_system::directory;
use moho_abi::{file_system as fs_operation, terminal as proto};
use process_builder::{
    build_child, forget_thread_control_block, hand_to_requester, retype_into_kernel_object_from,
    retype_into_page_frame_from as retype_page_frame, start_child,
};
use program_table::job_windows::{ReapsDue, Windows};
use program_table::root_growth::ROOT_GROWTH_MARGIN_PAGES;
use program_table::{Program, spawn_protocol};
use self_test::*;
use session_ledger::{OverPool, ROOT_CEILINGS, RootSession, SessionLedger, resolve};
use spawn_loop::*;
use std_layout::{NO_RESOLVERS, Resolvers, StdGrants, StdLayout};
// The tree's only loader, named here rather than qualified at every call.
use supervision_contract::{ChildEndowment, Retention};
use user_mode_runtime::{
    Delivered, Message, address_space_layout_into, call, capability_delete, is_granted,
    map_page_frame, receive, receive_capability_message, receive_message,
    retype_into_kernel_object, retype_into_page_frame, send, send_capability, slice_page_frame,
};
use wants::Wants;
