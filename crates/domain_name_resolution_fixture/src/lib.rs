#![no_std]
//! **The name resolver test fixture**: the zone, the name server peer and the cases of the QEMU
//! runners' resolver tests, in one place for the programs that must agree on them. The test client
//! (`fixtures/src/name_resolver_test_client.rs`) asks each name in order, the kernel's test
//! (`system_tests/src/user/name_resolver_tests.rs`) judges each reply by its index, and the
//! standard library exerciser (`std_exerciser/src/bin/std_resolve.rs`) asks the same names through
//! `std`. They are a test harness's facts, not part of the resolver contract. The peer that answers,
//! `helpers/name-server-peer`, spells its zone again in Python, so the two sides are written
//! independently, as `socket_fixture` splits the inbound gate.
//!
//! Not published: nothing outside this tree has a reason to read it.
//!
//! Name: ratified 2026-11-20 (UTC) (block 1086): `domain_name_resolution_fixture`, the crate that
//! holds what the resolver contract's `fixture` module held. It takes its
//! contract's name, as `file_system_fixture` and `socket_fixture` do. Refused
//! `name_resolver_fixture`, after the program.

use domain_name_stub_resolver::ReplyError;
use moho_abi::domain_name_resolution::{reject_code, status};

/// The zone the test grants its client.
///
/// Name: provisional; the resolver contract's `fixture` module held it under the same name.
pub const ZONE: &str = "nife.test";
/// The runners' name server peer, a `guestfwd` to `helpers/name-server-peer` on the Domain Name System (DNS) port, and
/// the address its zone answers with.
///
/// Name: provisional; the resolver contract's `fixture` module held it under the same name.
pub const SERVER: [u8; 4] = [10, 0, 2, 9];

/// The test client's `arg0` when it was given a stack and ends by connecting to what it
/// resolved.
///
/// Name: provisional; the resolver contract's `fixture` module held it under the same name.
pub const WITH_NETWORK: u64 = 1;
/// The test client's last report when the echo through the resolved address came back. The last
/// report carries one of the four `ECHO_` codes.
///
/// Name: provisional; the resolver contract's `fixture` module held it under the same name.
pub const ECHO_OK: u64 = 1;
/// The test client's last report when it was given no stack.
///
/// Name: provisional; the resolver contract's `fixture` module held it under the same name.
pub const ECHO_SKIPPED: u64 = 2;
/// The test client's last report when the first name did not resolve, so there was nowhere to
/// connect.
///
/// Name: ratified 2026-11-20 (UTC) (block 1086). Refused `ECHO_NO_ADDRESS`, the module's spelling,
/// which the template's register check reads as a memory address that says neither virtual nor
/// physical, and `ECHO_NOTHING_RESOLVED`.
pub const ECHO_UNRESOLVED: u64 = 3;
/// The test client's last report when the connection or the echo failed.
///
/// Name: provisional; the resolver contract's `fixture` module held it under the same name.
pub const ECHO_FAILED: u64 = 4;

/// One name, and the reply the client must get for it.
///
/// Name: provisional; the resolver contract's `fixture` module held it under the same name.
pub struct Case {
    /// The host name the client writes in its page.
    pub name: &'static str,
    /// The status the reply must carry.
    pub status: u8,
    /// Its detail byte.
    pub detail: u8,
}

const fn case(name: &'static str, status: u8, detail: u8) -> Case {
    Case {
        name,
        status,
        detail,
    }
}

/// The reject code of every `ReplyError::Malformed`. The name crate lets no other crate build one in a
/// `const`, so the table spells the code, and a test checks it against `reject_code`.
const MALFORMED_REJECT_CODE: u8 = 1;

/// The name the peer answers with nine addresses, one more than a client's page holds, the zone's
/// own address first.
///
/// Name: provisional.
pub const CROWDED: &str = "crowded.nife.test";

/// The cases, in the order the client asks them. The first resolves, and is the address the
/// client then connects to.
///
/// Name: provisional; the resolver contract's `fixture` module held it under the same name.
pub const CASES: [Case; 11] = [
    case("packages.nife.test", status::OK, 0),
    // A compressed CNAME to the name above, the way a recursive server answers.
    case("mirror.nife.test", status::OK, 0),
    case("nosuch.nife.test", status::NO_SUCH_NAME, 0),
    // The peer's catch-all answer is REFUSED, response code 5.
    case("unlisted.nife.test", status::SERVER_ERROR, 5),
    // The right answer under the wrong transaction id.
    case(
        "forged.nife.test",
        status::REFUSED,
        reject_code(ReplyError::IdMismatch),
    ),
    // An address for bank.nife.test, and none for the name asked.
    case(
        "poisoned.nife.test",
        status::REFUSED,
        reject_code(ReplyError::NoRecord),
    ),
    // An owner that is a compression pointer to itself.
    case("loop.nife.test", status::REFUSED, MALFORMED_REJECT_CODE),
    // Outside the zone, so never asked.
    case("example.com", status::DENIED, 0),
    // Ends in the zone's text and is not under it.
    case("evilnife.test", status::DENIED, 0),
    // Not a host name at all.
    case("two words.nife.test", status::BAD_NAME, 0),
    case(CROWDED, status::OK, 0),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// **The table's builder keeps what it is given, and the table names each case once.** `CASES`
    /// is built in a `const`, which line coverage cannot see, so this runs `case` at runtime; and a
    /// name listed twice would have the boot test check one answer twice and another not at all.
    #[test]
    fn every_case_is_built_as_written_and_named_once() {
        let built = core::hint::black_box(case)("packages.nife.test", status::OK, 7);
        assert_eq!(
            (built.name, built.status, built.detail),
            ("packages.nife.test", status::OK, 7)
        );
        for (i, a) in CASES.iter().enumerate() {
            for b in &CASES[i + 1..] {
                assert_ne!(a.name, b.name);
            }
        }
    }

    /// **The table's spelled code for a malformed reply is the contract's.**
    #[test]
    fn the_malformed_code_is_the_contracts() {
        let malformed = domain_name_stub_resolver::Header::parse(&[]).unwrap_err();
        assert_eq!(
            MALFORMED_REJECT_CODE,
            reject_code(ReplyError::Malformed(malformed))
        );
    }
}
