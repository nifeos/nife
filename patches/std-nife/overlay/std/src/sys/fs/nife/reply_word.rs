//! **A reply word, read under both of the FS service's error conventions**.
//!
//! A server that answers in `moho_abi::file_system`'s convention refuses with a negated errno
//! number; one that answers in `moho_abi::service_error`'s refuses with one of the services' codes,
//! from [`FIRST_SERVICE_CODE`] (-256) down to [`LAST_SERVICE_CODE`] (-4095). Every errno number a
//! server sends is under 256, so the two ranges meet at -255 and -256 and never overlap: one word
//! says which convention sent it. This PAL reads both, so a program built with it works against a
//! server of either kind, and the servers can move to the codes without breaking a program already
//! built.
//!
//! This file takes nothing from `std` and names only [`super::service_error`], so the host test in
//! `xtask/src/farm/reply_word_tests.rs` compiles it as it is, against the `moho_abi` crate.
//!
//! Name: provisional (lane/std-reads-both-error-conventions, 2026-12-08 UTC), for the module, the
//! file, [`ReplyWord`] and [`classify`].

//! # BUGS
//!
//! - **The errno half outlives its servers.** It exists only for servers that still answer negated
//!   errno numbers. Once every FS server answers the services' codes, [`ReplyWord::Errno`] and the
//!   errno table in `errors.rs` are dead code and go, and `-1..=-255` reads as the kernel's range
//!   again, which no service sends.

use super::service_error::{FIRST_SERVICE_CODE, LAST_SERVICE_CODE};

/// What a reply's first word is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplyWord {
    /// Not negative: a count, a handle or a size.
    Result(u64),
    /// `-1..=-255`: a negated errno number, here made positive.
    Errno(i32),
    /// [`FIRST_SERVICE_CODE`]`..=`[`LAST_SERVICE_CODE`]: one of the services' codes, or a code
    /// added after this PAL was built. The word as it came.
    Service(i64),
    /// Below [`LAST_SERVICE_CODE`]: a word neither convention sends, which breaks the protocol.
    ProtocolViolation,
}

/// Which convention `word` is in, and what it carries.
pub(super) const fn classify(word: u64) -> ReplyWord {
    let signed = word as i64;
    if signed >= 0 {
        ReplyWord::Result(word)
    } else if signed > FIRST_SERVICE_CODE {
        ReplyWord::Errno(-signed as i32)
    } else if signed >= LAST_SERVICE_CODE {
        ReplyWord::Service(signed)
    } else {
        ReplyWord::ProtocolViolation
    }
}
