//! **The error codes the server answers with**, as `moho_abi::service_error` numbers them, and the
//! type that carries one until the server turns it into a reply word. Each constant spells out
//! what its C library name abbreviates, and carries that name as its alias and the first word of its
//! documentation.
//!
//! Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.

use moho_abi::service_error::Code;

/// An error code of the services' table. The server turns it into a reply word at one place.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[doc(alias = "errno")]
pub type ErrorNumber = Code;

/// `ENOENT`: no such name.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[doc(alias = "ENOENT")]
pub const NO_SUCH_ENTRY: ErrorNumber = Code::NotFound;
/// `EIO`: the volume could not be read.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[doc(alias = "EIO")]
pub const INPUT_OUTPUT_ERROR: ErrorNumber = Code::InputOutputError;
/// `ENXIO` (no such device or address): a device, a named pipe or a socket, which this server cannot
/// open. The services' table has no code of its own for it, so it answers [`Code::Unsupported`]. Provisional (maintainer ruling 2026-12-07 UTC, a two-way door): the
/// translation lives here alone, and a code of its own later changes only this line.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[doc(alias = "ENXIO")]
pub const NO_SUCH_DEVICE: ErrorNumber = Code::Unsupported;
/// `EBADF`: a handle this server did not mint, or one that lacks the right a verb on it needs.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[doc(alias = "EBADF")]
pub const BAD_HANDLE: ErrorNumber = Code::BadHandle;
/// `EEXIST`: the name is already there. Create is create, not create-or-open.
///
/// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
#[doc(alias = "EEXIST")]
pub const ALREADY_EXISTS: ErrorNumber = Code::AlreadyExists;
/// `EFBIG`: a write or a size past the largest file the volume holds, or past the end of a `u64`.
///
/// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
#[doc(alias = "EFBIG")]
pub const FILE_TOO_LARGE: ErrorNumber = Code::FileTooLarge;
/// `EMFILE`: every handle this server can hold is open, or a bound badge already holds its share
/// of them (`server::MAXIMUM_OPEN_HANDLES_PER_BOUND_BADGE`).
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[doc(alias = "EMFILE")]
pub const TOO_MANY_OPEN_HANDLES: ErrorNumber = Code::TooManyOpenFiles;
/// `ELOOP`: a symbolic link, which this server never follows.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[doc(alias = "ELOOP")]
pub const TOO_MANY_SYMBOLIC_LINKS: ErrorNumber = Code::FilesystemLoop;
/// `EOVERFLOW`: a modification time the contract's reply word cannot carry. The services' table has
/// no code of its own for it, so it answers [`Code::ValueTooLarge`]. Provisional (maintainer ruling 2026-12-07 UTC, a two-way door): the
/// translation lives here alone, and a code of its own later changes only this line.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[doc(alias = "EOVERFLOW")]
pub const VALUE_TOO_LARGE: ErrorNumber = Code::ValueTooLarge;
