use moho_abi::fault::{EVENT_EXIT, EVENT_FAULT, FAULT_RENDEZVOUS_SLOT};
use moho_abi::rendezvous::NO_CAPABILITY;

/// The child's addresses, its two stubs and the faulting pc are the kernel's
/// (`user::supervised_child`), so the boot self-test's `supervised` and `teardown` checks and these
/// tests build the same child.
pub(super) use super::supervised_child::{
    CODE_ADDRESS as CODE_VA, FAULT_PC_OFFSET, FAULT_STUB, REPORT_STUB, REPORT_WORD,
};
use crate::sched;
/// The unmapped address the fault stub loads from.
const BAD_ADDR: u64 = super::supervised_child::FAULT_ADDRESS;

/// Build a child from `stub` with its whole world in one region (address space, code, stack, TCB), so a
/// single `DESTROY` reclaims it. `report` goes in slot 0 (what the report stub SENDs on);
/// `fault_ep`, if given, goes in the reserved fault slot, so `START` records it as the child's
/// supervision endpoint. Returns `(child_tid, region)`.
fn build_child(
    stub: &[u32],
    report: Option<sched::RendezvousId>,
    fault_ep: Option<sched::RendezvousId>,
) -> (u64, u64) {
    let region = crate::memory_region::create(16).expect("no region for the child");
    (build_child_in(region, stub, report, fault_ep), region)
}

/// [`build_child`], but into a region the caller already owns. The reap tests need this: §32's
/// property is that the reclaimed pages go back to **the builder's** budget, which can only be
/// observed if the builder's region is one the test still holds and can measure.
pub(super) fn build_child_in(
    region: u64,
    stub: &[u32],
    report: Option<sched::RendezvousId>,
    fault_ep: Option<sched::RendezvousId>,
) -> u64 {
    let report = report.map(|rep| {
        crate::capability_object::rendezvous_capability(
            rep,
            crate::capability_object::Rights::WRITE.union(crate::capability_object::Rights::GRANT),
        )
    });
    let fault = fault_ep.map(super::supervised_child::supervision_endpoint);
    build_child_with(region, stub, report.as_slice(), fault)
}

/// [`build_child_in`] with the capabilities spelled out: `capabilities` land in slots 0, 1, ... in order,
/// and `fault`, if given, in the reserved fault slot, so `START` records it as the child's
/// supervision endpoint and keeps its badge as the child's label (milestone 105 (the two forks)).
pub(super) fn build_child_with(
    region: u64,
    stub: &[u32],
    capabilities: &[crate::capability_object::Capability],
    fault: Option<crate::capability_object::Capability>,
) -> u64 {
    super::supervised_child::spawn(region, stub, capabilities, fault)
        .expect("could not build the child")
}

/// **A crash becomes a message; the corpse survives until reaped; a fresh child runs.** The whole
/// supervision cycle in one test: spawn a child holding a fault endpoint, let it crash, receive
/// the fault message with the right tid and fault address, confirm the corpse still holds its
/// fault-time state (dead until reaped), reap it with revocation, and respawn a child that runs.
#[test_case]
fn a_faulting_child_reports_to_its_supervisor_and_is_reaped_then_respawned() {
    let endpoints = crate::memory_region::create(2).expect("no endpoint region");
    let fault_ep = sched::create_rendezvous_from(endpoints).expect("no fault rendezvous");
    let (child, region) = build_child(FAULT_STUB, None, Some(fault_ep));

    // The child faults on its first load. Its death arrives here, kernel-stamped.
    let msg = sched::ipc_receive(fault_ep);
    assert_eq!(msg[0], EVENT_FAULT, "a crash must report as a FAULT event");
    assert_eq!(msg[1], child, "the fault message named the wrong thread");
    assert_eq!(
        msg[2],
        CODE_VA + FAULT_PC_OFFSET,
        "the faulting pc was not the load instruction"
    );
    assert_eq!(
        msg[3], BAD_ADDR,
        "the faulting address was not carried in the message"
    );

    // Dead until reaped: the corpse is still in the table, still holding its fault-time state,
    // and it never runs again. This is what makes postmortem (and a future resume) possible.
    assert_eq!(
        sched::corpse_fault_msg(child),
        Some(msg),
        "the corpse did not retain its fault message: it was reaped too early, or lost its state",
    );

    // Reap it by revocation (§16 (object revocation)), the supervisor's explicit act. The corpse is
    // Dead, not live, so the region reclaims without a force-kill. Retried, not asserted once:
    // `depart` delivers the death message before the corpse leaves its own kernel stack, and until
    // its `switch_to` the reap is refused, since a stack must not be unmapped under a core standing
    // on it. See nifeos/record:notes/stack/kernel-stack-freed-under-its-owner.md and the `on_cpu` refusal in
    // `reap_region_objects`.
    assert!(
        super::wait_for(|| sched::reclaim_region(region).is_ok()),
        "reaping the corpse's region failed",
    );
    assert_eq!(
        sched::corpse_fault_msg(child),
        None,
        "the corpse outlived its region: revocation did not reap it",
    );

    // Respawn: a fresh child, in a fresh region, runs to completion where the crashed one died.
    let report = sched::create_rendezvous_from(endpoints).expect("no report rendezvous");
    let (_c2, region2) = build_child(REPORT_STUB, Some(report), None);
    assert_eq!(
        sched::ipc_receive(report)[0],
        REPORT_WORD,
        "the respawned child never ran: the supervision cycle did not recover",
    );
    // The respawn exits unsupervised, so it is reaped by the scheduler; reclaim once it is gone.
    // Clock-bounded (milestone 81): 2000 yields elapse in microseconds on the physical core, which
    // would leave the region unreclaimed and this test's litter for a neighbour to trip over.
    assert!(
        super::wait_for(|| sched::reclaim_region(region2).is_ok()),
        "the respawned child was never reaped, so its region could not be reclaimed",
    );
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// **`RECEIVE_CAPABILITY` collects an unread death as plain `RECEIVE` does.** The death is parked
/// before the supervisor receives. Afterwards the corpse waits on nothing, so the hang dump does not
/// show it queued, and it is reaped. The words are the documented ones: the event, no capability,
/// the child, the faulting address, a zero `x4`, and the faulting pc in `x5`.
///
/// Falsification: replayable `system_tests/falsifications/user.supervision_tests.receive_capability_collects_an_unread_death.patch`
#[test_case]
fn receive_capability_collects_an_unread_death() {
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let fault_ep = sched::create_rendezvous_from(endpoints).expect("no fault rendezvous");
    let (child, region) = build_child(FAULT_STUB, None, Some(fault_ep));
    assert!(
        super::wait_for(|| sched::rendezvous_waiting_senders(fault_ep) == 1),
        "the death was never queued",
    );
    assert_eq!(
        sched::inter_process_communication_receive_capability(fault_ep),
        [
            EVENT_FAULT,
            NO_CAPABILITY,
            child,
            BAD_ADDR,
            0,
            CODE_VA + FAULT_PC_OFFSET
        ],
        "the delivered words are not a death's",
    );
    assert!(
        sched::take_delivered_death(child).is_some(),
        "the corpse still waits in a queue its message has left",
    );
    for region in [region, endpoints] {
        assert!(
            super::wait_for(|| sched::reclaim_region(region).is_ok()),
            "a region did not come back",
        );
    }
}

/// **A clean exit flows too, distinguished by the event code.** The other half of §26's "both
/// faults and exits": a supervised child that SENDs its word and exits normally reports an EXIT
/// event (not FAULT), with no fault pc or address, so a restart policy can tell "finished" from
/// "crashed."
#[test_case]
fn a_clean_exit_reports_the_exit_event_not_a_fault() {
    let endpoints = crate::memory_region::create(2).expect("no endpoint region");
    let report = sched::create_rendezvous_from(endpoints).expect("no report rendezvous");
    let fault_ep = sched::create_rendezvous_from(endpoints).expect("no fault rendezvous");
    let (child, region) = build_child(REPORT_STUB, Some(report), Some(fault_ep));

    // It runs (the SEND proves it reached EL0), then exits cleanly.
    assert_eq!(
        sched::ipc_receive(report)[0],
        REPORT_WORD,
        "the child never ran before exiting",
    );
    let msg = sched::ipc_receive(fault_ep);
    assert_eq!(
        msg[0], EVENT_EXIT,
        "a clean exit must report EXIT, not FAULT"
    );
    assert_eq!(msg[1], child, "the exit message named the wrong thread");
    assert_eq!(msg[2], 0, "a clean exit has no faulting pc");
    assert_eq!(msg[3], 0, "a clean exit has no faulting address");

    // A cleanly-exited supervised child is dead until reaped, exactly like a crashed one, and it
    // is retried for exactly the reason its crashing sibling above is: the death message arrives
    // before the corpse leaves its kernel stack. This one has never been seen to lose the race and
    // is written the same way anyway, because "has not happened yet" is not a property of the code.
    assert!(
        super::wait_for(|| sched::reclaim_region(region).is_ok()),
        "reaping the exited corpse's region failed",
    );
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

// ===========================================================================================
// Milestone 105: the death message carries the builder's label (DECISIONS §148 (resolves by
// asking the kernel) as amended 2026-10-04, ruling R3).
// ===========================================================================================

/// **A supervisor that reports what it hears, label included, twice.** Slot 0 is a report endpoint
/// (WRITE), slot 1 the supervision endpoint (READ). Each round zeroes argument register 5, does a
/// plain `RECEIVE` on slot 1, and `SEND`s `[tid, label, event]` on slot 0, which is `[w1, r5, w0]`
/// of what it received, with register 5 zeroed again first because `SEND` defines no bit in word
/// 5 (decision 1128 step 10). Two rounds, then argument words 1 to 5 zeroed and `SYSTEM_CALL_EXIT`, which
/// defines word 0 alone. Each round's receive is the method the builder is given, `RECEIVE` here.
///
/// It is a hand-assembled stub rather than a program because what is under test is one register on
/// three architectures, and a stub names it outright: `x5`, `a5`, `r9`.
#[cfg(target_arch = "aarch64")]
const LABEL_REPORTER_STUB: &[u32] = &label_reporter_aarch64(moho_abi::rendezvous::RECEIVE);
#[cfg(target_arch = "riscv64")]
const LABEL_REPORTER_STUB: &[u32] = &label_reporter_riscv64(moho_abi::rendezvous::RECEIVE);
#[cfg(target_arch = "x86_64")]
const LABEL_REPORTER_STUB: &[u32] = &label_reporter_x86_64(moho_abi::rendezvous::RECEIVE);

/// [`LABEL_REPORTER_STUB`] with `RECEIVE_CAPABILITY` for `RECEIVE`: each round reports
/// `[x1, x5, x0]`, which for a plain `SEND` is `[NO_CAPABILITY, word 2, word 0]`.
#[cfg(target_arch = "aarch64")]
const WORD_2_REPORTER_STUB: &[u32] =
    &label_reporter_aarch64(moho_abi::rendezvous::RECEIVE_CAPABILITY);
/// [`LABEL_REPORTER_STUB`] with `RECEIVE_CAPABILITY` for `RECEIVE`: each round reports
/// `[x1, x5, x0]`, which for a plain `SEND` is `[NO_CAPABILITY, word 2, word 0]`.
#[cfg(target_arch = "riscv64")]
const WORD_2_REPORTER_STUB: &[u32] =
    &label_reporter_riscv64(moho_abi::rendezvous::RECEIVE_CAPABILITY);
/// [`LABEL_REPORTER_STUB`] with `RECEIVE_CAPABILITY` for `RECEIVE`: each round reports
/// `[x1, x5, x0]`, which for a plain `SEND` is `[NO_CAPABILITY, word 2, word 0]`.
#[cfg(target_arch = "x86_64")]
const WORD_2_REPORTER_STUB: &[u32] =
    &label_reporter_x86_64(moho_abi::rendezvous::RECEIVE_CAPABILITY);

/// `movz xd, #imm` (aarch64).
#[cfg(target_arch = "aarch64")]
const fn movz(rd: u32, imm: u64) -> u32 {
    0xD280_0000 | ((imm as u32) << 5) | rd
}

#[cfg(target_arch = "aarch64")]
const fn label_reporter_aarch64(method: u64) -> [u32; 39] {
    const SVC: u32 = 0xD400_0001;
    let round = [
        movz(0, 1),                            // slot 1: the supervision endpoint
        movz(1, method),                       //
        movz(2, 0),                            //
        movz(3, 0),                            //
        movz(4, 0),                            //
        movz(5, 0), // the label register, zero unless the kernel writes it
        movz(8, moho_abi::SYSTEM_CALL_INVOKE), //
        SVC,        // RECEIVE: x0 = event, x1 = tid, x5 = label
        0xAA01_03E2, // mov x2, x1   (tid)
        0xAA05_03E3, // mov x3, x5   (label)
        0xAA00_03E4, // mov x4, x0   (event)
        movz(0, 0), // slot 0: the report endpoint
        movz(1, moho_abi::rendezvous::SEND), //
        movz(5, 0), // SEND defines no bit in word 5
        movz(8, moho_abi::SYSTEM_CALL_INVOKE), //
        SVC,        // SEND [tid, label, event]
    ];
    let mut out = [0u32; 39];
    let mut i = 0;
    while i < 16 {
        out[i] = round[i];
        out[16 + i] = round[i];
        i += 1;
    }
    let mut r = 1;
    while r <= 5 {
        out[31 + r as usize] = movz(r, 0);
        r += 1;
    }
    out[37] = movz(8, moho_abi::SYSTEM_CALL_EXIT);
    out[38] = SVC;
    out
}

/// `addi rd, x0, imm`, which is `li` for a small immediate (riscv64).
#[cfg(target_arch = "riscv64")]
const fn li(rd: u32, imm: u64) -> u32 {
    0x13 | (rd << 7) | ((imm as u32) << 20)
}

#[cfg(target_arch = "riscv64")]
const fn label_reporter_riscv64(method: u64) -> [u32; 39] {
    const ECALL: u32 = 0x0000_0073;
    let round = [
        li(10, 1),                            // a0: slot 1, the supervision endpoint
        li(11, method),                       // a1
        li(12, 0),                            // a2
        li(13, 0),                            // a3
        li(14, 0),                            // a4
        li(15, 0),                            // a5: the label register
        li(17, moho_abi::SYSTEM_CALL_INVOKE), // a7
        ECALL,                                // RECEIVE: a0 = event, a1 = tid, a5 = label
        0x0005_8613,                          // mv a2, a1   (tid)
        0x0007_8693,                          // mv a3, a5   (label)
        0x0005_0713,                          // mv a4, a0   (event)
        li(10, 0),                            // a0: slot 0, the report endpoint
        li(11, moho_abi::rendezvous::SEND),   // a1
        li(15, 0),                            // a5: SEND defines no bit in word 5
        li(17, moho_abi::SYSTEM_CALL_INVOKE), // a7
        ECALL,                                // SEND [tid, label, event]
    ];
    let mut out = [0u32; 39];
    let mut i = 0;
    while i < 16 {
        out[i] = round[i];
        out[16 + i] = round[i];
        i += 1;
    }
    let mut r = 1;
    while r <= 5 {
        out[31 + r as usize] = li(10 + r, 0);
        r += 1;
    }
    out[37] = li(17, moho_abi::SYSTEM_CALL_EXIT);
    out[38] = ECALL;
    out
}

/// The `x86_64` twin: one 54-byte round, its register roles beside its bytes. Two rounds, then
/// `rsi`, `rdx`, `r10`, `r8` and `r9` zeroed and `mov eax, SYSTEM_CALL_EXIT; system call`, which
/// fill the last word exactly.
#[cfg(target_arch = "x86_64")]
const fn label_reporter_x86_64(method: u64) -> [u32; 32] {
    let snd = (moho_abi::rendezvous::SEND as u32).to_le_bytes();
    let rcv = (method as u32).to_le_bytes();
    let inv = (moho_abi::SYSTEM_CALL_INVOKE as u32).to_le_bytes();
    let ext = (moho_abi::SYSTEM_CALL_EXIT as u32).to_le_bytes();
    let round: [u8; 54] = [
        0xBF, 0x01, 0x00, 0x00, 0x00, // mov edi, 1 (slot 1: the supervision endpoint)
        0xBE, rcv[0], rcv[1], rcv[2], rcv[3], // mov esi, the receive method
        0x31, 0xD2, // xor edx, edx
        0x45, 0x31, 0xD2, // xor r10d, r10d
        0x45, 0x31, 0xC0, // xor r8d, r8d
        0x45, 0x31, 0xC9, // xor r9d, r9d (the label register)
        0xB8, inv[0], inv[1], inv[2], inv[3], // mov eax, SYSTEM_CALL_INVOKE
        0x0F, 0x05, // system call (RECEIVE: rdi = event, rsi = tid, r9 = label)
        0x48, 0x89, 0xF2, // mov rdx, rsi (tid)
        0x4D, 0x89, 0xCA, // mov r10, r9 (label)
        0x49, 0x89, 0xF8, // mov r8, rdi (event)
        0x31, 0xFF, // xor edi, edi (slot 0: the report endpoint)
        0xBE, snd[0], snd[1], snd[2], snd[3], // mov esi, SEND
        0x45, 0x31, 0xC9, // xor r9d, r9d (SEND defines no bit in word 5)
        0xB8, inv[0], inv[1], inv[2], inv[3], // mov eax, SYSTEM_CALL_INVOKE
        0x0F, 0x05, // system call (SEND [tid, label, event])
    ];
    let mut b = [0x90u8; 128];
    let mut i = 0;
    while i < 54 {
        b[i] = round[i];
        b[54 + i] = round[i];
        i += 1;
    }
    let tail = [
        0x31, 0xF6, // xor esi, esi
        0x31, 0xD2, // xor edx, edx
        0x45, 0x31, 0xD2, // xor r10d, r10d
        0x45, 0x31, 0xC0, // xor r8d, r8d
        0x45, 0x31, 0xC9, // xor r9d, r9d
        0xB8, ext[0], ext[1], ext[2], ext[3], // mov eax, SYSTEM_CALL_EXIT
        0x0F, 0x05, // system call
    ];
    let mut k = 0;
    while k < 20 {
        b[108 + k] = tail[k];
        k += 1;
    }
    let mut out = [0u32; 32];
    let mut w = 0;
    while w < 32 {
        out[w] = u32::from_le_bytes([b[4 * w], b[4 * w + 1], b[4 * w + 2], b[4 * w + 3]]);
        w += 1;
    }
    out
}

/// Two labels a builder might choose. Distinctive, and nothing like a tid or a slot number.
const LABEL_ONE: u64 = 0x1abe_0001;
const LABEL_TWO: u64 = 0x1abe_0002;

/// Build the reporter stub `stub` reporting on `report` and receiving on `endpoint`, unsupervised,
/// in its own region. Returns `(tid, region)`.
fn label_reporter(
    stub: &[u32],
    report: sched::RendezvousId,
    endpoint: sched::RendezvousId,
) -> (u64, u64) {
    let region = crate::memory_region::create(16).expect("no region for the supervisor stub");
    let capabilities = [
        crate::capability_object::rendezvous_capability(
            report,
            crate::capability_object::Rights::WRITE,
        ),
        crate::capability_object::rendezvous_capability(
            endpoint,
            crate::capability_object::Rights::READ,
        ),
    ];
    (build_child_with(region, stub, &capabilities, None), region)
}

/// A child that faults at once, supervised on `fault_ep` with `label` stamped on its capability,
/// the way a builder stamps it with `rendezvous::BADGE`. Returns `(tid, region)`.
fn labelled_child(fault_ep: sched::RendezvousId, label: u64) -> (u64, u64) {
    let region = crate::memory_region::create(16).expect("no region for the child");
    let fault = crate::capability_object::rendezvous_capability_badged(
        fault_ep,
        crate::capability_object::Rights::READ,
        label,
    );
    (
        build_child_with(region, FAULT_STUB, &[], Some(fault)),
        region,
    )
}

/// A supervision endpoint and a report endpoint, carved from a two-page region the test owns, so
/// that reclaiming it gives both pages back. `sched::create_rendezvous` would carve them from the
/// kernel's own chunk supply instead, which is never freed: six of those across this file's label
/// tests crossed one more 32-page chunk and put the suite over its frame ledger. Reclaim the region
/// last, after the regions of every thread that held a capability to either endpoint. Returns
/// `(fault_ep, report, region)`.
fn label_endpoints() -> (sched::RendezvousId, sched::RendezvousId, u64) {
    let region = crate::memory_region::create(2).expect("no region for the test's endpoints");
    let fault_ep = sched::create_rendezvous_from(region).expect("no supervision rendezvous");
    let report = sched::create_rendezvous_from(region).expect("no report rendezvous");
    (fault_ep, report, region)
}

/// Reclaim every region a test built, once its threads are gone. Clock-bounded retries for the
/// reason [`a_faulting_child_reports_to_its_supervisor_and_is_reaped_then_respawned`] gives.
fn reclaim_all(regions: &[u64]) {
    for &region in regions {
        assert!(
            super::wait_for(|| sched::reclaim_region(region).is_ok()),
            "a region this test built could not be reclaimed",
        );
    }
}

/// A supervisor tells two dead children apart by the label the kernel delivers (milestone 105,
/// DECISIONS §148 as amended 2026-10-04, ruling R3).
///
/// Two children die on one supervision endpoint, each labeled by its builder, and a user-mode
/// supervisor reports each death's tid and label. Both routes are driven: corpses parked first are
/// collected from the sender queue (`collected_without_serving`), and a supervisor already blocked
/// in `RECEIVE` is handed the label at the rendezvous (`deliver_death`).
///
/// Falsification: replayable `system_tests/falsifications/user.supervision_tests.a_supervisor_tells_two_dead_children_apart_by_label.patch`
///
/// Name: provisional, milestone 105 (the two forks)'s lane, 2026-10-05 (UTC). A test name states its claim as a sentence.
#[test_case]
fn a_supervisor_tells_two_dead_children_apart_by_label() {
    // Corpses first: both are parked with their messages before anyone receives.
    let (fault_ep, report, re) = label_endpoints();
    let (one, r1) = labelled_child(fault_ep, LABEL_ONE);
    let (two, r2) = labelled_child(fault_ep, LABEL_TWO);
    assert!(
        super::wait_for(|| sched::rendezvous_waiting_senders(fault_ep) == 2),
        "the two children never parked their deaths on the supervision endpoint",
    );
    let (_sup, rs) = label_reporter(LABEL_REPORTER_STUB, report, fault_ep);
    let mut heard = [sched::ipc_receive(report), sched::ipc_receive(report)];
    heard.sort_unstable_by_key(|m| m[1]);
    assert_eq!(
        [(heard[0][0], heard[0][1]), (heard[1][0], heard[1][1])],
        [(one, LABEL_ONE), (two, LABEL_TWO)],
        "a parked corpse's death arrived without its own label (each pair is tid, label)",
    );
    assert_eq!(
        heard[0][2], EVENT_FAULT,
        "the first child did not die of its fault"
    );
    reclaim_all(&[r1, r2, rs, re]);

    // Supervisor first: it is blocked in RECEIVE when each child dies.
    let (fault_ep, report, re) = label_endpoints();
    let (_sup, rs) = label_reporter(LABEL_REPORTER_STUB, report, fault_ep);
    let mut regions = [rs, 0, 0, re];
    for (i, label) in [LABEL_TWO, LABEL_ONE].into_iter().enumerate() {
        assert!(
            super::wait_for(|| sched::rendezvous_waiting_receivers(fault_ep) == 1),
            "the supervisor never blocked in RECEIVE",
        );
        let (child, region) = labelled_child(fault_ep, label);
        regions[i + 1] = region;
        let msg = sched::ipc_receive(report);
        assert_eq!(
            (msg[0], msg[1]),
            (child, label),
            "a death delivered to a waiting supervisor arrived without its own label \
             (each pair is tid, label)",
        );
    }
    reclaim_all(&regions);
}

/// A child can neither learn its label nor forge one (milestone 105, DECISIONS §148 as amended).
///
/// Learn: after `START` no capability the child holds carries its label (the kernel consumed the
/// fault slot and kept the badge), and it starts with zeroed argument registers. Forge: a second
/// child `SEND`s on a `WRITE` capability to the same endpoint badged with that very label, and its
/// message must reach the supervisor with label `0`: a sender's badge arrives in word 3, and only
/// the kernel's death path writes the label register.
///
/// Falsification: replayable `system_tests/falsifications/user.supervision_tests.a_child_can_neither_learn_nor_forge_its_label.patch`
///
/// Name: provisional, milestone 105 (the two forks)'s lane, 2026-10-05 (UTC). A test name states its claim as a sentence.
#[test_case]
fn a_child_can_neither_learn_nor_forge_its_label() {
    let (fault_ep, report, re) = label_endpoints();

    let (child, r1) = labelled_child(fault_ep, LABEL_ONE);
    let (slot_empty, carries_label) = sched::with_capability_table(child, |table| {
        let carries = table.iter().any(|(_, c)| {
            matches!(*c.object(), crate::capability_object::Object::Rendezvous(_, badge) if badge == LABEL_ONE)
        });
        (
            crate::capability_object::occupied_key(table, FAULT_RENDEZVOUS_SLOT).is_none(),
            carries,
        )
    })
    .expect("the child is gone already");
    assert!(
        slot_empty,
        "the fault slot still holds a capability after START: the child can read its supervision \
         capability",
    );
    assert!(
        !carries_label,
        "a capability the child holds carries its label"
    );

    let forger_region = crate::memory_region::create(16).expect("no region for the forger");
    let forged = crate::capability_object::rendezvous_capability_badged(
        fault_ep,
        crate::capability_object::Rights::WRITE,
        LABEL_ONE,
    );
    let forger = build_child_with(forger_region, REPORT_STUB, &[forged], None);

    let (_sup, rs) = label_reporter(LABEL_REPORTER_STUB, report, fault_ep);
    let heard = [sched::ipc_receive(report), sched::ipc_receive(report)];
    let real = heard
        .iter()
        .find(|m| m[2] == EVENT_FAULT)
        .expect("the labelled child's death never reached the supervisor");
    assert_eq!(
        (real[0], real[1]),
        (child, LABEL_ONE),
        "the real death did not carry its label, so the forgery check below proves nothing",
    );
    let fake = heard
        .iter()
        .find(|m| m[2] == REPORT_WORD)
        .expect("the forger's message never reached the supervisor");
    assert_eq!(
        fake[1], 0,
        "a message a child sent arrived carrying a label: a label can be forged \
         (the forger {forger} sent through a capability badged with it)",
    );
    reclaim_all(&[r1, forger_region, rs, re]);
}

/// Word 0, word 1 and word 2 of round `round` (1 or 2). Distinctive, and nothing like a slot.
const fn round_words(round: u64) -> [u64; 3] {
    [0x2a00 + round, 0x2a10 + round, 0x2a20 + round]
}

/// Run [`WORD_2_REPORTER_STUB`] for two rounds of a plain `SEND` on one endpoint and check
/// that each round's `RECEIVE_CAPABILITY` answered `[NO_CAPABILITY, word 2, word 0]`. When
/// `sender_first` is true, round 1's sender is parked before the stub exists (the collected
/// path) and round 2 meets a parked stub; otherwise round 1 meets a parked stub and round 2's
/// sender parks while the stub is still reporting round 1, so the stub collects it.
fn word_2_reaches_receive_capability(sender_first: bool) {
    let (endpoint, report, re) = label_endpoints();
    let one;
    let two;
    let rs;
    if sender_first {
        sched::spawn(move || sched::ipc_send(endpoint, round_words(1))).expect("no sender thread");
        assert!(
            super::wait_for(|| sched::rendezvous_waiting_senders(endpoint) == 1),
            "round 1's sender never parked",
        );
        let (_stub, region) = label_reporter(WORD_2_REPORTER_STUB, report, endpoint);
        rs = region;
        one = sched::ipc_receive(report);
        assert!(
            super::wait_for(|| sched::rendezvous_waiting_receivers(endpoint) == 1),
            "the stub never parked for round 2",
        );
        sched::ipc_send(endpoint, round_words(2));
        two = sched::ipc_receive(report);
    } else {
        let (_stub, region) = label_reporter(WORD_2_REPORTER_STUB, report, endpoint);
        rs = region;
        assert!(
            super::wait_for(|| sched::rendezvous_waiting_receivers(endpoint) == 1),
            "the stub never parked for round 1",
        );
        sched::ipc_send(endpoint, round_words(1));
        sched::spawn(move || sched::ipc_send(endpoint, round_words(2))).expect("no sender thread");
        assert!(
            super::wait_for(|| sched::rendezvous_waiting_senders(endpoint) == 1),
            "round 2's sender never parked",
        );
        one = sched::ipc_receive(report);
        two = sched::ipc_receive(report);
    }
    for (heard, round) in [(one, 1), (two, 2)] {
        assert_eq!(
            [heard[0], heard[1], heard[2]],
            [NO_CAPABILITY, round_words(round)[2], round_words(round)[0]],
            "round {round}'s RECEIVE_CAPABILITY did not answer [x1, x5, x0] = [NO_CAPABILITY, word 2, word 0]",
        );
    }
    reclaim_all(&[rs, re]);
}

/// **A `RECEIVE_CAPABILITY` that collects a parked plain `SEND` answers its word 2 in `x5`**
/// (nifeos/nife#4889, option A). Round 1 is the collected path (`collected_sender_delivery`);
/// round 2 meets the parked stub.
///
/// Falsification: replayable `system_tests/falsifications/user.supervision_tests.receive_capability_answers_word_2_from_a_parked_sender.patch`
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/4889-receive-capability-word-2. A test name states its claim as a sentence.
#[test_case]
fn receive_capability_answers_word_2_from_a_parked_sender() {
    word_2_reaches_receive_capability(true);
}

/// **A plain `SEND` that meets a parked `RECEIVE_CAPABILITY` reaches it with its word 2 in `x5`**
/// (nifeos/nife#4889, option A). Round 1 is the parked path; round 2 is collected.
///
/// Falsification: replayable `system_tests/falsifications/user.supervision_tests.receive_capability_answers_word_2_to_a_parked_receiver.patch`
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/4889-receive-capability-word-2. A test name states its claim as a sentence.
#[test_case]
fn receive_capability_answers_word_2_to_a_parked_receiver() {
    word_2_reaches_receive_capability(false);
}

// ===========================================================================================
// Decision 1128 step 10: a call the interface does not define kills its caller.
// ===========================================================================================

/// **A child that invokes `method` on slot 0 with argument word 5 set to `word_5`**, words 2 to 4
/// zero, then exits. Built so the invoke is one the interface does not define, either by its
/// method number or by a bit in a word, so the exit is never reached. The pc the death message
/// carries is the instruction after the system call, [`UNDEFINED_CALL_RETURN_OFFSET`] into the
/// code page.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1128-step-10-numbers-and-refusals.
#[cfg(target_arch = "aarch64")]
const fn undefined_call(method: u64, word_5: u64) -> [u32; 10] {
    [
        movz(0, 0),                            // slot 0
        movz(1, method),                       //
        movz(2, 0),                            //
        movz(3, 0),                            //
        movz(4, 0),                            //
        movz(5, word_5),                       //
        movz(8, moho_abi::SYSTEM_CALL_INVOKE), //
        0xD400_0001,                           // svc #0
        movz(8, moho_abi::SYSTEM_CALL_EXIT),   //
        0xD400_0001,                           // svc #0
    ]
}
/// [`undefined_call`] on riscv64.
#[cfg(target_arch = "riscv64")]
const fn undefined_call(method: u64, word_5: u64) -> [u32; 10] {
    [
        li(10, 0),                            // a0: slot 0
        li(11, method),                       // a1
        li(12, 0),                            // a2
        li(13, 0),                            // a3
        li(14, 0),                            // a4
        li(15, word_5),                       // a5
        li(17, moho_abi::SYSTEM_CALL_INVOKE), // a7
        0x0000_0073,                          // ecall
        li(17, moho_abi::SYSTEM_CALL_EXIT),   // a7
        0x0000_0073,                          // ecall
    ]
}
/// [`undefined_call`] on `x86_64`: 35 bytes and one `nop`.
#[cfg(target_arch = "x86_64")]
const fn undefined_call(method: u64, word_5: u64) -> [u32; 9] {
    let m = (method as u32).to_le_bytes();
    let w = (word_5 as u32).to_le_bytes();
    let inv = (moho_abi::SYSTEM_CALL_INVOKE as u32).to_le_bytes();
    let ext = (moho_abi::SYSTEM_CALL_EXIT as u32).to_le_bytes();
    let b: [u8; 36] = [
        0x31, 0xFF, // xor edi, edi (slot 0)
        0xBE, m[0], m[1], m[2], m[3], // mov esi, method
        0x31, 0xD2, // xor edx, edx
        0x45, 0x31, 0xD2, // xor r10d, r10d
        0x45, 0x31, 0xC0, // xor r8d, r8d
        0x41, 0xB9, w[0], w[1], w[2], w[3], // mov r9d, word_5
        0xB8, inv[0], inv[1], inv[2], inv[3], // mov eax, SYSTEM_CALL_INVOKE
        0x0F, 0x05, // system call
        0xB8, ext[0], ext[1], ext[2], ext[3], // mov eax, SYSTEM_CALL_EXIT
        0x0F, 0x05, // system call
        0x90, // nop
    ];
    let mut out = [0u32; 9];
    let mut k = 0;
    while k < 9 {
        out[k] = u32::from_le_bytes([b[4 * k], b[4 * k + 1], b[4 * k + 2], b[4 * k + 3]]);
        k += 1;
    }
    out
}

/// Where [`undefined_call`]'s system call returns to, from the start of the code page.
#[cfg(not(target_arch = "x86_64"))]
const UNDEFINED_CALL_RETURN_OFFSET: u64 = 8 * 4;
/// Where [`undefined_call`]'s system call returns to, from the start of the code page.
#[cfg(target_arch = "x86_64")]
const UNDEFINED_CALL_RETURN_OFFSET: u64 = 28;

/// A method number no kind defines: index `0xFF` of kind 0.
const UNDEFINED_METHOD: u64 = 0x00FF;

/// **An undefined call is a death, not an answer** (decision 1128 step 10). A supervised child
/// invokes a method number the interface does not define, and another child invokes `SEND` with
/// a bit in argument word 5, which `SEND` leaves undefined. Each dies before its exit, and its
/// supervisor hears `EVENT_ARGUMENT` with the child's thread id, the pc after the system call, and
/// `w3` packing the method number, the system call number and which words were wrong: none for
/// the undefined number, word 5 for the stray bit.
///
/// Falsification: unfalsified. Nobody has yet broken the code it guards to watch this test go
/// red. Answering an undefined call with a refusal, instead of faulting the caller, would.
#[test_case]
fn an_undefined_call_kills_the_caller_with_an_argument_event() {
    use moho_abi::fault::{
        ARGUMENT_SYSTEM_CALL_MASK, ARGUMENT_SYSTEM_CALL_SHIFT, ARGUMENT_WORDS_SHIFT, EVENT_ARGUMENT,
    };
    let endpoints = crate::memory_region::create(2).expect("no endpoint region");
    let report = sched::create_rendezvous_from(endpoints).expect("no report rendezvous");
    let fault_ep = sched::create_rendezvous_from(endpoints).expect("no fault rendezvous");
    let invoke =
        (moho_abi::SYSTEM_CALL_INVOKE & ARGUMENT_SYSTEM_CALL_MASK) << ARGUMENT_SYSTEM_CALL_SHIFT;

    let cases = [
        (
            UNDEFINED_METHOD,
            0,
            UNDEFINED_METHOD | invoke,
            "an undefined method",
        ),
        (
            moho_abi::rendezvous::SEND,
            1,
            moho_abi::rendezvous::SEND | invoke | ((1 << 5) << ARGUMENT_WORDS_SHIFT),
            "a stray bit in word 5",
        ),
    ];
    for (method, word_5, what, case) in cases {
        let (child, region) = build_child(
            &undefined_call(method, word_5),
            Some(report),
            Some(fault_ep),
        );
        let msg = sched::ipc_receive(fault_ep);
        assert_eq!(msg[0], EVENT_ARGUMENT, "{case}: not an argument event");
        assert_eq!(msg[1], child, "{case}: the message named the wrong thread");
        assert_eq!(
            msg[2],
            CODE_VA + UNDEFINED_CALL_RETURN_OFFSET,
            "{case}: the pc was not the instruction after the system call",
        );
        assert_eq!(msg[3], what, "{case}: w3 said the wrong thing was wrong");
        assert!(
            super::wait_for(|| sched::reclaim_region(region).is_ok()),
            "{case}: reaping the corpse's region failed",
        );
    }
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}
