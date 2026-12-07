//! **Errors, mapped by meaning**.
//!
//! A seam of `sys/fs/nife.rs` (§282 (when a file is split, the parent becomes an index)):
//! `pub(super)` here reaches `nife` and its children.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use super::*;

/// One request on the FS service. Returns the reply's first word as a count/handle, or an
/// `io::Error`. The wire convention is `moho_abi::service_error`'s: non-negative is a result, negative is a
/// [`fsproto::Code`] word ([`fsproto::Code::from_word`]).
pub(super) fn request(w0: u64, w1: u64) -> io::Result<u64> {
    let (r0, _) = rt::call(FS, w0, w1);
    reply(r0)
}

/// A request's first word. The contract refuses a handle or a length past its field; the server
/// issues every handle, and every length here is at most a page, so a refusal is this PAL's bug.
pub(super) fn packed(operation: proto::Operation, handle: u64, length_bytes: u64) -> u64 {
    proto::request(operation, handle, length_bytes).expect("a handle and length the wire carries")
}

/// A rename's second word, its destination, refused for what [`packed`] refuses.
pub(super) fn packed_destination(handle: u64, length_bytes: u64) -> u64 {
    proto::rename_destination(handle, length_bytes).expect("a handle and length the wire carries")
}

/// A reply word as a result: [`request`]'s mapping, split out so a reply can be kept and turned into
/// an `io::Error` later. [`FileAttr`] needs that, because `Metadata` is a value std hands back
/// whole and `modified()` is where a refused `GET_MODIFICATION_TIME_UNIX_SECONDS` has to surface, not `metadata()`.
pub(super) fn reply(r0: u64) -> io::Result<u64> {
    match fsproto::Code::from_word(r0 as i64) {
        None => Ok(r0),
        // The kernel refusing the invoke (a revoked or missing endpoint) is the same answer a
        // program with no directory capability gets: the platform cannot do this.
        Some(_) if no_capability(r0) => Err(unsupported_err()),
        Some(decoded) => Err(from_decoded(decoded)),
    }
}

/// The server's answer into an `io::ErrorKind`, by meaning. A word that decodes to no code of the
/// table is a failure this PAL cannot name.
pub(super) fn from_decoded(decoded: fsproto::Decoded) -> io::Error {
    match decoded {
        fsproto::Decoded::Code(code) => from_code(code),
        _ => io::const_error!(io::ErrorKind::Other, "the FS server reported a failure"),
    }
}

/// A code of the services' table into an `io::ErrorKind`, by meaning.
fn from_code(code: fsproto::Code) -> io::Error {
    match code {
        // `PermissionDenied` (milestone 47): the capability lacks the right the verb needs, as when a
        // directory capability lacks `ENUMERATE` or a descent asks for more than the parent holds.
        // It is about *you*, not the name. Unlike `count_names`' refusals, where no capability
        // designates the name and no permission was consulted, here the server judged authority, so
        // `PermissionDenied` is honest. `ReadOnlyFilesystem` is its sibling for the mutating
        // rights.
        fsproto::Code::PermissionDenied => io::const_error!(
            io::ErrorKind::PermissionDenied,
            "this directory capability does not carry the right that verb needs"
        ),
        fsproto::Code::NotFound => io::const_error!(io::ErrorKind::NotFound, "no such name in the granted directory"),
        fsproto::Code::BadHandle => io::const_error!(
            io::ErrorKind::InvalidInput,
            "the FS server does not honor that handle"
        ),
        // The four below arrived with milestone 64's bindings, and each one exists because the
        // verbs it belongs to distinguish cases the read/write half never had to. Mapping them all
        // to `Other` would have made `remove_dir` on a full directory indistinguishable from a disk
        // error, which is exactly what a caller loops on.
        fsproto::Code::AlreadyExists => io::const_error!(io::ErrorKind::AlreadyExists, "that name is already taken"),
        fsproto::Code::NotADirectory => io::const_error!(io::ErrorKind::NotADirectory, "that name is not a directory"),
        fsproto::Code::IsADirectory => io::const_error!(io::ErrorKind::IsADirectory, "that name is a directory"),
        fsproto::Code::InvalidInput => io::const_error!(io::ErrorKind::InvalidInput, "the FS server refused the request"),
        fsproto::Code::StorageFull => io::const_error!(io::ErrorKind::StorageFull, "the filesystem is full"),
        // `ReadOnlyFilesystem` here is a **capability** answer, not a mode bit: the directory capability this
        // process holds does not carry the right this verb needs (§47's ladder). With `PermissionDenied`, it
        // is one of the two codes in this map that mean "you", rather than "that name".
        fsproto::Code::ReadOnlyFilesystem => io::const_error!(
            io::ErrorKind::ReadOnlyFilesystem,
            "this directory capability does not carry the right that verb needs"
        ),
        fsproto::Code::DirectoryNotEmpty => {
            io::const_error!(io::ErrorKind::DirectoryNotEmpty, "that directory is not empty")
        }
        // `FilesystemLoop`: the server never follows a symbolic link, so an open that lands on one, or goes
        // through one, stops here. It is what `OpenOptions::nofollow` reports.
        fsproto::Code::FilesystemLoop => io::const_error!(
            io::ErrorKind::FilesystemLoop,
            "that name is, or is reached through, a symbolic link"
        ),
        _ => io::const_error!(io::ErrorKind::Other, "the FS server reported a failure"),
    }
}
