//! Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.

use moho_abi::file_system::{Operation, verb};
use moho_abi::service_error::Code;

use super::grant;

/// What the caretaker does with one verb.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Policy {
    /// **Answered here, from what this process holds.** [`moho_abi::file_system::Operation::OPEN`]
    /// resolves the one granted name; [`moho_abi::file_system::Operation::CLOSE`] is a truthful no-op,
    /// because the caretaker owns the underlying handle for its whole life and a client closing
    /// "its" handle must not be able to make the next request fail.
    Local,
    /// **Forwarded on the handle the caretaker opened at startup**, with the caller's handle
    /// substituted. A mutating verb ([`verb::Verb::mutates`]) is refused with
    /// [`grant::READ_ONLY_REPLY`] when the grant carries no write direction, and the refusal is
    /// table-driven rather than listed, so a mutating verb added to the contract is refused
    /// by a read-only grant from the day its row exists.
    Forward,
    /// **Not offered, and the code says why.** [`grant::NOT_A_DIRECTORY_REPLY`] where the request does
    /// not *mean* anything through a file capability, which is a stronger and more useful
    /// statement than a refusal: a refusal implies a policy that could have said yes, and
    /// there is no policy here, only what the capability is.
    Refused(Code),
}

/// The policy for each verb, in the order of [`verb::iter`]: one row per opcode from
/// [`verb::FIRST`].
const POLICY: &[Policy] = &[
    Policy::Local,   // OPEN: the one granted name, anything else ENOENT.
    Policy::Forward, // READ
    Policy::Forward, // WRITE, EROFS without the direction
    Policy::Local,   // CLOSE
    Policy::Forward, // FSTAT
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // CREATE: a file capability is not a directory.
    Policy::Forward, // TRUNCATE, EROFS without the direction
    // **All six say what `CREATE` says**: a file capability is not a directory, so "list it",
    // "make a name in it" or "take a name out of it" do not mean anything here. `EBADF` would
    // be about the caller's handle; `NotADirectory` is about the request.
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // OPENDIR
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // READDIR
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // MKDIR
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // RENAME
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // UNLINK
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // RMDIR
    // Forwarded: an attribute is part of what a file *is* (see `xattr`'s header), so a
    // capability that may read the file may read what is attached to it. The two that mutate
    // are refused with `EROFS` through a read-only grant by `Policy::Forward`'s own rule.
    Policy::Forward, // GETXATTR
    Policy::Forward, // SETXATTR, EROFS without the direction
    Policy::Forward, // LISTXATTR
    Policy::Forward, // REMOVEXATTR, EROFS without the direction
    // GET_VOLUME_STATISTICS is forwarded rather than refused, and it is the one directory-shaped
    // question that means something through a file capability: a program granted one file to write
    // still has to know whether its next write fits. The server takes any handle it minted,
    // so the caretaker's substituted file handle answers it.
    Policy::Forward, // GET_VOLUME_STATISTICS
    // SYNC is forwarded for GET_VOLUME_STATISTICS's reason (any handle qualifies, the
    // question is about the device) and refused with EROFS through a read-only grant by
    // `Policy::Forward`'s own rule, matching SYNC's own doc ("Rights:
    // directory::rights::WRITE").
    Policy::Forward, // SYNC
    // The mtime verbs are all name-taking, resolved under a
    // *directory* handle, exactly like CREATE/OPENDIR/UNLINK/RENAME above: a file
    // capability has no directory to resolve a name under.
    // (`directory::rights::SET_MODIFICATION_TIME_AT` never applies to a file handle anyway: a file
    // entry is attenuated to `READ | WRITE` when it is opened.)
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // GET_MODIFICATION_TIME_UNIX_SECONDS
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // SET_MODIFICATION_TIME
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // SET_MODIFICATION_TIME_AT_UNIX_SECONDS
    // A file capability has no directory to narrow.
    Policy::Refused(grant::NOT_A_DIRECTORY_REPLY), // NARROW
];

/// The policy for an opcode, or `None` for an opcode the contract does not carry.
///
/// # BUGS
///
/// Every directory verb answers `NotADirectory`, the same statement `CREATE` makes: a file
/// capability is not a directory, so the request does not mean anything here. The two words
/// mean one thing each: `BadHandle` is about the caller's handle (a handle this program never
/// minted), `NotADirectory` is about the request.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub fn of(operation: Operation) -> Option<Policy> {
    if verb::of(operation).is_none() {
        return None;
    }
    Some(POLICY[usize::from(u8::from(operation) - u8::from(verb::FIRST))])
}

/// **Every verb's policy, in opcode order**: the verb and what the caretaker does with it.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane/1164-file-system-from-moho-abi.
pub fn iter() -> impl ExactSizeIterator<Item = (&'static verb::Verb, Policy)> + Clone {
    verb::iter().zip(POLICY.iter().copied())
}

#[cfg(test)]
mod tests;
