//! `std::net` for nife (milestone 27 phase two): `TcpStream`, `TcpListener` and outbound
//! `UdpSocket` bound to the net_stack socket contract (DECISIONS §25, `moho_abi::socket`).
//!
//! A program given the network holds a `Stack` endpoint and an untyped budget (`pal/nife/rt.rs`).
//! Opening a socket is a `CALL` on that endpoint, answered with **the socket's own capability**
//! (§255 (each socket is its own capability)). The PAL hands it a shared `PageFrame` minted from
//! the untyped (`SEND_CAPABILITY`, `Operation::ATTACH_SHARED_PAGE`), and every later operation is one
//! blocking `CALL` on the socket with the payload in the frame; bytes never cross a message. Socket
//! ids are local registry indices, and each open socket costs one of the process's 64 slots. See
//! notes/std/net.md.

//! ## `TcpListener` is a held authority
//!
//! `bind` is `Operation::LISTEN` and `accept` is `Operation::ACCEPT`. `net_stack` is spawned with a
//! **listen grant** (`moho_abi::socket::listen_grant`, default `NO_PORT_GRANT`), an inclusive port range,
//! and refuses `LISTEN` outside it: `PortClaim::DENIED` is `PermissionDenied` (ask whoever spawned you
//! for the port; do not retry), and `PortClaim::IN_USE` is `AddrInUse` (pick another port). A listener
//! holds no frame; `accept` gets the connection as a second capability under a second id
//! (notes/net/the-inbound-half.md). The listener re-arms inside `ACCEPT`, so connections are served
//! one after another, and a second peer arriving while this program is busy gets a RST.

//! ## Timeouts are the caller's
//!
//! `connect_timeout` and `set_read_timeout` ride the wait bound of `CONNECT` and `RECEIVE`
//! (`moho_abi::socket::wait_bound`), rounded up to whole milliseconds, and the net server waits
//! exactly that long: a timeout longer than 15 s is never cut short. A read whose bound runs out
//! reports `TimedOut`. A connected UDP socket whose receive drops a datagram from another source
//! asks again with only the time left in the caller's timeout, so the wait still ends at the
//! timeout the caller set. A connect whose bound runs out reports `TimedOut`, and a peer
//! that resets reports `ConnectionRefused`; the wire carries one answer for both
//! (`ConnectOutcome::REFUSED`), so this PAL tells them apart by whether the wait ran out,
//! which is only sound because the stack keeps the whole bound asked for. A plain `connect`
//! asks for [`STACK_WAIT`] so that its expiry is told apart the same way. A zero timeout is
//! `InvalidInput`.

//! ## A connected UDP socket filters on its peer
//!
//! `UdpSocket::connect` stores the peer in the socket's slot; the contract has no connect verb for
//! UDP. `receive_datagram` compares each reply's source endpoint with that peer and drops any
//! datagram from another source, waiting for the next within the caller's read timeout, so both
//! `recv` and `recv_from` filter. `peek` and `peek_from` still refuse with `Unsupported`.

//! ## What is Unsupported, and why
//!
//! - **Non-blocking mode and write timeouts.** The contract has no poll verb:
//!   `set_nonblocking(true)` and `set_write_timeout(Some(..))` refuse; `false` and `None` succeed.
//! - **TCP keepalive.** No net server sends a probe and the contract has no verb for one:
//!   `set_keepalive(true)` and the idle time, interval and retry options refuse;
//!   `set_keepalive(false)` succeeds and `keepalive` answers `false`.
//! - **DNS without a resolver grant** (numeric addresses only; the end of this file), **IPv6**
//!   (net_stack is IPv4-only), and **`peek`, `duplicate`, multicast join/leave** (no verb).
//! - Advisory knobs (`set_nodelay`, `set_ttl`, the IPv6 hop limits, `set_linger`, broadcast,
//!   multicast options) accept and return plausible values and change nothing on the wire.

//! # BUGS
//!
//! - **One operation per socket at a time is assumed, not enforced.** The shared frame is not
//!   locked, a design from before std threads. Two threads on one socket can collide: two writers
//!   overwrite each other's payload, a read and a write trample the frame, two readers can each
//!   take one `RECEIVE` reply and read back the other's segment, and two UDP `send_to` calls share
//!   the destination header, so a datagram can go to the other thread's address, and a `send_to`
//!   can overwrite the source before a `recv_from` on another thread reads it, so `recv_from`
//!   names the wrong sender. On a connected socket the same overwrite can drop the peer's datagram
//!   or let a stranger's through. Only a program holding the process capability (to spawn) and
//!   sharing one socket by `Arc` or `&` is exposed: `try_clone` refuses with `Unsupported`.
//!   notes/std/net.md has the account.
//! - **A connected UDP socket's peer filter runs in the PAL.** The socket contract delivers every
//!   datagram for a bound port to the socket and smoltcp queues it, so `receive_datagram` reads a
//!   stranger's datagram and drops it; a burst of strangers can fill the socket's receive buffer
//!   and drop a peer's datagram before the PAL reads it. Filtering in the stack needs a contract
//!   change.
//! - **An expired connect and a refused one are one answer on the wire**
//!   (`ConnectOutcome::REFUSED`). `connect_timeout` tells them apart by the time it waited, so a
//!   refusal that arrives after the timeout has run reads as `TimedOut`. nifeos/nife#4870 tracks
//!   a separate answer, which is a change to interface 19.
//! - **A plain `connect` names a wait this PAL picks**, [`STACK_WAIT`], because the contract has
//!   no way to ask the net server what its own bound is. If the stack's default changes, this
//!   copy has to change with it.

#![allow(dead_code)]

use crate::cell::UnsafeCell;
use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, ToSocketAddrs};
use crate::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use crate::sys::pal::nife::moho_abi::socket::*;
use crate::sys::pal::nife::moho_abi::system_call as typed;
use crate::sys::pal::nife::{moho_abi, rt};
use crate::sys::unsupported;
use crate::sys::pal::nife::memory_address_kinds::VirtualCpuAddress;
use crate::time::{Duration, Instant};

/// The slots the loader owes a networked std program (see `pal/nife/rt.rs`).
const STACK: u64 = rt::STACK_SLOT;
const NET_MEMORY_REGION: u64 = rt::NET_MEMORY_REGION_SLOT;

/// Where each socket's shared frame maps in this process. One page per id, from the start of the
/// address-space map's runtime windows (`moho_abi::layout`), below std's three runtime pages
/// at 0x1100_0000, so 4,096 sockets before the two meet. net_stack maps
/// the same frame at its own address; the two are the one shared page the contract grants.
const PAGE_FRAME_BASE: u64 = 0x0000_0000_1000_0000;

fn page_frame_va(id: u64) -> u64 {
    PAGE_FRAME_BASE + id * 0x1000
}

// --- The socket registry ---------------------------------------------------------------------
//
// A small fixed table, one entry per possible socket id, guarded by a spinlock (the same discipline
// as the heap in `sys/alloc/nife`). It tracks which ids are in use, each open socket's capability,
// each id's page (minted once per id and kept, so open/close cycles reuse the page without
// re-mapping an already-mapped VA), a per-TCP-socket residual buffer (bytes net_stack delivered
// into the frame that a short `read` could not take), and each UDP socket's connected peer.

/// How many sockets this program holds at once. The PAL's own bound, not the wire's: ids are local.
/// Six, the number the wire allowed before §255, because each id keeps a page minted from the
/// program's frame budget, and the spawners size that budget for six (`system_tests`'
/// `std_service::NETWORK_FRAME_PAGES`).
const SOCKETS: usize = 6;

struct Slot {
    in_use: bool,
    /// This id's page, minted and mapped once and kept across open/close cycles, so a reused id
    /// hands its next socket a copy of the same page rather than mapping an already-mapped VA.
    /// `NO_FRAME` until the first socket at this id needs one.
    frame: u64,
    /// The open socket's capability, while `in_use`.
    socket: u64,
    // TCP: bytes received but not yet handed to the caller (a `read` whose buffer was smaller than
    // the segment net_stack delivered). Served before the next `RECEIVE`, so a stream never drops bytes.
    res_off: usize,
    res_len: usize,
    res: [u8; MAXIMUM_PAYLOAD_BYTES],
    // UDP: the connected peer set by `connect`.
    peer: Option<(Ipv4Addr, u16)>,
    /// `set_read_timeout`'s duration, sent as a `RECEIVE`'s wait bound (a UDP read that dropped a
    /// datagram sends only the time left); `None` waits the net server's own bound.
    read_timeout: Option<Duration>,
}

impl Slot {
    const fn new() -> Slot {
        Slot {
            in_use: false,
            frame: NO_FRAME,
            socket: NO_FRAME,
            res_off: 0,
            res_len: 0,
            res: [0; MAXIMUM_PAYLOAD_BYTES],
            peer: None,
            read_timeout: None,
        }
    }
}

struct Registry {
    locked: AtomicBool,
    slots: UnsafeCell<[Slot; SOCKETS]>,
    // A round-robin cursor for id allocation. Kept from when net_stack derived a socket's local port
    // from the id: rotation still spreads the pages a busy program reuses. See notes/std/net.md.
    next: UnsafeCell<usize>,
}

// SAFETY: all access to `slots` goes through the `locked` spinlock.
unsafe impl Sync for Registry {}

static REG: Registry = Registry {
    locked: AtomicBool::new(false),
    slots: UnsafeCell::new([const { Slot::new() }; SOCKETS]),
    next: UnsafeCell::new(0),
};

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        REG.locked.store(false, Ordering::Release);
    }
}

fn lock() -> Guard {
    while REG
        .locked
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        crate::hint::spin_loop();
    }
    Guard
}

impl Guard {
    #[allow(clippy::mut_from_ref)]
    fn slots(&mut self) -> &mut [Slot; SOCKETS] {
        // SAFETY: holding the guard means holding the spinlock; access is exclusive.
        unsafe { &mut *REG.slots.get() }
    }
}

/// Claim a free socket id in round-robin order, or `None` if all `SOCKETS` are in use.
fn alloc_id() -> Option<u64> {
    let mut g = lock();
    // SAFETY: the cursor is only touched under the spinlock, like the slots.
    let start = unsafe { *REG.next.get() };
    let slots = g.slots();
    for step in 0..SOCKETS {
        let i = (start + step) % SOCKETS;
        if !slots[i].in_use {
            slots[i].in_use = true;
            slots[i].res_off = 0;
            slots[i].res_len = 0;
            slots[i].peer = None;
            slots[i].read_timeout = None;
            // SAFETY: as above; advance so the next open prefers a different id (and port).
            unsafe { *REG.next.get() = (i + 1) % SOCKETS };
            return Some(i as u64);
        }
    }
    None
}

/// A `Slot::frame` with no page yet. No capability slot has this number.
const NO_FRAME: u64 = u64::MAX;

/// Release a socket id. Its page stays, to be handed to the next socket at this id.
fn free_id(id: u64) {
    let mut g = lock();
    let s = &mut g.slots()[id as usize];
    s.in_use = false;
    s.socket = NO_FRAME;
}

/// The capability of the socket open at `id`.
fn socket_of(id: u64) -> u64 {
    lock().slots()[id as usize].socket
}

// --- Shared-frame access ---------------------------------------------------------------------
//
// The frame is not locked: only the running operation on a socket touches it between its own
// `CALL`s, which assumes one operation per socket at a time (see BUGS in the module docs).

fn fw8(va: u64, v: u8) {
    // SAFETY: `va` is inside this socket's mapped, writable shared frame.
    unsafe { core::ptr::write_volatile(va as *mut u8, v) }
}

fn fr8(va: u64) -> u8 {
    // SAFETY: `va` is inside this socket's mapped shared frame.
    unsafe { core::ptr::read_volatile(va as *const u8) }
}

fn set_dst(id: u64, ip: Ipv4Addr, port: u16) {
    let base = page_frame_va(id);
    for (i, b) in ip.octets().iter().enumerate() {
        fw8(base + DESTINATION_IPV4_ADDRESS_OFFSET_BYTES + i as u64, *b);
    }
    // Port, little-endian, matching the frame header (`moho_abi::socket`).
    fw8(base + DESTINATION_PORT_OFFSET_BYTES, port as u8);
    fw8(base + DESTINATION_PORT_OFFSET_BYTES + 1, (port >> 8) as u8);
}

/// The destination fields of `id`'s frame. On a UDP `RECEIVE` reply `net_stack` writes the
/// datagram's source endpoint into them (`moho_abi::socket`'s layout note: they are dead space on
/// a reply); a `SEND_TO` names the destination there. The port is little-endian, matching
/// [`set_dst`].
fn read_dst(id: u64) -> (Ipv4Addr, u16) {
    let base = page_frame_va(id);
    let ip = Ipv4Addr::new(
        fr8(base + DESTINATION_IPV4_ADDRESS_OFFSET_BYTES),
        fr8(base + DESTINATION_IPV4_ADDRESS_OFFSET_BYTES + 1),
        fr8(base + DESTINATION_IPV4_ADDRESS_OFFSET_BYTES + 2),
        fr8(base + DESTINATION_IPV4_ADDRESS_OFFSET_BYTES + 3),
    );
    let port = u16::from_le_bytes([
        fr8(base + DESTINATION_PORT_OFFSET_BYTES),
        fr8(base + DESTINATION_PORT_OFFSET_BYTES + 1),
    ]);
    (ip, port)
}

fn write_payload(id: u64, buf: &[u8]) {
    let base = page_frame_va(id) + PAYLOAD_OFFSET_BYTES;
    for (i, b) in buf.iter().enumerate() {
        fw8(base + i as u64, *b);
    }
}

fn read_payload(id: u64, off: usize, out: &mut [u8]) {
    let base = page_frame_va(id) + PAYLOAD_OFFSET_BYTES + off as u64;
    for (i, b) in out.iter_mut().enumerate() {
        *b = fr8(base + i as u64);
    }
}

// --- Errors ----------------------------------------------------------------------------------

fn err_ipv6() -> io::Error {
    io::Error::UNSUPPORTED_PLATFORM
}

/// A CALL whose first reply word, read as `i64`, is negative failed at the system call layer: an empty
/// `Stack` slot (this program was not given the network) or wrong rights. The honest answer is
/// `Unsupported`, the same as a program with no net grants at all.
fn is_system_call_err(r0: u64) -> bool {
    (r0 as i64) < 0
}

// --- Attaching a shared frame ----------------------------------------------------------------

/// Make sure id `id` has its page: minted from the net untyped and mapped at the id's VA, once, and
/// kept. Returns the page's frame capability.
fn ensure_page(id: u64) -> io::Result<u64> {
    {
        let mut g = lock();
        let frame = g.slots()[id as usize].frame;
        if frame != NO_FRAME {
            return Ok(frame);
        }
    }

    let va = page_frame_va(id);
    // Mint a fresh frame from the net untyped. A negative result means no untyped in slot 3, i.e.
    // this program was not endowed with the network: honestly Unsupported.
    // SAFETY: plain system call; the kernel validates the slot and the budget.
    let frame = unsafe {rt::trap_call(typed::memory_region::retype(NET_MEMORY_REGION, 0))[0] as i64 };
    if frame < 0 {
        return Err(io::Error::UNSUPPORTED_PLATFORM);
    }
    let frame = frame as u64;

    // Map it writable at this socket's VA; its page table comes from the same untyped.
    // SAFETY: plain system call; the frame was just minted and is ours to map.
    let map = typed::page_frame::map(frame, VirtualCpuAddress::new(va), moho_abi::address_space::MAP_READ_WRITE, NET_MEMORY_REGION);
    if unsafe { rt::trap_call(map)[0] as i64 } < 0 {
        return Err(io::const_error!(io::ErrorKind::Other, "mapping the socket frame failed"));
    }
    lock().slots()[id as usize].frame = frame;
    Ok(frame)
}

/// File `socket` as id `id`'s open socket and, if it carries bytes, hand it a copy of the id's page
/// (`SEND_CAPABILITY`, `Operation::ATTACH_SHARED_PAGE`), narrowed to read/write. On failure the socket is
/// closed and the id released.
fn take_socket(id: u64, socket: u64, carries_bytes: bool) -> io::Result<()> {
    lock().slots()[id as usize].socket = socket;
    if !carries_bytes {
        return Ok(());
    }
    let page = ensure_page(id).and_then(|frame| {
        // SAFETY: plain system call; the frame carries its budget's GRANT (slot 3's, milestone 824 (a
        // retype mints no right its budget lacks)), narrowed here.
        let sent = unsafe {
            rt::trap_call(typed::rendezvous::send_capability(
                socket,
                frame,
                moho_abi::rights::READ | moho_abi::rights::WRITE,
                request(Operation::ATTACH_SHARED_PAGE),
            ))[0] as i64
        };
        if sent < 0 { Err(io::Error::UNSUPPORTED_PLATFORM) } else { Ok(()) }
    });
    if page.is_err() {
        abandon(id);
    }
    page
}

/// Open a socket of the given kind, returning its id. Fails `Unsupported` if the network was not
/// granted, or `Other` if net_stack refused.
fn open(is_tcp: bool) -> io::Result<u64> {
    let id = alloc_id().ok_or_else(|| {
        io::const_error!(io::ErrorKind::Other, "too many open sockets (contract limit)")
    })?;
    let operation = request(if is_tcp { Operation::OPEN_TCP } else { Operation::OPEN_UDP });
    let (r0, _, socket) = rt::call_receiving(STACK, operation, 0);
    if is_system_call_err(r0) {
        free_id(id);
        return Err(io::Error::UNSUPPORTED_PLATFORM);
    }
    let Some(socket) = socket.filter(|_| r0 == REPLY_OK) else {
        free_id(id);
        return Err(io::const_error!(io::ErrorKind::Other, "the net server refused the open"));
    };
    take_socket(id, socket, true)?;
    Ok(id)
}

/// Close socket `id`: tell net_stack to drop it, drop our capability to it, and release the id
/// (keeping its page). Every copy of the capability reaches nothing after the `CLOSE`.
fn abandon(id: u64) {
    let socket = socket_of(id);
    let _ = rt::call(socket, request(Operation::CLOSE), 0);
    rt::capability_delete(socket);
    free_id(id);
}

fn v4(addr: &SocketAddr) -> io::Result<(Ipv4Addr, u16)> {
    match addr {
        SocketAddr::V4(a) => Ok((*a.ip(), a.port())),
        SocketAddr::V6(_) => Err(err_ipv6()),
    }
}

/// **The wait a plain `connect` asks for**: 15 s.
///
/// It is the net server's own wait, `net_stack`'s `STACK_WAIT_BOUND_MILLISECONDS`
/// (`components/src/socket_operations.rs`), asked for by name so that an expiry is measured
/// against a bound this PAL knows. The contract carries no way to read that number back, so the
/// two copies have to agree.
const STACK_WAIT: Duration = Duration::from_secs(15);

/// The `wait_bound` word for a std timeout: whole milliseconds rounded up, so a wait never ends
/// before the caller's duration, and at most `u32::MAX`.
fn wait_bound_of(timeout: Duration) -> u64 {
    wait_bound(timeout.as_nanos().div_ceil(1_000_000).min(u32::MAX as u128) as u32)
}

/// std's refusal of a zero timeout, which every platform gives.
fn zero_timeout() -> io::Error {
    io::const_error!(io::ErrorKind::InvalidInput, "cannot set a 0 duration timeout")
}

/// The wait bound word of `id`'s read timeout, read under the lock before a `RECEIVE`.
fn read_bound(id: u64) -> u64 {
    lock().slots()[id as usize].read_timeout.map_or(0, wait_bound_of)
}

/// Store `id`'s read timeout, refusing zero as std does.
fn store_read_timeout(id: u64, t: Option<Duration>) -> io::Result<()> {
    if t.is_some_and(|d| d.is_zero()) {
        return Err(zero_timeout());
    }
    lock().slots()[id as usize].read_timeout = t;
    Ok(())
}

// --- TcpStream -------------------------------------------------------------------------------

pub struct TcpStream {
    id: u64,
    peer: SocketAddr,
}

impl TcpStream {
    pub fn connect<A: ToSocketAddrs>(addr: A) -> io::Result<TcpStream> {
        let mut last = None;
        for addr in addr.to_socket_addrs()? {
            match TcpStream::connect_one(&addr, STACK_WAIT) {
                Ok(s) => return Ok(s),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            io::const_error!(io::ErrorKind::InvalidInput, "no addresses to connect to")
        }))
    }

    fn connect_one(addr: &SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        let (ip, port) = v4(addr)?;
        let id = open(true)?;
        set_dst(id, ip, port);
        let started = Instant::now();
        let (r0, _) = rt::call(
            socket_of(id),
            request(Operation::CONNECT),
            wait_bound_of(timeout),
        );
        if is_system_call_err(r0) {
            abandon(id);
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        }
        match ConnectOutcome::from(r0) {
            ConnectOutcome::ESTABLISHED => Ok(TcpStream { id, peer: *addr }),
            ConnectOutcome::REFUSED => {
                abandon(id);
                // The stack keeps the whole bound asked for, so a wait that ran out is the mark
                // of an expiry. A peer's reset settles in milliseconds.
                if started.elapsed() >= timeout {
                    return Err(io::const_error!(io::ErrorKind::TimedOut, "connection timed out"));
                }
                Err(io::const_error!(io::ErrorKind::ConnectionRefused, "connection refused"))
            }
            _ => {
                abandon(id);
                Err(io::const_error!(io::ErrorKind::Other, "the net server could not connect"))
            }
        }
    }

    pub fn connect_timeout(addr: &SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        if timeout.is_zero() {
            return Err(zero_timeout());
        }
        TcpStream::connect_one(addr, timeout)
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        store_read_timeout(self.id, t)
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        match t {
            None => Ok(()),
            Some(_) => unsupported(),
        }
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(lock().slots()[self.id as usize].read_timeout)
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn peek(&self, _: &mut [u8]) -> io::Result<usize> {
        unsupported()
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // Serve any residual from a previous short read first, so a stream never drops bytes.
        {
            let mut g = lock();
            let s = &mut g.slots()[self.id as usize];
            if s.res_len > 0 {
                let n = s.res_len.min(buf.len());
                buf[..n].copy_from_slice(&s.res[s.res_off..s.res_off + n]);
                s.res_off += n;
                s.res_len -= n;
                return Ok(n);
            }
        }

        let bound = read_bound(self.id);
        let (r0, _) = rt::call(socket_of(self.id), request(Operation::RECEIVE), bound);
        if is_system_call_err(r0) {
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        }
        if r0 == REPLY_ERROR {
            return Err(io::const_error!(
                io::ErrorKind::TimedOut,
                "the net server timed out waiting for data"
            ));
        }
        let total = (r0 as usize).min(MAXIMUM_PAYLOAD_BYTES);
        if total == 0 {
            return Ok(0); // peer closed: end of stream
        }
        let take = total.min(buf.len());
        read_payload(self.id, 0, &mut buf[..take]);
        if total > take {
            // Stash the rest of the segment for the next read.
            let mut g = lock();
            let s = &mut g.slots()[self.id as usize];
            let extra = total - take;
            read_payload(self.id, take, &mut s.res[..extra]);
            s.res_off = 0;
            s.res_len = extra;
        }
        Ok(take)
    }

    pub fn read_buf(&self, mut cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        let mut tmp = [0u8; 512];
        let want = cursor.capacity().min(tmp.len());
        if want == 0 {
            return Ok(());
        }
        let n = self.read(&mut tmp[..want])?;
        cursor.append(&tmp[..n]);
        Ok(())
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        for b in bufs {
            if !b.is_empty() {
                return self.read(b);
            }
        }
        Ok(0)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let chunk = buf.len().min(MAXIMUM_PAYLOAD_BYTES);
        write_payload(self.id, &buf[..chunk]);
        let (r0, _) = rt::call(socket_of(self.id), request(Operation::SEND), chunk as u64);
        if is_system_call_err(r0) {
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        }
        if r0 == REPLY_ERROR {
            return Err(io::const_error!(io::ErrorKind::Other, "the net server rejected the send"));
        }
        Ok((r0 as usize).min(chunk))
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        for b in bufs {
            if !b.is_empty() {
                return self.write(b);
            }
        }
        Ok(0)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.peer)
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        // The local address (a DHCP-assigned IP, an ephemeral port net_stack picks) is not reported
        // back across the contract. Honestly unsupported rather than fabricated.
        unsupported()
    }

    pub fn shutdown(&self, _: Shutdown) -> io::Result<()> {
        // Teardown happens once, on Drop (`Operation::CLOSE`); a half-shutdown verb is not in the contract.
        Ok(())
    }

    pub fn duplicate(&self) -> io::Result<TcpStream> {
        unsupported()
    }

    pub fn set_linger(&self, _: Option<Duration>) -> io::Result<()> {
        Ok(())
    }

    pub fn linger(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn set_nodelay(&self, _: bool) -> io::Result<()> {
        Ok(())
    }

    pub fn nodelay(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_keepalive(&self, keepalive: bool) -> io::Result<()> {
        // No nife net server sends a probe, so turning them on would promise what nobody does.
        if keepalive { unsupported() } else { Ok(()) }
    }

    pub fn keepalive(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_keepalive_idle_time(&self, _: Duration) -> io::Result<()> {
        unsupported()
    }

    pub fn keepalive_idle_time(&self) -> io::Result<Duration> {
        unsupported()
    }

    pub fn set_keepalive_interval(&self, _: Duration) -> io::Result<()> {
        unsupported()
    }

    pub fn keepalive_interval(&self) -> io::Result<Duration> {
        unsupported()
    }

    pub fn set_keepalive_retries(&self, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn keepalive_retries(&self) -> io::Result<u32> {
        unsupported()
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        Ok(())
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(64)
    }

    pub fn set_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        Ok(())
    }

    pub fn hop_limit_v6(&self) -> io::Result<u8> {
        Ok(64)
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        if nonblocking { unsupported() } else { Ok(()) }
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        abandon(self.id);
    }
}

impl fmt::Debug for TcpStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpStream").field("socket", &self.id).field("peer", &self.peer).finish()
    }
}

// --- TcpListener: the inbound half (milestone 64, on milestone 107's contract) ----------------

/// A **listening port**, which is an authority this program was granted and not a call that
/// happened to succeed. See this module's header for the three answers `bind` can get and what a
/// caller should do about each.
///
/// It holds a socket id, which names its capability in this PAL's registry, and nothing else: no
/// shared frame is ever attached to a listener, because
/// no bytes cross on it (DECISIONS §25's decision that the frame is the granted resource; a
/// listener has nothing to grant). `port` is kept so `socket_addr` can answer without a contract
/// round trip, which the contract has no verb for anyway.
pub struct TcpListener {
    id: u64,
    port: u16,
}

impl TcpListener {
    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<TcpListener> {
        let mut last = None;
        for addr in addr.to_socket_addrs()? {
            match TcpListener::bind_one(&addr) {
                Ok(l) => return Ok(l),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            io::const_error!(io::ErrorKind::InvalidInput, "no addresses to bind to")
        }))
    }

    /// `Operation::LISTEN` on a freshly claimed socket id.
    ///
    /// **The bound address is ignored and the port is not**, which is the honest reading of what
    /// this stack can do: `net_stack` holds exactly one interface with one DHCP-assigned address,
    /// so there is no second address a listener could be narrowed to and `0.0.0.0:P` is what every
    /// bind here means. The port, by contrast, is the whole authority, so it is sent as asked and
    /// refused as asked.
    ///
    /// **No frame is attached**: a listener carries no bytes. The page arrives at `accept` time, on
    /// the *connection's* id.
    fn bind_one(addr: &SocketAddr) -> io::Result<TcpListener> {
        let (_ip, port) = v4(addr)?;
        let id = alloc_id().ok_or_else(|| {
            io::const_error!(io::ErrorKind::Other, "too many open sockets (contract limit)")
        })?;
        let (r0, _, socket) = rt::call_receiving(STACK, request(Operation::LISTEN), port as u64);
        if is_system_call_err(r0) {
            free_id(id);
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        }
        match (PortClaim::from(r0), socket) {
            (PortClaim::GRANTED, Some(socket)) => {
                take_socket(id, socket, false)?;
                Ok(TcpListener { id, port })
            }
            (PortClaim::DENIED, _) => {
                free_id(id);
                // The capability answer. Not `AddrInUse` and not a retry: this stack was never
                // granted this port, and no other port will help unless it was granted too.
                Err(io::const_error!(
                    io::ErrorKind::PermissionDenied,
                    "this program's net server was not granted that listening port"
                ))
            }
            (PortClaim::IN_USE, _) => {
                free_id(id);
                Err(io::const_error!(
                    io::ErrorKind::AddrInUse,
                    "another socket already listens on that port"
                ))
            }
            _ => {
                free_id(id);
                Err(io::const_error!(
                    io::ErrorKind::Other,
                    "the net server refused the listen"
                ))
            }
        }
    }

    /// The address this listener is bound to: `0.0.0.0` and the port that was granted.
    ///
    /// The port half is a fact this PAL knows (it asked for it and was granted it); the address
    /// half is not fabricated but *true*, in the same sense a POSIX bind to `INADDR_ANY` reports
    /// it: the listener is not narrowed to any of the interface's addresses, because the contract
    /// offers no way to narrow it. `TcpStream::socket_addr` stays `Unsupported` for the opposite
    /// reason: there the local endpoint is an ephemeral port `net_stack` picked and never reported.
    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        Ok(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::UNSPECIFIED,
            self.port,
        )))
    }

    /// **`Operation::ACCEPT`: block until a peer connects, and take the connection at a second socket id.**
    ///
    /// A listener and a connection are two objects: net_stack answers `ACCEPT` with the
    /// connection's own capability, and `accept` files it under a *new* id with that id's page,
    /// which the listener never had. The listener re-arms inside the same call, so accepting in a
    /// loop works. **The peer address** is the reply's second word, read by `Peer::decode`, and
    /// is also what `peer_addr()` on the returned stream reports.
    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        let conn = alloc_id().ok_or_else(|| {
            io::const_error!(io::ErrorKind::Other, "too many open sockets (contract limit)")
        })?;
        let (r0, peer_word_reply, socket) = rt::call_receiving(socket_of(self.id), request(Operation::ACCEPT), 0);
        if is_system_call_err(r0) {
            free_id(conn);
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        }
        let Some(socket) = socket.filter(|_| r0 == REPLY_OK) else {
            free_id(conn);
            // Nobody connected inside the server's bounded wait, or the handshake was aborted. The
            // listener is still armed either way, so this is a retryable "try again", not a fault.
            return Err(io::const_error!(
                io::ErrorKind::WouldBlock,
                "no connection arrived before the net server's bounded wait expired"
            ));
        };
        // The connection carries bytes, so it is handed the page the listener never had.
        take_socket(conn, socket, true)?;
        // The reply's second word names the peer; a word that names none (a stack that fills no
        // peer) leaves the unspecified address.
        let (ip, port) =
            Peer::decode(peer_word_reply).map_or(([0; 4], 0), |peer| (peer.octets(), peer.port()));
        let peer = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(ip), port));
        Ok((TcpStream { id: conn, peer }, peer))
    }

    pub fn duplicate(&self) -> io::Result<TcpListener> {
        // A second holder of one listening port is a second holder of the authority, and the
        // contract has no verb that would let `net_stack` know about it. Refuse rather than mint.
        unsupported()
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        Ok(())
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(64)
    }

    pub fn set_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        Ok(())
    }

    pub fn hop_limit_v6(&self) -> io::Result<u8> {
        Ok(64)
    }

    pub fn set_only_v6(&self, only_v6: bool) -> io::Result<()> {
        // net_stack is IPv4-only, so "v6 only" is the one setting that cannot be honoured and
        // "v4 as well" is already true. Accepting `false` and refusing `true` says both.
        if only_v6 { unsupported() } else { Ok(()) }
    }

    pub fn only_v6(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        if nonblocking { unsupported() } else { Ok(()) }
    }
}

impl Drop for TcpListener {
    fn drop(&mut self) {
        // `Operation::CLOSE` on the listener id: `net_stack` drops the parked smoltcp socket and the port
        // becomes bindable again. The grant is untouched, because the grant was never the
        // listener's to hold.
        abandon(self.id);
    }
}

impl fmt::Debug for TcpListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpListener")
            .field("socket", &self.id)
            .field("port", &self.port)
            .finish()
    }
}

/// One UDP `RECEIVE` exchange on socket `id`: copy up to `buf.len()` bytes of the datagram into
/// `buf` (a short buffer truncates it, as UDP does) and return the source endpoint `net_stack`
/// wrote into the frame's destination fields. For the returned datagram, the payload and the
/// source are read under the same exchange.
///
/// A connected socket's peer is enforced here: when `connect` has stored a peer, a datagram from
/// any other source is dropped and the wait continues for the next one. A read timeout bounds the
/// whole call, so each retry asks the net server for only the time left, and a wait that ends with
/// none left reports `TimedOut`. This assumes one operation per socket at a time (see BUGS in the
/// module docs).
fn receive_datagram(id: u64, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
    let (peer, timeout) = {
        let mut g = lock();
        let s = &g.slots()[id as usize];
        (s.peer, s.read_timeout)
    };
    let started = Instant::now();
    loop {
        let bound = match timeout {
            Some(t) => {
                let remaining = t.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(io::const_error!(
                        io::ErrorKind::TimedOut,
                        "the read timeout expired waiting for a datagram"
                    ));
                }
                wait_bound_of(remaining)
            }
            None => 0,
        };
        let (r0, _) = rt::call(socket_of(id), request(Operation::RECEIVE), bound);
        if is_system_call_err(r0) {
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        }
        if r0 == REPLY_ERROR {
            return Err(io::const_error!(
                io::ErrorKind::TimedOut,
                "the net server timed out waiting for a datagram"
            ));
        }
        let total = (r0 as usize).min(MAXIMUM_PAYLOAD_BYTES);
        let (ip, port) = read_dst(id);
        if peer.is_some_and(|p| p != (ip, port)) {
            continue;
        }
        let n = total.min(buf.len());
        read_payload(id, 0, &mut buf[..n]);
        return Ok((n, SocketAddr::V4(SocketAddrV4::new(ip, port))));
    }
}

// --- UdpSocket (outbound) --------------------------------------------------------------------

pub struct UdpSocket {
    id: u64,
}

impl UdpSocket {
    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<UdpSocket> {
        // The requested local address is validated (must be a numeric V4) but not honored: net_stack
        // binds an ephemeral local port per socket. A program that wants a specific local port is
        // not served by this phase of the contract.
        let mut chosen = None;
        for a in addr.to_socket_addrs()? {
            if v4(&a).is_ok() {
                chosen = Some(a);
                break;
            }
        }
        if chosen.is_none() {
            return Err(err_ipv6());
        }
        let id = open(false)?;
        Ok(UdpSocket { id })
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        let mut g = lock();
        match g.slots()[self.id as usize].peer {
            Some((ip, port)) => Ok(SocketAddr::V4(SocketAddrV4::new(ip, port))),
            None => Err(io::const_error!(io::ErrorKind::NotConnected, "the socket is not connected")),
        }
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        unsupported()
    }

    /// **`Operation::RECEIVE`, with the datagram's source from the same reply frame.** The source
    /// comes from the reply frame under the same exchange as the payload copy (see
    /// [`receive_datagram`]).
    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        receive_datagram(self.id, buf)
    }

    pub fn peek_from(&self, _: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        unsupported()
    }

    pub fn send_to(&self, buf: &[u8], addr: &SocketAddr) -> io::Result<usize> {
        let (ip, port) = v4(addr)?;
        if buf.len() > MAXIMUM_PAYLOAD_BYTES {
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "datagram larger than the shared frame"
            ));
        }
        set_dst(self.id, ip, port);
        write_payload(self.id, buf);
        let (r0, _) = rt::call(socket_of(self.id), request(Operation::SEND_TO), buf.len() as u64);
        if is_system_call_err(r0) {
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        }
        if r0 != REPLY_OK {
            return Err(io::const_error!(io::ErrorKind::Other, "the net server rejected the send"));
        }
        Ok(buf.len())
    }

    pub fn send(&self, buf: &[u8]) -> io::Result<usize> {
        let peer = {
            let mut g = lock();
            g.slots()[self.id as usize].peer
        };
        match peer {
            Some((ip, port)) => self.send_to(buf, &SocketAddr::V4(SocketAddrV4::new(ip, port))),
            None => {
                Err(io::const_error!(io::ErrorKind::NotConnected, "the socket is not connected"))
            }
        }
    }

    pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        receive_datagram(self.id, buf).map(|(n, _)| n)
    }

    pub fn peek(&self, _: &mut [u8]) -> io::Result<usize> {
        unsupported()
    }

    pub fn connect<A: ToSocketAddrs>(&self, addr: A) -> io::Result<()> {
        // A UDP "connect" fixes the default peer and the only source `receive_datagram` returns;
        // there is no handshake and no contract call.
        for a in addr.to_socket_addrs()? {
            if let Ok((ip, port)) = v4(&a) {
                lock().slots()[self.id as usize].peer = Some((ip, port));
                return Ok(());
            }
        }
        Err(err_ipv6())
    }

    pub fn duplicate(&self) -> io::Result<UdpSocket> {
        unsupported()
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        store_read_timeout(self.id, t)
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        match t {
            None => Ok(()),
            Some(_) => unsupported(),
        }
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(lock().slots()[self.id as usize].read_timeout)
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn set_broadcast(&self, _: bool) -> io::Result<()> {
        Ok(())
    }

    pub fn broadcast(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_multicast_loop_v4(&self, _: bool) -> io::Result<()> {
        Ok(())
    }

    pub fn multicast_loop_v4(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_multicast_ttl_v4(&self, _: u32) -> io::Result<()> {
        Ok(())
    }

    pub fn multicast_ttl_v4(&self) -> io::Result<u32> {
        Ok(1)
    }

    pub fn set_multicast_loop_v6(&self, _: bool) -> io::Result<()> {
        Ok(())
    }

    pub fn multicast_loop_v6(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_multicast_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        Ok(())
    }

    pub fn multicast_hop_limit_v6(&self) -> io::Result<u8> {
        Ok(1)
    }

    pub fn join_multicast_v4(&self, _: &Ipv4Addr, _: &Ipv4Addr) -> io::Result<()> {
        unsupported()
    }

    pub fn join_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn leave_multicast_v4(&self, _: &Ipv4Addr, _: &Ipv4Addr) -> io::Result<()> {
        unsupported()
    }

    pub fn leave_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        Ok(())
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(64)
    }

    pub fn set_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        Ok(())
    }

    pub fn hop_limit_v6(&self) -> io::Result<u8> {
        Ok(64)
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        if nonblocking { unsupported() } else { Ok(()) }
    }
}

impl Drop for UdpSocket {
    fn drop(&mut self) {
        abandon(self.id);
    }
}

impl fmt::Debug for UdpSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UdpSocket").field("socket", &self.id).finish()
    }
}

// --- DNS: the resolver this program was granted, if it was granted one -------------------------
// Milestone 801 (packages over the internet). A name goes to the resolver of milestone 384 (in a
// capability system the resolver is a grant) through the badged endpoints at `rt::RESOLVER_SLOTS`,
// one granted zone per badge (§252 (a resolver grant is one zone per client badge)). With slot 9
// empty nothing resolves, but numeric addresses work: std parses those before calling here. Badges
// are asked in slot order, the next only when the resolver says the name is outside this one's
// zone (milestone 892 (a std program at the prompt holds the network and a resolver); calef,
// 2026-10-19 (UTC): "probed in order"), a refusal that costs one round trip and no packet. The
// answer page is minted once from the socket frames' budget and lent to each badge the first time
// it is asked, which is why a resolver is only usable beside the network.

use crate::sys::pal::nife::resolveproto as resolve;

/// The resolver page's frame once it is minted and mapped, 0 before. Guarded by `RESOLVER_LOCK`,
/// which is also held across each resolve, because the page is one buffer for the whole program.
static RESOLVER_FRAME: AtomicU64 = AtomicU64::new(0);
/// One bit per entry of `rt::RESOLVER_SLOTS`: that badge has been lent the page.
static RESOLVER_ATTACHED: AtomicU8 = AtomicU8::new(0);
static RESOLVER_LOCK: AtomicBool = AtomicBool::new(false);

struct ResolverGuard;

impl Drop for ResolverGuard {
    fn drop(&mut self) {
        RESOLVER_LOCK.store(false, Ordering::Release);
    }
}

fn resolver_lock() -> ResolverGuard {
    while RESOLVER_LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        crate::hint::spin_loop();
    }
    ResolverGuard
}

/// Whether `slot` holds a capability: the probe `sys/args` makes, so an empty slot costs no page.
fn granted(slot: u64) -> bool {
    rt::is_granted(slot)
}

/// Mint and map the resolver page once, and lend it to the badge at `rt::RESOLVER_SLOTS[i]` the
/// first time that badge is asked. `Unsupported` with no network budget to pay for the page.
fn ensure_resolver_page(_held: &ResolverGuard, i: usize) -> io::Result<()> {
    let mut frame = RESOLVER_FRAME.load(Ordering::Relaxed);
    if frame == 0 {
        // SAFETY: plain system call; the kernel validates the slot and the budget.
        let retype = typed::memory_region::retype(NET_MEMORY_REGION, 0);
        let minted = unsafe { rt::trap_call(retype)[0] as i64 };
        if minted < 0 {
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        }
        frame = minted as u64;
        // SAFETY: plain system call; the frame was just minted and is ours to map.
        let map = typed::page_frame::map(frame, VirtualCpuAddress::new(rt::RESOLVER_PAGE), moho_abi::address_space::MAP_READ_WRITE, NET_MEMORY_REGION);
        if unsafe { rt::trap_call(map)[0] as i64 } < 0 {
            return Err(io::const_error!(io::ErrorKind::Other, "mapping the resolver page failed"));
        }
        RESOLVER_FRAME.store(frame, Ordering::Relaxed);
    }
    let bit = 1u8 << i;
    if RESOLVER_ATTACHED.load(Ordering::Relaxed) & bit != 0 {
        return Ok(());
    }
    // SAFETY: plain system call; the frame carries its budget's GRANT (slot 3's, milestone 824 (a
    // retype mints no right its budget lacks)), narrowed here.
    let sent = unsafe {
        rt::trap_call(typed::rendezvous::send_capability(
            rt::RESOLVER_SLOTS[i],
            frame,
            moho_abi::rights::READ | moho_abi::rights::WRITE,
            resolve::request(resolve::OPERATION_ATTACH_SHARED_PAGE),
        ))[0] as i64
    };
    if sent < 0 {
        return Err(io::Error::UNSUPPORTED_PLATFORM);
    }
    RESOLVER_ATTACHED.fetch_or(bit, Ordering::Relaxed);
    Ok(())
}

pub struct LookupHost {
    addresses: [Ipv4Addr; resolve::MAXIMUM_IPV4_ADDRESSES],
    count: usize,
    next: usize,
    port: u16,
}

impl Iterator for LookupHost {
    type Item = SocketAddr;
    fn next(&mut self) -> Option<SocketAddr> {
        let address = *self.addresses[..self.count].get(self.next)?;
        self.next += 1;
        Some(SocketAddr::V4(SocketAddrV4::new(address, self.port)))
    }
}

/// Resolve `host` through the granted resolver badges, in slot order. Each refusal keeps its
/// reason: `PermissionDenied` for a name outside every granted zone (nothing was asked),
/// `NotFound` for a name the server says does not exist, `Unsupported` for a program granted no
/// resolver.
pub fn lookup_host(host: &str, port: u16) -> io::Result<LookupHost> {
    let name = host.as_bytes();
    if name.is_empty() || name.len() > resolve::MAXIMUM_NAME_FIELD_BYTES {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "not a host name"));
    }
    let held = resolver_lock();
    let page = rt::RESOLVER_PAGE;
    let mut outcome = None;
    // The badges are filled from slot 9 onward, so the first empty slot ends the list.
    for i in (0..rt::RESOLVER_SLOTS.len()).take_while(|&i| granted(rt::RESOLVER_SLOTS[i])) {
        ensure_resolver_page(&held, i)?;
        // The resolver may have written answers over the name, so it goes in again each time.
        for (k, &b) in name.iter().enumerate() {
            fw8(page + (resolve::NAME_OFFSET_BYTES + k) as u64, b);
        }
        let (word, _ttl) = rt::call(
            rt::RESOLVER_SLOTS[i],
            resolve::request(resolve::OPERATION_RESOLVE),
            name.len() as u64,
        );
        let Some(answer) = resolve::Outcome::from_word(word) else {
            return Err(io::Error::UNSUPPORTED_PLATFORM);
        };
        outcome = Some(answer);
        if answer.status != resolve::status::DENIED {
            break;
        }
    }
    let Some(outcome) = outcome else {
        return Err(io::Error::UNSUPPORTED_PLATFORM);
    };
    let kind = match outcome.status {
        resolve::status::OK => {
            let count = (outcome.count as usize).min(resolve::MAXIMUM_IPV4_ADDRESSES);
            let mut addresses = [Ipv4Addr::UNSPECIFIED; resolve::MAXIMUM_IPV4_ADDRESSES];
            for (k, a) in addresses.iter_mut().take(count).enumerate() {
                let at = page + (resolve::IPV4_ADDRESSES_OFFSET_BYTES + 4 * k) as u64;
                *a = Ipv4Addr::new(fr8(at), fr8(at + 1), fr8(at + 2), fr8(at + 3));
            }
            return Ok(LookupHost { addresses, count, next: 0, port });
        }
        resolve::status::DENIED => io::ErrorKind::PermissionDenied,
        resolve::status::NO_SUCH_NAME => io::ErrorKind::NotFound,
        resolve::status::BAD_NAME => io::ErrorKind::InvalidInput,
        // The resolver asked and heard nothing it could use in time.
        resolve::status::NO_ANSWER => io::ErrorKind::TimedOut,
        // The resolver's own socket was refused a step, and the message names which, so a failure
        // read from a transcript says where to look (2026-10-13 UTC).
        resolve::status::NETWORK => {
            return Err(match outcome.detail {
                resolve::network_step::NO_SOCKET_PAGE => io::const_error!(
                    io::ErrorKind::NetworkUnreachable,
                    "the resolver had no socket page"
                ),
                resolve::network_step::OPEN => io::const_error!(
                    io::ErrorKind::NetworkUnreachable,
                    "the stack refused the resolver a socket"
                ),
                resolve::network_step::SEND => io::const_error!(
                    io::ErrorKind::NetworkUnreachable,
                    "the stack refused the resolver's send"
                ),
                resolve::network_step::CONNECT => io::const_error!(
                    io::ErrorKind::NetworkUnreachable,
                    "the resolver's connection to its name server was not established"
                ),
                resolve::network_step::UNKNOWN_TRANSPORT => io::const_error!(
                    io::ErrorKind::NetworkUnreachable,
                    "the resolver was started with a transport it does not know"
                ),
                _ => io::const_error!(
                    io::ErrorKind::NetworkUnreachable,
                    "the resolver was refused a step this program does not know"
                ),
            });
        }
        // A reply came back and was not believed: forged, poisoned or malformed.
        resolve::status::REFUSED => io::ErrorKind::InvalidData,
        _ => io::ErrorKind::Other,
    };
    Err(io::Error::from(kind))
}
