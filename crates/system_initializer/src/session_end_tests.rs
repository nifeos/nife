//! **A child session's end frees what its held jobs still hold** (nifeos/nife#4824, proposal step
//! 5, fork 4 A). The endpoint's own steps make no system call, so the sweep a child's reap or
//! release performs runs here whole.
//!
//! Name: provisional, minted 2026-12-18 (UTC) by lane/session-reclaims-arena.

use program_table::spawn_protocol::shell_request_badge;

use crate::image_request::SpawnEndpoint;

extern crate std;
use std::vec;
use std::vec::Vec;

/// A fresh endpoint whose file service is absent: no window is ever bound, so every window the
/// pool hands out comes straight back.
fn endpoint() -> SpawnEndpoint {
    SpawnEndpoint::new(
        7,
        None,
        crate::image_request::Lease {
            console: 9,
            resolver: None,
        },
    )
}

/// **A child's session end frees what its held jobs still hold** (nifeos/nife#4824, J8): the
/// sweep [`forget_holdings`](SpawnEndpoint::forget_holdings) performs at the child's reap or its
/// parent's release releases each label the child held as a reaped job's own label is released, so
/// its file-service window, mounted-tree window, due mark and resolver grant do not stay taken for
/// the rest of the boot. Another holder's resources are untouched.
///
/// Falsification: replayable `crates/system_initializer/falsifications/session_end_tests.a_child_sessions_end_frees_what_its_held_jobs_still_hold.patch`
#[test]
fn a_child_sessions_end_frees_what_its_held_jobs_still_hold() {
    let mut spawn = endpoint();
    assert!(spawn.hold_child(3, (40, 0), false, 0));
    spawn.fill_child(3, 41);
    let child = shell_request_badge(3);
    // The child's job: label 11, held under the child's request badge, with a file-service window
    // and a mounted-tree window of its own.
    assert!(spawn.hold_label(11, child, 901));
    let w = spawn
        .windows
        .take(11)
        .expect("a window for the child's job");
    let d = spawn
        .disk_windows
        .take(11)
        .expect("a mounted-tree window for the child's job");
    // The boot shell's own held job, which must keep everything it holds.
    assert!(spawn.hold_label(9, 0, 900));
    let _w0 = spawn
        .windows
        .take(9)
        .expect("a window for the boot shell's job");
    let _d0 = spawn
        .disk_windows
        .take(9)
        .expect("a mounted-tree window for the boot shell's job");
    // Every other window is held by a filler label, so the only free window in each pool after the
    // sweep is the one the child's job gives back.
    while spawn.windows.take(12).is_some() {}
    while spawn.disk_windows.take(12).is_some() {}
    assert!(spawn.due.expect(11));
    spawn.resolving[0] = Some(11);

    // The sweep a child's reap or its parent's release performs.
    spawn.forget_holdings(3);

    assert!(
        !spawn.holds(child, 11),
        "the ended child's held label is still filed"
    );
    assert!(
        spawn.holds(0, 9),
        "the boot shell's held label was dropped with the child's"
    );
    assert_eq!(
        spawn.windows.take(12),
        Some(w),
        "the child's job's window did not come back"
    );
    assert_eq!(
        spawn.windows.take(13),
        None,
        "the boot shell's window came back with the child's"
    );
    assert_eq!(
        spawn.disk_windows.take(12),
        Some(d),
        "the child's job's mounted-tree window did not come back"
    );
    assert_eq!(
        spawn.disk_windows.take(13),
        None,
        "the boot shell's mounted-tree window came back with the child's"
    );
    assert!(
        !spawn.due.any(),
        "the child's job's reap is still due after its session ended"
    );
    assert!(
        spawn.resolving[0].is_none(),
        "the child's job's resolver grant is still held"
    );
    assert_eq!(
        spawn.retired.iter().flatten().copied().collect::<Vec<_>>(),
        vec![901],
        "the child's job's region was not the only one retired"
    );
}

/// **A cleared reply endpoint leaves no entry** (nifeos/nife#4824, J8): the entry is taken whole,
/// so the slot is returned once and the table is free for the next installer holder.
#[test]
fn a_cleared_reply_endpoint_leaves_no_entry() {
    let mut spawn = endpoint();
    assert!(spawn.hold_reply(11, 77, "jig"));
    assert_eq!(spawn.reply_for(11), Some((77, "jig")));
    assert_eq!(
        spawn.clear_reply(11),
        Some(77),
        "the reply endpoint was not handed back"
    );
    assert!(
        spawn.reply_for(11).is_none(),
        "the cleared reply entry is still filed"
    );
    assert_eq!(
        spawn.clear_reply(11),
        None,
        "a cleared entry was handed back twice"
    );
}
