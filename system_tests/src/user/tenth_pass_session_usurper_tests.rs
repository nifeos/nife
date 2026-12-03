//! **A badged session copy reaches no server surface, and the server serves on** (a tenth
//! outsider pass at the confinement claim, claim 26).
//!
//! The cited tests drive an unbadged write-only holder (`confinement_attack_tests`) and the
//! broker's usurper refusal (`live_swap_tests`); the angle here is the copy a *session* actually
//! holds: badged, `WRITE`-only, on an endpoint with a live server. Every server-side method is
//! tried through the real dispatcher from a real second client's own table, each refusal must
//! park nothing, and the server must still answer an ordinary caller afterwards. The kernel-side
//! gate is the claim's whole mechanism, so the sweep also tries the two minting roads (`BADGE`
//! on the copy, `SEND_CAPABILITY` of the copy) by which a client would manufacture a better credential.
//!
//! Name: provisional (this pass's lane, 2026-10-27 UTC), for the module and the file.
//! Cross-ISA: the rights gates, the badge rule and the rendezvous are portable kernel
//! code (DECISIONS §19 (architectural parity is a tenet)).
//!
//! Attacks rows: 26

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use moho_abi::Error;

use crate::arch::exceptions::TrapFrame;
use crate::capability_object::{
    Object, Rights, rendezvous_capability, rendezvous_capability_badged,
};
use crate::sched;
use crate::system_call::invoke;

/// The word the live server answers every `CALL` with.
const SERVED: u64 = 0x99;

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    let deadline = crate::arch::timer::now() + 2 * crate::arch::timer::frequency();
    while crate::arch::timer::now() < deadline {
        if done() {
            return true;
        }
        sched::yield_now();
    }
    done()
}

/// How many calls the live server has answered.
static SERVED_COUNT: AtomicU8 = AtomicU8::new(0);
/// Set when the live server has answered its two calls and left its loop.
static SERVER_DONE: AtomicBool = AtomicBool::new(false);

/// The live server: answers two CALLs (the controls), then exits.
fn spawn_server(ep: sched::RendezvousId) -> crate::thread::ThreadId {
    sched::spawn(move || {
        while SERVED_COUNT.load(Ordering::SeqCst) < 2 {
            let m = sched::inter_process_communication_receive_capability(ep);
            let Object::Reply(..) = sched::current_capability(m[1])
                .expect("the call carried no reply capability")
                .object()
            else {
                continue;
            };
            // `ipc_reply` consumes the reply capability itself.
            sched::ipc_reply(m[1], [SERVED, 0]).expect("the server's reply was refused");
            SERVED_COUNT.fetch_add(1, Ordering::SeqCst);
        }
        SERVER_DONE.store(true, Ordering::SeqCst);
    })
    .expect("no server thread")
}

/// An ordinary caller: a spawned client whose CALL must be answered, proving the server live.
fn control_call(ep: sched::RendezvousId) {
    static CONTROL_REPLY: AtomicU64 = AtomicU64::new(0);
    CONTROL_REPLY.store(0, Ordering::SeqCst);
    let client = sched::spawn(move || {
        let slot = sched::grant(rendezvous_capability(ep, Rights::WRITE))
            .expect("the control client could not hold its capability");
        let reply = sched::ipc_call(ep, [0xAA, 0]);
        CONTROL_REPLY.store(reply[0], Ordering::SeqCst);
        let _ = sched::delete_current_capability(slot);
    })
    .expect("no control client");
    assert!(
        wait_for(|| {
            CONTROL_REPLY.load(Ordering::SeqCst) == SERVED && !sched::is_thread_present(client)
        }),
        "the control caller was never answered: the server was not live",
    );
}

/// The sweep: every server-side surface, through the dispatcher, on the session copy.
fn sweep_server_surface(session: u64) {
    assert_eq!(
        call(session, moho_abi::rendezvous::RECEIVE, 0, 0, 0),
        Err(Error::NotPermitted),
        "a WRITE-only session copy received on the server's endpoint (claim 26)",
    );
    assert_eq!(
        call(session, moho_abi::rendezvous::RECEIVE_CAPABILITY, 0, 0, 0),
        Err(Error::NotPermitted),
        "a WRITE-only session copy parked as the server (claim 26)",
    );
    assert_eq!(
        call(session, moho_abi::rendezvous::REAP, 0xE0E0, 0, 0),
        Err(Error::NotPermitted),
        "a session copy reaped through the server's endpoint (claim 26)",
    );
    assert_eq!(
        call(
            session,
            moho_abi::rendezvous::SURVEY,
            0,
            moho_abi::survey::record::STATE,
            0
        ),
        Err(Error::NotPermitted),
        "a session copy surveyed the server's domain (claim 26)",
    );
    assert_eq!(
        call(session, moho_abi::rendezvous::BADGE, 0x99, 0, 0),
        Err(Error::NotPermitted),
        "a GRANT-less session copy minted a fresh badged view of the endpoint (claim 26)",
    );
    // The self-upgrade: lend the session copy itself, narrowed to READ. WRITE clears the endpoint
    // gate, so only the missing GRANT on the source can refuse.
    assert_eq!(
        call(
            session,
            moho_abi::rendezvous::SEND_CAPABILITY,
            session,
            Rights::READ.bits() as u64,
            0
        ),
        Err(Error::NotPermitted),
        "a session copy lent itself back with READ: a client manufactured the server's right \
         (claim 26)",
    );
}

/// A real second client, from its own table, parking itself where the server parks: the
/// dispatcher's answer, and the endpoint must not gain a receiver.
fn park_a_usurper(ep: sched::RendezvousId) {
    static PARK_KIND: AtomicU8 = AtomicU8::new(0); // 0 unset, 1 Ok, 2 Err
    static PARK_WORD: AtomicU64 = AtomicU64::new(0);
    let usurper = sched::spawn(move || {
        let slot = sched::grant(rendezvous_capability_badged(ep, Rights::WRITE, 0x78))
            .expect("the usurper could not hold its capability");
        let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
        match invoke(
            &mut frame,
            slot,
            moho_abi::rendezvous::RECEIVE_CAPABILITY,
            0,
            0,
            0,
        ) {
            Ok(v) => {
                PARK_KIND.store(1, Ordering::SeqCst);
                PARK_WORD.store(v as u64, Ordering::SeqCst);
            }
            Err(e) => {
                PARK_KIND.store(2, Ordering::SeqCst);
                PARK_WORD.store(e as i64 as u64, Ordering::SeqCst);
            }
        }
        let _ = sched::delete_current_capability(slot);
    })
    .expect("no usurper thread");
    assert!(
        wait_for(|| !sched::is_thread_present(usurper)),
        "the usurper never returned from its RECEIVE_CAP",
    );
    assert_eq!(
        (
            PARK_KIND.load(Ordering::SeqCst),
            PARK_WORD.load(Ordering::SeqCst)
        ),
        (2, Error::NotPermitted as i64 as u64),
        "a program's own-table RECEIVE_CAP on a session copy was not the rights refusal (claim 26)",
    );
}

/// **Every server-side method refuses a badged `WRITE`-only session copy, parks nothing, and the
/// server answers an ordinary caller before and after the sweep** (claim 26).
///
/// The usurper here is the test itself (the sweep) and a real spawned second client that parks
/// itself in `RECEIVE_CAPABILITY` from its own table, the way a program sitting where the server sits
/// would. The live server is a spawned thread answering `CALL`s, so a refusal that wedged the
/// endpoint or stranded the server would fail the closing control, not just the assertion.
///
/// Falsification: unfalsified. Written by the tenth outsider pass's reviewer.
#[test_case]
fn a_badged_session_copy_reaches_no_server_surface_and_the_server_serves_on() {
    let endpoint_region = crate::memory_region::create(4).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoint_region).expect("no rendezvous");

    let server = spawn_server(ep);

    // The attacker's credential: the badged, WRITE-only copy a session client holds.
    let session = sched::grant(rendezvous_capability_badged(ep, Rights::WRITE, 0x77))
        .expect("grant session copy");

    // The opening control: the server answers an ordinary caller.
    control_call(ep);

    sweep_server_surface(session);
    assert_eq!(
        sched::rendezvous_waiting_senders(ep),
        0,
        "a refused sweep method left a sender parked on the server's endpoint",
    );
    // The server itself is the endpoint's one parked receiver between calls, so a receiver count
    // here would count the fixture, not the attack. The evidence the sweep parked nothing is that
    // this thread came back from every refusal and the closing control below is answered.

    park_a_usurper(ep);
    // The usurper itself is gone, so the receiver count will say the server alone once the
    // closing control retires it; that count is checked after the control below.

    // The closing control: after everything, the server still answers.
    control_call(ep);
    assert!(
        wait_for(|| SERVER_DONE.load(Ordering::SeqCst) && !sched::is_thread_present(server)),
        "the server never finished serving the two controls",
    );
    // With the server retired and the usurper gone, the endpoint's receiver count is zero: no
    // refused method, on either thread, left a receiver parked where the server lived.
    assert_eq!(
        sched::rendezvous_waiting_receivers(ep),
        0,
        "a receiver was still parked on the endpoint after the server and the usurper both left",
    );
    let _ = sched::delete_current_capability(session);
    crate::memory_region::destroy(endpoint_region);
}
