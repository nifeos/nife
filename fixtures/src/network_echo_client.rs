//! **Reach the network from a booted system's prompt** (milestone 590 (the booted system starts its
//! network stack)).
//!
//! Opens a TCP connection to the QEMU runners' echo peer (`socket_fixture::ECHO_PEER_ADDRESS`,
//! port `ECHO_PEER_PORT`), sends [`MSG`], and prints what comes back. The real progenitor spawns it
//! through the real spawn service, holding exactly what its manifest
//! (`program_table::Program::NetworkEchoClient`) declares, against the `net_stack` built at boot, so a
//! green `script/swish-check` line for it is the claim about the system a person boots. A fixture
//! and not a tool, because its peer exists only inside a QEMU runner.

//! # EXAMPLES
//!
//! ```text
//! nife> network_echo_client --mem 4
//! echo peer 10.0.2.9:7777 answered: nife-net!
//! ```

//! # What this program holds
//!
//! - slot 0: its output, the sink contract (`moho_abi::byte_sink`).
//! - slot 1: the `--mem` budget, which pays for its socket page (the network grant has no memory).
//! - slot 10 ([`moho_abi::grant::NETWORK_SLOT`]): `WRITE` on the stack's endpoint, placed because the
//!   manifest declares `network`; empty when the progenitor built no stack (`x86_64`, or `NIFE_NET`
//!   unset), and then this prints why and sends nothing.
//! - while it runs, the capability of the socket it opened (from `OPEN_TCP`), which reaches that
//!   socket and no other (§255 (each socket is its own capability)).
//!
//! Name: ratified 2026-10-17 (calef, convention-rulings Rule 2). Says what it talks to, and expects
//! to be retired rather than renamed once a real network tool can stand in for it.

#![no_std]
#![allow(missing_docs)]
#![no_main]

use moho_abi::rights;
use moho_abi::socket::*;
use socket_fixture::{ECHO_PEER_ADDRESS, ECHO_PEER_PORT};
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::{
    call, call_receiving, capability_delete, exit, is_granted, map_page_frame,
    retype_into_page_frame, send, send_capability,
};

/// The output slot: the sink contract.
const OUT: u64 = 0;
/// The `--mem` budget.
const MEMORY_REGION: u64 = 1;
/// The stack's endpoint, where the manifest's declaration puts it.
const STACK: u64 = moho_abi::grant::NETWORK_SLOT;

/// Where this program maps the page it shares with the stack. Any address its own image does not
/// use; `socket_test_client`'s choice, because that one is known to be clear of a small program.
const PAGE_FRAME_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00A0_0000,
    ))
    .start()
    .get();

// SAFETY: `PAGE_FRAME_VA` is mapped read/write for one page before any access through this window
// (`attach`), and nothing else in this program touches that range.
static WINDOW: MappedWindow = unsafe { MappedWindow::new(PAGE_FRAME_VA, PAGE_BYTES) };

/// The line sent, and the line that must come back. `socket_test_client`'s own, so the peer sees
/// the same bytes from the prompt that it sees from the harness.
const MSG: &[u8] = b"nife-net!";

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    if !is_granted(STACK) {
        finish(&[
            b"network_echo_client: no network capability was granted; ",
            b"this boot built no network stack\n",
        ]);
    }
    match exchange() {
        Ok(n) => {
            let mut got = [0u8; 64];
            let n = n.min(got.len());
            for (i, b) in got[..n].iter_mut().enumerate() {
                *b = WINDOW.read_volatile::<u8>(PAYLOAD_OFFSET_BYTES + i as u64);
            }
            let mut addr = [0u8; 24];
            let a = render_peer(&mut addr);
            finish(&[b"echo peer ", &addr[..a], b" answered: ", &got[..n], b"\n"]);
        }
        Err(step) => finish(&[b"network_echo_client: the exchange failed at ", step, b"\n"]),
    }
}

/// Mint a page, open a socket, attach the page, connect, send, receive, close. `Ok` carries the received length; `Err`
/// names the step that failed, which is all a person at the prompt can act on.
fn exchange() -> Result<usize, &'static [u8]> {
    let frame = retype_into_page_frame(MEMORY_REGION);
    if frame < 0 {
        return Err(b"minting the shared page (was --mem given?)");
    }
    let frame = frame as u64;
    if !map_page_frame(frame, PAGE_FRAME_VA, true, MEMORY_REGION) {
        return Err(b"mapping the shared page");
    }
    let (REPLY_OK, _, Some(socket)) = call_receiving(STACK, request(Operation::OPEN_TCP), 0) else {
        return Err(b"opening a socket");
    };
    let result = converse(socket, frame);
    // Closed before the answer is judged, so a failed exchange still gives the socket back.
    let _ = call(socket, request(Operation::CLOSE), 0);
    capability_delete(socket);
    result
}

/// Attach the page to `socket`, connect, send, receive: the length received, or the step that
/// failed.
fn converse(socket: u64, frame: u64) -> Result<usize, &'static [u8]> {
    if send_capability(
        socket,
        frame,
        rights::READ | rights::WRITE,
        request(Operation::ATTACH_SHARED_PAGE),
    ) < 0
    {
        return Err(b"handing the stack the shared page");
    }
    for (i, &b) in ECHO_PEER_ADDRESS.iter().enumerate() {
        WINDOW.write_volatile::<u8>(DESTINATION_IPV4_ADDRESS_OFFSET_BYTES + i as u64, b);
    }
    WINDOW.write_volatile::<u16>(DESTINATION_PORT_OFFSET_BYTES, ECHO_PEER_PORT);
    if call(socket, request(Operation::CONNECT), 0).0 != u64::from(ConnectOutcome::ESTABLISHED) {
        return Err(b"connecting");
    }
    for (i, &b) in MSG.iter().enumerate() {
        WINDOW.write_volatile::<u8>(PAYLOAD_OFFSET_BYTES + i as u64, b);
    }
    if call(socket, request(Operation::SEND), MSG.len() as u64).0 != MSG.len() as u64 {
        return Err(b"sending");
    }
    let (n, _) = call(socket, request(Operation::RECEIVE), 0);
    if n == REPLY_ERROR || n == 0 {
        return Err(b"receiving");
    }
    Ok(n as usize)
}

/// `10.0.2.9:7777`, rendered from the constants rather than spelled, so the line printed is the
/// address that was dialled.
fn render_peer(out: &mut [u8; 24]) -> usize {
    let mut n = 0;
    for (i, &octet) in ECHO_PEER_ADDRESS.iter().enumerate() {
        if i > 0 {
            out[n] = b'.';
            n += 1;
        }
        n += decimal(octet as u64, &mut out[n..]);
    }
    out[n] = b':';
    n += 1;
    n + decimal(ECHO_PEER_PORT as u64, &mut out[n..])
}

/// Write `v` in decimal at the front of `out`; the digit count.
fn decimal(mut v: u64, out: &mut [u8]) -> usize {
    let mut digits = [0u8; 20];
    let mut k = 0;
    loop {
        digits[k] = b'0' + (v % 10) as u8;
        k += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in 0..k {
        out[i] = digits[k - 1 - i];
    }
    k
}

/// Print the pieces as one stream and end it, then exit.
fn finish(pieces: &[&[u8]]) -> ! {
    for piece in pieces {
        let mut rest = *piece;
        while !rest.is_empty() {
            let (words, n) = moho_abi::byte_sink::pack(rest);
            send(OUT, words.word_zero, words.word_one, words.word_two);
            rest = &rest[n..];
        }
    }
    send(OUT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    exit();
}

user_mode_runtime::panic_handler!();
