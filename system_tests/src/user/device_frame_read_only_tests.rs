//! **A `DeviceFrame` without `WRITE` maps read-only, still device-typed, and nothing upgrades it**
//! (milestone 1181 (the `e1000e` driver waits on a receive interrupt instead of polling)): the
//! shape a driver needs to read a cause register on a page whose other registers reset the device.
//! Until this, `MAP_INTO` refused a `DeviceFrame` without `WRITE`, so a status page was all or
//! nothing.
//!
//! The frame is a fresh RAM page nothing else aliases, as `device_frame_run_tests` uses: the kernel
//! cannot tell RAM from MMIO by address, and a sentinel in RAM shows whether a write landed.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt, for the
//! module, the file and both functions. Cross-ISA: `MAP_INTO`, the page-table walk and the fault
//! record are portable kernel code; the reader is `running_space_tests`' one stub per ISA
//! (DECISIONS §19 (architectural parity is a tenet)).

use core::sync::atomic::Ordering;

use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::{Error, address_space};

use super::running_space_tests::{CODE_VA, READER_STUB, STACK_VA, fault_since, lay_out, wait_for};
use crate::arch::exceptions::{TrapFrame, last_user_fault};
use crate::arch::{UserFault, UserFaultAccess, mmu};
use crate::capability_object::{
    INTERFACE_RIGHTS, Rights, address_space_capability, device_frame_capability,
    thread_control_block_capability,
};
use crate::sched;
use crate::system_call::invoke;

/// `invoke` through the real dispatcher, the way a program's `svc`/`ecall` reaches it.
fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// Where the device page goes, clear of the reader's code and stack.
const VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
    .start()
    .get();
/// What the test writes into the frame first, through the direct map.
const SENTINEL: u64 = 0x1181_0000_5eed_0001;

/// The word at the start of `page`, read through the direct map.
fn word(page: u64) -> u64 {
    // SAFETY: `page` is a frame retyped for this test; the direct map names it.
    unsafe {
        core::ptr::read_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(page)).get() as *const u64
        )
    }
}

/// `mmu::translate_at`'s flags at [`VA`] in `root` are device-typed, read-only and name `page`.
fn assert_read_only_device(root: PhysicalMemoryAddress, page: u64, after: &str) {
    let mapped = mmu::translate_at(root, VA);
    assert!(
        matches!(mapped, Some((phys, flags))
            if phys == PhysicalMemoryAddress::new(page) && flags.is_device() && !flags.is_writable()),
        "{after}, the page is not mapped device-typed and read-only to its frame: {mapped:?}",
    );
}

/// **`READ` alone maps device read-only; `MAP_READ_WRITE` or `MAP_CODE` through it is refused, a
/// frame with neither right is refused, and a `WRITE` capability cannot remap the page writable.**
///
/// The remap is the upgrade a holder of both capabilities would try: `MAP_INTO` at the same address
/// is refused as already mapped, the way a `PageFrame` overlay is, and the page stays read-only.
///
/// Falsification: replayable `system_tests/falsifications/user.device_frame_read_only_tests.a_read_only_device_frame_maps_read_only_and_refuses_more.patch`
#[test_case]
fn a_read_only_device_frame_maps_read_only_and_refuses_more() {
    let region = crate::memory_region::create(16).expect("no region");
    let name = crate::user::user_address_space_create(region).expect("no address space");
    let root = crate::user::user_address_space_root(name).expect("no root");
    let space = sched::grant(address_space_capability(name, INTERFACE_RIGHTS)).expect("grant");
    let page = crate::memory_region::retype_page(region).expect("no frame");
    let reader = sched::grant(device_frame_capability(page.get(), Rights::READ)).expect("grant");
    let neither = sched::grant(device_frame_capability(page.get(), Rights::GRANT)).expect("grant");
    let writer = sched::grant(device_frame_capability(page.get(), Rights::ALL)).expect("grant");

    for (slot, how, what) in [
        (
            reader,
            address_space::MAP_READ_WRITE,
            "MAP_READ_WRITE of a frame without WRITE",
        ),
        (
            reader,
            address_space::MAP_CODE,
            "MAP_CODE of a device frame without WRITE",
        ),
        (
            neither,
            address_space::MAP_READ_ONLY,
            "a device frame with neither READ nor WRITE",
        ),
    ] {
        assert_eq!(
            call(space, address_space::MAP_INTO, VA, how, slot),
            Err(Error::NotPermitted),
            "{what} was not refused",
        );
        assert!(
            mmu::translate_at(root, VA).is_none(),
            "{what} left a mapping"
        );
    }

    call(
        space,
        address_space::MAP_INTO,
        VA,
        address_space::MAP_READ_ONLY,
        reader,
    )
    .expect("MAP_INTO refused a device frame with READ");
    assert_read_only_device(root, page.get(), "after MAP_INTO with READ");
    assert_eq!(
        call(space, address_space::MAP_INTO, VA, 0, writer),
        Err(Error::BadPointer),
        "a WRITE capability remapped the read-only device page in place",
    );
    assert_read_only_device(root, page.get(), "after the refused remap");

    for s in [writer, neither, reader, space] {
        let _ = sched::delete_current_capability(s);
    }
    let _ = sched::reclaim_region(region);
}

/// **A thread that writes through its read-only device page faults on the write, and the frame
/// keeps what it held.** The reader loads the word at [`VA`] and stores it back plus one: the load
/// must succeed and the store must stop as a permission fault at [`VA`], so a mapping that was
/// readable by mistake or missing altogether reads as a failure too.
///
/// Falsification: replayable `system_tests/falsifications/user.device_frame_read_only_tests.a_write_through_a_read_only_device_page_faults.patch`
#[test_case]
fn a_write_through_a_read_only_device_page_faults() {
    let region = crate::memory_region::create(16).expect("no region");
    let name = crate::user::user_address_space_create(region).expect("no address space");
    lay_out(region, name, READER_STUB, false);
    let page = crate::memory_region::retype_page(region).expect("no frame");
    // SAFETY: as `word`; nothing maps the frame yet.
    unsafe { core::ptr::write_volatile(mmu::phys_to_virt(page).get() as *mut u64, SENTINEL) };
    let space = sched::grant(address_space_capability(name, INTERFACE_RIGHTS)).expect("grant");
    let given = sched::grant(address_space_capability(name, Rights::WRITE)).expect("grant");
    let reader = sched::grant(device_frame_capability(page.get(), Rights::READ)).expect("grant");
    call(
        space,
        address_space::MAP_INTO,
        VA,
        address_space::MAP_READ_ONLY,
        reader,
    )
    .expect("MAP_INTO refused a device frame with READ");

    let tid = sched::create_thread_control_block(region).expect("no tcb");
    let tcb = sched::grant(thread_control_block_capability(tid, Rights::ALL)).expect("grant");
    let configure = moho_abi::thread_control_block::CONFIGURE;
    let stack_top = STACK_VA + page_frames::FRAME_BYTES;
    assert!(
        call(tcb, configure, CODE_VA, stack_top, given).is_ok(),
        "premise: CONFIGURE refused the reader's space",
    );
    let faults = crate::arch::exceptions::USER_FAULTS.load(Ordering::Acquire);
    sched::start_thread_control_block(tid, [VA, 0, 0, 0]).expect("start");

    assert!(
        wait_for(2, || !sched::is_thread_present(tid)),
        "the reader kept running: its store through the read-only device page went through, \
         and the frame now holds {:#x}",
        word(page.get()),
    );
    assert_eq!(
        fault_since(faults),
        Some(VA),
        "the reader ended, but not by faulting at VA"
    );
    assert_eq!(
        last_user_fault().map(|(kind, _)| kind),
        Some(UserFault::Permission(UserFaultAccess::Write)),
        "the reader faulted at VA, but not as a refused write to a page it could read",
    );
    assert_eq!(
        word(page.get()),
        SENTINEL,
        "the refused write still changed the frame"
    );

    for s in [tcb, reader, space] {
        let _ = sched::delete_current_capability(s);
    }
    sched::reclaim_region(region).expect("the reader's region did not come back");
}
