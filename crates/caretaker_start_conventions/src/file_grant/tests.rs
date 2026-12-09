use moho_abi::file_system;
use moho_abi::file_system::verb;

extern crate std;

use std::vec::Vec;

use super::POLICY;
use crate::{file_grant, grant};

#[test]
fn a_file_grant_has_one_policy_for_every_verb_in_the_table() {
    assert_eq!(
        POLICY.len(),
        verb::iter().len(),
        "every verb needs a per-file-grant policy; add the row next to the verb's"
    );
    for (v, policy) in file_grant::iter() {
        assert_eq!(file_grant::of(v.operation()), Some(policy), "{}", v.name());
    }
}

#[test]
fn a_volume_statistics_request_is_forwarded() {
    assert_eq!(
        file_grant::of(file_system::Operation::GET_VOLUME_STATISTICS),
        Some(file_grant::Policy::Forward)
    );
}

/// **Every mutating verb is refused by a read-only per-file grant**, which is what makes the
/// attribute forwarding safe: `SETXATTR` and `REMOVEXATTR` mutate, so a
/// read grant must not pass them on, and a file caretaker decides that from `mutates()` rather than
/// from a list of verbs somebody maintains.
#[test]
fn a_read_only_file_grant_refuses_every_verb_that_mutates() {
    use file_grant::Policy;
    let mutating: Vec<&str> = verb::iter()
        .filter(|v| v.mutates())
        .map(|v| v.name())
        .collect();
    assert_eq!(
        mutating,
        [
            "WRITE",
            "CREATE",
            "TRUNCATE",
            "MKDIR",
            "RENAME",
            "UNLINK",
            "RMDIR",
            "SETXATTR",
            "REMOVEXATTR",
            "SYNC",
            "SET_MODIFICATION_TIME",
            "SET_MODIFICATION_TIME_AT_UNIX_SECONDS",
        ]
    );
    // Nothing that mutates may be answered locally: `Forward` is the only policy that consults
    // the grant's direction, and `Refused` never reaches the server at all.
    for (v, p) in file_grant::iter() {
        if v.mutates() {
            assert!(
                matches!(p, Policy::Forward | Policy::Refused(_)),
                "{} mutates and must be refused or direction-gated, never answered locally",
                v.name()
            );
        }
    }
}

/// **The four attribute verbs are forwarded through a per-file grant**.
///
/// Pinned as its own test because the old behavior was uniform and defensible: all four
/// answered `Unsupported`, which was honest about a capability that did not carry them. What
/// makes forwarding right is `xattr`'s own rule, that an attribute is part of what a file *is*,
/// so a capability that may read the file may read what is attached to it. A future edit that
/// quietly reverted this would pass every other test here.
#[test]
fn a_per_file_grant_carries_its_files_attributes() {
    use file_grant::Policy;
    for operation in [
        file_system::Operation::GETXATTR,
        file_system::Operation::SETXATTR,
        file_system::Operation::LISTXATTR,
        file_system::Operation::REMOVEXATTR,
    ] {
        assert_eq!(
            file_grant::of(operation),
            Some(Policy::Forward),
            "{} is not forwarded, so a program behind a per-file grant cannot reach its own \
             file's attributes",
            verb::of(operation).unwrap().name()
        );
    }
    // The read half must be reachable through a read-only grant, which is the case that
    // motivated the milestone: `wc report.txt` should be able to ask what is attached to it.
    assert!(
        !verb::of(file_system::Operation::GETXATTR)
            .unwrap()
            .mutates()
    );
    assert!(
        !verb::of(file_system::Operation::LISTXATTR)
            .unwrap()
            .mutates()
    );
}

/// **A file capability is not a directory, and the refusals still say which kind of "no" it is.**
///
/// The distinction the table was most at risk of flattening. `CREATE` answers `NotADirectory` because
/// the request does not mean anything here, not `PermissionDenied` and not a generic "denied"; the other
/// directory verbs answer it too. All seven are pinned, so a change to any of
/// them is a change somebody made on purpose, and `BadHandle` stays available to mean the one thing
/// it should: the caller named a handle this program never minted.
#[test]
fn a_file_grants_refusals_keep_their_separate_meanings() {
    use file_grant::Policy;
    assert_eq!(
        file_grant::of(file_system::Operation::CREATE),
        Some(Policy::Refused(grant::NOT_A_DIRECTORY_REPLY)),
        "CREATE must say `this is not a directory`, never `you were denied`"
    );
    // Every directory verb answers what CREATE answers. `BadHandle` would be a claim about the
    // caller's handle; these are refusals about the REQUEST, which a file capability cannot
    // give meaning to. The two must stay distinguishable, because `BadHandle` is also what a
    // forged handle gets, and a client cannot act on a word that means both.
    for operation in [
        file_system::Operation::OPENDIR,
        file_system::Operation::READDIR,
        file_system::Operation::MKDIR,
        file_system::Operation::RENAME,
        file_system::Operation::UNLINK,
        file_system::Operation::RMDIR,
        file_system::Operation::NARROW,
    ] {
        assert_eq!(
            file_grant::of(operation),
            Some(Policy::Refused(grant::NOT_A_DIRECTORY_REPLY)),
            "a directory verb through a file grant is NotADirectory, not BadHandle",
        );
    }
    // The two the caretaker answers out of what it holds rather than by asking the server.
    assert_eq!(
        file_grant::of(file_system::Operation::OPEN),
        Some(Policy::Local)
    );
    assert_eq!(
        file_grant::of(file_system::Operation::CLOSE),
        Some(Policy::Local)
    );
    // An opcode the contract does not carry has no row and no policy, in both tables at once, so
    // a caretaker's one refusal site covers a forged opcode as well as a forged handle.
    let past = file_system::Operation::from(u8::from(verb::LAST) + 1);
    assert!(verb::of(past).is_none());
    assert!(file_grant::of(past).is_none());
    assert!(
        verb::of(file_system::Operation::from(0)).is_none(),
        "0 is not a verb"
    );
    assert!(file_grant::of(file_system::Operation::from(0)).is_none());
}
