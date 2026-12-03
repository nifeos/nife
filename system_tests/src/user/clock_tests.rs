use moho_abi::clock::{Operation, State, Status, policy, request};
use moho_abi::service_error::Code;

use super::*;

/// Start the service and take its startup report. `[RPT_READY, state, wall_nanoseconds]`.
fn start() -> (clock_service::Wiring, [u64; 5]) {
    let image = program("clock").expect("no clock program in the initial ramdisk");
    let w = clock_service::start(image);
    let report = crate::sched::ipc_receive(w.report);
    (w, report)
}

/// **The machine finds out what time it is.**
///
/// A PL031 counting seconds at `0x9010000` on aarch64, a Goldfish counting nanoseconds at
/// `0x101000` on riscv64, and on `x86_64` a CMOS the service reads through a `PortRange` over its
/// two ports (DECISIONS §130 (how the userspace clock service reads the x86 CMOS RTC)), so the kernel's
/// half of this test is only the grant. One binary picks between the first two by `compatible`
/// string. It is a **plausibility** check (`policy::is_plausible`), since the guest cannot know the
/// host's clock: a wrong base or offset, swapped Goldfish halves, a unit mix-up, a BCD or 12h
/// decode slip and a missing century all land outside a 74-year window, as does 1970 plus uptime.
#[test_case]
fn the_clock_service_reads_a_plausible_wall_clock_from_the_rtc() {
    if clock_service::machine_has_no_rtc() {
        crate::testing::skip!(clock_service::NO_RTC);
    }
    let (w, report) = start();

    assert_ne!(
        w.kind,
        driver_process_contract::clock::real_time_clock::NONE,
        "every machine this suite runs on has an RTC; finding none means the compatible match broke",
    );
    assert_eq!(
        report[1],
        u64::from(State::REAL_TIME_CLOCK),
        "the clock should be set from the RTC"
    );
    assert!(
        policy::is_plausible(report[2]),
        "the RTC read back {} ns, which is outside the sanity window",
        report[2],
    );

    // And the page a reader would hold says the same thing, computed independently: the kernel
    // adds its own counter to the offset the service published, through the same seqlock.
    let r = w.page().read();
    assert_eq!(r.state, State::REAL_TIME_CLOCK);
    assert_eq!(r.generation, 1, "one publish: the RTC reading");
    let by_hand = moho_abi::clock::wall_nanoseconds(
        r.offset_nanoseconds,
        clock_service::monotonic_nanoseconds(),
    );
    assert!(
        by_hand >= report[2] && by_hand - report[2] < 10 * moho_abi::clock::NANOSECONDS_PER_SECOND,
        "a reader's own arithmetic ({by_hand}) should agree with the service's ({})",
        report[2],
    );
}

/// **A proposer can ask and cannot tell.**
///
/// The kernel plays the network time client here: it holds nothing but the propose endpoint,
/// and every attempt to move the clock somewhere the policy forbids comes back refused with the
/// page's generation unchanged. The generation is the load-bearing half of the assertion; a
/// refusal that had nevertheless written the offset would return the same status word.
///
/// This is the milestone's demonstrable claim, and it is one Unix cannot make: `ntpd` runs as
/// root and may set the clock to anything.
#[test_case]
fn a_proposer_can_ask_and_cannot_tell() {
    if clock_service::machine_has_no_rtc() {
        crate::testing::skip!(clock_service::NO_RTC);
    }
    let (w, _) = start();
    let before = w.page().read();
    assert!(before.state.is_known(), "needs a running clock to step");

    let now = w.wall_nanoseconds();
    for (proposed, want, what) in [
        (0, Status::REFUSED_IMPLAUSIBLE, "1970, the old lie itself"),
        (
            policy::NOT_AFTER_NANOSECONDS,
            Status::REFUSED_IMPLAUSIBLE,
            "the far future, past every certificate expiry",
        ),
        (
            now + 2 * policy::MAXIMUM_STEP_FORWARD_NANOSECONDS,
            Status::REFUSED_TOO_FAR_FORWARD,
            "plausible in the absolute, too big a step",
        ),
        (
            now - 2 * policy::MAXIMUM_STEP_BACKWARD_NANOSECONDS,
            Status::REFUSED_TOO_FAR_BACKWARD,
            "backwards, where instants would happen twice",
        ),
    ] {
        let (got, _) = w.propose_nanoseconds(proposed);
        assert_eq!(got, Ok(want), "proposing {what}");
        assert_eq!(
            w.page().read().generation,
            before.generation,
            "a refused proposal must not have written the page ({what})",
        );
    }

    // And the bounded case it exists to allow: a small correction is accepted, and the
    // provenance says it came from a proposal rather than from a human.
    let (got, after) = w.propose_nanoseconds(now + moho_abi::clock::NANOSECONDS_PER_SECOND / 2);
    assert_eq!(got, Ok(Status::ACCEPTED));
    assert!(after >= now);
    let r = w.page().read();
    assert_eq!(
        r.state,
        State::SYNCHRONIZED,
        "an accepted proposal is not a SET"
    );
    assert_eq!(r.generation, before.generation + 1);
}

/// **Adjusting the wall clock cannot perturb monotonic time, by construction.**
///
/// The property the counter-plus-offset design buys, and the reason `Instant` was left alone.
/// Unix reaches for `adjtime` slewing partly because stepping the clock backwards breaks things
/// that assumed it only moved forward; here the step is an offset write and the counter never
/// sees it, so there is nothing to slew *for correctness*. The assertion is deliberately blunt:
/// step the wall clock by half a second and require the monotonic counter to have advanced by
/// far less than that, which no implementation that fed the offset into the counter could pass.
#[test_case]
fn adjusting_the_wall_clock_leaves_the_monotonic_counter_alone() {
    if clock_service::machine_has_no_rtc() {
        crate::testing::skip!(clock_service::NO_RTC);
    }
    let (w, _) = start();
    let step = moho_abi::clock::NANOSECONDS_PER_SECOND / 2;

    let mono_before = clock_service::monotonic_nanoseconds();
    let wall_before = w.wall_nanoseconds();
    let (got, wall_after) = w.propose_nanoseconds(wall_before + step);
    assert_eq!(got, Ok(Status::ACCEPTED));
    let mono_after = clock_service::monotonic_nanoseconds();

    assert!(
        wall_after >= wall_before + step / 2,
        "the wall clock should have moved: {wall_before} -> {wall_after}",
    );
    let mono_moved = mono_after - mono_before;
    assert!(
        mono_moved < step / 4,
        "the monotonic counter moved {mono_moved} ns across a {step} ns wall-clock step; \
         it should have moved only by the cost of the round trip",
    );
}

/// **A malformed request is refused, and the service survives it.**
///
/// The serve loop's other exit. It matters because the propose endpoint is the one thing a
/// hostile component holds, so "an opcode nobody defined" has to be a reply rather than a fault
/// or a wedge: the second, well-formed call proves the service is still there.
#[test_case]
fn an_unknown_opcode_is_answered_rather_than_fatal() {
    if clock_service::machine_has_no_rtc() {
        crate::testing::skip!(clock_service::NO_RTC);
    }
    let (w, _) = start();
    // The operation is judged before the reserved bits.
    for sent in [
        request(Operation::from(0xff)),
        request(Operation::from(0xff)) | 1,
    ] {
        let r = crate::sched::ipc_call(w.propose, [sent, 0]);
        assert_eq!(r[..2], [Code::UnknownOperation.word().cast_unsigned(), 0]);
    }

    // A bit the contract reserves is refused as bad input, whichever word sets it.
    for sent in [
        [request(Operation::PROPOSE) | 1, w.wall_nanoseconds()],
        [request(Operation::STATE), 1],
    ] {
        let r = crate::sched::ipc_call(w.propose, sent);
        assert_eq!(r[..2], [Code::InvalidInput.word().cast_unsigned(), 0]);
    }

    let r = crate::sched::ipc_call(w.propose, [request(Operation::STATE), 0]);
    assert_eq!(
        r[0],
        u64::from(State::REAL_TIME_CLOCK),
        "still serving, and still knows the time"
    );
}
