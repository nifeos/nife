//! When the server commits: a change starts a [`COMMIT_INTERVAL_NANOSECONDS`] deadline, the
//! deadline commits, `SYNC` commits at once and clears it, and an idle server has none; and
//! [`crate::Server::handle_and_commit`] commits each change before its reply.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/190-ext4-timed-commit.

use file_system_contract::directory::{self, rights};
use file_system_contract::file_system;

use crate::tests::{Client, Fake, error_word};
use crate::{BAD_HANDLE, COMMIT_INTERVAL_NANOSECONDS, INPUT_OUTPUT_ERROR};

const ROOT: u64 = file_system::ROOT;

/// One second, in the clock's nanoseconds.
const SECOND: u64 = 1_000_000_000;

/// A writable server whose clock reads `now`.
fn writable_at(now: u64) -> Client {
    let mut c = Client::with(Fake::writable());
    c.now = now;
    c
}

/// A new file under the root, created at the client's clock: its handle.
fn create(c: &mut Client, name: &[u8]) -> u64 {
    let h = c.named(file_system::Operation::CREATE, ROOT, name, 0).0;
    assert!(h > 0, "CREATE answered {h}");
    h as u64
}

/// `WRITE` of `data` at offset 0 through `handle`.
fn write(c: &mut Client, handle: u64, data: &[u8]) -> i64 {
    c.window[..data.len()].copy_from_slice(data);
    c.call(file_system::Operation::WRITE, handle, data.len() as u64, 0)
        .0
}

#[test]
fn a_write_and_then_five_idle_seconds_is_committed() {
    let start = 100 * SECOND;
    let mut c = writable_at(start);
    let h = create(&mut c, b"log");
    assert_eq!(write(&mut c, h, b"entry"), 5);
    let deadline = start + COMMIT_INTERVAL_NANOSECONDS;
    assert_eq!(COMMIT_INTERVAL_NANOSECONDS, 5 * SECOND);
    assert_eq!(c.server.commit_deadline(), Some(deadline));
    // A nanosecond early, nothing is committed.
    assert_eq!(c.server.commit_if_due(deadline - 1), Ok(false));
    assert_eq!(c.server.volume().syncs, 0);
    // At the deadline, the work is committed once and nothing is left uncommitted.
    assert_eq!(c.server.commit_if_due(deadline), Ok(true));
    assert_eq!(c.server.volume().syncs, 1);
    assert_eq!(c.server.commit_deadline(), None);
    // A late or repeated firing commits nothing more.
    assert_eq!(c.server.commit_if_due(deadline + 60 * SECOND), Ok(false));
    assert_eq!(c.server.volume().syncs, 1);
}

#[test]
fn an_idle_server_arms_no_timer() {
    let mut c = writable_at(7 * SECOND);
    assert_eq!(c.server.commit_deadline(), None);
    // Reads change nothing.
    let file = c
        .named(
            file_system::Operation::OPEN,
            ROOT,
            b"docs/a.txt",
            rights::READ,
        )
        .0;
    assert!(file > 0);
    assert!(c.call(file_system::Operation::READ, file as u64, 4096, 0).0 > 0);
    assert!(c.call(file_system::Operation::READDIR, ROOT, 4096, 0).0 > 0);
    assert!(c.call(file_system::Operation::FSTAT, file as u64, 0, 0).0 > 0);
    assert_eq!(
        c.call(file_system::Operation::CLOSE, file as u64, 0, 0).0,
        0
    );
    // Nor do mutating verbs refused before they reach the volume.
    assert_eq!(write(&mut c, 999, b"x"), error_word(BAD_HANDLE));
    let reader = c
        .call(
            file_system::Operation::NARROW,
            ROOT,
            0,
            rights::ENUMERATE | rights::READ,
        )
        .0;
    assert!(reader > 0);
    assert_eq!(
        c.named(file_system::Operation::CREATE, reader as u64, b"new", 0)
            .0,
        error_word(directory::EROFS)
    );
    assert_eq!(
        c.named(file_system::Operation::UNLINK, ROOT, b"missing", 0)
            .0,
        error_word(crate::NO_SUCH_ENTRY)
    );
    assert_eq!(c.server.commit_deadline(), None);
    // However late the clock, there is nothing to commit and the volume is not asked.
    assert_eq!(c.server.commit_if_due(u64::MAX), Ok(false));
    assert_eq!(c.server.volume().syncs, 0);

    // A read-only server refuses every write before the volume and never has a deadline.
    let mut r = Client::with(Fake::new());
    assert_eq!(
        r.named(file_system::Operation::CREATE, ROOT, b"new", 0).0,
        error_word(directory::EROFS)
    );
    assert_eq!(r.server.commit_deadline(), None);
}

#[test]
fn sync_still_commits_at_once_and_clears_the_deadline() {
    let mut c = writable_at(SECOND);
    let h = create(&mut c, b"segment");
    assert_eq!(write(&mut c, h, b"data"), 4);
    assert!(c.server.commit_deadline().is_some());
    // One second later, well short of the deadline, SYNC commits on the spot.
    c.now = 2 * SECOND;
    assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 1);
    assert_eq!(c.server.volume().syncs, 1);
    // Nothing is uncommitted, so the loop cancels its timer and the old deadline commits nothing.
    assert_eq!(c.server.commit_deadline(), None);
    assert_eq!(
        c.server.commit_if_due(SECOND + COMMIT_INTERVAL_NANOSECONDS),
        Ok(false)
    );
    assert_eq!(c.server.volume().syncs, 1);
    // A SYNC with nothing uncommitted still flushes, and starts no clock.
    assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 2);
    assert_eq!(c.server.commit_deadline(), None);
}

#[test]
fn the_deadline_is_the_oldest_changes() {
    let mut c = writable_at(10 * SECOND);
    let h = create(&mut c, b"a");
    let deadline = 10 * SECOND + COMMIT_INTERVAL_NANOSECONDS;
    // Changes that follow within the interval keep the first one's deadline.
    for later in [11, 13, 14] {
        c.now = later * SECOND;
        assert_eq!(write(&mut c, h, b"more"), 4);
        assert_eq!(c.server.commit_deadline(), Some(deadline));
    }
    assert_eq!(c.server.commit_if_due(deadline), Ok(true));
    // The first change after that commit starts a new interval from its own time.
    c.now = 20 * SECOND;
    assert_eq!(write(&mut c, h, b"again"), 5);
    assert_eq!(
        c.server.commit_deadline(),
        Some(20 * SECOND + COMMIT_INTERVAL_NANOSECONDS)
    );
}

#[test]
fn a_close_that_releases_a_file_starts_the_clock() {
    let mut c = writable_at(0);
    let h = c
        .named(
            file_system::Operation::OPEN,
            ROOT,
            b"docs/a.txt",
            rights::READ,
        )
        .0;
    assert!(h > 0);
    let docs = c.open_directory(ROOT, b"docs") as u64;
    assert_eq!(
        c.named(file_system::Operation::UNLINK, docs, b"a.txt", 0).0,
        0
    );
    assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 1);
    assert_eq!(c.server.commit_deadline(), None);
    // CLOSE is not a mutating verb, but closing the last handle reclaims the file on the volume.
    c.now = 3 * SECOND;
    assert_eq!(c.call(file_system::Operation::CLOSE, h as u64, 0, 0).0, 0);
    assert_eq!(c.server.volume().released, [4]);
    assert_eq!(
        c.server.commit_deadline(),
        Some(3 * SECOND + COMMIT_INTERVAL_NANOSECONDS)
    );
}

#[test]
fn a_refused_change_starts_the_clock() {
    let mut c = writable_at(SECOND);
    let h = create(&mut c, b"big");
    assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 1);
    // The volume refuses this TRUNCATE; a refusal part of the way through could leave a change.
    c.now = 2 * SECOND;
    assert_eq!(
        c.call(file_system::Operation::TRUNCATE, h, 0, 1 << 30).0,
        error_word(crate::FILE_TOO_LARGE)
    );
    assert_eq!(
        c.server.commit_deadline(),
        Some(2 * SECOND + COMMIT_INTERVAL_NANOSECONDS)
    );
}

#[test]
fn a_failed_commit_keeps_the_work_and_waits_a_whole_interval() {
    let mut c = writable_at(0);
    let h = create(&mut c, b"f");
    assert_eq!(write(&mut c, h, b"x"), 1);
    c.server.volume_mut().sync_error = Some(INPUT_OUTPUT_ERROR);
    let first = COMMIT_INTERVAL_NANOSECONDS;
    let late = first + 2 * SECOND;
    assert_eq!(c.server.commit_if_due(late), Err(INPUT_OUTPUT_ERROR));
    assert_eq!(
        c.server.commit_deadline(),
        Some(late + COMMIT_INTERVAL_NANOSECONDS)
    );
    c.server.volume_mut().sync_error = None;
    assert_eq!(c.server.commit_if_due(late + 1), Ok(false));
    assert_eq!(
        c.server.commit_if_due(late + COMMIT_INTERVAL_NANOSECONDS),
        Ok(true)
    );
    assert_eq!(c.server.volume().syncs, 1);
    assert_eq!(c.server.commit_deadline(), None);
}

/// [`crate::Server::handle_and_commit`] for `operation`, as [`Client::call`] sends it.
fn committed(c: &mut Client, operation: file_system::Operation, handle: u64, len: u64) -> i64 {
    let w0 = file_system::request(operation, handle, len).expect("a request the contract packs");
    c.server
        .handle_and_commit(c.now, c.badge, w0, 0, &mut c.window)
        .0
}

#[test]
fn a_committed_write_is_in_the_journal_before_its_reply() {
    let mut c = writable_at(SECOND);
    c.window[..3].copy_from_slice(b"new");
    let h = committed(&mut c, file_system::Operation::CREATE, ROOT, 3);
    assert!(h > 0, "CREATE answered {h}");
    assert_eq!(c.server.volume().syncs, 1);
    assert_eq!(c.server.commit_deadline(), None);
    c.window[..5].copy_from_slice(b"entry");
    assert_eq!(
        committed(&mut c, file_system::Operation::WRITE, h as u64, 5),
        5
    );
    assert_eq!(c.server.volume().syncs, 2);
    assert_eq!(c.server.commit_deadline(), None);
    // A read changes nothing and commits nothing.
    assert!(committed(&mut c, file_system::Operation::READDIR, ROOT, 4096) > 0);
    assert_eq!(c.server.volume().syncs, 2);
}

#[test]
fn a_refused_commit_answers_the_error_and_keeps_the_work() {
    let mut c = writable_at(SECOND);
    let h = create(&mut c, b"f");
    assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 1);
    c.server.volume_mut().sync_error = Some(INPUT_OUTPUT_ERROR);
    c.window[..1].copy_from_slice(b"x");
    assert_eq!(
        committed(&mut c, file_system::Operation::WRITE, h, 1),
        error_word(INPUT_OUTPUT_ERROR)
    );
    assert_eq!(
        c.server.commit_deadline(),
        Some(SECOND + COMMIT_INTERVAL_NANOSECONDS)
    );
}

#[test]
fn a_request_that_changes_nothing_after_a_refused_commit_gets_its_own_answer() {
    let mut c = writable_at(SECOND);
    let h = create(&mut c, b"f");
    assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 1);
    c.server.volume_mut().sync_error = Some(INPUT_OUTPUT_ERROR);
    c.window[..1].copy_from_slice(b"x");
    assert_eq!(
        committed(&mut c, file_system::Operation::WRITE, h, 1),
        error_word(INPUT_OUTPUT_ERROR)
    );
    // The volume still refuses to commit, and a read neither tries nor carries that refusal.
    assert!(committed(&mut c, file_system::Operation::READDIR, ROOT, 4096) > 0);
    assert_eq!(
        c.server.commit_deadline(),
        Some(SECOND + COMMIT_INTERVAL_NANOSECONDS)
    );
}

#[test]
fn a_refused_commit_answers_an_error_number_outside_the_contract_range_as_input_output_error() {
    for (raised, answered) in [
        (crate::NO_SUCH_ENTRY, crate::NO_SUCH_ENTRY),
        (
            file_system_contract::error::MAXIMUM_ERRNO,
            file_system_contract::error::MAXIMUM_ERRNO,
        ),
        (0, INPUT_OUTPUT_ERROR),
        (-1, INPUT_OUTPUT_ERROR),
        (
            file_system_contract::error::MAXIMUM_ERRNO + 1,
            INPUT_OUTPUT_ERROR,
        ),
        (crate::ErrorNumber::MAX, INPUT_OUTPUT_ERROR),
    ] {
        let mut c = writable_at(SECOND);
        let h = create(&mut c, b"f");
        assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 1);
        c.server.volume_mut().sync_error = Some(raised);
        c.window[..1].copy_from_slice(b"x");
        assert_eq!(
            committed(&mut c, file_system::Operation::WRITE, h, 1),
            error_word(answered),
            "a commit refused with {raised}"
        );
    }
}
