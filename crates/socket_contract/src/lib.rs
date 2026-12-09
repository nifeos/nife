#![cfg_attr(not(test), no_std)]
//! The socket contract wire format, shared by a network stack and its clients. Each socket is its
//! own capability: a process holds a front door that can
//! only make sockets, and one capability per open socket. Opening and `LISTEN` are `CALL`s on the
//! front door answered with the socket's capability; every other operation is a `CALL` on the
//! socket, with an opcode, one argument and one reply word. The stack names a socket only by its
//! kernel-stamped [`SOCKET_BADGE_BIT`], so a closed socket's copies reach nothing. A port claim is
//! granted at spawn ([`listen_grant`], [`udp_bind_grant`]), never assumed.
//!
//! # Vocabulary
//!
//! The contract assumes a small capability kernel. A *capability* is an unforgeable handle to one
//! object, and holding it is the right to use it. A *`CALL`* is the one synchronous request on a
//! capability: an opcode, one argument word, and a reply of one or two words (and sometimes a new
//! capability). A *badge* is a number the kernel stamps on every request that arrived through a
//! capability, so the receiver learns which object was meant without trusting the caller. The
//! *shared frame* is one page of memory a socket's holder and the stack both map, carrying the
//! destination and the payload (see [`PAYLOAD_OFFSET_BYTES`]); `SEND_CAPABILITY` delegates it. The kernel's
//! interface crate defines the operations and rights themselves.

//! # BUGS
//!
//! - A grant is the stack's, shared by every holder of its front door; a per-client grant would
//!   ride on a badged front door, which nothing builds yet.
//! - A listener's backlog is one connection: a second arriving before `ACCEPT` is refused by the
//!   Transmission Control Protocol (TCP).
//! - Nothing yet compares a client's declared [`VERSION`] with its stack's. A client built
//!   against another breaking version is caught only where [`Operation::decode`] refuses its
//!   request.
//!
//! Name: ratified 2026-08-01 (calef, the naming tenet); `_contract` per calef's 2026-10-18 ruling.

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExample;

// Operations. The opcode is the top byte of the request word; the low 56 bits are reserved.

/// The protocol's version, 1.0: the breaking part in bits 31 to 16 and the additions part in bits
/// 15 to 0, held at zero, so any change a peer can see raises the breaking part. It covers every
/// number a second party compiles in: [`OPERATION_SHIFT`] and each [`Operation`]'s opcode, which
/// operations read their argument word and how ([`MAXIMUM_PAYLOAD_BYTES`], the port's 16 bits),
/// the reply words ([`REPLY_OK`], [`REPLY_ERROR`], [`ConnectOutcome`], [`PortClaim`]) and the
/// layout of [`peer_word`], [`SOCKET_BADGE_BIT`], the grant word ([`listen_grant`],
/// [`udp_bind_grant`]), [`stack_slots`], the shared frame's offsets and [`FRAME_BYTES`], and the
/// [`lease`] report's words. `VERSION` rides in no message, only in the pair a program declares.
///
/// Name: ratified 2026-11-20 (UTC).
pub const VERSION: u32 = 1 << 16;

/// This interface's identity in a program's `INTERFACES` note: 19, naming the socket protocol and
/// its shared frame. The number is this interface's for good: no other interface takes it, and a
/// format change is a new version, never a new number. The project that links these crates keeps the table of numbers and holds it to that rule. A
/// program declares the pair of this id and [`VERSION`].
///
/// Name: ratified 2026-11-20 (UTC).
pub const INTERFACE_ID: u64 = 19;

/// Where a request word's opcode sits: bits 63 to 56. The low 56 bits are reserved, sent as zero,
/// and the stack refuses a request that sets any of them.
///
/// Name: ratified 2026-12-01 (UTC) under ruling 03c.
pub const OPERATION_SHIFT: u32 = 56;

/// **An operation of the socket protocol**: the opcode in the top byte of a request's first word,
/// built by [`request`]. A value this crate does not name survives [`operation`], and
/// [`Operation::decode`] refuses it as [`DecodeError::UnknownOperation`].
///
/// Name: ratified 2026-12-01 (UTC) under ruling 03c.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Operation(u8);

impl Operation {
    /// `SEND_CAPABILITY` on a socket's capability: delegate that socket's shared frame. Not a
    /// `CALL`: it has no argument word, and a `CALL` with this opcode is answered [`REPLY_ERROR`].
    ///
    /// Name: provisional (ruling 03c's form for the ratified `OPERATION_ATTACH_SHARED_PAGE`).
    pub const ATTACH_SHARED_PAGE: Self = Self(1);
    /// `CALL` on the front door: create a User Datagram Protocol (UDP) socket and bind an
    /// ephemeral local port. The argument word is reserved: pass 0. Answered [`REPLY_OK`] with the
    /// socket's capability.
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_OPEN_UDP`).
    pub const OPEN_UDP: Self = Self(2);
    /// `CALL` on the front door: create a Transmission Control Protocol (TCP) socket. The argument
    /// word is reserved: pass 0. Answered [`REPLY_OK`] with the socket's capability.
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_OPEN_TCP`).
    pub const OPEN_TCP: Self = Self(3);
    /// `CALL(udp socket, request(Operation::SEND_TO), length)`: UDP send. The argument word is the
    /// payload length in bytes, at most [`MAXIMUM_PAYLOAD_BYTES`]; a larger one is answered
    /// [`REPLY_ERROR`]. The destination is in the frame header and the payload at
    /// [`PAYLOAD_OFFSET_BYTES`]. The frame's [`PAYLOAD_LENGTH_OFFSET_BYTES`] is not read. Replies
    /// [`REPLY_OK`], or [`REPLY_ERROR`].
    ///
    /// Name: provisional (ruling 03c's form for the ratified `OPERATION_SEND_TO`).
    #[doc(alias = "sendto")]
    pub const SEND_TO: Self = Self(4);
    /// `CALL(socket, request(Operation::RECEIVE), 0)`: block until a datagram or segment arrives,
    /// and write it to the frame. The argument word is reserved: pass 0. Replies the payload
    /// length in bytes, which is also written at [`PAYLOAD_LENGTH_OFFSET_BYTES`]; 0 means the
    /// stream has closed, and [`REPLY_ERROR`] a failure. A UDP reply also writes the sender's
    /// address and port at [`DESTINATION_IPV4_ADDRESS_OFFSET_BYTES`] and
    /// [`DESTINATION_PORT_OFFSET_BYTES`].
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_RECEIVE`).
    pub const RECEIVE: Self = Self(5);
    /// `CALL(tcp socket, request(Operation::CONNECT), 0)`: connect to the destination in the frame
    /// header. The argument word is reserved: pass 0. Replies a [`ConnectOutcome`], or
    /// [`REPLY_ERROR`].
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_CONNECT`).
    pub const CONNECT: Self = Self(6);
    /// `CALL(tcp socket, request(Operation::SEND), length)`: TCP send. The argument word is the
    /// payload length in bytes, at most [`MAXIMUM_PAYLOAD_BYTES`]; a larger one is answered
    /// [`REPLY_ERROR`]. The payload is at [`PAYLOAD_OFFSET_BYTES`]. The frame's
    /// [`PAYLOAD_LENGTH_OFFSET_BYTES`] is not read. Replies the count of bytes the stack accepted,
    /// which may be fewer than `length` when its buffer is short: send the rest.
    ///
    /// ```
    /// use socket_contract::{
    ///     MAXIMUM_PAYLOAD_BYTES, Operation, PAYLOAD_LENGTH_OFFSET_BYTES, PAYLOAD_OFFSET_BYTES, request,
    /// };
    ///
    /// // A client's side of a send: the payload goes in the frame, and the length goes in the
    /// // argument word of the `CALL`. It never writes `PAYLOAD_LENGTH_OFFSET_BYTES`.
    /// let mut frame = [0u8; 4096];
    /// let payload = b"hello out!";
    /// let at = PAYLOAD_OFFSET_BYTES as usize;
    /// frame[at..at + payload.len()].copy_from_slice(payload);
    /// let (word, argument) = (request(Operation::SEND), payload.len() as u64);
    ///
    /// // The stack's side: the operation, then the length, checked against `MAXIMUM_PAYLOAD_BYTES`.
    /// assert_eq!(Operation::decode(word, argument), Ok(Operation::SEND));
    /// assert!(argument <= MAXIMUM_PAYLOAD_BYTES as u64);
    /// let sent = &frame[at..at + argument as usize];
    /// assert_eq!(sent, payload);
    /// // Nothing was written at `PAYLOAD_LENGTH_OFFSET_BYTES`.
    /// assert_eq!(frame[PAYLOAD_LENGTH_OFFSET_BYTES as usize..PAYLOAD_LENGTH_OFFSET_BYTES as usize + 2], [0, 0]);
    /// ```
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_SEND`).
    pub const SEND: Self = Self(7);
    /// `CALL(socket, request(Operation::CLOSE), 0)`: close the socket and drop its frame mapping.
    /// The argument word is reserved: pass 0. Replies [`REPLY_OK`].
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_CLOSE`).
    pub const CLOSE: Self = Self(8);
    /// `CALL(front door, request(Operation::LISTEN), port)`: start listening on `port`, which
    /// fills the argument word's low 16 bits; the rest are reserved. Replies a [`PortClaim`], and
    /// a granted one carries the listener's capability.
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_LISTEN`).
    pub const LISTEN: Self = Self(9);
    /// `CALL(listener, request(Operation::ACCEPT), 0)`: block until a connection arrives on this
    /// listener, then answer [`REPLY_OK`] carrying the connection's capability, or [`REPLY_ERROR`].
    /// The listener keeps listening, and the connection wants a frame attached before it carries
    /// bytes. The argument word is reserved: pass 0. The reply's second word is the peer that
    /// connected, packed by [`peer_word`] and read back by [`Peer::decode`]: the Internet Protocol
    /// version 4 (IPv4) address in bits 47 to 16 and the port in bits 15 to 0. The word is the
    /// IPv4 answer only, and a peer of another family would need its own route.
    ///
    /// ```
    /// use socket_contract::{Peer, peer_word};
    ///
    /// // The second reply word of an ACCEPT from 10.0.2.2, port 50161.
    /// assert_eq!(peer_word([10, 0, 2, 2], 50161), 0x0a00_0202_c3f1);
    /// let peer = Peer::decode(0x0a00_0202_c3f1).unwrap();
    /// assert_eq!((peer.octets(), peer.port()), ([10, 0, 2, 2], 50161));
    /// ```
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_ACCEPT`).
    pub const ACCEPT: Self = Self(10);
    /// `CALL(front door, request(Operation::BIND_UDP), port)`: create a UDP socket bound to the
    /// fixed `port`, subject to the stack's [`udp_bind_grant`]. The port fills the argument word's
    /// low 16 bits; the rest are reserved. Replies a [`PortClaim`], and a granted one carries the
    /// socket's capability.
    ///
    /// Name: provisional (ruling 03c's form for `OPERATION_BIND_UDP`).
    pub const BIND_UDP: Self = Self(11);

    /// The operation of a `CALL`, read from its two words: refusing an opcode this contract does
    /// not define, then a request word that sets any reserved bit, then an argument word that sets
    /// a bit its operation reserves. A [`SEND_TO`](Self::SEND_TO) or [`SEND`](Self::SEND) takes
    /// any argument here, and the stack answers a length past [`MAXIMUM_PAYLOAD_BYTES`] with
    /// [`REPLY_ERROR`]. An [`ATTACH_SHARED_PAGE`](Self::ATTACH_SHARED_PAGE) carries no argument
    /// word, and its second word is not read.
    ///
    /// # Errors
    ///
    /// [`DecodeError::UnknownOperation`] when the opcode is not one of the eleven, whatever the
    /// other bits hold; otherwise [`DecodeError::ReservedBitsSet`] with `word` 0 when any of the
    /// request word's low 56 bits is set, and with `word` 1 when the argument word sets a bit its
    /// operation reserves: any bit for `OPEN_UDP`, `OPEN_TCP`, `RECEIVE`, `CONNECT`, `CLOSE` and
    /// `ACCEPT`, and a bit above the 16 port bits for `LISTEN` and `BIND_UDP`.
    ///
    /// Name: provisional, the form `moho_abi::clock::Operation::decode` has.
    pub const fn decode(request_word: u64, argument_word: u64) -> Result<Self, DecodeError> {
        let operation = operation(request_word);
        if operation.0 == 0 || operation.0 > Self::BIND_UDP.0 {
            return Err(DecodeError::UnknownOperation { operation });
        }
        if request_word & ((1 << OPERATION_SHIFT) - 1) != 0 {
            return Err(DecodeError::ReservedBitsSet { word: 0 });
        }
        let reserved_argument_bits = match operation {
            Self::ATTACH_SHARED_PAGE | Self::SEND_TO | Self::SEND => 0,
            Self::LISTEN | Self::BIND_UDP => !(u16::MAX as u64),
            _ => u64::MAX,
        };
        if argument_word & reserved_argument_bits != 0 {
            return Err(DecodeError::ReservedBitsSet { word: 1 });
        }
        Ok(operation)
    }
}

impl From<u8> for Operation {
    fn from(opcode: u8) -> Self {
        Self(opcode)
    }
}

impl From<Operation> for u8 {
    fn from(operation: Operation) -> u8 {
        operation.0
    }
}

impl From<Operation> for u64 {
    fn from(operation: Operation) -> u64 {
        operation.0 as u64
    }
}

/// Build a request word: the opcode in the top byte, and the reserved bits zero.
///
/// ```
/// use socket_contract::{OPERATION_SHIFT, Operation, operation, request};
///
/// let word = request(Operation::OPEN_TCP);
/// assert_eq!(word, 3 << OPERATION_SHIFT);
/// assert_eq!(operation(word), Operation::OPEN_TCP);
/// assert_eq!(Operation::decode(word, 0), Ok(Operation::OPEN_TCP));
/// ```
///
/// Name: ratified 2026-12-01 (UTC) under ruling 03c.
pub const fn request(operation: Operation) -> u64 {
    (operation.0 as u64) << OPERATION_SHIFT
}

/// The opcode of a request word, whatever its reserved bits hold. [`Operation::decode`] is the
/// reader that refuses a set reserved bit.
///
/// Name: provisional, the form `moho_abi::clock::operation` has.
pub const fn operation(word: u64) -> Operation {
    Operation((word >> OPERATION_SHIFT) as u8)
}

/// Why [`Operation::decode`] refused a `CALL`. Each variant is its own cause, in the order the
/// decoder checks them. The stack answers either with [`REPLY_ERROR`].
///
/// Name: provisional, the form `moho_abi::clock::DecodeError` has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DecodeError {
    /// The opcode is one this contract does not define. The decoder checks it first, so a word
    /// that also sets a reserved bit is refused for this.
    #[non_exhaustive]
    UnknownOperation {
        /// The opcode the request word carries.
        operation: Operation,
    },
    /// A bit the contract reserves is set: one of the low 56 bits of the request word, or a bit of
    /// the argument word that its operation does not read.
    #[non_exhaustive]
    ReservedBitsSet {
        /// Which word holds the bit: 0 for the request word, 1 for the argument word.
        word: u8,
    },
}

impl core::fmt::Display for DecodeError {
    fn fmt(&self, output: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DecodeError::UnknownOperation { operation } => {
                write!(
                    output,
                    "the request's opcode {} is not defined",
                    operation.0
                )
            }
            DecodeError::ReservedBitsSet { word } => {
                write!(output, "the request sets a reserved bit in word {word}")
            }
        }
    }
}

impl core::error::Error for DecodeError {}

/// A connection's peer as the second reply word of [`Operation::ACCEPT`]: the IPv4 address in bits
/// 47 to 16, big-endian as an address is written, and the port in bits 15 to 0.
///
/// Name: ratified 2026-11-20 (UTC).
pub const fn peer_word(octets: [u8; 4], port: u16) -> u64 {
    // `+` and not `|`: the fields do not overlap, so the two agree, and a sum has no equivalent
    // mutant.
    ((u32::from_be_bytes(octets) as u64) << 16) + port as u64
}

/// **The peer an [`Operation::ACCEPT`] reply names**, read from its second word by
/// [`Peer::decode`].
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Peer {
    octets: [u8; 4],
    port: u16,
}

impl Peer {
    /// The peer a [`peer_word`] names.
    ///
    /// # Errors
    ///
    /// [`PeerError::Absent`] for the word 0, which a reply without a peer carries, and
    /// [`PeerError::ReservedBitsSet`] for a word with any of the bits 63 to 48 set, which no stack
    /// writes.
    ///
    /// Name: provisional (ruling 03e's form for the ratified `word_peer`).
    pub const fn decode(word: u64) -> Result<Self, PeerError> {
        if word >> 48 != 0 {
            return Err(PeerError::ReservedBitsSet);
        }
        if word == 0 {
            return Err(PeerError::Absent);
        }
        Ok(Peer {
            octets: ((word >> 16) as u32).to_be_bytes(),
            port: word as u16,
        })
    }

    /// The peer's IPv4 address, as written.
    ///
    /// Name: provisional.
    pub const fn octets(&self) -> [u8; 4] {
        self.octets
    }

    /// The peer's port.
    ///
    /// Name: provisional.
    pub const fn port(&self) -> u16 {
        self.port
    }
}

/// Why [`Peer::decode`] found no peer in a word.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PeerError {
    /// The word is 0: the reply carries no peer.
    Absent,
    /// One of the bits 63 to 48 is set, which no stack writes.
    ReservedBitsSet,
}

impl core::fmt::Display for PeerError {
    fn fmt(&self, output: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        output.write_str(match self {
            PeerError::Absent => "the reply names no peer",
            PeerError::ReservedBitsSet => "the peer word sets a bit above bit 47",
        })
    }
}

impl core::error::Error for PeerError {}

/// The badge bit that marks a socket's capability. The stack mints every
/// socket's badge with this bit set, so a request whose badge has it names a socket and any other
/// badge is a front door. A closed socket's badge stays
/// in the socket range and leaves the stack's table, so it reaches nothing at all.
///
/// Name: ratified 2026-11-20 (UTC).
pub const SOCKET_BADGE_BIT: u64 = 1 << 63;

/// Does a request that arrived with `badge` name a socket? `false` means it came through a front
/// door.
///
/// # Examples
///
/// A badge in the socket range names a socket; any other badge is a front door:
///
/// ```
/// use socket_contract::{SOCKET_BADGE_BIT, names_a_socket};
///
/// assert!(names_a_socket(SOCKET_BADGE_BIT | 1));
/// assert!(!names_a_socket(0)); // the unbadged front door a spawner hands out
/// assert!(!names_a_socket(7)); // a front door a spawner badged for its own reasons
/// ```
pub const fn names_a_socket(badge: u64) -> bool {
    badge & SOCKET_BADGE_BIT != 0
}

// Reply words. The connect and port-claim outcomes are their own small vocabularies, so a client
// can tell "refused" from "connected", and "not yours" from "taken".

/// Success. Non-negative is success, and `RECEIVE` and `SEND` reply a byte count here instead: from
/// `RECEIVE`, 0 is the end of the stream, and from `SEND`, a count below the length sent means send
/// the rest.
///
/// Name: ratified 2026-11-20 (UTC).
pub const REPLY_OK: u64 = 0;

/// A failure sentinel (a capability that names no live socket, a request [`Operation::decode`]
/// refuses, or a server-side timeout). Bit 32 set, so it is never mistaken for a length, a
/// [`ConnectOutcome`] or a [`PortClaim`].
///
/// Name: ratified 2026-11-20 (UTC).
pub const REPLY_ERROR: u64 = 1 << 32;

/// **The reply word of an [`Operation::CONNECT`]**. A value this crate does not name, such as
/// [`REPLY_ERROR`], survives `From<u64>`.
///
/// Name: provisional (ruling 03c's form for `CONNECT_ESTABLISHED` and `CONNECT_REFUSED`).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnectOutcome(u64);

impl ConnectOutcome {
    /// The connection is established.
    ///
    /// Name: provisional (ruling 03c's form for `CONNECT_ESTABLISHED`).
    pub const ESTABLISHED: Self = Self(0);
    /// The peer sent a reset (RST), or the connect otherwise failed or closed.
    ///
    /// Name: provisional (ruling 03c's form for `CONNECT_REFUSED`).
    pub const REFUSED: Self = Self(1);
}

impl From<u64> for ConnectOutcome {
    fn from(word: u64) -> Self {
        Self(word)
    }
}

impl From<ConnectOutcome> for u64 {
    fn from(outcome: ConnectOutcome) -> u64 {
        outcome.0
    }
}

/// **The reply word of an [`Operation::LISTEN`] or [`Operation::BIND_UDP`]**, its own small
/// vocabulary because "never granted this port" and "somebody else holds it" call for opposite
/// responses: ask for authority, or pick another port. A value this crate does not name, such as
/// [`REPLY_ERROR`] for a full table, survives `From<u64>`.
///
/// Name: provisional (ruling 03c's form for the ratified `PORT_CLAIM_*` constants).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PortClaim(u64);

impl PortClaim {
    /// The port claim was granted; the reply carries the new capability.
    ///
    /// Name: provisional (ruling 03c's form for `PORT_CLAIM_GRANTED`).
    pub const GRANTED: Self = Self(0);
    /// The port is outside this stack's [`listen_grant`] or [`udp_bind_grant`]. The capability
    /// refusal: no retry, no other port in range will help unless the caller was granted it.
    ///
    /// Name: provisional (ruling 03c's form for `PORT_CLAIM_DENIED`).
    pub const DENIED: Self = Self(1);
    /// The port is inside the grant but another socket already holds it. Exclusivity is the whole
    /// reason a port is a grantable thing; this is what enforcing it looks like from the client
    /// side.
    ///
    /// Name: provisional (ruling 03c's form for `PORT_CLAIM_IN_USE`).
    pub const IN_USE: Self = Self(2);
}

impl From<u64> for PortClaim {
    fn from(word: u64) -> Self {
        Self(word)
    }
}

impl From<PortClaim> for u64 {
    fn from(claim: PortClaim) -> u64 {
        claim.0
    }
}

/// No inbound authority at all, and the default a net server is spawned with.
///
/// Name: ratified 2026-11-20 (UTC).
pub const NO_PORT_GRANT: u64 = 0;

/// Pack an inclusive listen-port range into the one word a net server is spawned with. `start == 0` is
/// [`NO_PORT_GRANT`] whatever `end` says, because port 0 is not a port and a grant that starts at
/// "no port" grants nothing; that keeps the "no grant" case a single value a reader can recognize.
///
/// # Examples
///
/// The degenerate cases collapse to one value a reader can recognize:
///
/// ```
/// use socket_contract::{NO_PORT_GRANT, listen_grant};
///
/// assert_eq!(listen_grant(0, 65535), NO_PORT_GRANT); // port 0 is not a port
/// assert_eq!(listen_grant(8080, 80), NO_PORT_GRANT); // an inverted range grants nothing
/// ```
pub const fn listen_grant(start: u16, end: u16) -> u64 {
    if start == 0 || end < start {
        return NO_PORT_GRANT;
    }
    (start as u64) + ((end as u64) << 16)
}

/// May a holder of a stack carrying `grant` listen on `port`? The whole authority check, in one
/// place both the server and its tests read, so a server-side widening cannot pass a test that
/// keeps its own copy of the range.
///
/// Name: ratified 2026-11-20 (UTC).
pub const fn listen_grant_allows(grant: u64, port: u16) -> bool {
    let lo = (grant & 0xffff) as u16;
    let hi = ((grant >> 16) & 0xffff) as u16;
    lo != 0 && port >= lo && port <= hi
}

/// Pack an inclusive UDP bind port range into the high half of the spawn word (the
/// [`listen_grant`] holds the low half, and the two compose with `|`). The same degenerate cases as the listen grant, for the same reasons: `start == 0` grants nothing, and
/// an inverted range is a spawn-site mistake whose safe reading is "grants nothing".
///
/// # Examples
///
/// The two inbound authorities share one word and are independent: UDP 5353 is not TCP 5353.
///
/// ```
/// use socket_contract::{
///     NO_PORT_GRANT, listen_grant_allows, listen_grant, udp_bind_grant, udp_bind_grant_allows,
/// };
///
/// // What an mDNS responder is spawned with: one UDP port, no TCP listen authority at all.
/// let responder = udp_bind_grant(5353, 5353);
/// assert!(udp_bind_grant_allows(responder, 5353));
/// assert!(!listen_grant_allows(responder, 5353)); // the same number, and not the same authority
///
/// // What a file server is spawned with: SMB's port, and nothing on the UDP side.
/// let smb = listen_grant(445, 445);
/// assert!(listen_grant_allows(smb, 445));
/// assert!(!udp_bind_grant_allows(smb, 445));
///
/// // Both at once is one word, and neither half leaks into the other.
/// let both = smb | responder;
/// assert!(listen_grant_allows(both, 445) && udp_bind_grant_allows(both, 5353));
/// assert!(!listen_grant_allows(both, 5353) && !udp_bind_grant_allows(both, 445));
///
/// // The default, and what every outbound-only client is spawned with: nothing inbound.
/// assert!(!listen_grant_allows(NO_PORT_GRANT, 445));
/// assert!(!udp_bind_grant_allows(NO_PORT_GRANT, 5353));
/// ```
pub const fn udp_bind_grant(start: u16, end: u16) -> u64 {
    if start == 0 || end < start {
        return NO_PORT_GRANT;
    }
    ((start as u64) << 32) + ((end as u64) << 48)
}

/// May a holder of a stack carrying `grant` bind a UDP socket to the fixed `port`? [`listen_grant_allows`]
/// for the word's UDP half; the two halves are independent authorities, so granting a TCP listen
/// range grants no UDP port and the reverse.
///
/// Name: ratified 2026-11-20 (UTC).
pub const fn udp_bind_grant_allows(grant: u64, port: u16) -> bool {
    let lo = ((grant >> 32) & 0xffff) as u16;
    let hi = ((grant >> 48) & 0xffff) as u16;
    lo != 0 && port >= lo && port <= hi
}

/// Where a network stack finds the two capabilities that per-socket capabilities added to its
/// spawn, which its spawners and the stack itself must agree on, so they are here rather than
/// spelled per program.
pub mod stack_slots {
    /// The stack's own endpoint again, `WRITE | GRANT`: what each socket's capability is minted
    /// from with `BADGE`, which keeps the source's rights. Not the `READ` copy the stack serves on,
    /// because a socket minted from that could take other clients' requests.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub const MINTING_ENDPOINT_SLOT: u64 = 7;
    /// The stack's own address space, `WRITE`: so `CLOSE` can `UNMAP` a socket's page before its
    /// table entry takes another client's.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub const OWN_ADDRESS_SPACE_SLOT: u64 = 8;
}

/// The destination address's offset in the `PageFrame`: the first header field. The frame is
/// one region reused per synchronous `CALL`, not a ring.
///
/// ```text
///   +0x000  u8[4]  destination_address    destination (SENDTO / CONNECT); source on a UDP RECEIVE reply
///   +0x004  u16    destination_port  little-endian, the same two roles
///   +0x006  u16    len       payload length, written by RECEIVE only
///   +0x008  ...    payload   up to MAXIMUM_PAYLOAD_BYTES bytes
/// ```
///
/// Name: ratified 2026-11-14 (UTC) (#3571).
pub const DESTINATION_IPV4_ADDRESS_OFFSET_BYTES: u64 = 0x000;
/// The destination port, right after the destination Internet Protocol (IP) address.
///
/// Name: ratified 2026-11-14 (UTC) (#3571).
pub const DESTINATION_PORT_OFFSET_BYTES: u64 = 0x004;
/// The payload length of a received datagram or segment. Every multi-byte frame field is
/// little-endian; the lease word, by contrast, carries its address big-endian in its low 32 bits,
/// because that is the order an address is read in. Only `RECEIVE` writes it,
/// and nothing in this contract reads it: a send carries its length in the argument word of its
/// `CALL`, checked against [`MAXIMUM_PAYLOAD_BYTES`], and ignores this field. A client may clear it before
/// a `RECEIVE` to watch for the reply.
///
/// Name: ratified 2026-11-14 (UTC) (#3571).
pub const PAYLOAD_LENGTH_OFFSET_BYTES: u64 = 0x006;
/// Where the payload bytes start.
///
/// Name: ratified 2026-11-14 (UTC) (#3571).
pub const PAYLOAD_OFFSET_BYTES: u64 = 0x008;

/// The shared frame's size in bytes: one 4 KiB page. [`MAXIMUM_PAYLOAD_BYTES`] derives from it, and a client
/// runtime that maps the frame can import it.
///
/// Name: ratified 2026-11-20 (UTC).
pub const FRAME_BYTES: usize = 4096;

/// The largest payload the frame carries (a 4 KiB frame minus the header).
///
/// Name: ratified 2026-10-27 (#2797).
pub const MAXIMUM_PAYLOAD_BYTES: usize = FRAME_BYTES - PAYLOAD_OFFSET_BYTES as usize;

/// The lease report the network stack sends its spawner once the Dynamic Host Configuration Protocol (DHCP) completes. Word 0 is the leased Internet Protocol version 4
/// (IPv4) address, big-endian in the low 32 bits; word 1 the first Domain Name System (DNS) server the lease named, for the
/// resolver's spawner (the name resolver is its own confined program), the same encoding or
/// [`lease::NO_NAME_SERVER`]; word 2 is zero and reserved.
///
/// ```
/// use socket_contract::lease;
///
/// let word = lease::ipv4_to_word([10, 0, 2, 3]);
/// assert_eq!(lease::Ipv4::decode(word).map(|a| a.octets()), Ok([10, 0, 2, 3]));
/// assert_eq!(
///     lease::Ipv4::decode(lease::NO_NAME_SERVER),
///     Err(lease::DecodeError::Unset)
/// );
/// ```
pub mod lease {
    /// Word 1 when the lease named no DNS server. 0.0.0.0 is never a nameserver, so it cannot
    /// collide with one.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub const NO_NAME_SERVER: u64 = 0;

    /// An IPv4 address as a report word: big-endian in the low 32 bits.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub const fn ipv4_to_word(octets: [u8; 4]) -> u64 {
        u32::from_be_bytes(octets) as u64
    }

    /// **An IPv4 address a lease report carries**, read from its word by [`Ipv4::decode`].
    ///
    /// Name: provisional.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct Ipv4([u8; 4]);

    impl Ipv4 {
        /// A report word back to an address.
        ///
        /// # Errors
        ///
        /// [`DecodeError::ReservedBitsSet`] for a word with any of the high 32 bits set, which no
        /// encoder here produces, and [`DecodeError::Unset`] for [`NO_NAME_SERVER`], the word 0.
        ///
        /// Name: provisional (ruling 03e's form for the ratified `word_to_ipv4`).
        pub const fn decode(word: u64) -> Result<Self, DecodeError> {
            if word > u32::MAX as u64 {
                return Err(DecodeError::ReservedBitsSet);
            }
            if word == NO_NAME_SERVER {
                return Err(DecodeError::Unset);
            }
            Ok(Ipv4((word as u32).to_be_bytes()))
        }

        /// The address, as written.
        ///
        /// Name: provisional.
        pub const fn octets(&self) -> [u8; 4] {
            self.0
        }
    }

    /// Why [`Ipv4::decode`] found no address in a report word.
    ///
    /// Name: provisional.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[non_exhaustive]
    pub enum DecodeError {
        /// The word is 0, [`NO_NAME_SERVER`]: the lease named no server.
        Unset,
        /// One of the high 32 bits is set, which no encoder writes.
        ReservedBitsSet,
    }

    impl core::fmt::Display for DecodeError {
        fn fmt(&self, output: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            output.write_str(match self {
                DecodeError::Unset => "the lease word names no address",
                DecodeError::ReservedBitsSet => "the lease word sets a bit above bit 31",
            })
        }
    }

    impl core::error::Error for DecodeError {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Each refusal prints its cause and is an error**, an operation widens to its byte and its
    /// word, and the version is 1.0.
    #[test]
    fn each_refusal_prints_its_cause_and_is_an_error() {
        use std::string::ToString;

        fn is_an_error(_: &dyn core::error::Error) {}
        let unknown = DecodeError::UnknownOperation {
            operation: Operation::from(200u8),
        };
        assert_eq!(
            unknown.to_string(),
            "the request's opcode 200 is not defined"
        );
        assert_eq!(
            DecodeError::ReservedBitsSet { word: 1 }.to_string(),
            "the request sets a reserved bit in word 1"
        );
        assert_eq!(PeerError::Absent.to_string(), "the reply names no peer");
        assert_eq!(
            PeerError::ReservedBitsSet.to_string(),
            "the peer word sets a bit above bit 47"
        );
        assert_eq!(
            lease::DecodeError::Unset.to_string(),
            "the lease word names no address"
        );
        assert_eq!(
            lease::DecodeError::ReservedBitsSet.to_string(),
            "the lease word sets a bit above bit 31"
        );
        is_an_error(&unknown);
        is_an_error(&PeerError::Absent);
        is_an_error(&lease::DecodeError::Unset);
        assert_eq!(u8::from(Operation::CONNECT), 6);
        assert_eq!(u64::from(Operation::CONNECT), 6);
        assert_eq!(VERSION, 0x0001_0000);
    }

    #[test]
    fn a_peer_word_round_trips_and_refuses_what_no_stack_writes() {
        let read = |word| Peer::decode(word).map(|p| (p.octets(), p.port()));
        assert_eq!(peer_word([10, 0, 2, 2], 50161), 0x0a00_0202_c3f1);
        assert_eq!(read(0x0a00_0202_c3f1), Ok(([10, 0, 2, 2], 50161)));
        assert_eq!(
            read(peer_word([255; 4], u16::MAX)),
            Ok(([255; 4], u16::MAX))
        );
        assert_eq!(read(peer_word([0, 0, 0, 1], 0)), Ok(([0, 0, 0, 1], 0)));
        assert_eq!(read(0), Err(PeerError::Absent));
        assert_eq!(read(1 << 48), Err(PeerError::ReservedBitsSet));
        // A word with a reserved bit set is refused for that, even when the rest is zero.
        assert_eq!(read(u64::MAX), Err(PeerError::ReservedBitsSet));
    }

    #[test]
    fn a_lease_word_round_trips_and_refuses_what_no_encoder_writes() {
        let read = |word| lease::Ipv4::decode(word).map(|a| a.octets());
        assert_eq!(lease::ipv4_to_word([10, 0, 2, 3]), 0x0a00_0203);
        assert_eq!(read(0x0a00_0203), Ok([10, 0, 2, 3]));
        assert_eq!(read(lease::NO_NAME_SERVER), Err(lease::DecodeError::Unset));
        assert_eq!(read(1 << 32), Err(lease::DecodeError::ReservedBitsSet));
        assert_eq!(read(u32::MAX as u64), Ok([255; 4]));
    }

    /// Every opcode the contract defines, in one place: a list repeated per property will one day
    /// be missing an entry in exactly the property that would have caught it.
    const OPERATIONS: &[Operation] = &[
        Operation::ATTACH_SHARED_PAGE,
        Operation::OPEN_UDP,
        Operation::OPEN_TCP,
        Operation::SEND_TO,
        Operation::RECEIVE,
        Operation::CONNECT,
        Operation::SEND,
        Operation::CLOSE,
        Operation::LISTEN,
        Operation::ACCEPT,
        Operation::BIND_UDP,
    ];

    /// Every opcode is nonzero, since zero is what an empty word reads as and must never mean an
    /// operation, and every one survives [`request`] and [`Operation::decode`] with the argument
    /// its operation takes.
    #[test]
    fn every_opcode_is_nonzero_and_round_trips() {
        for &each in OPERATIONS {
            assert_ne!(u8::from(each), 0);
            assert_eq!(operation(request(each)), each);
            assert_eq!(Operation::decode(request(each), 0), Ok(each));
        }
    }

    /// The decoder refuses an opcode the contract does not define, before it looks at anything
    /// else, so an unknown request is never answered as if it were a known one.
    #[test]
    fn an_unknown_opcode_is_refused_first() {
        for opcode in [0u8, 12, 0x7f, 0xff] {
            let unknown = Operation::from(opcode);
            assert_eq!(
                Operation::decode(request(unknown) | 1, u64::MAX),
                Err(DecodeError::UnknownOperation { operation: unknown })
            );
        }
    }

    /// A request word that sets any of its low 56 bits is refused, including the opcode alone as
    /// the whole word, which is what a client of the old layout sends.
    #[test]
    fn a_reserved_request_bit_is_refused() {
        for &operation in OPERATIONS {
            for bit in [0u32, 8, 32, 55] {
                assert_eq!(
                    Operation::decode(request(operation) | 1 << bit, 0),
                    Err(DecodeError::ReservedBitsSet { word: 0 })
                );
            }
        }
        assert_eq!(
            Operation::decode(u8::from(Operation::SEND) as u64, 0),
            Err(DecodeError::UnknownOperation {
                operation: Operation::from(0)
            })
        );
    }

    /// The argument word: a length for the sends, which the stack bounds; a 16-bit port for
    /// `LISTEN` and `BIND_UDP`, with the bits above reserved; and reserved whole for the rest.
    #[test]
    fn a_reserved_argument_bit_is_refused() {
        let refused = Err(DecodeError::ReservedBitsSet { word: 1 });
        for operation in [
            Operation::SEND_TO,
            Operation::SEND,
            Operation::ATTACH_SHARED_PAGE,
        ] {
            assert_eq!(
                Operation::decode(request(operation), u64::MAX),
                Ok(operation)
            );
        }
        for operation in [Operation::LISTEN, Operation::BIND_UDP] {
            assert_eq!(Operation::decode(request(operation), 65535), Ok(operation));
            assert_eq!(Operation::decode(request(operation), 1 << 16), refused);
        }
        for operation in [
            Operation::OPEN_UDP,
            Operation::OPEN_TCP,
            Operation::RECEIVE,
            Operation::CONNECT,
            Operation::CLOSE,
            Operation::ACCEPT,
        ] {
            assert_eq!(Operation::decode(request(operation), 1), refused);
            assert_eq!(Operation::decode(request(operation), 1 << 63), refused);
        }
    }

    /// Opcodes are distinct. Two sharing a number is one operation silently performing another.
    #[test]
    fn opcodes_are_distinct() {
        for (i, a) in OPERATIONS.iter().enumerate() {
            for b in &OPERATIONS[i + 1..] {
                assert_ne!(a, b, "two opcodes share a number");
            }
        }
    }

    /// The socket range and the front door never overlap. A badge either names a socket or is
    /// a front door; if one value could be both, a closed socket's capability would open new
    /// sockets, or a front door would reach someone's socket.
    #[test]
    fn a_badge_is_a_socket_or_a_front_door_and_never_both() {
        assert!(!names_a_socket(0), "the unbadged front door names a socket");
        for b in [1u64, 7, 1 << 62, (1 << 63) - 1] {
            assert!(!names_a_socket(b), "front door badge {b:#x} names a socket");
        }
        for b in [SOCKET_BADGE_BIT, SOCKET_BADGE_BIT | 1, u64::MAX] {
            assert!(
                names_a_socket(b),
                "socket badge {b:#x} reads as a front door"
            );
        }
    }

    /// The shared frame's header fields do not overlap, and the payload starts after all of them.
    /// An overlap here means a destination port written over an address, which would send bytes to
    /// the wrong host rather than failing.
    #[test]
    fn the_frame_header_fields_do_not_overlap() {
        let mut offs: [u64; 3] = [
            DESTINATION_IPV4_ADDRESS_OFFSET_BYTES,
            DESTINATION_PORT_OFFSET_BYTES,
            PAYLOAD_LENGTH_OFFSET_BYTES,
        ];
        offs.sort_unstable();
        for w in offs.windows(2) {
            assert_ne!(w[0], w[1], "two header fields share an offset");
        }
        for o in offs {
            assert!(
                o < PAYLOAD_OFFSET_BYTES,
                "header field {o} runs into the payload"
            );
        }
    }

    /// The payload is exactly the rest of the frame: the header, then bytes to the last one on the
    /// page. Larger and a full-size send writes past the end of the frame the client was granted;
    /// smaller and part of a granted page is unreachable, which nothing anywhere would report.
    #[test]
    fn a_full_payload_fills_the_shared_frame_exactly() {
        assert_eq!(
            PAYLOAD_OFFSET_BYTES as usize + MAXIMUM_PAYLOAD_BYTES,
            4096,
            "the payload is not the whole frame minus its header"
        );
    }

    /// The connect outcomes are distinguishable from each other and from the generic reply codes,
    /// which is the whole reason they have their own vocabulary.
    #[test]
    fn connect_outcomes_are_their_own_vocabulary() {
        let [established, refused] =
            [ConnectOutcome::ESTABLISHED, ConnectOutcome::REFUSED].map(u64::from);
        assert_ne!(established, refused);
        assert_ne!(established, REPLY_ERROR);
        assert_ne!(refused, REPLY_ERROR);
    }

    /// The same for `LISTEN`'s three outcomes, and for the same reason: a client that cannot tell
    /// a refusal of *authority* from a collision on a port cannot do the right thing about either.
    #[test]
    fn listen_outcomes_are_their_own_vocabulary() {
        let outcomes: [u64; 4] = [
            PortClaim::GRANTED.into(),
            PortClaim::DENIED.into(),
            PortClaim::IN_USE.into(),
            REPLY_ERROR,
        ];
        for (i, a) in outcomes.iter().enumerate() {
            for b in &outcomes[i + 1..] {
                assert_ne!(a, b, "two listen outcomes share a value");
            }
        }
    }

    /// A grant admits exactly its range and nothing else. This is the authority check itself,
    /// so an off-by-one here is a server binding a port it was never granted, which no other test
    /// in the tree would see: the on-device gate asks for one allowed port and one denied one.
    #[test]
    fn a_listen_grant_admits_its_range_and_refuses_everything_outside_it() {
        let g = listen_grant(7778, 7780);
        assert!(
            !listen_grant_allows(g, 7777),
            "one below the range was allowed"
        );
        for p in 7778..=7780 {
            assert!(
                listen_grant_allows(g, p),
                "port {p} inside the range was refused"
            );
        }
        assert!(
            !listen_grant_allows(g, 7781),
            "one above the range was allowed"
        );
        assert!(
            !listen_grant_allows(g, 80),
            "a well-known port outside was allowed"
        );

        // A single-port grant is the common case (one server, one port) and the tightest one.
        let one = listen_grant(80, 80);
        assert!(listen_grant_allows(one, 80));
        assert!(!listen_grant_allows(one, 81));
    }

    /// No grant means no port. The default a server is spawned with must admit nothing, or
    /// "inbound authority is granted, never assumed" is a sentence in a doc comment and not a
    /// property of the system. Port 0 is refused under every grant, including one that names it,
    /// because it is not a port anything can listen on.
    #[test]
    fn the_default_grant_admits_no_port_at_all() {
        for p in [0u16, 1, 80, 7778, 65535] {
            assert!(
                !listen_grant_allows(NO_PORT_GRANT, p),
                "port {p} was allowed with no grant"
            );
        }
        assert_eq!(listen_grant(0, 65535), NO_PORT_GRANT);
        assert!(!listen_grant_allows(listen_grant(0, 65535), 7778));
        assert!(!listen_grant_allows(listen_grant(1, 65535), 0));
        // An inverted range is a mistake at the spawn site, and the safe reading of a mistake in a
        // grant is "grants nothing", never "grants the ports between them in the other order".
        assert_eq!(listen_grant(7780, 7778), NO_PORT_GRANT);
    }

    /// The UDP bind grant admits exactly its range, the twin of the listen-grant test above
    /// and for the same reason: this is the authority check itself, and the on-device gate asks
    /// for one allowed port and one denied one, so an off-by-one here is a server binding a UDP
    /// port it was never granted with no other test to see it.
    #[test]
    fn a_udp_bind_grant_admits_its_range_and_refuses_everything_outside_it() {
        let g = udp_bind_grant(5353, 5355);
        assert!(
            !udp_bind_grant_allows(g, 5352),
            "one below the range was allowed"
        );
        for p in 5353..=5355 {
            assert!(
                udp_bind_grant_allows(g, p),
                "port {p} inside the range was refused"
            );
        }
        assert!(
            !udp_bind_grant_allows(g, 5356),
            "one above the range was allowed"
        );

        // The single-port grant is the one the multicast name service actually spawns with (5353).
        let one = udp_bind_grant(5353, 5353);
        assert!(udp_bind_grant_allows(one, 5353));
        assert!(!udp_bind_grant_allows(one, 5354));

        // The degenerate cases read as "grants nothing", exactly as the listen grant's do.
        assert_eq!(udp_bind_grant(0, 65535), NO_PORT_GRANT);
        assert_eq!(udp_bind_grant(5355, 5353), NO_PORT_GRANT);
        for p in [0u16, 1, 5353, 65535] {
            assert!(
                !udp_bind_grant_allows(NO_PORT_GRANT, p),
                "port {p} allowed with no grant"
            );
        }
    }

    /// The two grants share one word and neither leaks into the other. They are different
    /// authorities (receive TCP connections on a port, versus claim a fixed UDP port), so a spawn
    /// that grants one must not have granted the other, and the composed word must answer each
    /// question from its own half only. A packing overlap here is a stack granting mDNS's port to
    /// anything that was granted a TCP listen range, silently.
    #[test]
    fn the_listen_and_udp_bind_grants_compose_without_leaking() {
        let listen_only = listen_grant(7778, 7778);
        assert!(listen_grant_allows(listen_only, 7778));
        assert!(
            !udp_bind_grant_allows(listen_only, 7778),
            "a listen grant granted a UDP bind"
        );

        let udp_only = udp_bind_grant(5353, 5353);
        assert!(udp_bind_grant_allows(udp_only, 5353));
        assert!(
            !listen_grant_allows(udp_only, 5353),
            "a UDP bind grant granted a TCP listen"
        );

        let both = listen_grant(7778, 7778) | udp_bind_grant(5353, 5353);
        assert!(listen_grant_allows(both, 7778));
        assert!(udp_bind_grant_allows(both, 5353));
        assert!(
            !listen_grant_allows(both, 5353),
            "the UDP half answered a listen question"
        );
        assert!(
            !udp_bind_grant_allows(both, 7778),
            "the listen half answered a UDP question"
        );

        // The top of the port space survives the high half's packing.
        let top = udp_bind_grant(65535, 65535);
        assert!(udp_bind_grant_allows(top, 65535));
        assert!(!udp_bind_grant_allows(top, 65534));
    }

    /// A grant round-trips through the one word a spawn argument carries, up to the top of the
    /// port space. It rides in a `u64` beside nothing else, so the only way to lose a bit is to
    /// pack it wrong.
    #[test]
    fn a_grant_survives_the_word_it_is_spawned_with() {
        for (lo, hi) in [
            (1u16, 65535u16),
            (49152, 65535),
            (65535, 65535),
            (7778, 7778),
        ] {
            let g = listen_grant(lo, hi);
            assert!(
                listen_grant_allows(g, lo),
                "the low end was lost for {lo}..={hi}"
            );
            assert!(
                listen_grant_allows(g, hi),
                "the high end was lost for {lo}..={hi}"
            );
        }
    }
}

/// Machine-checked proofs, run with `cargo kani`. The port grants are the authority checks, so each
/// harness ranges over every pair of bounds and every port rather than the cases a test lists.
#[cfg(kani)]
mod verification {
    use super::*;

    /// **A listen grant admits exactly its range**: for any bounds and any port, a word packed by
    /// [`listen_grant`] lets [`listen_grant_allows`] admit the port exactly when the low bound is a port and
    /// the port lies between the bounds, and it grants no UDP port at all.
    /// Falsification: replayable `crates/socket_contract/falsifications/verification.a_listen_grant_admits_exactly_its_range.patch`
    #[kani::proof]
    fn a_listen_grant_admits_exactly_its_range() {
        let lowest: u16 = kani::any();
        let highest: u16 = kani::any();
        let port: u16 = kani::any();
        let grant = listen_grant(lowest, highest);
        assert_eq!(
            listen_grant_allows(grant, port),
            lowest != 0 && lowest <= port && port <= highest
        );
        assert!(!udp_bind_grant_allows(grant, port));
    }

    /// **A UDP bind grant admits exactly its range**: the same property for [`udp_bind_grant`] and
    /// [`udp_bind_grant_allows`], and such a word grants no listen port at all.
    /// Falsification: replayable `crates/socket_contract/falsifications/verification.a_bind_grant_admits_exactly_its_range.patch`
    #[kani::proof]
    fn a_bind_grant_admits_exactly_its_range() {
        let lowest: u16 = kani::any();
        let highest: u16 = kani::any();
        let port: u16 = kani::any();
        let grant = udp_bind_grant(lowest, highest);
        assert_eq!(
            udp_bind_grant_allows(grant, port),
            lowest != 0 && lowest <= port && port <= highest
        );
        assert!(!listen_grant_allows(grant, port));
    }

    /// **The two halves of a composed grant are independent**: for any listen range, any UDP range
    /// and any port, the word the two make with `|` answers each question exactly as its own half
    /// alone does.
    /// Falsification: replayable `crates/socket_contract/falsifications/verification.a_composed_grant_answers_each_question_from_its_own_half.patch`
    #[kani::proof]
    fn a_composed_grant_answers_each_question_from_its_own_half() {
        let listen = listen_grant(kani::any(), kani::any());
        let bind = udp_bind_grant(kani::any(), kani::any());
        let port: u16 = kani::any();
        let both = listen | bind;
        assert_eq!(
            listen_grant_allows(both, port),
            listen_grant_allows(listen, port)
        );
        assert_eq!(
            udp_bind_grant_allows(both, port),
            udp_bind_grant_allows(bind, port)
        );
    }

    /// **A peer word round-trips for every address and port**: for any four octets and any port,
    /// [`Peer::decode`] of [`peer_word`] gives them back, and a word with a bit above 47 set is refused.
    /// Falsification: replayable `crates/socket_contract/falsifications/verification.a_peer_word_round_trips_for_every_host_and_port.patch`
    #[kani::proof]
    fn a_peer_word_round_trips_for_every_host_and_port() {
        let octets: [u8; 4] = kani::any();
        let port: u16 = kani::any();
        let word = peer_word(octets, port);
        assert_eq!(word >> 48, 0);
        let read = Peer::decode(word).map(|peer| (peer.octets(), peer.port()));
        if word != 0 {
            assert_eq!(read, Ok((octets, port)));
        } else {
            assert_eq!(read, Err(PeerError::Absent));
        }
        let stray: u64 = kani::any();
        kani::assume(stray >> 48 != 0);
        assert_eq!(Peer::decode(stray), Err(PeerError::ReservedBitsSet));
    }
}
