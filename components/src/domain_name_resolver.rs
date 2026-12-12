//! **The name resolver** (§248 (the name resolver is its own confined program)): host names to
//! IPv4 addresses for a client holding a grant to ask, and nobody else (nifeos/record:notes/name-resolution.md).
//!
//! A client of `net_stack` and a server to its own clients: the contract is
//! `crates/domain_name_resolution_contract`, and the `domain_name_stub_resolver` crate's `Query::accept`
//! decides what is believed. **A name is judged against its badge's granted zone before anything is
//! sent**, so a client granted `nife.test` asking about `example.com` gets [`status::DENIED`] and
//! the network sees nothing. Only badge 0, the spawner's, can grant. **With no entropy it asks
//! nothing** ([`status::NO_ENTROPY`]): a guessable transaction id is a forger's gift. Its slots
//! and windows are the constants below.

//! # BUGS
//!
//! - One request at a time, and `net_stack` serves one too, so an unanswered UDP query stalls every
//!   client of both for three of `net_stack`'s 15-second receive bounds.
//! - No cache: the TTL goes back to the client, which knows how long it needs an address.
//! - IPv4 only, no DNSSEC, no EDNS(0), one name server.
//! - A page attached before its badge was granted is deleted, so clients are spawned after grants.
//! - The UDP path is proved only up to the bytes; the boot test (`name_resolver_tests.rs`) asks over
//!   TCP, because slirp forwards UDP to no process a test owns.
//!
//! Name: ratified 2026-10-17 (calef, a program-naming session), replacing `name_resolver`: he
//! proposed "`domain_name_resolver`" and confirmed it over `domain_name_system_resolver`. Refused
//! `name_resolver` ("name" is ambiguous: `bare::resolve` resolves program names, `grant_plan::navigation`
//! paths), `domain_name_system_resolver`, `dns_resolver` (§154 (the acronym test)), `resolver`.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68 (code-quality gates: one lint
// policy)'s ratchet tracks (§107 (`missing_docs` moves to `workspace.lints.rust`)).
#![allow(missing_docs)]
#![no_main]

use domain_name_resolution_contract::{
    self as protocol, Grants, IPV4_ADDRESSES_OFFSET_BYTES, MAXIMUM_IPV4_ADDRESSES,
    MAXIMUM_NAME_FIELD_BYTES, NAME_OFFSET_BYTES, Outcome, endowment, network_step, status,
};
use domain_name_stub_resolver::{Answer, Name, Query, ReplyError, TcpReply};
use moho_abi::served_versions::ServedVersions;
use moho_abi::{rights, socket};
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::{
    Delivered, call, call_receiving, capability_delete, map_page_frame, receive_request, reply,
    retype_into_page_frame, send_capability,
};

/// Slot 0: its own endpoint, where grants and requests arrive (`READ`).
const SERVICE: u64 = 0;
/// Slot 1: `net_stack`'s `Stack`, the socket contract's endpoint and its whole network authority
/// (`WRITE`).
const STACK: u64 = 1;
/// Slot 2: the untyped budget, for the socket page and clients' page tables.
const MEMORY_REGION: u64 = 2;
/// Slot 3: the entropy service (`WRITE`), which draws each query's transaction id.
const ENTROPY: u64 = 3;
/// Slot 4: our own address space (`WRITE`), for `UNMAP` at a forget: `OPERATION_FORGET` unmaps
/// and deletes a client's page.
const OWN_SPACE: u64 = protocol::endowment::OWN_SPACE_SLOT;

/// Where the socket page is mapped. A private pair page: nobody else knows this address.
const SOCKET_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00A0_0000,
    ))
    .start()
    .get();
/// Where client window 0 is mapped; window `i` is `i` pages above it. Each badge's page has its
/// own window, and a name is copied out of it before it is parsed.
const CLIENT_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00B0_0000,
    ))
    .start()
    .get();
/// The last window, checked against the map at compile time like the first.
const _: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        CLIENT_VA + (protocol::MAXIMUM_GRANTS as u64 - 1) * PAGE_BYTES,
    ))
    .start()
    .get();

// The socket page and every client window lie inside the windows the progenitor's root keeps a
// growth margin for: this process is built in the root, which pays for its mapping records.
const _: () = assert!(
    PAGE_BYTES == 4096
        && program_table::root_growth::RESOLVER_SOCKET_WINDOW.covers(SOCKET_VA, 1)
        && program_table::root_growth::RESOLVER_CLIENT_WINDOW
            .covers(CLIENT_VA, protocol::MAXIMUM_GRANTS as u64)
);

// SAFETY: `socket_page` maps one page read/write at SOCKET_VA before any accessor runs, and every
// accessor is reached only after it succeeded (`refusal` is `None`).
const SOCKET: MappedWindow = unsafe { MappedWindow::new(SOCKET_VA, PAGE_BYTES) };

/// How many UDP queries one resolve sends before it gives up, a fresh id each. Three, the number
/// the network time client and the socket test client settled on for a lossy path. A truncated UDP
/// reply moves the query to TCP; the start words can ask for TCP only.
const ATTEMPTS: u32 = 3;
/// How many datagrams one attempt reads looking for its answer, so a flood of forgeries ends the
/// attempt rather than holding the resolver forever. A datagram from elsewhere, or one
/// `Query::accept` refuses, is dropped without ending the exchange.
const DATAGRAMS_PER_ATTEMPT: u32 = 8;

/// The largest reply over TCP this resolver reads. RFC 7766 allows 65,535 bytes; a host-name lookup
/// with eight addresses is a few hundred, and a reply past this is refused as malformed rather than
/// truncated, because over TCP there is nothing left to fall back to.
const TCP_REPLY_MAXIMUM: usize = 2048;

/// Everything too large for a one-page stack, in `.bss`. One thread, so one reference.
struct State {
    grants: Grants,
    /// The slot of the page frame mapped in each window, while one is: what a forget unmaps and
    /// deletes.
    attached: [Option<u64>; protocol::MAXIMUM_GRANTS],
    request: [u8; 2 + domain_name_stub_resolver::MAXIMUM_UDP_MESSAGE_BYTES],
    reply: [u8; TCP_REPLY_MAXIMUM],
    chunk: [u8; socket::MAXIMUM_PAYLOAD_BYTES],
}

static mut STATE: State = State {
    grants: Grants::new(),
    attached: [None; protocol::MAXIMUM_GRANTS],
    request: [0; 2 + domain_name_stub_resolver::MAXIMUM_UDP_MESSAGE_BYTES],
    reply: [0; TCP_REPLY_MAXIMUM],
    chunk: [0; socket::MAXIMUM_PAYLOAD_BYTES],
};

/// Where and how to ask, from the start words.
#[derive(Clone, Copy)]
struct Server {
    ip: [u8; 4],
    port: u16,
    tcp_only: bool,
    /// Our socket page's frame, which every socket this resolver opens is handed a copy of, or
    /// `None` if minting it failed.
    frame: Option<u64>,
}

/// What a client is told of an accepted reply, copied out of it: an [`Answer`] borrows the buffer
/// the next exchange writes over.
struct Resolved {
    addresses: [core::net::Ipv4Addr; MAXIMUM_IPV4_ADDRESSES],
    /// How many of `addresses` the reply filled.
    count: usize,
    ttl_seconds: u32,
}

impl Resolved {
    /// The first [`MAXIMUM_IPV4_ADDRESSES`] addresses in the name server's order. A reply may hold
    /// more, and the client's page has room for no more.
    fn of(answer: &Answer<'_>) -> Self {
        let mut resolved = Self {
            addresses: [core::net::Ipv4Addr::UNSPECIFIED; MAXIMUM_IPV4_ADDRESSES],
            count: 0,
            ttl_seconds: answer.ttl_seconds(),
        };
        for (slot, address) in resolved.addresses.iter_mut().zip(answer.ipv4_addresses()) {
            *slot = address;
            resolved.count += 1;
        }
        resolved
    }
}

/// Why an exchange produced no answer: a reply was refused, or something else is wrong.
enum Fail {
    Rejected(ReplyError),
    Status(Outcome),
}

user_mode_runtime::program_entry!(start);

/// The start words ([`domain_name_resolution_contract::endowment`]) name the server and the
/// transport, which the spawner reads from the DHCP lease.
fn start(server: u64, port_and_transport: u64, _unused: u64) -> ! {
    // SAFETY: one thread, and `_start` is the only code that names `STATE`, once, here.
    let state = unsafe { &mut *core::ptr::addr_of_mut!(STATE) };
    let (port, transport) = endowment::port_and_transport_fields(port_and_transport);
    let server = Server {
        ip: endowment::server_octets(server),
        port,
        tcp_only: transport == endowment::TRANSPORT_TCP,
        frame: socket_page(),
    };
    // A failure here is answered on every request rather than by exiting: a resolver that vanished
    // would leave its clients blocked in `CALL` with nothing to say why. A transport word the
    // contract does not define is refused the same way, and takes precedence over a missing page.
    let refusal = if !endowment::is_known_transport(transport) {
        Some(network_step::UNKNOWN_TRANSPORT)
    } else if server.frame.is_none() {
        Some(network_step::NO_SOCKET_PAGE)
    } else {
        None
    };
    loop {
        serve(state, &server, refusal);
    }
}

fn serve(state: &mut State, server: &Server, refusal: Option<u8>) {
    let r = receive_request(SERVICE);
    if r.w0 == protocol::request(protocol::OPERATION_VERSION_QUERY) {
        // Every caller may ask, the spawner included, so this comes before the control path.
        if let Some(to) = r.delivered.into_reply() {
            let served = ServedVersions::current_only(protocol::VERSION);
            let _ = reply(to, Outcome::of(status::OK).word(), served.word());
        }
        return;
    }
    if r.badge == 0 {
        // The spawner's unbadged capability, and nothing else, can say this. A control `CALL` is
        // answered with what the message did (`Control::reply`: accepted, or refused and why); a
        // delegation is deleted.
        let control = state.grants.control(r.w0, r.w1);
        if let protocol::Control::Forgotten(window) = control {
            give_up_window(state, window);
        }
        if let Some(to) = r.delivered.into_reply() {
            let _ = reply(to, control.reply().word(), 0);
        }
        return;
    }
    // A badge wider than a grant's 32 bits names no grant; refusing it here keeps a truncation from
    // aliasing it onto one that does.
    let badge = u32::try_from(r.badge).unwrap_or(0);
    match protocol::operation(r.w0) {
        protocol::OPERATION_ATTACH_SHARED_PAGE => match r.delivered {
            Delivered::Delegation(frame) => attach_client(state, badge, frame),
            other => {
                if let Some(to) = other.into_reply() {
                    let _ = reply(to, Outcome::of(status::BAD_REQUEST).word(), 0);
                }
            }
        },
        protocol::OPERATION_RESOLVE => {
            let Some(to) = r.delivered.into_reply() else {
                return;
            };
            let (outcome, ttl) = match refusal {
                None => resolve(state, server, badge, r.w1),
                Some(step) => (network(step), 0),
            };
            let _ = reply(to, outcome.word(), ttl);
        }
        _ => {
            if let Some(to) = r.delivered.into_reply() {
                let _ = reply(to, Outcome::of(status::BAD_REQUEST).word(), 0);
            }
        }
    }
}

/// Map a client's page in its grant's window, or delete it: no grant, or a page already attached.
fn attach_client(state: &mut State, badge: u32, frame: u64) {
    let kept = match state.grants.granted(badge) {
        Some(i)
            if state.attached[i].is_none()
                && map_page_frame(frame, window_va(i), true, MEMORY_REGION) =>
        {
            state.attached[i] = Some(frame);
            true
        }
        _ => false,
    };
    if !kept {
        capability_delete(frame);
    }
}

/// **A forgotten client's page, given up**: unmapped from its window and its capability deleted, so
/// the next badge granted this window maps its own page here and this process keeps nothing of the
/// last client's. An `UNMAP` that answers `BadPointer` is a page already gone (the client's region
/// was reclaimed first, and revoking the frame took the mapping with it), which is the same end.
fn give_up_window(state: &mut State, window: usize) {
    if let Some(frame) = state.attached[window].take() {
        // The kernel checks the slot, the rights and the address.
        let _ = user_mode_runtime::address_space_remove_page(OWN_SPACE, window_va(window));
        capability_delete(frame);
    }
}

fn window_va(i: usize) -> u64 {
    CLIENT_VA + i as u64 * PAGE_BYTES
}

/// One resolve, start to finish: the outcome word and the time to live in seconds.
fn resolve(state: &mut State, server: &Server, badge: u32, len: u64) -> (Outcome, u64) {
    let Some(window) = state.grants.granted(badge) else {
        return (Outcome::of(status::DENIED), 0);
    };
    if state.attached[window].is_none() {
        return (Outcome::of(status::NOT_ATTACHED), 0);
    }
    // SAFETY: `attach_client` mapped a page read/write at this window's address before setting
    // `attached`, and `give_up_window` clears `attached` in the same step it unmaps. One thread,
    // so nothing runs between the two.
    let page = unsafe { MappedWindow::new(window_va(window), PAGE_BYTES) };

    // Copied out before it is read, so what is judged and what is asked are the same bytes.
    let len = len as usize;
    if len == 0 || len > MAXIMUM_NAME_FIELD_BYTES {
        return (Outcome::of(status::BAD_NAME), 0);
    }
    let mut text = [0u8; MAXIMUM_NAME_FIELD_BYTES];
    for (i, b) in text[..len].iter_mut().enumerate() {
        *b = page.read_volatile::<u8>((NAME_OFFSET_BYTES + i) as u64);
    }
    let Some(name) = core::str::from_utf8(&text[..len])
        .ok()
        .and_then(|t| Name::from_dotted(t).ok())
    else {
        return (Outcome::of(status::BAD_NAME), 0);
    };

    // **The grant, before the network.** Nothing below this line runs for a name the badge may not
    // ask about.
    if state.grants.check(badge, &name).is_err() {
        return (Outcome::of(status::DENIED), 0);
    }

    let answer = match ask(state, server, name) {
        Ok(answer) => answer,
        Err(Fail::Status(outcome)) => return (outcome, 0),
        Err(Fail::Rejected(reject)) => return (refused(reject), 0),
    };
    for (k, a) in answer.addresses[..answer.count].iter().enumerate() {
        for (j, b) in a.octets().into_iter().enumerate() {
            page.write_volatile::<u8>((IPV4_ADDRESSES_OFFSET_BYTES + 4 * k + j) as u64, b);
        }
    }
    (
        Outcome {
            status: status::OK,
            detail: 0,
            count: answer.count as u8,
        },
        answer.ttl_seconds as u64,
    )
}

/// A refused reply as the client sees it: the two refusals a client acts on have their own status,
/// and the rest say which check refused.
fn refused(reject: ReplyError) -> Outcome {
    match reject {
        ReplyError::NoSuchName => Outcome::of(status::NO_SUCH_NAME),
        ReplyError::ServerError { response_code, .. } => Outcome {
            status: status::SERVER_ERROR,
            detail: u8::from(response_code),
            count: 0,
        },
        other => Outcome {
            status: status::REFUSED,
            detail: protocol::reject_code(other),
            count: 0,
        },
    }
}

fn network(step: u8) -> Outcome {
    Outcome {
        status: status::NETWORK,
        detail: step,
        count: 0,
    }
}

/// Ask the server about `name`: over TCP alone, or over UDP and then TCP when the UDP reply was
/// truncated. A fresh id for each query.
fn ask(state: &mut State, server: &Server, name: Name) -> Result<Resolved, Fail> {
    let query = Query::for_name(transaction_id()?, name);
    if server.tcp_only {
        return over_tcp(state, server, &query);
    }
    match over_udp(state, server, &query) {
        Err(Fail::Rejected(ReplyError::Truncated)) => {
            let query = Query::for_name(transaction_id()?, name);
            over_tcp(state, server, &query)
        }
        other => other,
    }
}

/// Sixteen unguessable bits, or the refusal to ask at all.
fn transaction_id() -> Result<u16, Fail> {
    let no_entropy = Fail::Status(Outcome::of(status::NO_ENTROPY));
    let (r0, r1) = call(
        ENTROPY,
        moho_abi::entropy::request(moho_abi::entropy::Operation::GET, 2)
            .expect("GET is a defined operation"),
        0,
    );
    let n = moho_abi::entropy::delivered_length_bytes(r0).ok_or(no_entropy)?;
    if n < 2 {
        return Err(Fail::Status(Outcome::of(status::NO_ENTROPY)));
    }
    let mut bytes = [0u8; 2];
    let _ = moho_abi::entropy::copy_delivered_bytes(n, r1, &mut bytes);
    Ok(u16::from_le_bytes(bytes))
}

fn over_udp(state: &mut State, server: &Server, query: &Query) -> Result<Resolved, Fail> {
    let socket = open(server, socket::request(socket::Operation::OPEN_UDP))?;
    let result = exchange_udp(state, server, socket, query);
    close(socket);
    result
}

/// A socket of our own, through the stack's front door, with our page attached (§255 (each socket
/// is its own capability)). Its capability, or the step that failed.
fn open(server: &Server, operation: u64) -> Result<u64, Fail> {
    let frame = server
        .frame
        .ok_or(Fail::Status(network(network_step::NO_SOCKET_PAGE)))?;
    let (socket::REPLY_OK, _, Some(socket)) = call_receiving(STACK, operation, 0) else {
        return Err(Fail::Status(network(network_step::OPEN)));
    };
    if send_capability(
        socket,
        frame,
        rights::READ | rights::WRITE,
        socket::request(socket::Operation::ATTACH_SHARED_PAGE),
    ) < 0
    {
        close(socket);
        return Err(Fail::Status(network(network_step::NO_SOCKET_PAGE)));
    }
    Ok(socket)
}

/// End `socket` and drop our capability to it.
fn close(socket: u64) {
    let _ = call(socket, socket::request(socket::Operation::CLOSE), 0);
    capability_delete(socket);
}

fn exchange_udp(
    state: &mut State,
    server: &Server,
    socket: u64,
    query: &Query,
) -> Result<Resolved, Fail> {
    let n = query
        .request(&mut state.request)
        .map_err(|e| Fail::Rejected(ReplyError::Malformed(e)))?;
    // The last refusal of a reply that was not ours, reported only if nothing better arrives.
    let mut ignored = None;
    for _ in 0..ATTEMPTS {
        set_destination(server);
        write_payload(&state.request[..n]);
        if call(
            socket,
            socket::request(socket::Operation::SEND_TO),
            n as u64,
        )
        .0 != socket::REPLY_OK
        {
            return Err(Fail::Status(network(network_step::SEND)));
        }
        for _ in 0..DATAGRAMS_PER_ATTEMPT {
            let (got, _) = call(socket, socket::request(socket::Operation::RECEIVE), 0);
            if got == socket::REPLY_ERROR || got == 0 || got > socket::MAXIMUM_PAYLOAD_BYTES as u64
            {
                break; // nothing came: the next attempt
            }
            // A UDP RECEIVE reply carries the datagram's source in the destination fields
            // (`moho_abi::socket`'s layout). Anything not from the server is not an answer.
            if source() != (server.ip, server.port) {
                continue;
            }
            let got = got as usize;
            read_payload(&mut state.chunk[..got]);
            match query.accept(&state.chunk[..got]) {
                Ok(answer) => return Ok(Resolved::of(&answer)),
                // Not a reply to this query: a forger's, or a late one to an earlier id. Keep
                // listening; the real answer may be behind it.
                Err(
                    reject @ (ReplyError::IdMismatch
                    | ReplyError::QuestionMismatch
                    | ReplyError::NotAResponse
                    | ReplyError::Malformed(_)),
                ) => ignored = Some(reject),
                Err(reject) => return Err(Fail::Rejected(reject)),
            }
        }
    }
    Err(match ignored {
        Some(reject) => Fail::Rejected(reject),
        None => Fail::Status(Outcome::of(status::NO_ANSWER)),
    })
}

fn over_tcp(state: &mut State, server: &Server, query: &Query) -> Result<Resolved, Fail> {
    let socket = open(server, socket::request(socket::Operation::OPEN_TCP))?;
    let result = exchange_tcp(state, server, socket, query);
    close(socket);
    result
}

fn exchange_tcp(
    state: &mut State,
    server: &Server,
    socket: u64,
    query: &Query,
) -> Result<Resolved, Fail> {
    set_destination(server);
    if call(socket, socket::request(socket::Operation::CONNECT), 0).0
        != u64::from(socket::ConnectOutcome::ESTABLISHED)
    {
        return Err(Fail::Status(network(network_step::CONNECT)));
    }
    let n = query
        .request_tcp(&mut state.request)
        .map_err(|e| Fail::Rejected(ReplyError::Malformed(e)))?;
    write_payload(&state.request[..n]);
    if call(socket, socket::request(socket::Operation::SEND), n as u64).0 != n as u64 {
        return Err(Fail::Status(network(network_step::SEND)));
    }
    let mut framed = TcpReply::new(&mut state.reply);
    loop {
        let (got, _) = call(socket, socket::request(socket::Operation::RECEIVE), 0);
        if got == 0 || got > socket::MAXIMUM_PAYLOAD_BYTES as u64 {
            // The server closed, or the stack gave up, before the reply was whole.
            return Err(Fail::Status(Outcome::of(status::NO_ANSWER)));
        }
        let got = got as usize;
        read_payload(&mut state.chunk[..got]);
        match framed.feed(&state.chunk[..got]) {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => return Err(Fail::Rejected(ReplyError::Malformed(e))),
        }
    }
    let message = framed
        .message()
        .ok_or_else(|| Fail::Rejected(ReplyError::Malformed(truncated_error())))?;
    let answer = query.accept(message).map_err(Fail::Rejected)?;
    Ok(Resolved::of(&answer))
}

/// The `Truncated` refusal, which the name crate does not let another crate build: parsing the header
/// of an empty message is how a caller gets one.
fn truncated_error() -> domain_name_stub_resolver::Error {
    match domain_name_stub_resolver::Header::parse(&[]) {
        Err(error) => error,
        Ok(_) => unreachable!(),
    }
}

/// Mint the socket page from the budget and map it: its frame's slot, kept so each socket can be
/// handed a copy, or `None` at any step, and the resolver then answers every request with the step
/// that failed.
fn socket_page() -> Option<u64> {
    let frame = u64::try_from(retype_into_page_frame(MEMORY_REGION)).ok()?;
    map_page_frame(frame, SOCKET_VA, true, MEMORY_REGION).then_some(frame)
}

fn set_destination(server: &Server) {
    for (i, &b) in server.ip.iter().enumerate() {
        SOCKET.write_volatile::<u8>(socket::DESTINATION_IPV4_ADDRESS_OFFSET_BYTES + i as u64, b);
    }
    SOCKET.write_volatile::<u16>(socket::DESTINATION_PORT_OFFSET_BYTES, server.port);
}

/// The source of the datagram a UDP `RECEIVE` just delivered.
fn source() -> ([u8; 4], u16) {
    let mut ip = [0u8; 4];
    for (i, b) in ip.iter_mut().enumerate() {
        *b = SOCKET.read_volatile::<u8>(socket::DESTINATION_IPV4_ADDRESS_OFFSET_BYTES + i as u64);
    }
    (
        ip,
        SOCKET.read_volatile::<u16>(socket::DESTINATION_PORT_OFFSET_BYTES),
    )
}

fn write_payload(bytes: &[u8]) {
    for (i, &b) in bytes.iter().enumerate() {
        SOCKET.write_volatile::<u8>(socket::PAYLOAD_OFFSET_BYTES + i as u64, b);
    }
}

fn read_payload(out: &mut [u8]) {
    for (i, b) in out.iter_mut().enumerate() {
        *b = SOCKET.read_volatile::<u8>(socket::PAYLOAD_OFFSET_BYTES + i as u64);
    }
}

user_mode_runtime::panic_handler!();
