//! **`user_timetable_keeper`: what keeps a user's schedule running after they disconnect**
//! (milestone 152 (durable delegation), §222 (who holds a user's schedule)).
//!
//! `login` builds one when an authenticated identity asks for its schedule
//! (`login_contract::SCHEDULE`), out of a region split from that user's session budget, and the
//! timetable it builds comes from the same budget. Both are live descendants of the budget, which
//! keeps the session alive once the client leaves: DECISIONS §16 (object revocation) refuses
//! `MemoryRegion::DESTROY` on a parent with a live child, as
//! `kernel::user::login_tests::a_login_session_with_pending_work_refuses_logout_until_the_work_is_gone`
//! proves on a login budget. Its steps: nifeos/record:notes/durable-delegation/user-timetable-keeper.md.

//! # Capability contract (`login_contract::user_timetable_keeper`)
//!
//! - [`READY`], `WRITE`: one readiness or failure word, and at the end `contract::STOPPED`.
//! - [`BUDGET`], `WRITE | GRANT`: the timetable, its jobs and both endpoints are built from it;
//!   `GRANT` because the timetable is handed a split of it.
//! - [`PAGE`], `WRITE`: the registration page, retyped by `login` from this process's own
//!   construction region.
//! - [`ACTIVATION`], [`PACKAGES`], `WRITE`: the caretakers serving the store's `activation/` and
//!   `packages/` read-only, handed on to the timetable.
//! - [`STORE_PAGE`], `WRITE`: the caretakers' staging page, mapped into the timetable, never here.

//! # BUGS
//!
//! - **Nothing restarts a timetable that faults.** This process exits, and the schedule stays on
//!   disk for the next `SCHEDULE` or the boot-time re-deriver.
//! - **The timetable's image is copied twice**: `process_builder::build_child` takes a child's
//!   data only as a copied blob or a mapped frame, and `login` hands this process bytes.
//! - **A durable timetable holds no clock** (`login` has none to pass down), so every calendar line
//!   in a durable schedule is `timetable::Unbacked::WallClock` and never fires.
//!
//! Name: ratified 2026-10-06 (calef, in conversation), replacing the provisional `session`, which
//! collided with every other OS's login session. A keeper holds something alive and does not
//! restart it. Refused `supervisor` (it does not restart a faulted timetable; if it ever does, it is
//! renamed `user_timetable_supervisor`). Refused `caretaker` (it serves no access).

#![no_std]
// Program entry points, not the crates/ library surface milestone 68 (code-quality gates) tracks
// (DECISIONS §107 (`missing_docs` moves to `workspace.lints.rust`)): each `[[bin]]` is its own
// crate root with one `_start`.
#![allow(missing_docs)]
#![no_main]

use login_contract::user_timetable_keeper as contract;
use process_builder::{
    build_child, memory_region_destroy, memory_region_split, retype_into_kernel_object_from,
    start_child,
};
use supervision_contract::{ChildEndowment, Retention};
use timetable::contract as tt;
use user_mode_runtime::{
    Message, capability_delete, exit, reap_thread, receive_message, send, yield_now,
};

/// The readiness endpoint, `WRITE`.
const READY: u64 = contract::READY_SLOT;
/// Everything this process builds, `WRITE`.
const BUDGET: u64 = contract::BUDGET_SLOT;
/// The registration page, `WRITE`.
const PAGE: u64 = contract::PAGE_SLOT;
/// The store's `activation/`, read-only, `WRITE`.
const ACTIVATION: u64 = contract::ACTIVATION_SLOT;
/// The store's `packages/`, read-only, `WRITE`.
const PACKAGES: u64 = contract::PACKAGES_SLOT;
/// The store channel's page, `WRITE`.
const STORE_PAGE: u64 = contract::STORE_PAGE_SLOT;

/// Where the timetable finds its registration page. Any address clear of its program, its stack
/// and the archive at `user_mode_runtime::initial_ramdisk::INITIAL_RAMDISK_VIRTUAL_ADDRESS` would do; this is
/// the one `kernel/src/user/timetable_tests.rs` already uses for the same job.
const TIMETABLE_PAGE_VA: u64 = 0x0600_0000;

/// The timetable's own construction: its segments, which include the
/// `timetable::contract::STAGING_BYTES` buffer (128 KiB, 32 pages of `.bss`, Fork 8 D), its
/// `timetable::contract::STACK_PAGES` stack (104 pages) and its tables. 328 is the 224 measured on
/// the aarch64 debug build, before the buffer, plus the buffer's 32 pages and the stack's growth
/// from 32 to 104. This program's own test fails if it is short.
const TIMETABLE_REGION_PAGES: u64 = 328;
/// The budget the timetable fires jobs from: two 48-page instances and the loader's scratch.
#[cfg(not(feature = "coverage"))]
const JOB_BUDGET_PAGES: u64 = 128;
/// The budget the timetable fires jobs from under the `coverage` feature: two 72-page instances
/// (`components/src/timetable.rs`'s `INSTANCE_PAGES`) and the loader's scratch.
#[cfg(feature = "coverage")]
const JOB_BUDGET_PAGES: u64 = 176;
// What this process splits must fit what `login` gives it, with the two endpoints' pages beside.
const _: () = assert!(
    TIMETABLE_REGION_PAGES + JOB_BUDGET_PAGES
        < login_contract::durable::USER_TIMETABLE_KEEPER_BUDGET_PAGES
);

/// How many times to retry a reap or a destroy that finds something still standing on its region.
/// The same net `components/src/timetable.rs` keeps, for the same reason.
const ATTEMPTS: usize = 1024;

program_coverage::program_entry!(start);

/// Build and start the timetable, then hold it until it dies.
///
/// `image_len` (`a0`) is the length of `timetable`'s image, which `login` copies in at
/// `login_contract::user_timetable_keeper::TIMETABLE_VA`.
fn start(image_len: u64, _a1: u64, _a2: u64) -> ! {
    // SAFETY: `login` copies `image_len` bytes to `TIMETABLE_VA` before this process runs
    // (`login_contract::user_timetable_keeper`'s contract), and nothing writes them afterwards.
    let image = unsafe {
        core::slice::from_raw_parts(contract::TIMETABLE_VA as *const u8, image_len as usize)
    };
    let Ok(elf) = static_elf::Elf::parse(image) else {
        fail(3)
    };

    // The one endpoint this process ever waits on, and the timetable's supervision endpoint.
    let Ok(e) = retype_into_kernel_object_from(BUDGET, moho_abi::object_type::RENDEZVOUS) else {
        fail(4)
    };
    // The endpoint the timetable reaps its own jobs through. Not read here.
    let Ok(deaths) = retype_into_kernel_object_from(BUDGET, moho_abi::object_type::RENDEZVOUS)
    else {
        fail(5)
    };
    let Ok(jobs) = memory_region_split(BUDGET, JOB_BUDGET_PAGES) else {
        fail(6)
    };
    let Ok(region) = memory_region_split(BUDGET, TIMETABLE_REGION_PAGES) else {
        fail(7)
    };

    let built = build_child(
        BUDGET,
        region,
        &elf,
        &ChildEndowment {
            placed: &[
                (tt::BUDGET_SLOT, jobs, moho_abi::rights::SPEND_ONLY),
                (
                    tt::DEATHS_SLOT,
                    deaths,
                    moho_abi::rights::READ | moho_abi::rights::GRANT,
                ),
                (tt::ACTIVATION_SLOT, ACTIVATION, moho_abi::rights::WRITE),
                (tt::PACKAGES_SLOT, PACKAGES, moho_abi::rights::WRITE),
            ],
            maps: &[
                (
                    TIMETABLE_PAGE_VA,
                    PAGE,
                    moho_abi::address_space::MAP_READ_WRITE,
                ),
                (
                    tt::STORE_PAGE_VA,
                    STORE_PAGE,
                    moho_abi::address_space::MAP_READ_WRITE,
                ),
            ],
            fault: Some(e),
            stack_pages: tt::STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    );
    let Ok(child) = built else { fail(8) };
    // Forever (`a0 == 0`): the timetable stops when its document is emptied, not after a count.
    // No archive (`a1 == 0`): it is in store mode.
    if !start_child(child, 0, 0, TIMETABLE_PAGE_VA) {
        fail(9)
    }
    // The timetable holds its own copies now. `jobs` is kept: it is a child of `BUDGET`, and
    // `BUDGET` cannot come down until it does.
    capability_delete(deaths);
    capability_delete(PAGE);
    capability_delete(ACTIVATION);
    capability_delete(PACKAGES);
    capability_delete(STORE_PAGE);

    send(READY, contract::READY, 0, 0);

    // Only the kernel sends here: the timetable's death, since no job holds this endpoint (Fork 6
    // C). The reap still decides, so a message that is not the timetable's death is skipped rather
    // than believed.
    loop {
        let Message {
            w0: event, w1: tid, ..
        } = receive_message(e).into_message();
        let death = matches!(
            event,
            moho_abi::fault::EVENT_EXIT
                | moho_abi::fault::EVENT_FAULT
                | moho_abi::fault::EVENT_ARGUMENT
        );
        if death && reaped(e, tid) {
            break;
        }
    }

    // The reap took the timetable's own region with it. It drained its jobs before it stopped, so
    // `jobs` is empty; then `BUDGET` has no children and comes down too, taking both endpoints.
    // What is left of this session is the region `login` built this process from, which `login`
    // reclaims once it reads the timetable's exit word. `region`'s name is stale by now.
    let _ = region;
    destroy(jobs);
    destroy(BUDGET);
    // Say so, and wait to be taken: `login` reclaims this process only after it has this word, so
    // its region is never destroyed under the two destroys above.
    send(READY, contract::STOPPED, 0, 0);
    exit()
}

/// `REAP` the thread a death message names, retrying while its region still holds something that
/// can run. `false` if this endpoint does not supervise it, which is how a forged death reads.
fn reaped(e: u64, tid: u64) -> bool {
    for _ in 0..ATTEMPTS {
        let r = reap_thread(e, tid);
        if r == 0 {
            return true;
        }
        if r == moho_abi::Error::NotSupervised as i64 || r == moho_abi::Error::StillAlive as i64 {
            return false;
        }
        yield_now();
    }
    false
}

/// `MemoryRegion::DESTROY`, retried while something in the region can still run.
fn destroy(r: u64) {
    for _ in 0..ATTEMPTS {
        if memory_region_destroy(r) {
            return;
        }
        yield_now();
    }
}

/// Report a failure to `login`, which is waiting for exactly one word, and stop.
fn fail(step: u64) -> ! {
    send(READY, contract::FAILED | step, 0, 0);
    exit()
}

user_mode_runtime::panic_handler!();
