//! **Badges and the binding verbs**: `BIND` scopes a badge to one directory, `BIND_SYNC` lets a
//! badge `SYNC` and nothing else, and `UNBIND` takes either back, as `subtree_scope::Bindings`
//! rules.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by milestone/1131-ext4-becomes-the-launch-store.

use moho_abi::file_system;
use moho_abi::file_system::directory::rights;
use moho_abi::service_error::Code;

use crate::server::MAXIMUM_OPEN_HANDLES_PER_BOUND_BADGE;
use crate::tests::{Client, Fake, error_word};
use crate::{BAD_HANDLE, NO_SUCH_ENTRY, TOO_MANY_OPEN_HANDLES};

/// Badge 0, the unbadged caller, opens `docs` and binds badge `badge` to it.
fn bound_to_docs(badge: u64) -> (Client, u64) {
    let mut c = Client::with(Fake::writable());
    let docs = c.open_directory(file_system::ROOT, b"docs");
    assert!(docs > 0, "OPENDIR answered {docs}");
    let docs = docs as u64;
    assert_eq!(c.call(file_system::Operation::BIND, docs, 0, badge).0, 0);
    (c, docs)
}

#[test]
fn a_bound_badge_sees_its_grant_as_root() {
    let (mut c, _) = bound_to_docs(2);
    c.badge = 2;
    let (h, size) = c.named(
        file_system::Operation::OPEN,
        file_system::ROOT,
        b"a.txt",
        rights::READ,
    );
    assert!(h > 0, "OPEN answered {h}");
    assert_eq!(size, 11);
    // The volume's root is out of reach: `docs` holds no `docs`.
    assert_eq!(
        c.open_directory(file_system::ROOT, b"docs"),
        error_word(NO_SUCH_ENTRY)
    );
}

#[test]
fn a_bound_badge_reaches_only_the_handles_it_minted() {
    let (mut c, docs) = bound_to_docs(2);
    let opened_by_zero = c
        .named(file_system::Operation::OPEN, docs, b"b.txt", rights::READ)
        .0;
    assert!(opened_by_zero > 0);
    c.badge = 2;
    let bad = error_word(BAD_HANDLE);
    assert_eq!(c.call(file_system::Operation::FSTAT, docs, 0, 0).0, bad);
    assert_eq!(
        c.call(file_system::Operation::FSTAT, opened_by_zero as u64, 0, 0)
            .0,
        bad
    );
    let own = c
        .named(
            file_system::Operation::OPEN,
            file_system::ROOT,
            b"a.txt",
            rights::READ,
        )
        .0;
    assert_eq!(
        c.call(file_system::Operation::FSTAT, own as u64, 0, 0).0,
        11
    );
    // Another bound badge cannot name it either.
    c.badge = 0;
    assert_eq!(c.call(file_system::Operation::BIND, docs, 0, 3).0, 0);
    c.badge = 3;
    assert_eq!(
        c.call(file_system::Operation::FSTAT, own as u64, 0, 0).0,
        bad
    );
}

#[test]
fn a_bound_badge_cannot_bind_close_its_root_or_rename_outside() {
    let (mut c, docs) = bound_to_docs(2);
    c.badge = 2;
    let refused = error_word(Code::PermissionDenied);
    assert_eq!(
        c.call(file_system::Operation::BIND, file_system::ROOT, 0, 3)
            .0,
        refused
    );
    assert_eq!(
        c.call(file_system::Operation::BIND_SYNC, 0, 0, 3).0,
        refused
    );
    assert_eq!(c.call(file_system::Operation::UNBIND, 0, 0, 2).0, refused);
    assert_eq!(
        c.call(file_system::Operation::CLOSE, file_system::ROOT, 0, 0)
            .0,
        error_word(Code::InvalidInput)
    );
    // The destination handle is admitted too: badge 0's handle on `docs` is not badge 2's.
    c.window[..5].copy_from_slice(b"a.txt");
    c.window[5..10].copy_from_slice(b"c.txt");
    let w1 = file_system::rename_destination(docs, 5).expect("a request the contract packs");
    assert_eq!(
        c.call(file_system::Operation::RENAME, file_system::ROOT, 5, w1)
            .0,
        error_word(BAD_HANDLE)
    );
}

#[test]
fn badge_zero_cannot_close_a_grant_root() {
    let (mut c, docs) = bound_to_docs(2);
    assert_eq!(
        c.call(file_system::Operation::CLOSE, docs, 0, 0).0,
        error_word(Code::InvalidInput)
    );
}

#[test]
fn unbind_revokes_and_closes_what_the_badge_held() {
    let (mut c, docs) = bound_to_docs(2);
    c.badge = 2;
    let own = c
        .named(
            file_system::Operation::OPEN,
            file_system::ROOT,
            b"a.txt",
            rights::READ,
        )
        .0 as u64;
    c.badge = 0;
    assert_eq!(c.call(file_system::Operation::UNBIND, 0, 0, 2).0, 0);
    let bad = error_word(BAD_HANDLE);
    // Both the minted handle and the grant's root are closed.
    assert_eq!(c.call(file_system::Operation::FSTAT, own, 0, 0).0, bad);
    assert_eq!(c.call(file_system::Operation::CLOSE, docs, 0, 0).0, bad);
    // The badge reaches nothing until the unbadged caller binds it again.
    c.badge = 2;
    assert_eq!(c.open_directory(file_system::ROOT, b"docs"), bad);
    assert_eq!(
        c.call(file_system::Operation::CLOSE, file_system::ROOT, 0, 0)
            .0,
        bad
    );
    // The binding verbs' handle is not admitted, so a revoked binder is refused as a binder.
    assert_eq!(
        c.call(file_system::Operation::BIND_SYNC, 0, 0, 3).0,
        error_word(Code::PermissionDenied)
    );
    c.badge = 0;
    assert_eq!(
        c.call(file_system::Operation::BIND, file_system::ROOT, 0, 2)
            .0,
        0
    );
    c.badge = 2;
    assert!(c.open_directory(file_system::ROOT, b"docs") > 0);
}

#[test]
fn a_sync_only_badge_syncs_and_does_nothing_else() {
    let mut c = Client::with(Fake::writable());
    assert_eq!(c.call(file_system::Operation::BIND_SYNC, 0, 0, 4).0, 0);
    c.badge = 4;
    assert_eq!(c.call(file_system::Operation::SYNC, 999, 0, 0).0, 1);
    assert_eq!(c.server.volume().syncs, 1);
    assert_eq!(
        c.open_directory(file_system::ROOT, b"docs"),
        error_word(Code::PermissionDenied)
    );
    assert_eq!(
        c.call(file_system::Operation::BIND_SYNC, 0, 0, 5).0,
        error_word(Code::PermissionDenied)
    );
    // `UNBIND` takes it back like any grant.
    c.badge = 0;
    assert_eq!(c.call(file_system::Operation::UNBIND, 0, 0, 4).0, 0);
    c.badge = 4;
    assert_eq!(
        c.call(file_system::Operation::SYNC, 0, 0, 0).0,
        error_word(BAD_HANDLE)
    );
}

#[test]
fn a_sync_only_badge_over_a_read_only_volume_is_refused() {
    let mut c = Client::with(Fake::new());
    assert_eq!(c.call(file_system::Operation::BIND_SYNC, 0, 0, 4).0, 0);
    c.badge = 4;
    assert_eq!(
        c.call(file_system::Operation::SYNC, 0, 0, 0).0,
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(c.server.volume().syncs, 0);
}

#[test]
fn binding_refuses_a_file_badge_zero_and_a_badge_past_the_windows() {
    let mut c = Client::with(Fake::writable());
    let file = c
        .named(
            file_system::Operation::OPEN,
            file_system::ROOT,
            b"old",
            rights::READ,
        )
        .0 as u64;
    assert_eq!(
        c.call(file_system::Operation::BIND, file, 0, 2).0,
        error_word(Code::NotADirectory)
    );
    let refused = error_word(Code::PermissionDenied);
    assert_eq!(
        c.call(file_system::Operation::BIND, file_system::ROOT, 0, 0)
            .0,
        refused
    );
    let past = file_system::CLIENT_WINDOWS as u64;
    assert_eq!(
        c.call(file_system::Operation::BIND, file_system::ROOT, 0, past)
            .0,
        refused
    );
    assert_eq!(
        c.call(file_system::Operation::BIND_SYNC, 0, 0, past).0,
        refused
    );
}

/// **One bound client cannot take every handle.** Before the quota a bound badge could open all
/// 255 free handles, and every other client, bound or not, was then answered `EMFILE`. Now a
/// bound badge stops at its share, a refused create leaves the volume unchanged, a close gives
/// the share back, and the other clients still open.
#[test]
fn a_bound_badge_holds_at_most_its_share_of_handles() {
    let (mut c, _) = bound_to_docs(2);
    assert_eq!(
        c.call(file_system::Operation::BIND, file_system::ROOT, 0, 3)
            .0,
        0
    );
    c.badge = 2;
    let open_a = |c: &mut Client| {
        c.named(
            file_system::Operation::OPEN,
            file_system::ROOT,
            b"a.txt",
            rights::READ,
        )
        .0
    };
    let mut held = alloc::vec::Vec::new();
    for _ in 0..MAXIMUM_OPEN_HANDLES_PER_BOUND_BADGE {
        let h = open_a(&mut c);
        assert!(h > 0, "OPEN answered {h}");
        held.push(h as u64);
    }
    let too_many = error_word(TOO_MANY_OPEN_HANDLES);
    assert_eq!(open_a(&mut c), too_many);
    assert_eq!(
        c.named(file_system::Operation::CREATE, file_system::ROOT, b"new", 0)
            .0,
        too_many
    );
    assert!(
        c.server
            .volume()
            .get(3)
            .unwrap()
            .children
            .iter()
            .all(|(name, _)| name != b"new"),
        "a refused create left a name behind"
    );
    c.badge = 3;
    assert!(c.open_directory(file_system::ROOT, b"docs") > 0);
    c.badge = 0;
    assert!(c.open_directory(file_system::ROOT, b"docs") > 0);
    c.badge = 2;
    assert_eq!(c.call(file_system::Operation::CLOSE, held[0], 0, 0).0, 0);
    assert!(open_a(&mut c) > 0);
}
