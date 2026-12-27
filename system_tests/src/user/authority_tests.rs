use super::test_programs::spawn_progenitor_shaped;
use crate::sched;

/// The report protocol, matching user/src/suptree.rs (the same convention the net client's
/// selectors follow: userspace owns the definition, the test mirrors it).
const REPORT_CONSTRUCTION_AUTHORITY_DROPPED: u64 = 1;
const REPORT_SERVER_RAN: u64 = 2;
const REPORT_SUP_SAW_DEATH: u64 = 3;
const REPORT_SUP_GAVE_UP: u64 = 4;
const REPORT_FAILED: u64 = 9;
/// `sub_server_supervisor`'s two children: the label it gives each, and the attempt each starts
/// at. Mirrors `supervision_contract::SUB_SERVER_LABELS` (milestone 105 (the two forks)). The first starts at the
/// attempt `first_attempt_crasher` crashes on and the second at one it finishes, so the two must be
/// told apart for the right one to be restarted.
const LABEL_CRASHES: u64 = 0x1abe_0a01;
const LABEL_FINISHES: u64 = 0x1abe_0b02;
const FIRST_ATTEMPT_FINISHES: u64 = 10;

/// Pages in `supervision_tree_parent`'s budget. It builds `root_supervisor` out of this and gives
/// it its construction budget, which it splits each spawner's budget from and then deletes; the
/// spawners' splits are the only memory the tree spends afterwards.
#[cfg(not(feature = "coverage"))]
const PARENT_BUDGET_PAGES: u64 = 1024;

/// Pages in `supervision_tree_parent`'s budget under coverage: its splits of 384 instance pages
/// and 1024 budget pages total 1408, where the root instance holds 226 instrumented leaf frames
/// before address-space page tables, leaving 128 pages for its own scratch.
#[cfg(feature = "coverage")]
const PARENT_BUDGET_PAGES: u64 = 1536;

/// **Spawn the tree's parent the way the kernel spawns the progenitor**, and return the report
/// endpoint every process in the tree holds a WRITE view of.
///
/// The parent builds `root_supervisor` through `process_builder::supervision_tree`, the call the
/// progenitor makes on a real boot, so the tree is handed its programs' bytes and never the
/// archive (milestone 811 (the boot services leave the kernel), fork 4). Its endowment is `spawn_elf_child_builder`'s
/// (`INITIAL_RAMDISK_VIRTUAL_ADDRESS`, an untyped in slot 0, a report endpoint in slot 1) so what is
/// being tested is the tree's *choices*, not a privileged shortcut.
fn spawn_tree() -> (sched::RendezvousId, u64) {
    // From a region the run owns and reclaims, as `live_swap_tests::spawn_swapper` does.
    let report_region = crate::memory_region::create(1).expect("no region for the report endpoint");
    let report = sched::create_rendezvous_from(report_region).expect("no report rendezvous");
    spawn_progenitor_shaped(
        "supervision_tree_parent",
        PARENT_BUDGET_PAGES,
        crate::capability_object::Rights::ALL,
        report,
        crate::capability_object::Rights::WRITE.union(crate::capability_object::Rights::GRANT),
        &[],
        None,
        0,
    );
    (report, report_region)
}

/// How many reports a healthy run of the tree makes: the progenitor's drop; the crashing child's first
/// instance running, its crash reaching the supervisor, its replacement running, and the
/// replacement's clean exit reaching the supervisor; and the finishing child running once and its
/// clean exit reaching the supervisor. Exactly seven, which is itself an assertion: an eighth would
/// mean the supervisor restarted something it should have left finished, or a tier-one server died.
const EXPECTED_REPORTS: usize = 7;

/// **Run one tree from spawn to quiescence**, returning every report it made.
///
/// Runs it to the end rather than stopping at the first interesting message, for a reason worth
/// recording: a half-run tree keeps building processes in the background, and the first version of
/// these tests left one running, which broke a *later* test's thread accounting
/// (`destroy_force_kills_a_runaway` counts threads before and after). A test that leaves work
/// running is a test that fails somebody else.
///
/// The order of the seven is not fixed (the progenitor's drop races the sub-server's first run), so callers
/// filter by kind; within a kind the order is causal and asserted.
fn run_tree() -> [[u64; 5]; EXPECTED_REPORTS] {
    let (report, report_region) = spawn_tree();
    let mut msgs = [[0u64; 5]; EXPECTED_REPORTS];
    for slot in msgs.iter_mut() {
        let msg = sched::ipc_receive(report);
        assert_ne!(
            msg[0], REPORT_FAILED,
            "the supervision tree could not be built: stage {}",
            msg[1]
        );
        assert_ne!(
            msg[0], REPORT_SUP_GAVE_UP,
            "the supervisor exhausted its retry budget ({} restarts): the replacement should \
             have survived",
            msg[1],
        );
        *slot = msg;
    }

    // Let the tree settle, then prove it has nothing more to say. A parked sender here means a
    // sixth report exists, which is how "the supervisor did not restart a finished server" is
    // proven without a blocking receive that would hang when the code is right.
    for _ in 0..400 {
        sched::yield_now();
    }
    assert_eq!(
        sched::rendezvous_waiting_senders(report),
        0,
        "the tree made more than {EXPECTED_REPORTS} reports: something acted after the \
         sub-server finished",
    );
    sched::reclaim_region(report_region).expect("the report endpoint's region did not come back");
    msgs
}

/// Every report of one kind, in arrival order.
fn of_kind(msgs: &[[u64; 5]; EXPECTED_REPORTS], kind: u64) -> impl Iterator<Item = &[u64; 5]> {
    msgs.iter().filter(move |m| m[0] == kind)
}

/// **The progenitor drops its construction authority, and the drop is real.**
///
/// `root_supervisor` builds its servers, deletes the wiring capabilities and then the untyped
/// budget, and immediately tries to retype a page and a kernel object. Both must fail with
/// `NoSuchSlot` (there is nothing there), not `NotPermitted` (there is something you may not use):
/// the capability is *gone*, not narrowed. It is reported from inside the process, because what
/// matters is what the *holder* can do, and only the holder can ask.
///
/// Falsification: replayable `system_tests/falsifications/user.authority_tests.the_root_supervisor_drops_its_construction_authority_and_cannot_build_again.patch`
#[test_case]
fn the_root_supervisor_drops_its_construction_authority_and_cannot_build_again() {
    let msgs = run_tree();
    let dropped = of_kind(&msgs, REPORT_CONSTRUCTION_AUTHORITY_DROPPED)
        .next()
        .expect("progenitor never reported dropping its budget");
    assert_eq!(
        dropped[1], 1,
        "progenitor still built a page or a kernel object after deleting its untyped: the authority \
         was not actually dropped",
    );
    assert_eq!(
        dropped[2], 1,
        "using the dropped budget failed with error {} (negated), not NoSuchSlot: the slot \
         should be empty, not merely restricted",
        dropped[2],
    );
}

/// **A dead sub-server is restarted by its own supervisor, in userspace, and the progenitor cannot
/// have helped.**
///
/// Attempt 0 crashes; its supervisor gets the kernel's fault message, reaps the corpse (§32 (a
/// supervisor may collect a corpse)) and starts attempt 1, which exits and is **not** restarted.
/// The progenitor has deleted its untyped by then, so it cannot have built the replacement. It also
/// proves restart by label (milestone 105); see nifeos/record:notes/system-test-modules.md.
///
/// Falsification: unfalsified. Renamed by milestone 405 (the nine `INIT` roles), which ran it green
/// on all three architectures but did not break the code it guards to watch it go red.
#[test_case]
fn a_dead_sub_server_is_restarted_by_its_supervisor_not_by_the_root() {
    let msgs = run_tree();

    let attempts = |n: u64| {
        of_kind(&msgs, REPORT_SERVER_RAN)
            .filter(|m| m[1] == n)
            .count()
    };
    assert_eq!(
        attempts(0),
        1,
        "the crashing child's first instance should run once"
    );
    assert_eq!(
        attempts(1),
        1,
        "the crashed sub-server was not restarted as attempt 1 exactly once: the supervisor's \
         restart policy did not run, or ran with the wrong state",
    );
    assert_eq!(
        of_kind(&msgs, REPORT_SERVER_RAN).count(),
        3,
        "an unexpected instance ran: the supervisor restarted a server that had finished",
    );

    let mut crashing = of_kind(&msgs, REPORT_SUP_SAW_DEATH).filter(|m| m[1] == LABEL_CRASHES);
    let crash = crashing.next().expect("the supervisor saw no death");
    assert_eq!(
        crash[2],
        moho_abi::fault::EVENT_FAULT,
        "the crash should reach the supervisor as a FAULT event",
    );
    // The other half of §26's "both events flow": a clean exit must arrive as EXIT, because that
    // is what lets a userspace policy tell "finished" from "crashed" without guessing.
    let finished = crashing
        .next()
        .expect("the replacement's clean exit never reached the supervisor");
    assert_eq!(
        finished[2],
        moho_abi::fault::EVENT_EXIT,
        "attempt 1 exited cleanly, so the supervisor must see EXIT, not FAULT",
    );
    assert!(
        crashing.next().is_none(),
        "the crashing child died more than twice under its label",
    );

    // The supervisor told its two children apart by label alone (milestone 105, §148 (resolves by
    // asking the kernel) as amended). The finishing child, whose first attempt was 10, must have
    // run once and died once under its own label. A supervisor that confused the two would have
    // restarted it.
    let mut finishing = of_kind(&msgs, REPORT_SUP_SAW_DEATH).filter(|m| m[1] == LABEL_FINISHES);
    assert_eq!(
        finishing.next().map(|m| m[2]),
        Some(moho_abi::fault::EVENT_EXIT),
        "the finishing child's clean exit did not arrive under its label",
    );
    assert!(
        finishing.next().is_none(),
        "the finishing child died more than once"
    );
    assert_eq!(
        of_kind(&msgs, REPORT_SERVER_RAN)
            .filter(|m| m[1] == FIRST_ATTEMPT_FINISHES)
            .count(),
        1,
        "the finishing child ran other than once: the supervisor confused it with the one that crashed",
    );
}
