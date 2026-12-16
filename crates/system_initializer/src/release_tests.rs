//! **A release of a held label, from the badge that holds it** (nifeos/nife#4883,
//! nifeos/nife#4884). The endpoint's own steps make no system call, so the whole release path
//! runs here with a function standing in for the kernel's answer about the job's region.
//!
//! Name: provisional, minted 2026-12-16 (UTC) by lane/4884-release-believed.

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

/// **The endpoint's tables stay inside the stack frame they live in** (nifeos/nife#4884): the
/// endpoint is a field of the spawn service, which is a local of `spawn_service`, so every table
/// it holds is spent out of the progenitor's stack on every request. This lane's region word per
/// held label and its `retired` table grew that frame by 2048 bytes, which took the measured peak
/// past the stack gauge's 8 KiB floor on aarch64 (`script/swish-check`, after
/// `jig install ./seeker.nifepkg`) and moved `PROGENITOR_STACK_PAGES` to fifteen. This is the host
/// half of that measurement: a lane that adds a table here finds it out at `cargo test` rather
/// than in a boot, and the number to compare against is the peak the gauge prints.
///
/// The bound is what the endpoint measures at the fifteen pages this lane asked for; it is a
/// ratchet, not a target. Before this lane the same measurement was 3600 bytes.
#[test]
fn the_endpoints_tables_fit_the_stack_the_peak_was_measured_on() {
    let bytes = core::mem::size_of::<SpawnEndpoint>();
    assert_eq!(bytes, 5_528, "the endpoint's frame moved");
}

/// Every window the pool still has free; each is taken as it is seen, so a test that wants to
/// look twice asks once.
fn free_windows(spawn: &mut SpawnEndpoint) -> Vec<u64> {
    let mut out = Vec::new();
    let mut label = 1_000;
    while let Some(w) = spawn.windows.take(label) {
        out.push(w);
        label += 1;
    }
    out
}

/// **A holder's release is believed once the job's region is back** (nifeos/nife#4884): the
/// kernel no longer resolves the region the endpoint kept, so the job's file-service window comes
/// free and its label stops being held, as at a reap.
#[test]
fn a_release_after_the_region_is_back_frees_the_job() {
    let mut spawn = endpoint();
    // The job's region was reclaimed, which is what its shell's release follows.
    spawn.is_region_gone = |_| true;
    assert!(spawn.hold_label(4, 0, 40));
    let w = spawn.windows.take(4).expect("a window");

    assert!(
        spawn.release_from(0, 4),
        "the holder's release of a gone job was refused"
    );
    assert!(!spawn.holds(0, 4));
    assert!(
        free_windows(&mut spawn).contains(&w),
        "the released job's window did not come back"
    );
    assert_eq!(
        spawn.retired.iter().flatten().copied().collect::<Vec<_>>(),
        vec![40],
        "the region the release finished with is freed by the sweep"
    );
}

/// **A release of a live job's label frees nothing** (nifeos/nife#4884): the kernel still
/// resolves the job's region, so its holder's word is no proof the job ended, and its window
/// stays taken for the job that holds it.
///
/// Falsification: replayable `crates/system_initializer/falsifications/release_tests.a_release_of_a_live_jobs_label_frees_nothing.patch`
#[test]
fn a_release_of_a_live_jobs_label_frees_nothing() {
    let mut spawn = endpoint();
    // The job still runs: the endpoint kept its region, and the kernel still resolves it.
    spawn.is_region_gone = |_| false;
    assert!(spawn.hold_label(4, 0, 40));
    let w = spawn.windows.take(4).expect("a window");

    assert!(
        !spawn.release_from(0, 4),
        "a live job's own holder freed its window"
    );
    assert!(spawn.holds(0, 4), "the live job's label stopped being held");
    assert!(
        !free_windows(&mut spawn).contains(&w),
        "the live job's window was handed to the next job"
    );
    assert!(spawn.retired.iter().all(Option::is_none));
}

/// **A holder that sends the same release twice frees the job once** (nifeos/nife#4884): the
/// first release retires the label and its region, and the second finds neither, so it frees
/// nothing and the window comes back exactly once.
#[test]
fn a_release_sent_twice_frees_the_job_once() {
    let mut spawn = endpoint();
    spawn.is_region_gone = |_| true;
    assert!(spawn.hold_label(4, 0, 40));
    let w = spawn.windows.take(4).expect("a window");

    assert!(spawn.release_from(0, 4));
    assert!(
        !spawn.release_from(0, 4),
        "the holder's second release was believed"
    );
    assert!(!spawn.holds(0, 4));
    assert_eq!(
        free_windows(&mut spawn).iter().filter(|&&x| x == w).count(),
        1,
        "the window came back more than once"
    );
    assert_eq!(
        spawn.retired.iter().flatten().copied().collect::<Vec<_>>(),
        vec![40],
        "the second release retired the region again"
    );
}
