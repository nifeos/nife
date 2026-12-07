//! **What a program that starts a caretaker and the caretaker agree on**: the start words of the
//! file, name-set and subtree caretakers, and the two messages a caretaker sends before it serves.
//! The file protocol itself is [`moho_abi::file_system`]; this crate holds only the convention
//! between a starter and the caretaker it starts, which neither interface carries. It is not
//! published: nothing outside this repository starts a caretaker.
//!
//! Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.

#![no_std]
#![cfg_attr(not(test), forbid(unsafe_code))]

#[cfg(kani)]
mod verification;

/// **The per-file grant**: holding one file rather than a directory, and how the narrowing
/// travels.
///
/// The file caretaker holds the directory capability, opens the granted name once at startup,
/// and serves the same [`file_system`](moho_abi::file_system) protocol on its own endpoint:
/// [`Operation::OPEN`](moho_abi::file_system::Operation::OPEN) answers only the granted name (any
/// other is `NotFound`), [`Operation::CREATE`](moho_abi::file_system::Operation::CREATE) is `NotADirectory`,
/// and [`Operation::WRITE`](moho_abi::file_system::Operation::WRITE) and
/// [`Operation::TRUNCATE`](moho_abi::file_system::Operation::TRUNCATE) are [`grant::READ_ONLY_REPLY`] without
/// [`grant::rights::WRITE`]. The confined program holds nothing that names the filesystem server,
/// so it cannot route around the narrowing.
pub mod grant;

/// **A directory capability attenuated to a set of names**, what `rm *.txt` designates, served by
/// the name-set caretaker.
///
/// A set does not fit in a caretaker's start words, so it rides in a page mapped read-only into
/// the caretaker, and [`nameset::MAXIMUM_NAMES`] and [`nameset::MAXIMUM_NAME_SET_BYTES`] are the
/// capability's ceilings. A record is a length byte, a flags byte ([`nameset::IS_DIRECTORY`]),
/// then the name; a zero length ends the set, so a name may not be empty. Note the order: a
/// [`directory_entry`](moho_abi::file_system::directory_entry) record puts its kind first, and a name-set record
/// puts the length first. Each is fixed for its version. The caretaker answers `READDIR` from
/// the set, so the type is what the directory said when the grant was planned. A set marks a name
/// as a directory or not and nothing finer, so the caretaker lists every other name as a
/// [`RegularFile`](moho_abi::file_system::directory_entry::Kind::RegularFile), a symbolic link included.
pub mod nameset;

/// **What a per-file grant answers for each verb**.
///
/// This one caretaker needs a policy and the other two do not, and the asymmetry is the design
/// rather than an accident. The subtree and name-set caretakers serve the
/// *directory* protocol their client speaks, so every verb means what it always meant and the
/// attenuation lives elsewhere (in the handle the server minted, and in a name filter). A file
/// capability is a **different protocol**: it has no namespace to enumerate, nothing to create a
/// name in, and exactly one handle. So "which verbs exist" is part of what the capability *is*,
/// and that belongs in a table somebody wrote on purpose.
pub mod file_grant;

/// The filesystem server's readiness sentinel: sent once, after it has opened its volume over the
/// block protocol and before it serves clients. A test waiting for it tells a hang in `open` (the
/// block path) from a hang in the serve path, and catches a booted-but-empty run. Shipping
/// programs send it to each other, so it lives in a published crate rather than in a test
/// fixture.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub const READY: u64 = 0xF5_0BEEF5;

/// **A caretaker's descent was refused**, sent on the same endpoint [`READY`] would have gone
/// out on, with a [`moho_abi::service_error::Code`] word in the second word. The caretaker then exits without serving.
///
/// The program that started the caretaker may wait on that endpoint with no other thread, and a
/// caretaker that panicked would leave it waiting forever. A grant naming a directory that is not
/// there is an ordinary thing to type, so the caretaker answers it with a message.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub const DESCENT_REFUSED: u64 = 0xF5_0DEAD5;
