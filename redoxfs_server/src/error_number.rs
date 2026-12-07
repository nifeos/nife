//! **The engine's error numbers in the contract's numbering.** RedoxFS numbers its errors as
//! `redox_syscall` does, and so does everything in this crate below the process boundary; the
//! contract numbers them as FreeBSD does (`sys/sys/errno.h`, ruled 2026-12-02 UTC). The two agree
//! on names, not on numbers, so the translation is by name: [`BY_NAME`] pairs each `redox_syscall`
//! constant with FreeBSD's number for the same name. [`Dispatch`](crate::dispatch) applies
//! [`to_wire`] wherever a RedoxFS error becomes a reply word, and `mkfs` applies it to the number
//! its failure report carries. [`from_wire`] is the way in, for an error a contract-numbered crate
//! answers.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/errno-freebsd.

use moho_abi::service_error::Code;
use moho_abi::file_system::extended_attribute;
use syscall::error;

/// Every name both numberings define (bar `EWOULDBLOCK`, which is FreeBSD's `EAGAIN` and which the
/// engine never answers), as (the engine's number, FreeBSD's number), in FreeBSD's
/// order, and "no such attribute", which the engine calls `ENODATA` and FreeBSD `ENOATTR`. A name
/// only the engine defines has no FreeBSD meaning to keep, so it reaches the wire as `EIO`.
const BY_NAME: [(i32, i32); 84] = [
    (error::EPERM, 1),
    (error::ENOENT, 2),
    (error::ESRCH, 3),
    (error::EINTR, 4),
    (error::EIO, 5),
    (error::ENXIO, 6),
    (error::E2BIG, 7),
    (error::ENOEXEC, 8),
    (error::EBADF, 9),
    (error::ECHILD, 10),
    (error::EDEADLK, 11),
    (error::ENOMEM, 12),
    (error::EACCES, 13),
    (error::EFAULT, 14),
    (error::ENOTBLK, 15),
    (error::EBUSY, 16),
    (error::EEXIST, 17),
    (error::EXDEV, 18),
    (error::ENODEV, 19),
    (error::ENOTDIR, 20),
    (error::EISDIR, 21),
    (error::EINVAL, 22),
    (error::ENFILE, 23),
    (error::EMFILE, 24),
    (error::ENOTTY, 25),
    (error::ETXTBSY, 26),
    (error::EFBIG, 27),
    (error::ENOSPC, 28),
    (error::ESPIPE, 29),
    (error::EROFS, 30),
    (error::EMLINK, 31),
    (error::EPIPE, 32),
    (error::EDOM, 33),
    (error::ERANGE, 34),
    (error::EAGAIN, 35),
    (error::EINPROGRESS, 36),
    (error::EALREADY, 37),
    (error::ENOTSOCK, 38),
    (error::EDESTADDRREQ, 39),
    (error::EMSGSIZE, 40),
    (error::EPROTOTYPE, 41),
    (error::ENOPROTOOPT, 42),
    (error::EPROTONOSUPPORT, 43),
    (error::ESOCKTNOSUPPORT, 44),
    (error::EOPNOTSUPP, 45),
    (error::EPFNOSUPPORT, 46),
    (error::EAFNOSUPPORT, 47),
    (error::EADDRINUSE, 48),
    (error::EADDRNOTAVAIL, 49),
    (error::ENETDOWN, 50),
    (error::ENETUNREACH, 51),
    (error::ENETRESET, 52),
    (error::ECONNABORTED, 53),
    (error::ECONNRESET, 54),
    (error::ENOBUFS, 55),
    (error::EISCONN, 56),
    (error::ENOTCONN, 57),
    (error::ESHUTDOWN, 58),
    (error::ETOOMANYREFS, 59),
    (error::ETIMEDOUT, 60),
    (error::ECONNREFUSED, 61),
    (error::ELOOP, 62),
    (error::ENAMETOOLONG, 63),
    (error::EHOSTDOWN, 64),
    (error::EHOSTUNREACH, 65),
    (error::ENOTEMPTY, 66),
    (error::EUSERS, 68),
    (error::EDQUOT, 69),
    (error::ESTALE, 70),
    (error::EREMOTE, 71),
    (error::ENOLCK, 77),
    (error::ENOSYS, 78),
    (error::EIDRM, 82),
    (error::ENOMSG, 83),
    (error::EOVERFLOW, 84),
    (error::ECANCELED, 85),
    (error::EILSEQ, 86),
    (error::EBADMSG, 89),
    (error::EMULTIHOP, 90),
    (error::ENOLINK, 91),
    (error::EPROTO, 92),
    (error::ENOTRECOVERABLE, 95),
    (error::EOWNERDEAD, 96),
    (error::ENODATA, Code::AttributeNotFound),
];

/// FreeBSD's `EIO`, the answer for an engine error no FreeBSD name means.
const INPUT_OUTPUT_ERROR: i32 = 5;

/// The contract's number (FreeBSD's) for an engine error number.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/errno-freebsd.
pub fn to_wire(engine: i32) -> i32 {
    BY_NAME
        .iter()
        .find(|&&(e, _)| e == engine)
        .map_or(INPUT_OUTPUT_ERROR, |&(_, wire)| wire)
}

/// The engine's number for a contract error number, for the errors this crate takes from a
/// contract-numbered crate (`subtree_scope`'s refusals, the attribute store's) and carries in the
/// engine's type.
pub(crate) fn from_wire(wire: i32) -> i32 {
    BY_NAME
        .iter()
        .find(|&&(_, w)| w == wire)
        .map_or(error::EIO, |&(engine, _)| engine)
}

#[cfg(test)]
mod tests {
    use moho_abi::file_system::directory;

    use super::*;

    /// **The translation is one-to-one**: no two engine numbers share a wire number, so
    /// [`from_wire`] undoes [`to_wire`] for every name in the table.
    #[test]
    fn every_name_goes_to_the_wire_and_back() {
        for (engine, wire) in BY_NAME {
            assert_eq!(to_wire(engine), wire, "engine {engine}");
            assert_eq!(from_wire(wire), engine, "wire {wire}");
        }
    }

    /// **The wire numbers are the contract's**: each error the contract names, met by the engine
    /// under the same name, reaches the client as the contract's constant.
    #[test]
    fn the_contracts_own_constants_come_out_of_the_engines_names() {
        let pairs = [
            (error::ENOTEMPTY, Code::DirectoryNotEmpty),
            (error::EROFS, Code::ReadOnlyFilesystem),
            (error::EPERM, Code::PermissionDenied),
            (error::ENODATA, Code::AttributeNotFound),
            (error::ERANGE, Code::InvalidAttributeName),
            (error::ELOOP, subtree_scope::Refusal::Symlink.errno()),
        ];
        for (i, (engine, contract)) in pairs.into_iter().enumerate() {
            assert_eq!(to_wire(engine), contract, "pair {i}");
        }
    }

    /// **An engine-only name is an I/O error on the wire**, never a number FreeBSD gives another
    /// meaning: the encryption key errors are the engine's own.
    #[test]
    fn a_name_freebsd_lacks_is_eio() {
        assert_eq!(to_wire(error::ENOKEY), INPUT_OUTPUT_ERROR);
        assert_eq!(to_wire(error::EKEYREJECTED), INPUT_OUTPUT_ERROR);
        assert_eq!(from_wire(4096), error::EIO);
    }
}
