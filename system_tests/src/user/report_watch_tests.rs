//! **A report's receiver hears, by name, that the program writing it died** (`user::report_watch`,
//! what the benchmark boot's rows wait through).
//!
//! The subject is `first_attempt_crasher`, run the way a bench row runs its program: in a kernel
//! thread (`user::run`) supervised on the rendezvous it reports on. It sends one message, then
//! faults on attempt 0 and exits on any other, so it is a program that dies before the report its
//! receiver waits for, both ways. Without the watch each of these tests would block in `RECEIVE`
//! until the suite's time limit.
//!
//! These read kernel internals no system call shows: whether a corpse's death message has left
//! the rendezvous (`sched::take_delivered_death`, under the watch) and whether the corpse was
//! freed (`sched::is_thread_present`). A program on the same rendezvous receives only words, and
//! the words of a death message and of a short byte-sink message begin alike.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.

use super::report_watch::{self, Died, Watched};
use super::*;
use crate::capability_object::{Rights, rendezvous_capability};
use crate::sched;

/// The program's name, as the failure names it.
const NAME: &str = "first_attempt_crasher";
/// The attempt it faults on; any other exits cleanly.
const ATTEMPT_FAULTS: u64 = 0;
const ATTEMPT_EXITS: u64 = 1;
/// `supervision_contract::REPORT_SERVER_RAN`, the first word of the one message it sends.
const REPORT_SERVER_RAN: u64 = 2;
/// The unmapped address its fault loads from (`fixtures/src/first_attempt_crasher.rs`).
const BAD_ADDRESS: u64 = 0x00A5_0000;

/// A fresh report rendezvous, from a region the run owns and reclaims.
fn a_report() -> sched::RendezvousId {
    let region = crate::memory_region::create(1).expect("no region for the report rendezvous");
    sched::create_rendezvous_from(region).expect("no report rendezvous")
}

/// Run `first_attempt_crasher` at `attempt`, supervised on `report` and writing to it, as
/// `bench::el0` runs a row's program.
fn spawn_watched(report: sched::RendezvousId, attempt: u64) -> crate::thread::ThreadId {
    let image = program(NAME).expect("no first_attempt_crasher program in the initial ramdisk");
    sched::spawn(move || {
        sched::supervise_current_thread(report, 0);
        run(
            image,
            Spawn {
                arg0: 0,
                arg1: attempt,
                arg2: 0,
                grants: &[rendezvous_capability(report, Rights::WRITE)],
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("could not spawn first_attempt_crasher")
}

/// The first message is the program's own, and passes through as words.
fn its_one_message(report: sched::RendezvousId, watched: &mut [Watched]) {
    let words = report_watch::receive(report, watched).expect("it died before its first message");
    assert_eq!(
        words[0], REPORT_SERVER_RAN,
        "the program's own message did not come through first"
    );
}

/// A fault after the program's first message fails the next receive with its name, its pc and the
/// address it faulted on, and the corpse is freed. The death is left to queue before the receive,
/// so this takes it from the sender queue.
///
/// Falsification: unfalsified. No replay patch exists yet. Dropping the `take_delivered_death` check from `report_watch::receive` should turn it red by hanging in `RECEIVE`.
#[test_case]
fn a_watched_program_that_faults_fails_the_receive_with_its_name() {
    let report = a_report();
    let tid = spawn_watched(report, ATTEMPT_FAULTS);
    let watched = &mut [Watched::new(NAME, tid)];
    its_one_message(report, watched);
    assert!(
        wait_for(|| sched::rendezvous_waiting_senders(report) > 0),
        "the program never faulted after its first message"
    );
    match report_watch::receive(report, watched) {
        Err(Died::Faulted { name, pc, address }) => {
            assert_eq!(name, NAME);
            assert_eq!(
                address, BAD_ADDRESS,
                "the fault address is not the program's"
            );
            assert_ne!(pc, 0, "the fault carried no pc");
        }
        other => panic!("a faulted program read as {other:?}"),
    }
    assert!(
        !sched::is_thread_present(tid),
        "the watch took the death but left the corpse"
    );
}

/// An exit before the report is complete is a failure too, named the same way. The receive is
/// already waiting when the exit comes, or the exit waits for it, whichever the race gives.
///
/// Falsification: unfalsified. No replay patch exists yet. Treating every exit as expected in `report_watch` should turn it red.
#[test_case]
fn a_watched_program_that_exits_early_fails_the_receive_with_its_name() {
    let report = a_report();
    let tid = spawn_watched(report, ATTEMPT_EXITS);
    let watched = &mut [Watched::new(NAME, tid)];
    its_one_message(report, watched);
    assert_eq!(
        report_watch::receive(report, watched),
        Err(Died::Exited { name: NAME })
    );
    assert!(
        !sched::is_thread_present(tid),
        "the watch took the death but left the corpse"
    );
}

/// A program allowed to exit first is collected without a failure once the report is complete,
/// and freed: a bench row ends with every watched program gone.
///
/// Falsification: unfalsified. No replay patch exists yet. Leaving out the `reap_corpse` call in `take_delivered_death` should turn it red.
#[test_case]
fn an_expected_exit_is_collected_and_freed() {
    let report = a_report();
    let tid = spawn_watched(report, ATTEMPT_EXITS);
    let watched = &mut [Watched::new(NAME, tid)];
    its_one_message(report, watched);
    assert_eq!(report_watch::collect_exits(report, watched), Ok(()));
    assert!(
        !sched::is_thread_present(tid),
        "collecting the exit left the corpse"
    );
}

/// A fault is a failure even after the report is complete.
///
/// Falsification: unfalsified. No replay patch exists yet. Ignoring the death event in `collect_exits` should turn it red.
#[test_case]
fn a_fault_after_the_report_still_fails_the_collection() {
    let report = a_report();
    let tid = spawn_watched(report, ATTEMPT_FAULTS);
    let watched = &mut [Watched::new(NAME, tid)];
    its_one_message(report, watched);
    assert!(matches!(
        report_watch::collect_exits(report, watched),
        Err(Died::Faulted { name: NAME, .. })
    ));
    assert!(!sched::is_thread_present(tid));
}
