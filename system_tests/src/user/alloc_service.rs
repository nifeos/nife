use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{Rights, memory_region_capability, rendezvous_capability};
use crate::sched::RendezvousId;

/// The demo caps its own heap at 64 pages; the budget must also cover the program's page
/// tables and the heap's, so 96 pages is comfortable without being unbounded.
pub const BUDGET_PAGES: u64 = 96;

/// `load` maps one stack page, which suits the hand-sized programs; `alloc` collections
/// (`BTreeMap` nodes, the fmt machinery behind `assert!`) burn more than 4 KiB of stack, so
/// map three more pages below it. The demo found this the honest way: a data abort at
/// 0x4ffff8, one word below the mapped page.
const EXTRA_STACK_PAGES: u64 = 3;

/// `endpoints` is a region the caller owns and reclaims once it has the verdict; the report
/// endpoint is carved from it.
pub fn start(image: &'static [u8], endpoints: u64) -> RendezvousId {
    let budget =
        crate::memory_region::create(BUDGET_PAGES).expect("no untyped for allocator_exerciser");
    let report =
        crate::sched::create_rendezvous_from(endpoints).expect("no allocator_exerciser report");

    let mut stack = [Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_data(),
    }; EXTRA_STACK_PAGES as usize];
    for (k, m) in stack.iter_mut().enumerate() {
        // Zeroed so the new process starts clean.
        let phys = crate::memory::alloc_zeroed()
            .expect("no frame for allocator_exerciser stack")
            .physical_address()
            .get();
        m.va = USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES;
        m.phys = PhysicalMemoryAddress::new(phys);
    }

    crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    memory_region_capability(budget), // slot 0: the heap's budget
                    rendezvous_capability(report, Rights::WRITE), // slot 1: report the verdict
                ],
                maps: &stack,
                windows: &[],
            },
        )
    })
    .expect("could not spawn allocator_exerciser");

    report
}
