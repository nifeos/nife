//! **Errors, mapped by meaning**.
//!
//! A seam of `sys/fs/nife.rs` (§282 (when a file is split, the parent becomes an index)):
//! `pub(super)` here reaches `nife` and its children.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use super::*;

/// One request on the FS service. Returns the reply's first word as a count/handle, or an
/// `io::Error`. Non-negative is a result; negative is a refusal in either of the two conventions
/// [`classify`] reads, a negated errno number or one of the services' codes.
pub(super) fn request(w0: u64, w1: u64) -> io::Result<u64> {
    let (r0, _) = rt::call(FS, w0, w1);
    reply(r0)
}

/// A request's first word. The contract refuses a handle or a length past its field; the server
/// issues every handle, and every length here is at most a page, so a refusal is this PAL's bug.
pub(super) fn packed(operation: proto::Operation, handle: u64, length_bytes: u64) -> u64 {
    proto::request(operation, handle, length_bytes).expect("a handle and length the wire carries")
}

/// **A handle the server minted**, from a reply that hands one back. `ROOT` is never minted, nor
/// [`proto::NEVER_MINTED_HANDLE`], and a handle wider than the 32-bit field would not pack into the
/// next request; a server answering any of them has broken the contract, so this PAL refuses it
/// rather than send it back.
///
/// # BUGS
///
/// - The contract takes and returns a handle as a `u64` although its field is 32 bits, so this
///   check and the builder's refusal stand where a `u32` would make a wide handle unrepresentable.
pub(super) fn minted(handle: u64) -> io::Result<u64> {
    if handle == proto::ROOT || handle >= proto::NEVER_MINTED_HANDLE {
        Err(failure())
    } else {
        Ok(handle)
    }
}

/// A rename's second word, its destination, refused for what [`packed`] refuses.
pub(super) fn packed_destination(handle: u64, length_bytes: u64) -> u64 {
    proto::rename_destination(handle, length_bytes).expect("a handle and length the wire carries")
}

/// A reply word as a result: [`request`]'s mapping, split out so a reply can be kept and turned into
/// an `io::Error` later. [`FileAttr`] needs that, because `Metadata` is a value std hands back
/// whole and `modified()` is where a refused `GET_MODIFICATION_TIME_UNIX_SECONDS` has to surface, not `metadata()`.
pub(super) fn reply(r0: u64) -> io::Result<u64> {
    match classify(r0) {
        ReplyWord::Result(n) => Ok(n),
        // The kernel refusing the invoke (a revoked or missing endpoint) is the same answer a
        // program with no directory capability gets: the platform cannot do this.
        _ if no_capability(r0) => Err(unsupported_err()),
        ReplyWord::Errno(errno) => Err(from_errno(errno)),
        ReplyWord::Service(word) => Err(from_service_word(word)),
        ReplyWord::ProtocolViolation => Err(failure()),
    }
}

/// One of the services' codes into an `io::ErrorKind`, through the errno number of the same
/// meaning, so both conventions read through the one table in [`from_errno`]. A code this PAL does
/// not name, or one added after it was built, is a failure it cannot name.
fn from_service_word(word: i64) -> io::Error {
    use service_error::{Code, Decoded};
    let Some(Decoded::Code(code)) = Code::from_word(word) else {
        return failure();
    };
    let errno = match code {
        Code::PermissionDenied => 1,
        Code::NotFound => 2,
        Code::BadHandle => 9,
        Code::AlreadyExists => 17,
        Code::NotADirectory => 20,
        Code::IsADirectory => 21,
        Code::InvalidInput => 22,
        Code::StorageFull => 28,
        Code::ReadOnlyFilesystem => 30,
        Code::DirectoryNotEmpty => ENOTEMPTY,
        Code::FilesystemLoop => 62,
        _ => return failure(),
    };
    from_errno(errno)
}

/// The errno number a server answers for a directory that still names something (BSD's 66, which
/// `moho_abi` does not carry as a number).
const ENOTEMPTY: i32 = 66;

/// A refusal this PAL cannot name.
fn failure() -> io::Error {
    io::const_error!(io::ErrorKind::Other, "the FS server reported a failure")
}

/// The server's errno into an `io::ErrorKind`, by meaning. There is no errno anywhere else in this
/// PAL: the FS service is the one place nife speaks one, because the component behind it
/// (RedoxFS) does, and §27 maps it at the server boundary and nowhere deeper.
pub(super) fn from_errno(errno: i32) -> io::Error {
    match errno {
        // `EPERM` (milestone 47): the capability lacks the right the verb needs, as when a
        // directory capability lacks `ENUMERATE` or a descent asks for more than the parent holds.
        // It is about *you*, not the name. Unlike `count_names`' refusals, where no capability
        // designates the name and no permission was consulted, here the server judged authority, so
        // `PermissionDenied` is honest. `ReadOnlyFilesystem` is its sibling for the mutating
        // rights.
        1 => io::const_error!(
            io::ErrorKind::PermissionDenied,
            "this directory capability does not carry the right that verb needs"
        ),
        2 => io::const_error!(io::ErrorKind::NotFound, "no such name in the granted directory"),
        9 => io::const_error!(
            io::ErrorKind::InvalidInput,
            "the FS server does not honor that handle"
        ),
        // The four below arrived with milestone 64's bindings, and each one exists because the
        // verbs it belongs to distinguish cases the read/write half never had to. Mapping them all
        // to `Other` would have made `remove_dir` on a full directory indistinguishable from a disk
        // error, which is exactly what a caller loops on.
        17 => io::const_error!(io::ErrorKind::AlreadyExists, "that name is already taken"),
        20 => io::const_error!(io::ErrorKind::NotADirectory, "that name is not a directory"),
        21 => io::const_error!(io::ErrorKind::IsADirectory, "that name is a directory"),
        22 => io::const_error!(io::ErrorKind::InvalidInput, "the FS server refused the request"),
        28 => io::const_error!(io::ErrorKind::StorageFull, "the filesystem is full"),
        // `EROFS` here is a **capability** answer, not a mode bit: the directory capability this
        // process holds does not carry the right this verb needs (§47's ladder). With `EPERM`, it
        // is one of the two errnos in this map that mean "you", rather than "that name".
        30 => io::const_error!(
            io::ErrorKind::ReadOnlyFilesystem,
            "this directory capability does not carry the right that verb needs"
        ),
        ENOTEMPTY => {
            io::const_error!(io::ErrorKind::DirectoryNotEmpty, "that directory is not empty")
        }
        // `ELOOP`: the server never follows a symbolic link, so an open that lands on one, or goes
        // through one, stops here. It is what `OpenOptions::nofollow` reports.
        62 => io::const_error!(
            io::ErrorKind::FilesystemLoop,
            "that name is, or is reached through, a symbolic link"
        ),
        _ => failure(),
    }
}
