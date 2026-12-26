//! **A `DeviceFrame` names a run of pages, and every path honors the count**: `MAP_INTO` maps
//! exactly the run, a capability handed over IPC arrives with its count, and `PageFrame::REVOKE` on
//! it takes back the whole window and nothing past it (milestone 811 (the boot services leave the
//! kernel), fork 2). Until a `DeviceFrame` had a count, each path read a one-page frame, so a run
//! that mapped one page or revoked one page would have passed every other test in the tree.
//!
//! The run names fresh RAM pages nothing else aliases, as `ninth_pass_revocation_tests` does: the
//! kernel cannot tell RAM from MMIO by address, and no test reads or writes through the mapping.
//!
//! Name: provisional (lane/811-device-frame-run, 2026-11-28 UTC), for the module, the file and the
//! function. Cross-ISA: `MAP_INTO`, the device sweep and the page-table walk are portable kernel
//! code instantiated at the running architecture's `Format` (DECISIONS §19 (architectural parity is
//! a tenet)).

use core::num::NonZeroU64;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::{Error, address_space, page_frame};

use crate::arch::exceptions::TrapFrame;
use crate::arch::mmu;
use crate::capability_object::{
    Object, Rights, address_space_capability, device_frame_capability, device_frame_run_capability,
    page_frame_run_len,
};
use crate::sched::{
    self, current_capability, inter_process_communication_receive_capability,
    inter_process_communication_send_capability,
};
use crate::system_call::invoke;

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// The run's length, in pages.
const RUN: u64 = 3;
/// Where the test maps the run in the space it builds.
const VA: u64 = 0x40_0000;

/// What the receiver thread saw, written once each and read by the main thread.
static BASE: AtomicU64 = AtomicU64::new(0);
static RECEIVED_BASE: AtomicU64 = AtomicU64::new(0);
static RECEIVED_COUNT: AtomicU64 = AtomicU64::new(0);
static REVOKED: AtomicBool = AtomicBool::new(false);
static RUN_HELD: AtomicBool = AtomicBool::new(true);
static INSIDE_HELD: AtomicBool = AtomicBool::new(true);
static NEIGHBOR_HELD: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);

/// **A three-page `DeviceFrame` maps its three pages and no fourth, travels with its count, and a
/// take-back unmaps all three and deletes every overlapping copy but leaves the page past it.**
///
/// Four contiguous pages: the first three are the run, the fourth its neighbor under a one-page
/// capability of its own. A receiver thread takes a copy of the run over a rendezvous and holds
/// two one-page capabilities besides, one inside the run and one on the neighbor. The main thread
/// maps the run, then the neighbor, into a fresh space and revokes the run through the dispatcher.
///
/// Falsification: replayable `system_tests/falsifications/user.device_frame_run_tests.a_device_frame_run_maps_travels_and_is_revoked_whole.patch`
#[test_case]
fn a_device_frame_run_maps_travels_and_is_revoked_whole() {
    let page = page_tables::PAGE_SIZE;
    let space_region = crate::memory_region::create(16).expect("no space region");
    let name = crate::user::user_address_space_create(space_region).expect("no address space");
    let root = crate::user::user_address_space_root(name).expect("no root");
    let space_slot = sched::grant(address_space_capability(
        name,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the address space");

    let frame_region = crate::memory_region::create(8).expect("no frame region");
    let ep = sched::create_rendezvous_from(frame_region).expect("no rendezvous");
    let base = contiguous_pages(frame_region, RUN + 1);
    let neighbor = base + RUN * page;
    BASE.store(base, Ordering::SeqCst);

    let run = device_frame_run_capability(base, page_frame_run_len(RUN), Rights::ALL);
    let run_slot = sched::grant(run).expect("grant the run");
    spawn_receiver(ep);
    send_the_run(ep, run, base);

    call(space_slot, address_space::MAP_INTO, VA, 0, run_slot).expect("MAP_INTO refused the run");
    assert_maps_exactly_the_run(root, base);
    let neighbor_slot =
        sched::grant(device_frame_capability(neighbor, Rights::ALL)).expect("grant the neighbor");
    call(
        space_slot,
        address_space::MAP_INTO,
        VA + RUN * page,
        0,
        neighbor_slot,
    )
    .expect("MAP_INTO refused the neighbor");

    call(run_slot, page_frame::REVOKE, 0, 0, 0).expect("the run's take-back was refused");
    REVOKED.store(true, Ordering::SeqCst);
    assert_revoked_whole(root, base, run_slot);

    let _ = sched::delete_current_capability(neighbor_slot);
    let _ = sched::delete_current_capability(run_slot);
    let _ = sched::delete_current_capability(space_slot);
    let _ = sched::reclaim_region(space_region);
    crate::memory_region::destroy(frame_region);
}

/// Retypes `pages` pages from `region` and returns the first, asserting they are contiguous.
fn contiguous_pages(region: u64, pages: u64) -> u64 {
    let page = page_tables::PAGE_SIZE;
    let base = crate::memory_region::retype_page(region).expect("retype 0");
    for k in 1..pages {
        let next = crate::memory_region::retype_page(region).expect("retype");
        assert_eq!(
            next.get(),
            base.get() + k * page,
            "the pages must be contiguous"
        );
    }
    base.get()
}

/// The receiver: holds a one-page copy inside the run and one on the neighbor, takes the run over
/// `ep`, and after the take-back records which of the three it still holds.
fn spawn_receiver(ep: u64) {
    sched::spawn(move || {
        let base = BASE.load(Ordering::SeqCst);
        let page = page_tables::PAGE_SIZE;
        let inside = sched::grant(device_frame_capability(base + page, Rights::ALL))
            .expect("grant the one-page copy inside the run");
        let outside = sched::grant(device_frame_capability(base + RUN * page, Rights::ALL))
            .expect("grant the neighbor");
        let [_word, slot, ..] = inter_process_communication_receive_capability(ep);
        if let Ok(c) = current_capability(slot)
            && let Object::DeviceFrame(phys, count) = *c.object()
        {
            RECEIVED_BASE.store(phys, Ordering::SeqCst);
            RECEIVED_COUNT.store(count.get(), Ordering::SeqCst);
        }
        let _ = super::wait_for(|| REVOKED.load(Ordering::SeqCst));
        RUN_HELD.store(current_capability(slot).is_ok(), Ordering::SeqCst);
        INSIDE_HELD.store(current_capability(inside).is_ok(), Ordering::SeqCst);
        NEIGHBOR_HELD.store(current_capability(outside).is_ok(), Ordering::SeqCst);
        DONE.store(true, Ordering::SeqCst);
    })
    .expect("no receiver thread");
}

/// Sends `run` over `ep` and asserts the receiver got the same base and count.
fn send_the_run(ep: u64, run: crate::capability_object::Capability, base: u64) {
    inter_process_communication_send_capability(ep, 0, run, 0);
    assert!(
        super::wait_for(|| RECEIVED_COUNT.load(Ordering::SeqCst) != 0),
        "the receiver never named a DeviceFrame in the slot it was handed",
    );
    assert_eq!(
        (
            RECEIVED_BASE.load(Ordering::SeqCst),
            RECEIVED_COUNT.load(Ordering::SeqCst)
        ),
        (base, RUN),
        "the capability arrived naming a different run than the one sent: IPC dropped the count",
    );
}

/// Each page of the run is mapped device-typed to its own frame, and the pages on either side are not.
fn assert_maps_exactly_the_run(root: PhysicalMemoryAddress, base: u64) {
    let page = page_tables::PAGE_SIZE;
    for k in 0..RUN {
        let mapped = mmu::translate_at(root, VA + k * page);
        assert!(
            matches!(mapped, Some((phys, flags)) if phys == PhysicalMemoryAddress::new(base + k * page) && flags.is_device()),
            "page {k} of the run is not mapped device-typed to its own frame: {mapped:?}",
        );
    }
    assert!(
        mmu::translate_at(root, VA + RUN * page).is_none(),
        "MAP_INTO mapped a page past the run's count",
    );
    assert!(
        mmu::translate_at(root, VA - page).is_none(),
        "MAP_INTO mapped a page before the run",
    );
}

/// After the take-back: the run is unmapped and the neighbor is not, the invoker keeps the run,
/// and the receiver lost its run and the copy inside it but kept the neighbor.
fn assert_revoked_whole(root: PhysicalMemoryAddress, base: u64, run_slot: u64) {
    let page = page_tables::PAGE_SIZE;
    for k in 0..RUN {
        assert!(
            mmu::translate_at(root, VA + k * page).is_none(),
            "page {k} of the run is still mapped after its take-back",
        );
    }
    assert_eq!(
        mmu::translate_at(root, VA + RUN * page).map(|(phys, _)| phys),
        Some(PhysicalMemoryAddress::new(base + RUN * page)),
        "the take-back unmapped the page past the run, which it names no authority over",
    );
    assert!(
        current_capability(run_slot).is_ok_and(
            |c| *c.object() == Object::DeviceFrame(base, NonZeroU64::new(RUN).expect("a run"))
        ),
        "the take-back deleted the invoker's own capability, so the device has no owner",
    );
    assert!(
        super::wait_for(|| DONE.load(Ordering::SeqCst)),
        "the receiver never re-read its table after the take-back",
    );
    assert!(
        !RUN_HELD.load(Ordering::SeqCst),
        "the receiver still holds its copy of the run after the take-back",
    );
    assert!(
        !INSIDE_HELD.load(Ordering::SeqCst),
        "a one-page capability inside the run survived the take-back, so the device has two owners",
    );
    assert!(
        NEIGHBOR_HELD.load(Ordering::SeqCst),
        "the take-back deleted a capability to the page past the run",
    );
}
