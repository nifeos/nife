//! **`root_supervisor`'s parent in the kernel's `authority_tests`** (milestone 811 (the boot
//! services leave the kernel), fork 4). It stands where the progenitor stands on a real boot: it
//! reads the tree's programs out of the archive, builds `root_supervisor` from those bytes with
//! `process_builder::supervision_tree`, the same call the progenitor makes, and starts it. Then it
//! exits, holding nothing the tree needs.
//!
//! The plan supervises `first_attempt_crasher` twice, under `supervision_contract::SUB_SERVER_LABELS`:
//! once from the attempt it crashes on and once from one it finishes, so a supervisor that
//! confused the two would restart the wrong one.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68 (one lint policy)'s ratchet
// tracks (DECISIONS §107 (`missing_docs` moves to `workspace.lints.rust`)): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use process_builder::supervision_tree::{Program, Tree, build_supervision_tree};
use supervision_contract::tree_plan::{Grant, Source};
use supervision_contract::{REPORT_FAILED, SUB_SERVER_LABELS};
use user_mode_runtime::send;

/// What the kernel test grants us, in `spawn_progenitor_shaped`'s shape.
const UT: u64 = 0; // our budget: our own scratch, root_supervisor's instance and its budget
const REPORT: u64 = 1; // WRITE|GRANT, which root_supervisor gets a copy of

/// Pages `root_supervisor`'s own instance is built in on an ordinary build: its segments, its
/// stack, its tables, the plan page and every image the plan names.
#[cfg(not(feature = "coverage"))]
const ROOT_INSTANCE_PAGES: u64 = 224;

/// Pages `root_supervisor`'s own instance is built in under coverage: its 44 segment pages, 8-page
/// stack, startup page, plan page, stripped images (spawner 65, `sub_server_supervisor` 44, two
/// `first_attempt_crasher` blobs of 31 each) and TCB, which is 226 leaf frames before address-space
/// page tables.
#[cfg(feature = "coverage")]
const ROOT_INSTANCE_PAGES: u64 = 384;

/// Pages of `root_supervisor`'s construction budget on an ordinary build: two spawners with their
/// images and budgets, `sub_server_supervisor`, and the endpoints between them.
#[cfg(not(feature = "coverage"))]
const ROOT_BUDGET_PAGES: u64 = 704;

/// Pages of `root_supervisor`'s construction budget under coverage: the instrumented leaf frames
/// for two spawners (49 segments, 4 stack, startup, plan and 31-page crasher blob, plus a TCB and
/// 112-page budget each), `sub_server_supervisor` (28 segments, 4 stack, startup, plan and TCB),
/// and six rendezvous pages, 439 leaf frames before address-space page tables.
#[cfg(feature = "coverage")]
const ROOT_BUDGET_PAGES: u64 = 1024;

/// Each instance of the crasher on an ordinary build: segments, stack, tables and thread.
#[cfg(not(feature = "coverage"))]
const CRASHER_INSTANCE_PAGES: u64 = 48;

/// Each instrumented instance of the crasher: 15 segment pages, 4 stack, startup and TCB, 21 leaf
/// frames before address-space page tables.
#[cfg(feature = "coverage")]
const CRASHER_INSTANCE_PAGES: u64 = 80;

/// Each crasher spawner's budget: one instance and the spawner's scratch tables. The spawner
/// splits its scratch off first, so each reaped instance is the topmost child and gives all of its
/// pages back; every restart the supervisor's limit allows fits in this.
const CRASHER_BUDGET_PAGES: u64 = CRASHER_INSTANCE_PAGES + 32;

program_coverage::program_entry!(start);

fn start(_a0: u64, initial_ramdisk_len: u64, _a2: u64) -> ! {
    // SAFETY: forwarded from user_mode_runtime::initial_ramdisk::bytes's own contract.
    let archive = unsafe { user_mode_runtime::initial_ramdisk::bytes(initial_ramdisk_len) };
    let Ok(fs) = nifefs::Fs::parse(archive) else {
        bail(30)
    };
    let (Some(root), Some(spawner), Some(sub_server_supervisor), Some(crasher)) = (
        fs.read("root_supervisor"),
        fs.read("spawner"),
        fs.read("sub_server_supervisor"),
        fs.read("first_attempt_crasher"),
    ) else {
        bail(31)
    };
    let Ok(root) = static_elf::Elf::parse(root) else {
        bail(32)
    };
    // The crasher reads its attempt from its second argument, so a rebuild starts one past the
    // first: the one that crashed at attempt 0 then finishes.
    let program = |(label, first_attempt): (u64, u64)| Program {
        label,
        instance_pages: CRASHER_INSTANCE_PAGES,
        budget_pages: CRASHER_BUDGET_PAGES,
        stack_pages: supervision_contract::CHILD_STACK_PAGES,
        first_arguments: [0, first_attempt, 0],
        restart_arguments: [0, first_attempt + 1, 0],
        passed: &[],
        grants: &[Grant {
            source: Source::Report,
            rights: moho_abi::rights::WRITE,
            badge: 0,
        }],
        maps: &[],
        reset: None,
        image: crasher,
    };
    let supervised = SUB_SERVER_LABELS.map(program);
    let tree = Tree {
        root: &root,
        spawn_server: spawner,
        sub_server_supervisor,
        supervised: &supervised,
    };

    let (Ok(instance), Ok(budget)) = (
        process_builder::memory_region_split(UT, ROOT_INSTANCE_PAGES),
        process_builder::memory_region_split(UT, ROOT_BUDGET_PAGES),
    ) else {
        bail(33)
    };
    let Ok(child) = build_supervision_tree(UT, instance, &tree, budget, REPORT, None) else {
        bail(34)
    };
    if !process_builder::start_child(child, 0, 0, 0) {
        bail(35)
    }
    user_mode_runtime::exit()
}

/// Report which stage failed, in `root_supervisor`'s stage codes' space, then trap.
fn bail(stage: u64) -> ! {
    send(REPORT, REPORT_FAILED, stage, 0);
    process_builder::fail()
}

user_mode_runtime::panic_handler!();
