//! **A thread enters user mode only inside the user half.** `CONFIGURE` refuses an entry address or
//! a user stack pointer outside it, by both ways in, on all three architectures (§19 (architectural
//! parity is a tenet)). On `x86_64` two more things stand behind that refusal, because there a
//! return to ring 3 at a non-canonical RIP faults in ring 0 holding the user's GS base and takes
//! the whole kernel down: `isr_restore` refuses such a return and kills the thread, and the top
//! page of the user half is never mapped, so no ring-3 instruction ends at the canonical edge.
//!
//! QEMU's TCG does not fault the way the silicon does: it completes the `iretq` and faults in ring
//! 3, so a thread with a bad RIP dies there with or without the exit-side check. The check's own
//! counter, `arch::exceptions::REFUSED_USER_RETURNS`, is what tells the two apart under TCG.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/x86-noncanonical-user-rip, for the module
//! and the file.

use moho_abi::Error;

use super::process_tests::{SPINNER, STACK_VA, call, create_process, lay_out};
#[cfg(target_arch = "x86_64")]
use super::*;
use crate::capability_object::{Object, Rights};
use crate::sched;

const CODE_VA: u64 = moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get();

/// The first address past the running architecture's user half: bit 48 on aarch64, bit 47 on
/// `x86_64` (the first non-canonical address), bit 38 on Sv39.
const SPLIT: u64 = 1 << <crate::arch::mmu::Format as page_tables::PageFormat>::SPLIT_SHIFT;

/// **`CONFIGURE` refuses an entry or a stack pointer outside the user half with `BadPointer`, by
/// both ways in, and changes nothing**: through an address space (whose capability is not consumed
/// by a refusal) and through a process (which the embryo does not join). Each bad address is tried
/// as the entry and as the stack pointer: the first address past the half, the top bit alone (a
/// non-canonical address on every architecture) and the kernel half's base. A good `CONFIGURE`
/// succeeds afterwards on each embryo, so the refusals left nothing behind.
///
/// On `x86_64` the first address past the half was the proof of concept's: a thread entered at
/// `0x0000_8000_0000_0000` took the kernel down on KVM with a double fault.
///
/// Falsification: replayable `system_tests/falsifications/user.user_half_entry_tests.configure_refuses_an_entry_or_stack_outside_the_user_half.patch`
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/x86-noncanonical-user-rip.
#[test_case]
fn configure_refuses_an_entry_or_stack_outside_the_user_half() {
    let region = crate::memory_region::create(32).expect("no region");
    let good_stack = STACK_VA + page_frames::FRAME_BYTES;
    let configure = |tcb, entry, stack, through| {
        call(
            tcb,
            moho_abi::thread_control_block::CONFIGURE,
            entry,
            stack,
            through,
        )
    };
    let tcb_of = |tid| {
        sched::grant(crate::capability_object::thread_control_block_capability(
            tid,
            Rights::ALL,
        ))
        .expect("grant")
    };
    let bad = [SPLIT, 1 << 63, crate::arch::mmu::KERNEL_VA_BASE];

    // Through an address space.
    let (space, _) = lay_out(region, &[SPINNER]);
    let given = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::WRITE,
    ))
    .expect("grant");
    let a = sched::create_thread_control_block(region).expect("no tcb");
    let a_tcb = tcb_of(a);
    for address in bad {
        assert_eq!(
            configure(a_tcb, address, good_stack, given),
            Err(Error::BadPointer),
            "CONFIGURE through an address space took the entry {address:#x}",
        );
        assert_eq!(
            configure(a_tcb, CODE_VA, address, given),
            Err(Error::BadPointer),
            "CONFIGURE through an address space took the stack pointer {address:#x}",
        );
    }
    assert!(
        matches!(
            sched::current_capability(given).map(|c| *c.object()),
            Ok(Object::AddressSpace(_))
        ),
        "a refused CONFIGURE consumed the address-space capability",
    );
    assert_eq!(
        configure(a_tcb, CODE_VA, good_stack, given),
        Ok(moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS.get() as i64),
        "a refused CONFIGURE left the embryo unable to be configured",
    );

    // Through a process.
    let (other_space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, other_space);
    let b = sched::create_thread_control_block(region).expect("no tcb");
    let b_tcb = tcb_of(b);
    for address in bad {
        assert_eq!(
            configure(b_tcb, address, good_stack, process),
            Err(Error::BadPointer),
            "CONFIGURE through a process joined a thread at the entry {address:#x}",
        );
        assert_eq!(
            configure(b_tcb, CODE_VA, address, process),
            Err(Error::BadPointer),
            "CONFIGURE through a process joined a thread with the stack pointer {address:#x}",
        );
    }
    assert!(
        configure(b_tcb, CODE_VA, good_stack, process).is_ok(),
        "a refused join left the embryo unable to join",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, given, a_tcb, b_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
}

/// **A return to ring 3 at a RIP outside the user half kills the thread, and the kernel goes on.**
/// The embryo is configured at a good entry, which then is overwritten with the first
/// non-canonical address through a test-only hook, since `CONFIGURE` refuses it now: the first
/// entry to ring 3 is the one return a test can aim, and it ends in the same `isr_restore` as
/// every trap's and every `system_call`'s.
///
/// Under TCG the thread would die without the check too, in ring 3; the refusal counter rising is
/// what shows that `isr_restore` refused the return before it reached the `iretq`. On KVM without
/// the check this test does not fail; the machine double-faults.
///
/// Falsification: replayable `system_tests/falsifications/user.user_half_entry_tests.a_return_to_ring_three_outside_the_user_half_kills_only_the_thread.patch`
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/x86-noncanonical-user-rip.
#[cfg(target_arch = "x86_64")]
#[test_case]
fn a_return_to_ring_three_outside_the_user_half_kills_only_the_thread() {
    use core::sync::atomic::Ordering;

    use super::process_tests::wait_for;
    use crate::arch::exceptions::REFUSED_USER_RETURNS;

    let region = crate::memory_region::create(16).expect("no region");
    let (space, _) = lay_out(region, &[SPINNER]);
    let given = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::WRITE,
    ))
    .expect("grant");
    let tid = sched::create_thread_control_block(region).expect("no tcb");
    let tcb = sched::grant(crate::capability_object::thread_control_block_capability(
        tid,
        Rights::ALL,
    ))
    .expect("grant");
    assert!(
        call(
            tcb,
            moho_abi::thread_control_block::CONFIGURE,
            CODE_VA,
            STACK_VA + page_frames::FRAME_BYTES,
            given,
        )
        .is_ok(),
        "premise: a good CONFIGURE",
    );
    assert!(
        sched::overwrite_embryo_entry(tid, SPLIT).is_some(),
        "premise: the embryo's entry could not be overwritten",
    );

    let refused = REFUSED_USER_RETURNS.load(Ordering::Relaxed);
    sched::start_thread_control_block(tid, [0; 4]).expect("START refused");
    assert!(
        wait_for(5, || REFUSED_USER_RETURNS.load(Ordering::Relaxed) > refused),
        "isr_restore did not refuse a return to ring 3 at {SPLIT:#x} (under TCG the thread dies in \
         ring 3 anyway; on the silicon the kernel double-faults)",
    );
    assert!(
        wait_for(5, || !sched::is_thread_present(tid)),
        "a thread whose return to ring 3 was refused was never reaped",
    );

    for slot in [tcb, given] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
}

/// **The top page of the `x86_64` user half is never mapped**, through `MAP_INTO` or through the
/// kernel's own mapping path, and the page below it is. An instruction in that page could end at
/// the canonical edge: a `syscall` in its last two bytes saves a non-canonical return address, and
/// an NMI taken after its last instruction pushes one, and the NMI's return on its own stack has
/// no exit-side check behind it.
///
/// Falsification: attested 2026-12-08. The defect was `Ia32e` mapping the whole low half, so a
/// program could place code in the last page below the canonical edge and a `syscall` in its last
/// two bytes handed the kernel a non-canonical return address. `MAP_INTO` then mapped the top page
/// and answered `Ok(0)` instead of refusing it. The defect lives in the `page_tables` repository
/// now, so no patch here can replay it.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/x86-noncanonical-user-rip.
#[cfg(target_arch = "x86_64")]
#[test_case]
fn the_top_page_of_the_user_half_is_never_mapped() {
    use moho_abi::address_space;

    let top = SPLIT - page_tables::PAGE_SIZE;
    let below = top - page_tables::PAGE_SIZE;

    let frame_region = crate::memory_region::create(8).expect("no frame region");
    let budget = sched::grant(crate::capability_object::memory_region_capability_rights(
        frame_region,
        Rights::WRITE,
    ))
    .expect("grant the frame budget");
    let frame =
        call(budget, moho_abi::memory_region::RETYPE, 0, 0, 0).expect("no one-page frame") as u64;
    let space_region = crate::memory_region::create(8).expect("no space region");
    let space_name = user_address_space_create(space_region).expect("no space");
    let space = sched::grant(crate::capability_object::address_space_capability(
        space_name,
        Rights::WRITE,
    ))
    .expect("grant the space capability");

    assert_eq!(
        call(
            space,
            address_space::MAP_INTO,
            top,
            address_space::MAP_READ_WRITE,
            frame
        ),
        Err(Error::BadPointer),
        "MAP_INTO mapped the top page of the x86_64 user half",
    );
    let kernel_page = crate::memory_region::retype_page(space_region).expect("no frame");
    assert_eq!(
        user_address_space_map(
            space_name,
            top,
            memory_address_kinds::PhysicalMemoryAddress::new(kernel_page),
            Flags::user_code(),
            crate::revoke::PageMapSource::NoCapability,
        ),
        Err(page_tables::MapError::ReservedPage),
        "the kernel's own mapping path (the ELF loader's) mapped the top page of the user half",
    );
    assert_eq!(
        call(
            space,
            address_space::MAP_INTO,
            below,
            address_space::MAP_READ_WRITE,
            frame
        ),
        Ok(0),
        "the page below the top one is an ordinary user page",
    );

    assert_eq!(call(space, address_space::UNMAP, below, 0, 0), Ok(0));
    for slot in [space, frame, budget] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(space_region).expect("the space region did not come back");
    sched::reclaim_region(frame_region).expect("the frame region did not come back");
}
