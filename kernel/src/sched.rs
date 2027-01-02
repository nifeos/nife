//! A round-robin scheduler, and the preemption that makes it mean something.
//!
//! The timer fires, the handler calls [`schedule`], and the CPU is taken from a thread that never
//! asked to give it up (DECISIONS §5 (preemptive threads with real stacks)). Three rules hold:
//! release the run-queue lock before switching, keep interrupts masked across the switch, and
//! have a brand-new thread unmask its own interrupts. nifeos/record:notes/threads.md says why breaking each is a
//! bug (its "Three rules" and "A brand-new thread unmasks its own interrupts"), and
//! nifeos/record:notes/scheduler.md covers the per-core queues, placement and stealing.

use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

use generational_table::Key;
use intrusive_queue::Unqueued;
use thread_wake_handshake::{SwitchOutVerdict, WakeVerdict};

use crate::cpu;
use crate::sync::rank;
use crate::thread::{
    CallId, CapabilityTableLock, Context, QuotaToken, State, Thread, ThreadId, Wait, WaitRole,
    switch_to,
};

// Each child is part of this module split across files (§271 (the scheduler file splits into
// submodules of `sched`)), not a client of it: it takes `use super::*` to reach `IPC_TABLES` and
// the thread table, and is re-exported whole, so every path outside `sched` is unchanged.
mod address_wait;
mod capabilities;
mod configure;
mod inspection;
mod interrupt_route;
mod ipc_tables;
mod notification;
mod placement;
mod process;
mod region_reaping;
mod rendezvous;
mod spawning;
mod stall_report;
mod suspension;
mod switch_decision;
mod thread_control_block;
mod thread_table;
mod timer;

#[cfg(feature = "system_tests")]
pub use address_wait::clear_word;
pub use address_wait::{address_wait, address_wake, is_current_space};
#[cfg_attr(not(feature = "system_tests"), allow(unused_imports))]
pub use address_wait::{address_wait_queued, address_wait_waiters};
pub use capabilities::*;
#[cfg(target_arch = "riscv64")]
pub use configure::current_thread_pointer;
#[cfg(any(test, feature = "system_tests", feature = "cycle_counter_grant"))]
#[cfg_attr(not(any(test, feature = "system_tests")), allow(unused_imports))] // as the function
pub use configure::grant_cycle_counter;
#[cfg(any(
    feature = "system_tests",
    all(feature = "bench", feature = "cycle_counter_grant")
))]
pub use configure::grant_cycle_counter_to_current;
pub use configure::{
    configure_thread_control_block, configure_thread_control_block_joining,
    configure_thread_control_block_with_thread_pointer, set_thread_pointer,
};
pub use inspection::*;
pub use interrupt_route::*;
pub use ipc_tables::*;
pub use notification::*;
pub use placement::*;
pub(crate) use process::{MAXIMUM_PROCESSES, delegate_capability};
pub use process::{ProcessId, create_process_from, destroy as destroy_process, with_holders};
#[cfg(feature = "system_tests")]
pub use process::{
    is_process_asleep, names_its_own_table, process_state, process_threads_started,
    reap_corpses_now, reap_stranded_member_around, strand_member, strand_member_mid_switch,
    take_teardown_visits,
};
pub use region_reaping::*;
pub use rendezvous::*;
pub use spawning::*;
pub use suspension::{resume_thread_control_block, suspend_thread_control_block};
#[cfg(feature = "system_tests")]
pub use switch::finish_switch_out_now;
pub use thread_control_block::*;
pub use thread_table::*;
pub use timer::*;

/// **Per-cpu ring of the last few scheduler events** (module name provisional): the last
/// [`trace::DEPTH`] events each core performed, which [`dump_threads`] prints, so the path into a
/// wedge is on the serial log. One writer per ring, its own core; compiled out of `--features
/// bench` builds. See nifeos/record:notes/scheduler-instruments.md.
#[cfg(not(feature = "bench"))]
mod trace;

/// The bench build's no-op twin of [`trace`]: same names, same signatures, nothing recorded, so
/// the benchmark numbers the tripwire watches never measure the instrument and the call sites
/// need no `cfg` of their own.
#[cfg(feature = "bench")]
#[path = "sched/trace_disabled.rs"]
mod trace;

/// **A corruption tripwire over `IpcTables`'s registries** (module name provisional): armed, it
/// re-reads the thread table and the rendezvous registry on each tick and prints every byte that
/// changed. It shows rather than judges. Unarmed it costs one relaxed load per tick; compiled out
/// of `--features bench` builds. See nifeos/record:notes/scheduler-instruments.md.
///
/// # BUGS
///
/// - Nothing calls it, so nothing outside its own kernel test exercises arming it.
#[cfg(not(feature = "bench"))]
// An exception, marked as AGENTS.md asks: nothing arms this today, and it is kept because it is
// how a board hang gets diagnosed. nifeos/record:notes/scheduler-instruments.md has the case for keeping it.
#[allow(dead_code)]
mod canary;

/// The bench build's no-op twin of [`canary`], so the call sites carry no `cfg` of their own.
#[cfg(feature = "bench")]
#[path = "sched/canary_disabled.rs"]
mod canary;

#[cfg(test)]
mod tests;

mod current;
mod departure;
mod ipc_outcome;
mod preemption;
#[cfg(feature = "system_tests")]
mod slow_switch;
mod switch;
mod waking;

use current::*;
use departure::*;
pub use departure::{argument_fault, exit, exit_thread, fault, yield_now};
use ipc_outcome::*;
pub use ipc_outcome::{take_ipc_aborted, take_ipc_refused, take_receive_table_full};
use preemption::*;
pub use preemption::{on_tick, preempt_if_needed, sample_tick};
#[cfg(feature = "system_tests")]
pub use slow_switch::slow_every_switch_on;
pub(crate) use switch::finish_switch;
use switch::*;
pub use switch::{initialize, is_running, mark_current_fp_live, schedule};
use waking::*;
