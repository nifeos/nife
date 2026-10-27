//! **The drop is forever, and the memory that comes home brings no authority with it** (a tenth
//! outsider pass at the confinement claim, claim 23).
//!
//! `authority_tests` boots the real `root_supervisor` and `ninth_pass_authority_tests` replays
//! the mechanism through the dispatcher; the angle here is the *aftermath*. A dropped budget's
//! region can still be filled again by a child's teardown: the split child destroys its own
//! region and the pages return to the parent region the progenitor can no longer name. The
//! attack asks whether anything at all comes back with them: a capability, a working slot number,
//! or a retype that succeeds on returned memory.
//!
//! Name: provisional (this pass's lane, 2026-10-27 UTC), for the module, the file and each
//! function. Cross-ISA: the untyped reclamation and the table are portable kernel code
//! (DECISIONS §19 (architectural parity is a tenet)).
//!
//! Attacks rows: 23

use abi::Error;

use crate::arch::exceptions::TrapFrame;
// The `cap` module and these names still carry their pre-sweep spelling
// (design/naming/capability-spelling-worklist.md renames them when the tree is quiet); aliased here so
// this file spells `capability` out everywhere a reader looks (calef, 2026-10-06).
use crate::cap::{Object, Rights, memory_region_cap_rights as region_capability_rights};
use crate::sched::{
    self, current_cap as current_capability, delete_current_cap as delete_current_capability,
};
use crate::syscall::invoke;

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0, 0, 0]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// **Memory that returns to a dropped budget returns unspendable** (claim 23).
///
/// The progenitor shape: a parent budget, a split child handed to a spawner, the parent's slot
/// deleted, the child's own build still working, and then the child's region destroyed so every
/// page it held goes back to the parent region. The claim is tested at the far end of that: the
/// region is full again and no capability anywhere in the dropper's table names it, so the
/// returned memory is one more thing the progenitor can see the effect of and cannot touch.
///
/// Falsification: unfalsified. Written by the tenth outsider pass's reviewer.
#[test_case]
fn authority_does_not_come_home_with_the_memory_a_child_hands_back() {
    let region = crate::memory_region::create(32).expect("no region");
    let parent = sched::grant(region_capability_rights(region, Rights::ALL))
        .expect("grant the parent budget");

    // The spawner's share: a split child region with the parent's full authority, exactly what
    // `root_supervisor` hands `spawner`.
    let child = call(parent, abi::memory_region::SPLIT, 8, 0, 0).expect("SPLIT refused") as u64;

    // The child still builds (the positive control, before any drop).
    let built = call(child, abi::memory_region::RETYPE, 0, 0, 0)
        .expect("the split child budget could not retype before the drop");
    let _ = delete_current_capability(built as u64);

    // The drop: the progenitor's own construction authority, deleted the way `SYS_CAP_DELETE`
    // deletes it. Afterwards the identical build answers `NoSuchSlot`.
    delete_current_capability(parent).expect("the drop failed");
    assert_eq!(
        call(parent, abi::memory_region::RETYPE, 0, 0, 0),
        Err(Error::NoSuchSlot),
        "the dropped budget retyped after the drop (claim 23)",
    );

    // The child tears its own region down: `DESTROY` returns its pages to the parent region, so
    // the parent region is full again while the dropper holds no capability naming it.
    assert_eq!(
        call(child, abi::memory_region::DESTROY, 0, 0, 0),
        Ok(0),
        "the split child could not destroy its own region",
    );
    let _ = delete_current_capability(child);

    // Nothing in this table names the parent region any more: not the dropped slot, not a slot
    // minted since, not the child's. Scanning every slot is the strongest form the kernel-side
    // table allows; a retype on the remembered slot number is the dispatcher's own answer.
    for slot in 0..crate::cap::CAPABILITY_TABLE_SLOTS as u64 {
        if let Ok(held) = current_capability(slot) {
            assert!(
                held.object != Object::MemoryRegion(region),
                "slot {slot} still names the dropped budget's region after the child handed its \
                 pages back: authority came home with the memory (claim 23)",
            );
        }
    }
    assert_eq!(
        call(parent, abi::memory_region::RETYPE, 0, 0, 0),
        Err(Error::NoSuchSlot),
        "the dropped budget's slot number spent memory that had come home to its region \
         (claim 23)",
    );

    // Teardown: the region itself is whole and reclaimable; only nobody who dropped the budget
    // can say so.
    sched::reclaim_region(region).expect("the region did not come back");
}
