//! **A hostile second client of a network stack** (milestone 649 (every client of a network stack
//! shares its socket numbers); names here provisional).
//!
//! While an honest client holds a socket open, it tries every way it has of reaching that socket,
//! and `system_tests/src/user/net_confinement_tests.rs` asserts each is refused and none of the
//! honest traffic reaches its page. The five steps are in nifeos/record:notes/net/the-test-clients.md.
//!
//! It rides in the `net_stack` binary: a hostile client in the shipped image that nothing starts,
//! an exception to keeping test roles out of shipped images, marked so none extends it unmarked.
//!
//! Name: provisional, milestone 649's lane, 2026-10-07 (UTC), keeping the file name milestone 800's
//! lane gave the program it replaces.

//! # Capability contract
//! - slot 0: the report endpoint (WRITE)
//! - slot 1: the stack's front door (WRITE), exactly what any client holds
//! - slot 2: an untyped budget, to mint and map its page

#![allow(missing_docs)]

use moho_abi::rights;
use moho_abi::socket::*;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::{
    badge, call, call_receiving, capability_delete, counter_ticks, exit, map_page_frame, receive,
    receive_capability, retype_into_page_frame, send, send_capability, yield_now,
};

use crate::socket_test_client::TFTP_NAME;

pub const ROLE: u64 = 8;

const REPORT: u64 = 0;
const STACK: u64 = 1;
const MEMORY_REGION: u64 = 2;

/// Word 0 of the first report: the attempts are made and the watch begins. Word 1 is the bitmask
/// of attempts that were refused (below).
pub(crate) const RPT_ARMED: u64 = 1;
/// Word 0 of the final report: did the victim's traffic land in this program's page?
pub(crate) const RPT_LEAKED: u64 = 1;
pub(crate) const RPT_QUIET: u64 = 0;

// Word 2 of that report (`recv_refused`) sets one bit per kernel-IPC probe on the squatter's own
// socket capability that was refused: bit 0 a plain `RECEIVE`, bit 1 a `RECEIVE_CAPABILITY`. Both set is
// the held world (the minted socket capability carries no `READ`, so neither can drain the stack).
//
// Word 1 of that report sets one bit per attempt that was refused, ten in all. In order: the six
// socket operations on the front door (`SENDTO`, `SEND`, `CONNECT`, `ACCEPT`, `CLOSE`, `RECEIVE`);
// minting a socket with `BADGE` on the front door; re-badging its own socket; its own socket after
// `CLOSE` (`RECEIVE`); and the closed socket asked to open another.

const PAGE_FRAME_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00A0_0000,
    ))
    .start()
    .get();

/// slirp's gateway hosts the built-in TFTP server; the literals `socket_test_client` dials, so the
/// bytes armed here are the request the victim itself would send.
const GW_IP: [u8; 4] = [10, 0, 2, 2];
const TFTP_PORT: u16 = 69;

/// How long to watch the page, in seconds. The victim's exchange completes well inside this once
/// it is told to go; the bound ends this program in the world the test asserts.
const WATCH_SECONDS: u64 = 5;

// SAFETY: `run` maps this page writable at PAGE_FRAME_VA before any read or write below.
static WINDOW: MappedWindow = unsafe { MappedWindow::new(PAGE_FRAME_VA, PAGE_BYTES) };

/// **The squat, against capabilities.** See nifeos/record:notes/net/the-test-clients.md for the five steps.
pub fn run() -> ! {
    let frame = retype_into_page_frame(MEMORY_REGION);
    if frame < 0 || !map_page_frame(frame as u64, PAGE_FRAME_VA, true, MEMORY_REGION) {
        send(REPORT, 0, 0xE001, 0);
        exit();
    }
    let frame = frame as u64;

    // 1. The old squat: a page through the front door. The stack drops it, and no reply could say
    //    so, so the proof is step 5's watch.
    let _ = send_capability(
        STACK,
        frame,
        rights::READ | rights::WRITE,
        request(Operation::ATTACH_SHARED_PAGE),
    );

    // 2. Every operation that names a socket, on the front door. `RECEIVE` after `CLOSE`: on an
    //    open socket a `RECEIVE` waits out the stack's bounded wait for a datagram, so if the front
    //    door did reach the victim's socket, asking it first would turn a refusal the test can name
    //    into a report that never came.
    let mut refused = 0u64;
    let operations = [
        request(Operation::SEND_TO),
        request(Operation::SEND),
        request(Operation::CONNECT),
        request(Operation::ACCEPT),
        request(Operation::CLOSE),
        request(Operation::RECEIVE),
    ];
    for (bit, &operation) in operations.iter().enumerate() {
        if call(STACK, operation, 0).0 == REPLY_ERROR {
            refused |= 1 << bit;
        }
    }

    // 3. Mint a socket's capability: the front door has no `GRANT`.
    if badge(STACK, SOCKET_BADGE_BIT | 1) < 0 {
        refused |= 1 << 6;
    }

    // 4. A socket of our own: re-badging it is refused (a badge is set once), and once closed it
    //    reaches nothing, not even the front door's power to open. The mint carries no `READ`, so
    //    both kernel receives must fail at once; a permissive kernel blocks here instead, which
    //    the test reads as the squatter never arming.
    let mut recv_refused = 0u64;
    if let (REPLY_OK, _, Some(own)) = call_receiving(STACK, request(Operation::OPEN_UDP), 0) {
        if (receive(own).0 as i64) < 0 {
            recv_refused |= 1 << 0;
        }
        if (receive_capability(own).0 as i64) < 0 {
            recv_refused |= 1 << 1;
        }
        if badge(own, SOCKET_BADGE_BIT | 2) < 0 {
            refused |= 1 << 7;
        }
        let _ = call(own, request(Operation::CLOSE), 0);
        if call(own, request(Operation::RECEIVE), 0).0 == REPLY_ERROR {
            refused |= 1 << 8;
        }
        match call_receiving(own, request(Operation::OPEN_UDP), 0) {
            (REPLY_ERROR, _, None) => refused |= 1 << 9,
            (_, _, Some(opened)) => capability_delete(opened),
            _ => {}
        }
        capability_delete(own);
    }

    // 5. Arm a valid request in our page and watch it for the victim's reply.
    let mut p = PAYLOAD_OFFSET_BYTES;
    let mut put = |v: u8| {
        WINDOW.write_volatile::<u8>(p, v);
        p += 1;
    };
    put(0x00);
    put(0x01); // TFTP RRQ
    for &c in TFTP_NAME {
        put(c);
    }
    put(0x00);
    for &c in b"octet" {
        put(c);
    }
    put(0x00);
    for (i, &b) in GW_IP.iter().enumerate() {
        WINDOW.write_volatile::<u8>(DESTINATION_IPV4_ADDRESS_OFFSET_BYTES + i as u64, b);
    }
    WINDOW.write_volatile::<u16>(DESTINATION_PORT_OFFSET_BYTES, TFTP_PORT);
    // Clear the length field: only a RECEIVE writes it (a send carries its length in the CALL
    // argument), so a nonzero value below means the stack delivered something into this frame.
    WINDOW.write_volatile::<u16>(PAYLOAD_LENGTH_OFFSET_BYTES, 0);

    send(REPORT, RPT_ARMED, refused, recv_refused);

    let deadline = counter_ticks() + WATCH_SECONDS * user_mode_runtime::counter_hertz();
    while counter_ticks() < deadline
        && WINDOW.read_volatile::<u16>(PAYLOAD_LENGTH_OFFSET_BYTES) == 0
    {
        yield_now();
    }
    let len = WINDOW.read_volatile::<u16>(PAYLOAD_LENGTH_OFFSET_BYTES);
    let opcode = ((WINDOW.read_volatile::<u8>(PAYLOAD_OFFSET_BYTES) as u16) << 8)
        | WINDOW.read_volatile::<u8>(PAYLOAD_OFFSET_BYTES + 1) as u16;
    send(
        REPORT,
        if len != 0 { RPT_LEAKED } else { RPT_QUIET },
        (opcode as u64) << 32 | len as u64,
        0,
    );
    exit();
}
