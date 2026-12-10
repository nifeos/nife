//! **The engine's error numbers as the services' error codes.** RedoxFS numbers its errors as
//! `redox_syscall` does, and so does everything in this crate below the process boundary; the wire
//! carries a [`Code`] of `moho_abi::service_error`. The two agree on meaning, not on numbers, so the
//! translation is by name: [`BY_NAME`] pairs each `redox_syscall` constant with the code that says
//! the same thing. [`Dispatch`](crate::dispatch) applies [`to_wire`] wherever a RedoxFS error becomes
//! a reply word, and `mkfs` applies it to the number its failure report carries. [`from_wire`] is the
//! way in, for an error a code-speaking crate answers.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/errno-freebsd.

use moho_abi::service_error::Code;
use syscall::error;

/// Every engine name that has a code of its own, as (the engine's number, the code). Several engine
/// names that share a code have the first as the way back. An
/// engine name no code means reaches the wire as [`moho_abi::service_error::Code::InputOutputError`].
const BY_NAME: [(i32, Code); 19] = [
    (error::EPERM, Code::PermissionDenied),
    (error::ENOENT, Code::NotFound),
    (error::EIO, Code::InputOutputError),
    (error::E2BIG, Code::ValueTooLarge),
    (error::EBADF, Code::BadHandle),
    (error::EEXIST, Code::AlreadyExists),
    (error::EXDEV, Code::CrossesDevices),
    (error::ENOTDIR, Code::NotADirectory),
    (error::EISDIR, Code::IsADirectory),
    (error::EINVAL, Code::InvalidInput),
    (error::EMFILE, Code::TooManyOpenFiles),
    (error::EFBIG, Code::FileTooLarge),
    (error::ENOSPC, Code::StorageFull),
    (error::EROFS, Code::ReadOnlyFilesystem),
    (error::ERANGE, Code::InvalidAttributeName),
    (error::EOPNOTSUPP, Code::Unsupported),
    (error::ENOTEMPTY, Code::DirectoryNotEmpty),
    (error::ELOOP, Code::FilesystemLoop),
    (error::ENODATA, Code::AttributeNotFound),
];

/// The code for an engine error number: the code of the same name, or `InputOutputError`.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/errno-freebsd.
pub fn to_wire(engine: i32) -> Code {
    BY_NAME
        .iter()
        .find(|&&(e, _)| e == engine)
        .map_or(Code::InputOutputError, |&(_, code)| code)
}

/// The engine's number for a code, for the errors this crate takes from a code-speaking crate
/// (`subtree_scope`'s refusals, the attribute store's) and carries in the engine's type.
pub(crate) fn from_wire(code: Code) -> i32 {
    BY_NAME
        .iter()
        .find(|&&(_, c)| c == code)
        .map_or(error::EIO, |&(engine, _)| engine)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Every code with an engine name comes back as itself**: [`from_wire`] undoes [`to_wire`]
    /// for the first engine name of each code.
    #[test]
    fn every_code_goes_to_the_engine_and_back() {
        for (_, code) in BY_NAME {
            assert_eq!(to_wire(from_wire(code)), code, "{code:?}");
        }
    }

    /// **The codes are the contract's**: each error the contract names, met by the engine under
    /// the same name, reaches the client as the code of that meaning.
    #[test]
    fn the_contracts_own_codes_come_out_of_the_engines_names() {
        let pairs = [
            (error::ENOTEMPTY, Code::DirectoryNotEmpty),
            (error::EROFS, Code::ReadOnlyFilesystem),
            (error::EPERM, Code::PermissionDenied),
            (error::ENODATA, Code::AttributeNotFound),
            (error::ERANGE, Code::InvalidAttributeName),
            (error::ELOOP, subtree_scope::Refusal::Symlink.code()),
        ];
        for (i, (engine, contract)) in pairs.into_iter().enumerate() {
            assert_eq!(to_wire(engine), contract, "pair {i}");
        }
    }

    /// **An engine-only name is an I/O error on the wire**: the encryption key errors are the
    /// engine's own.
    #[test]
    fn a_name_without_a_code_is_input_output_error() {
        assert_eq!(to_wire(error::ENOKEY), Code::InputOutputError);
        assert_eq!(to_wire(error::EKEYREJECTED), Code::InputOutputError);
        assert_eq!(from_wire(Code::UnknownOperation), error::EIO);
    }
}
