//! **The program that holds two directory capabilities at once** (milestone 154 (a process that
//! holds two directory capabilities)).
//!
//! Cut out of `fs_test_client.rs` unchanged on 2026-10-12 (UTC) by lane
//! maintainer/files-over-1500, for §282 (when a file is split, the parent becomes an index). What
//! another role uses is `pub(crate)` here.
//!
//! Name: provisional (lane maintainer/files-over-1500, 2026-10-12 UTC), for the module and the
//! file.

use file_system_contract::file_system;
use file_system_fixture as fixture;
use grant_plan::navigation::{DirectoryPath, Path, Step};
use user_mode_runtime::{call, exit, send};

use crate::channel::put_page;

/// The two-directory witness (milestone 154, nifeos/record:design/roadmap/0154-multi-directory-namespace.md):
/// holds two `fs_subtree_caretaker`s, slot 0 labeled `a` (the fixture's `sub`) and slot 1 labeled
/// `b` (`other`), per `start_granted_two_dirs` in `kernel/src/user/fs_service/two_dirs.rs`.
///
/// It proves the block's deliverable: `/a/inner` and `/b/secret` (its `/a/x` and `/b/y`) resolve
/// through [`resolve_labeled`] and then open on the named caretaker; `/a/../b` is refused by it
/// before any request is sent; and neither caretaker's tree is reachable
/// through the other's endpoint, asked directly of each (nifeos/record:notes/dir-capability.md).
///
/// The label resolution is this witness's own. The shipped shell presents two grants as one tree
/// with a mount (`grant_plan`'s `MountedTree`); the labeled form, `/a` and `/b` with no common
/// root, exists only here. So the `/a/../b` check holds only [`resolve_labeled`] to its rule. The confinement claim rests on the last two checks, which ask each caretaker for the
/// other's tree over the wire and involve no resolution at all.
pub(crate) fn two_dir() -> ! {
    use file_system_fixture::endpoint_boundary as t;
    use fixture::tree;

    /// Grant A's endpoint: `fs_service::start_granted_two_dirs`' slot 0.
    const FILE_A: u64 = 0;
    /// Grant B's endpoint: slot 1.
    const FILE_B: u64 = 1;
    /// Where this role reports, one slot past the two directory endpoints.
    const REPORT_SLOT: u64 = 2;

    let mut v = 0u64;
    // The labels are this witness's own choice, independent of what the grants are named on
    // disk (`sub`, `other`): a namespace label is assigned by whoever composes the namespace,
    // not by the directory it points at, and using different words for the two makes that plain.
    let labels: [&[u8]; 2] = [b"a", b"b"];

    // `/a/inner`: resolves to grant A, one component deep, and opens through slot 0.
    match resolve_labeled(labels, b"/a/inner") {
        Some((0, working_directory)) if working_directory.depth() == 1 => {
            if dir_open_on(
                FILE_A,
                file_system::ROOT,
                working_directory.component(0).unwrap_or_default(),
            ) >= 0
            {
                v |= t::OPENED_A;
            } else {
                v |= t::GRANTED_ACCESS_FAILED;
            }
        }
        _ => v |= t::GRANTED_ACCESS_FAILED,
    }

    // `/b/secret`: the same claim, through the second grant and slot 1.
    match resolve_labeled(labels, b"/b/secret") {
        Some((1, working_directory)) if working_directory.depth() == 1 => {
            if dir_open_on(
                FILE_B,
                file_system::ROOT,
                working_directory.component(0).unwrap_or_default(),
            ) >= 0
            {
                v |= t::OPENED_B;
            } else {
                v |= t::GRANTED_ACCESS_FAILED;
            }
        }
        _ => v |= t::GRANTED_ACCESS_FAILED,
    }

    // The negative control: a path that ascends out of grant A and into grant B. Resolution
    // itself must refuse it, so nothing below sends a request over it at all.
    if resolve_labeled(labels, b"/a/../b").is_some() {
        v |= t::DOT_DOT_CROSSED_MOUNTS;
    }

    // And from the wire's own side, independent of `resolve_labeled` entirely: grant A's caretaker
    // holds nothing that names grant B's tree, and the reverse. `secret` is real, on the image,
    // and one directory entry away from the caretaker one hop up; a capability to `sub` reaching
    // it would be an escape whether or not any namespace logic tried to stop it.
    if dir_open_on(FILE_A, file_system::ROOT, tree::SECRET.as_bytes()) >= 0 {
        v |= t::REACHED_B_VIA_A;
    }
    if dir_open_on(FILE_B, file_system::ROOT, tree::INNER.as_bytes()) >= 0 {
        v |= t::REACHED_A_VIA_B;
    }

    send(REPORT_SLOT, fixture::VERDICT, v, 0);
    exit();
}

/// `OPEN` a name under a directory handle, over a chosen endpoint slot: [`two_dir`]'s own
/// helper, because every other role in this program talks to exactly one caretaker at slot
/// [`FILE`](crate::channel::FILE) and this is the one role that holds two.
fn dir_open_on(ep: u64, parent: u64, name: &[u8]) -> i64 {
    put_page(name);
    call(
        ep,
        file_system::request(file_system::Operation::OPEN, parent, name.len() as u64)
            .expect("a request the contract packs"),
        0,
    )
    .0 as i64
}

/// **Two directory capabilities, composed under two labels**: which of `labels` an absolute `token`
/// names first, and where inside that grant's own root the rest of it lands.
///
/// A label selects one grant's root by exact match on the first component, and nothing later
/// re-selects, so `..` stops at that grant's root and `/a/../b` is refused. A relative token, `/`
/// alone and a first component that names neither label are refused too: two roots give no reason
/// to prefer either.
///
/// Name: provisional.
fn resolve_labeled(labels: [&[u8]; 2], token: &[u8]) -> Option<(usize, DirectoryPath)> {
    let p = Path::parse(token).ok()?;
    if !p.is_from_root() {
        return None;
    }
    let (Step::Down(first), rest) = p.steps().split_first()? else {
        return None;
    };
    let side = labels.iter().position(|l| l == first)?;
    let mut position = DirectoryPath::root();
    position.apply(rest).ok()?;
    Some((side, position))
}
