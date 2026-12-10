//! A `MemoryRegion::DESTROY` that lands between a `MemoryRegion::RETYPE`'s carve and its grant
//! frees nothing, so no `PageFrame` capability is ever filed over freed pages.
//!
//! `delegation_pause` holds the retyping thread in `memory_region_retype` after the run is carved
//! and before the capability that names it is filed; the test runs the whole of `DESTROY`
//! (`sched::reclaim_region`) there, lets the thread go, and checks what each side got.
//! `memory_region::RunInFlight` is the fix: the region is held from the carve to the grant, as
//! `retype_object_page`'s pin holds it for an object.
//!
//! Name: provisional, for the module and the test.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use moho_abi::Error;

use crate::arch::exceptions::TrapFrame;
use crate::capability_object::Object;
use crate::system_call::invoke;
use crate::{delegation_pause, sched};

/// The run `RETYPE` asks for: more than one page, so the carve is a run and not a single page.
const PAGES: u64 = 4;

fn wait_for(mut cond: impl FnMut() -> bool) -> bool {
    let deadline = crate::arch::timer::now() + 2 * crate::arch::timer::frequency();
    while crate::arch::timer::now() < deadline {
        if cond() {
            return true;
        }
        sched::yield_now();
    }
    cond()
}

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// A system call answer as `x0` carries it: the value, or the error's negative code.
fn encode(answer: Result<i64, Error>) -> u64 {
    answer.unwrap_or_else(|e| e as i64) as u64
}

/// A `MemoryRegion::DESTROY` inside a `MemoryRegion::RETYPE` of that region refuses, and the
/// `PageFrame` the retype files is over pages the region still owns. Once the retype has returned,
/// `DESTROY` succeeds and takes the frame capability with it.
///
/// Falsification: replayable `system_tests/falsifications/user.retype_window_tests.a_destroy_inside_a_retype_leaves_no_frame_over_freed_pages.patch`
#[test_case]
fn a_destroy_inside_a_retype_leaves_no_frame_over_freed_pages() {
    static ANSWER: AtomicU64 = AtomicU64::new(0);
    static FRAME_PHYS: AtomicU64 = AtomicU64::new(u64::MAX);
    static RETURNED: AtomicBool = AtomicBool::new(false);
    static CHECK_AFTER_DESTROY: AtomicBool = AtomicBool::new(false);
    static FRAME_SURVIVED: AtomicBool = AtomicBool::new(true);
    static CHECKED: AtomicBool = AtomicBool::new(false);
    for flag in [&RETURNED, &CHECK_AFTER_DESTROY, &CHECKED] {
        flag.store(false, Ordering::SeqCst);
    }
    FRAME_SURVIVED.store(true, Ordering::SeqCst);
    FRAME_PHYS.store(u64::MAX, Ordering::SeqCst);

    let region = crate::memory_region::create(PAGES).expect("no region");
    let (base, size) = crate::memory_region::region_bounds(region).expect("a fresh region");

    delegation_pause::disarm();
    let retyper = sched::spawn(move || {
        let region_slot = sched::grant(crate::capability_object::memory_region_capability(region))
            .expect("grant the region");
        delegation_pause::arm(sched::current());
        let answer = call(region_slot, moho_abi::memory_region::RETYPE, PAGES, 0, 0);
        ANSWER.store(encode(answer), Ordering::SeqCst);
        if let Ok(slot) = answer
            && let Ok(c) = sched::current_capability(slot as u64)
            && let Object::PageFrame(phys, _) = *c.object()
        {
            FRAME_PHYS.store(phys, Ordering::SeqCst);
        }
        RETURNED.store(true, Ordering::SeqCst);
        // Wait for the test's own `DESTROY`, then say whether the frame still resolves.
        while !CHECK_AFTER_DESTROY.load(Ordering::SeqCst) {
            sched::yield_now();
        }
        let survived = answer.is_ok_and(|slot| {
            sched::current_capability(slot as u64)
                .is_ok_and(|c| matches!(*c.object(), Object::PageFrame(..)))
        });
        FRAME_SURVIVED.store(survived, Ordering::SeqCst);
        CHECKED.store(true, Ordering::SeqCst);
        let _ = sched::delete_current_capability(region_slot);
    })
    .expect("no retyping thread");

    assert!(
        wait_for(delegation_pause::is_parked),
        "the retyping thread never reached the seam, so no DESTROY landed inside its RETYPE",
    );
    // What `MemoryRegion::DESTROY` runs (`system_call::memory_region::memory_region_destroy`).
    let destroyed = sched::reclaim_region(region);
    let refusal = sched::last_reclaim_refusal();
    let alive_in_window = crate::memory_region::region_bounds(region).is_some();
    delegation_pause::release();
    assert!(
        wait_for(|| RETURNED.load(Ordering::SeqCst)),
        "the retyping thread never returned after the seam released it",
    );

    let frame = FRAME_PHYS.load(Ordering::SeqCst);
    assert!(
        destroyed.is_err() || frame == u64::MAX,
        "RETYPE filed a PageFrame at {frame:#x} over a region DESTROY had already freed \
         (DESTROY answered {destroyed:?} inside the RETYPE)",
    );
    assert!(
        matches!(refusal, Some(sched::ReclaimRefusal::RunInFlight)),
        "DESTROY inside the RETYPE refused for another reason ({refusal:?})",
    );
    assert!(alive_in_window, "a refused DESTROY removed the region");
    assert!(
        (base..base + size).contains(&frame),
        "RETYPE answered {} and filed no PageFrame inside the region",
        ANSWER.load(Ordering::SeqCst) as i64,
    );

    // The hold ended with the grant, so DESTROY now succeeds and takes the frame with it.
    assert_eq!(
        sched::reclaim_region(region),
        Ok(()),
        "DESTROY after the RETYPE returned still refused ({:?})",
        sched::last_reclaim_refusal(),
    );
    CHECK_AFTER_DESTROY.store(true, Ordering::SeqCst);
    assert!(
        wait_for(|| CHECKED.load(Ordering::SeqCst)),
        "the retyping thread never checked its frame",
    );
    assert!(
        !FRAME_SURVIVED.load(Ordering::SeqCst),
        "the PageFrame RETYPE filed still resolved after DESTROY freed its pages",
    );
    assert!(
        wait_for(|| !sched::is_thread_present(retyper)),
        "the retyping thread was never reaped"
    );
}
