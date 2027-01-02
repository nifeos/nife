//! The process tests' shared helpers, hand-written program stubs, and the bodies of the
//! capability-insert tests: the constants, the programs each ISA runs, and `lay_out`,
//! `create_process`, `join` and `call` for `process_tests` and its sibling modules.
//!
//! Name: provisional, minted 2026-12-31 (UTC) by lane/5578-process-keeps-the-space-capability;
//! the capability-insert test bodies added by lane/5579-process-insert-method.

use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::Error;

use super::*;
use crate::capability_object::{Object, Rights, page_frame_run_capability, page_frame_run_len};
use crate::sched;
use crate::system_call::invoke;

pub(in crate::user) const CODE_VA: u64 = moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get();
pub(in crate::user) const STACK_VA: u64 = moho_abi::layout::STACK_TOP_PAGE_VIRTUAL_ADDRESS.get();
/// A second stack, two pages below the first so a guard page sits between them.
pub(in crate::user) const STACK_B_VA: u64 = STACK_VA - 2 * page_frames::FRAME_BYTES;
/// The shared page: the address wait word at `+0`, the waiter's return count at `+8` and results at
/// `+16` (as `address_wait_tests` lays them out), the waker's `WAKE` result at `+24`.
pub(in crate::user) const VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
    .start()
    .get();

/// **The waker.** Entry registers: a capability slot, `VA`, the address wait flags. Stores `1` in the
/// word, `WAKE`s one waiter on it through the slot, stores the result at `+24`, zeroes argument
/// words 1 to 4 (a successful `WAKE` writes only word 0 back, and `SYSTEM_CALL_EXIT_THREAD` defines
/// word 0 alone), then `SYSTEM_CALL_EXIT_THREAD(0)`: it ends itself and not its process.
#[cfg(target_arch = "aarch64")]
pub(in crate::user) const WAKER: &[u32] = &[
    0xAA00_03F3,                                                         // mov  x19, x0
    0xAA01_03F4,                                                         // mov  x20, x1
    0xAA02_03F5,                                                         // mov  x21, x2
    0x5280_0023,                                                         // mov  w3, #1
    0xB900_0283,                                                         // str  w3, [x20]
    0xAA13_03E0,                                                         // mov  x0, x19
    0xD280_0001 | ((moho_abi::address_space::ADDRESS_WAKE as u32) << 5), // movz x1, #ADDRESS_WAKE
    0xAA14_03E2,                                                         // mov  x2, x20
    0xAA15_03E3,                                                         // mov  x3, x21
    0xD280_0024, // mov  x4, #1            (one waiter)
    0xD280_0048, // mov  x8, #2            (SYSTEM_CALL_INVOKE)
    0xD400_0001, // svc  #0
    0xF900_0E80, // str  x0, [x20, #24]
    0xD280_0000, // mov  x0, #0
    0xD280_0001, // mov  x1, #0
    0xD280_0002, // mov  x2, #0
    0xD280_0003, // mov  x3, #0
    0xD280_0004, // mov  x4, #0
    0xD280_0088, // mov  x8, #4            (SYSTEM_CALL_EXIT_THREAD)
    0xD400_0001, // svc  #0
    0x1400_0000, // b    .
];
#[cfg(target_arch = "riscv64")]
pub(in crate::user) const WAKER: &[u32] = &[
    0x0005_0913,                                                          // mv   s2, a0
    0x0005_8993,                                                          // mv   s3, a1
    0x0006_0A13,                                                          // mv   s4, a2
    0x0010_0293,                                                          // li   t0, 1
    0x0059_A023,                                                          // sw   t0, 0(s3)
    0x0009_0513,                                                          // mv   a0, s2
    0x0000_0593 | ((moho_abi::address_space::ADDRESS_WAKE as u32) << 20), // li a1, ADDRESS_WAKE
    0x0009_8613,                                                          // mv   a2, s3
    0x000A_0693,                                                          // mv   a3, s4
    0x0010_0713, // li   a4, 1             (one waiter)
    0x0020_0893, // li   a7, 2             (SYSTEM_CALL_INVOKE)
    0x0000_0073, // ecall
    0x00A9_BC23, // sd   a0, 24(s3)
    0x0000_0513, // li   a0, 0
    0x0000_0593, // li   a1, 0
    0x0000_0613, // li   a2, 0
    0x0000_0693, // li   a3, 0
    0x0000_0713, // li   a4, 0
    0x0040_0893, // li   a7, 4             (SYSTEM_CALL_EXIT_THREAD)
    0x0000_0073, // ecall
    0x0000_006F, // j    .
];
/// `mov r12, rdi; mov r13, rsi; mov r14, rdx; mov dword [r13], 1; mov rdi, r12; mov esi,
/// ADDRESS_WAKE; mov rdx, r13; mov r10, r14; mov r8d, 1; mov eax, 2; system call; mov [r13 + 24],
/// rdi; xor edi, edi; xor esi, esi; xor edx, edx; xor r10d, r10d; xor r8d, r8d; mov eax, 4;
/// system call; jmp .`, then `nop`s to a word. The result is read
/// from `rdi`, where this ABI returns it (§124 (the `x86_64` system call ABI)).
#[cfg(target_arch = "x86_64")]
pub(in crate::user) const WAKER: &[u32] = &[
    0x49FC_8949,
    0x8949_F589,
    0x45C7_41D6,
    0x0000_0100,
    0xE789_4C00,
    0x0000_00BE | ((moho_abi::address_space::ADDRESS_WAKE as u32) << 8),
    0xEA89_4C00,
    0x41F2_894D,
    0x0000_01B8,
    0x0002_B800,
    0x050F_0000,
    0x187D_8949,
    0xF631_FF31,
    0x3145_D231,
    0xC031_45D2,
    0x0000_04B8,
    0xEB05_0F00,
    0x9090_90FE,
];

/// **The exiter**: `SYSTEM_CALL_EXIT(0)`, which ends its whole process.
#[cfg(target_arch = "aarch64")]
pub(in crate::user) const EXITER: &[u32] = &[0xD280_0000, 0xD280_0008, 0xD400_0001, 0x1400_0000];
#[cfg(target_arch = "riscv64")]
pub(in crate::user) const EXITER: &[u32] = &[0x0000_0513, 0x0000_0893, 0x0000_0073, 0x0000_006F];
/// `xor edi, edi; xor eax, eax; system call; jmp .`.
#[cfg(target_arch = "x86_64")]
pub(in crate::user) const EXITER: &[u32] = &[0xC031_FF31, 0xFEEB_050F];

/// **The delegator**: invokes slot, method and two arguments as its start arguments give them, with
/// a zero third argument, then branches to itself.
#[cfg(target_arch = "aarch64")]
pub(in crate::user) const DELEGATOR: &[u32] = &[
    0xD280_0004, // mov  x4, #0
    0xD280_0048, // mov  x8, #2            (SYSTEM_CALL_INVOKE)
    0xD400_0001, // svc  #0
    0x1400_0000, // b    .
];
#[cfg(target_arch = "riscv64")]
pub(in crate::user) const DELEGATOR: &[u32] = &[
    0x0000_0713, // li   a4, 0
    0x0020_0893, // li   a7, 2             (SYSTEM_CALL_INVOKE)
    0x0000_0073, // ecall
    0x0000_006F, // j    .
];
/// `mov r10, rcx; mov eax, 2; system call; jmp .`. A start argument arrives in `rcx`, which the
/// system call overwrites, and `r8` starts zero.
#[cfg(target_arch = "x86_64")]
pub(in crate::user) const DELEGATOR: &[u32] = &[0xB8CA_8949, 0x0000_0002, 0xFEEB_050F];

/// **The spinner**: a branch to itself. It never system calls, so only its process's end stops it.
#[cfg(target_arch = "aarch64")]
pub(in crate::user) const SPINNER: &[u32] = &[0x1400_0000];
#[cfg(target_arch = "riscv64")]
pub(in crate::user) const SPINNER: &[u32] = &[0x0000_006F];
/// `jmp .`, then `nop`s to a word.
#[cfg(target_arch = "x86_64")]
pub(in crate::user) const SPINNER: &[u32] = &[0x9090_FEEB];

pub(in crate::user) fn call(
    slot: u64,
    method: u64,
    a0: u64,
    a1: u64,
    a2: u64,
) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// Yield until `cond`, or until nothing else can still bring it about once every core has taken
/// `seconds` of ticks: [`crate::testing::wait_on_progress`]. `seconds` is a floor, not the wait's
/// length; a failure ends at the backstop when other work is still runnable.
pub(in crate::user) fn wait_for(seconds: u64, cond: impl FnMut() -> bool) -> bool {
    crate::testing::wait_on_progress(seconds, cond).is_ok()
}

pub(in crate::user) fn word(page: u64, offset: u64) -> u64 {
    // SAFETY: a data frame retyped for this test, through the direct map.
    unsafe {
        core::ptr::read_volatile(
            (mmu::phys_to_virt(PhysicalMemoryAddress::new(page)).get() + offset) as *const u64,
        )
    }
}

/// A space in `region` with each of `programs` at its own code page from [`CODE_VA`], two stacks
/// and the zeroed shared page at [`VA`]. Returns `(space name, shared page)`.
pub(in crate::user) fn lay_out(region: u64, programs: &[&[u32]]) -> (u64, u64) {
    let none = crate::revoke::PageMapSource::NoCapability;
    let name = user_address_space_create(region).expect("no address space");
    for (i, program) in programs.iter().enumerate() {
        let code = code_page(region, program);
        let va = CODE_VA + i as u64 * page_frames::FRAME_BYTES;
        user_address_space_map(name, va, code, Flags::user_code(), none).expect("map code");
    }
    for va in [STACK_VA, STACK_B_VA] {
        let stack = crate::memory_region::retype_page(region).expect("no stack frame");
        user_address_space_map(name, va, stack, Flags::user_data(), none).expect("map stack");
    }
    let page = crate::memory_region::retype_page(region).expect("no data frame");
    for offset in (0..32).step_by(8) {
        // SAFETY: a frame retyped for this test alone, through the direct map.
        unsafe {
            core::ptr::write_volatile((mmu::phys_to_virt(page).get() + offset) as *mut u64, 0);
        }
    }
    user_address_space_map(name, VA, page, Flags::user_data(), none).expect("map the page");
    (name, page.get())
}

/// **A process around `space`, through the real `RETYPE_OBJECT`.** Returns `(capability slot, id)`.
/// Retyped from the root budget's rights, as the progenitor's are, because the process carries its
/// budget's rights (milestone 824 (a retype mints no right its budget lacks)) and the joins below
/// need `BIND`. The retype keeps the caller's space capability; this helper asserts it and deletes
/// that copy before returning, so no caller leaks a slot.
pub(in crate::user) fn create_process(region: u64, space: u64) -> (u64, sched::ProcessId) {
    let untyped = sched::grant(crate::capability_object::memory_region_lending_capability(
        region,
    ))
    .expect("grant");
    let given = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::WRITE,
    ))
    .expect("grant");
    let slot = call(
        untyped,
        moho_abi::memory_region::RETYPE_OBJECT,
        moho_abi::object_type::PROCESS,
        given,
        0,
    )
    .expect("RETYPE_OBJECT refused the process") as u64;
    assert!(
        matches!(
            sched::current_capability(given).map(|c| (*c.object(), c.rights())),
            Ok((Object::AddressSpace(name), rights)) if name == space && rights == Rights::WRITE
        ),
        "the retype did not leave the address-space capability with the caller",
    );
    let _ = sched::delete_current_capability(given);
    let _ = sched::delete_current_capability(untyped);
    let Ok(Object::Process(pid)) = sched::current_capability(slot).map(|c| *c.object()) else {
        panic!("RETYPE_OBJECT of a process did not hand back a process capability");
    };
    (slot, pid)
}

/// **An embryo from `region`, joined to the process in `process_slot` through the real
/// `CONFIGURE`**, at program `index`'s code page and on `stack`. Returns `(tid, its TCB slot)`.
pub(in crate::user) fn join(region: u64, process_slot: u64, index: u64, stack: u64) -> (u64, u64) {
    let (tid, tcb, page) = try_join(region, process_slot, index, stack);
    let page = page.expect("CONFIGURE refused to join a thread to its process");
    assert!(
        moho_abi::current_cpu::THREAD_PAGE_SLOTS.gt(&((moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS
            .get()
            - page as u64) as usize
            / 4096)),
        "a joined thread's current-CPU page {page:#x} is outside the thread page window",
    );
    (tid, tcb)
}

/// [`join`], handing back `CONFIGURE`'s answer: the thread's current-CPU page, or the refusal.
pub(in crate::user) fn try_join(
    region: u64,
    process_slot: u64,
    index: u64,
    stack: u64,
) -> (u64, u64, Result<i64, Error>) {
    let tid = sched::create_thread_control_block(region).expect("no tcb");
    let tcb = sched::grant(crate::capability_object::thread_control_block_capability(
        tid,
        Rights::ALL,
    ))
    .expect("grant");
    let page = call(
        tcb,
        moho_abi::thread_control_block::CONFIGURE,
        CODE_VA + index * page_frames::FRAME_BYTES,
        stack + page_frames::FRAME_BYTES,
        process_slot,
    );
    (tid, tcb, page)
}

pub(in crate::user) fn run_an_insert_lands_at_the_chosen_slot_and_at_the_first_free_one_and_a_member_uses_the_key()
 {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[DELEGATOR]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant");

    let key = call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        source,
        Rights::WRITE.bits() as u64,
        5,
    )
    .expect("insert at slot 4") as u64;
    assert_eq!(
        key & crate::capability_object::KEY_INDEX_MASK,
        4,
        "the insert at target 5 did not land in slot 4: key {key:#x}",
    );
    let key2 = call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        source,
        Rights::WRITE.bits() as u64,
        0,
    )
    .expect("insert at the first free slot") as u64;
    assert_eq!(
        key2 & crate::capability_object::KEY_INDEX_MASK,
        0,
        "the first-free insert did not land in slot 0: key {key2:#x}",
    );

    sched::start_thread_control_block(member, [key, moho_abi::rendezvous::SEND, 0x1111, 0x2222])
        .expect("start the member");
    let msg = sched::ipc_receive(ep);
    assert_eq!(
        (msg[0], msg[1]),
        (0x1111, 0x2222),
        "the member did not send through the key the insert answered: {msg:?}",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    assert!(
        wait_for(5, || !sched::is_thread_present(member)),
        "DESTROY did not end the member",
    );
    for slot in [process, member_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_an_insert_copy_carries_only_the_narrowed_rights() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant");

    let key = call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        source,
        Rights::READ.bits() as u64,
        0,
    )
    .expect("insert the narrowed copy") as u64;
    sched::with_capability_table(member, |table| {
        let key = crate::capability_object::occupied_key(
            table,
            key & crate::capability_object::KEY_INDEX_MASK,
        )
        .expect("the inserted slot is empty");
        let capability = table.get(key).expect("the inserted key does not resolve");
        assert_eq!(
            *capability.object(),
            Object::Rendezvous(ep, 0),
            "the copy does not name the source rendezvous",
        );
        assert_eq!(
            capability.rights(),
            Rights::READ,
            "the copy carries rights wider than READ",
        );
    })
    .expect("the member's table is gone");

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_an_insert_into_a_used_slot_answers_its_generation_and_a_bare_slot_number_is_refused()
 {
    let region = crate::memory_region::create(32).expect("no region");
    let frames = crate::memory_region::create(2).expect("no frame region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let phys = crate::memory_region::retype_page(frames).expect("no page");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let frame_source = sched::grant(page_frame_run_capability(
        phys,
        page_frame_run_len(1),
        Rights::ALL,
    ))
    .expect("grant the frame");

    let first = call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        frame_source,
        Rights::READ.bits() as u64,
        3,
    )
    .expect("insert the frame at slot 2") as u64;
    assert_eq!(
        first & crate::capability_object::KEY_INDEX_MASK,
        2,
        "the frame did not land in slot 2: key {first:#x}",
    );
    let bare = sched::with_capability_table(member, |table| {
        crate::capability_object::occupied_key(table, 2).expect("slot 2 is not occupied")
    })
    .expect("the member's table is gone");
    assert_eq!(
        bare.bits(),
        2,
        "a fresh slot's key is not the bare slot number",
    );

    crate::revoke::revoke_page_frame(phys.get());
    assert!(
        sched::with_capability_table(member, |table| {
            crate::capability_object::occupied_key(table, 2).is_none()
        })
        .unwrap_or(false),
        "slot 2 still holds a capability after the frame's revocation",
    );

    let rendezvous_source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant the rendezvous");
    let key = call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        rendezvous_source,
        Rights::READ.bits() as u64,
        3,
    )
    .expect("insert the rendezvous into the reused slot") as u64;
    assert_eq!(
        key & crate::capability_object::KEY_INDEX_MASK,
        2,
        "the rendezvous did not land in slot 2: key {key:#x}",
    );
    assert_ne!(
        key, 2,
        "the answer was the bare slot number, not the slot's new key",
    );
    sched::with_capability_table(member, |table| {
        assert!(
            table.get(bare).is_err(),
            "the bare slot number 2 resolved after the slot was reused",
        );
        let current = crate::capability_object::occupied_key(table, 2)
            .expect("slot 2 is not occupied by the rendezvous");
        assert_eq!(
            current.bits(),
            key,
            "the table's key for slot 2 is not the one the insert answered",
        );
        assert!(
            table.get(current).is_ok(),
            "the answered key does not resolve in the table",
        );
    })
    .expect("the member's table is gone");

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, frame_source, rendezvous_source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
    crate::memory_region::destroy(frames);
}

pub(in crate::user) fn run_an_insert_without_bind_is_not_permitted_and_write_alone_does_not_do() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, pid) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant the source");
    let write = sched::grant(crate::capability_object::process_capability(
        pid,
        Rights::WRITE,
    ))
    .expect("grant the WRITE process capability");
    let write_grant = sched::grant(crate::capability_object::process_capability(
        pid,
        Rights::WRITE.union(Rights::GRANT),
    ))
    .expect("grant the WRITE|GRANT process capability");
    let length = || {
        sched::with_capability_table(member, |table| table.len())
            .expect("the member's table is gone")
    };
    let before = length();

    for slot in [write, write_grant] {
        assert_eq!(
            call(
                slot,
                moho_abi::process::CAPABILITY_INSERT,
                source,
                Rights::READ.bits() as u64,
                0,
            ),
            Err(Error::NotPermitted),
            "a process capability without BIND admitted the insert",
        );
        assert_eq!(
            length(),
            before,
            "a refused insert changed the process's table",
        );
    }
    assert!(
        call(
            process,
            moho_abi::process::CAPABILITY_INSERT,
            source,
            Rights::READ.bits() as u64,
            0,
        )
        .is_ok(),
        "the BIND-bearing process capability was refused",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, source, write, write_grant] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_an_insert_without_grant_on_the_source_is_not_permitted() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::READ,
    ))
    .expect("grant the source");
    let before = sched::with_capability_table(member, |table| table.len())
        .expect("the member's table is gone");

    assert_eq!(
        call(
            process,
            moho_abi::process::CAPABILITY_INSERT,
            source,
            Rights::READ.bits() as u64,
            0,
        ),
        Err(Error::NotPermitted),
        "a source without GRANT admitted the insert",
    );
    assert_eq!(
        sched::with_capability_table(member, |table| table.len())
            .expect("the member's table is gone"),
        before,
        "a refused insert changed the process's table",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_an_insert_into_a_process_no_thread_has_joined_is_wrong_state() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant");

    assert_eq!(
        call(
            process,
            moho_abi::process::CAPABILITY_INSERT,
            source,
            Rights::READ.bits() as u64,
            0,
        ),
        Err(Error::WrongState),
        "an insert into a process with no member was not WrongState",
    );
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    assert!(
        sched::with_capability_table(member, |table| table.is_empty()).unwrap_or(false),
        "a refused insert filed a capability in the process's table",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_an_insert_into_an_ended_process_is_gone() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (_, member_tcb) = join(region, process, 0, STACK_VA);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant");

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    assert_eq!(
        call(
            process,
            moho_abi::process::CAPABILITY_INSERT,
            source,
            Rights::READ.bits() as u64,
            0,
        ),
        Err(Error::Gone),
        "an insert into an ended process was not Gone",
    );

    for slot in [process, member_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_an_insert_into_an_occupied_slot_is_slot_occupied_and_keeps_what_it_holds()
 {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(2).expect("no endpoint region");
    let first_ep = sched::create_rendezvous_from(endpoints).expect("no first rendezvous");
    let second_ep = sched::create_rendezvous_from(endpoints).expect("no second rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let first_source = sched::grant(crate::capability_object::rendezvous_capability(
        first_ep,
        Rights::ALL,
    ))
    .expect("grant the first source");
    let second_source = sched::grant(crate::capability_object::rendezvous_capability(
        second_ep,
        Rights::ALL,
    ))
    .expect("grant the second source");

    let key = call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        first_source,
        Rights::READ.bits() as u64,
        4,
    )
    .expect("insert the first rendezvous") as u64;
    assert_eq!(
        key & crate::capability_object::KEY_INDEX_MASK,
        3,
        "the first rendezvous did not land in slot 3: key {key:#x}",
    );
    assert_eq!(
        call(
            process,
            moho_abi::process::CAPABILITY_INSERT,
            second_source,
            Rights::WRITE.bits() as u64,
            4,
        ),
        Err(Error::SlotOccupied),
        "an insert into an occupied slot was not SlotOccupied",
    );
    sched::with_capability_table(member, |table| {
        let held = crate::capability_object::occupied_key(table, 3)
            .expect("slot 3 is not occupied after the refused insert");
        assert_eq!(
            held.bits(),
            key,
            "the refused insert replaced the slot's key",
        );
        let capability = table.get(held).expect("the first key does not resolve");
        assert_eq!(
            *capability.object(),
            Object::Rendezvous(first_ep, 0),
            "the refused insert overwrote the first object",
        );
        assert_eq!(
            capability.rights(),
            Rights::READ,
            "the refused insert changed the first capability's rights",
        );
    })
    .expect("the member's table is gone");

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, first_source, second_source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_an_insert_past_the_table_is_invalid_argument() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant");
    let before = sched::with_capability_table(member, |table| table.len())
        .expect("the member's table is gone");

    assert_eq!(
        call(
            process,
            moho_abi::process::CAPABILITY_INSERT,
            source,
            Rights::READ.bits() as u64,
            moho_abi::CAPABILITY_TABLE_SLOTS + 1,
        ),
        Err(Error::InvalidArgument),
        "an insert past the table was not InvalidArgument",
    );
    assert_eq!(
        sched::with_capability_table(member, |table| table.len())
            .expect("the member's table is gone"),
        before,
        "a refused insert changed the process's table",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_an_insert_into_a_full_process_table_is_table_full() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant");

    for i in 0..moho_abi::CAPABILITY_TABLE_SLOTS {
        assert!(
            call(
                process,
                moho_abi::process::CAPABILITY_INSERT,
                source,
                Rights::READ.bits() as u64,
                0,
            )
            .is_ok(),
            "insert {i} into a table with room was refused",
        );
    }
    assert_eq!(
        call(
            process,
            moho_abi::process::CAPABILITY_INSERT,
            source,
            Rights::READ.bits() as u64,
            0,
        ),
        Err(Error::TableFull),
        "an insert into a full process table was not TableFull",
    );
    assert_eq!(
        sched::with_capability_table(member, |table| table.len())
            .expect("the member's table is gone"),
        moho_abi::CAPABILITY_TABLE_SLOTS as usize,
        "a refused insert changed the full process table",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_a_member_inserts_into_its_own_process_and_uses_the_key() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[DELEGATOR]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let (sender, sender_tcb) = join(region, process, 0, STACK_B_VA);
    let source = sched::grant(crate::capability_object::rendezvous_capability(
        ep,
        Rights::ALL,
    ))
    .expect("grant the rendezvous");

    let bind_key = call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        process,
        Rights::BIND.bits() as u64,
        2,
    )
    .expect("insert the BIND copy of the process capability") as u64;
    assert_eq!(
        bind_key & crate::capability_object::KEY_INDEX_MASK,
        1,
        "the process copy did not land in slot 1: key {bind_key:#x}",
    );
    let rendezvous_key = call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        source,
        Rights::READ
            .union(Rights::WRITE)
            .union(Rights::GRANT)
            .bits() as u64,
        3,
    )
    .expect("insert the rendezvous") as u64;
    assert_eq!(
        rendezvous_key & crate::capability_object::KEY_INDEX_MASK,
        2,
        "the rendezvous did not land in slot 2: key {rendezvous_key:#x}",
    );

    sched::start_thread_control_block(
        member,
        [
            1,
            moho_abi::process::CAPABILITY_INSERT,
            2,
            Rights::WRITE.bits() as u64,
        ],
    )
    .expect("start the first member");
    let inserted = |table: &crate::capability_object::CapabilityTable| {
        crate::capability_object::occupied_key(table, 0).and_then(|key| {
            let capability = *table.get(key).ok()?;
            (matches!(*capability.object(), Object::Rendezvous(id, 0) if id == ep)
                && capability.rights() == Rights::WRITE)
                .then_some(key.bits())
        })
    };
    assert!(
        wait_for(5, || {
            sched::with_capability_table(member, |table| inserted(table).is_some()).unwrap_or(false)
        }),
        "the member's insert never landed a Rendezvous capability in slot 0",
    );
    let key = sched::with_capability_table(member, |table| {
        inserted(table).expect("slot 0 does not hold the Rendezvous capability")
    })
    .expect("the member's table is gone");

    sched::start_thread_control_block(sender, [key, moho_abi::rendezvous::SEND, 0x3333, 0x4444])
        .expect("start the second member");
    let msg = sched::ipc_receive(ep);
    assert_eq!(
        (msg[0], msg[1]),
        (0x3333, 0x4444),
        "the second member did not send through the key the first was answered: {msg:?}",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    assert!(
        wait_for(5, || !sched::is_thread_present(member)
            && !sched::is_thread_present(sender)),
        "DESTROY did not end both members",
    );
    for slot in [process, member_tcb, sender_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

pub(in crate::user) fn run_a_revocation_after_an_insert_takes_the_copy_out_of_an_embryos_process() {
    let region = crate::memory_region::create(32).expect("no region");
    let frames = crate::memory_region::create(2).expect("no frame region");
    let phys = crate::memory_region::retype_page(frames).expect("no page");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let source = sched::grant(page_frame_run_capability(
        phys,
        page_frame_run_len(1),
        Rights::ALL,
    ))
    .expect("grant the frame");

    call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        source,
        Rights::READ.bits() as u64,
        0,
    )
    .expect("insert the frame into the process");
    let holds = |table: &crate::capability_object::CapabilityTable| {
        table.iter().any(|(_, capability)| {
            matches!(*capability.object(), Object::PageFrame(p, n)
                if p.get() < phys.get() + page_frames::FRAME_BYTES
                    && phys.get() < p.get() + n.get() * page_frames::FRAME_BYTES)
        })
    };
    assert!(
        sched::with_capability_table(member, |table| holds(table)).unwrap_or(false),
        "the member's table does not hold the inserted frame",
    );

    crate::revoke::revoke_page_frame(phys.get());
    assert!(
        !sched::with_capability_table(member, |table| holds(table)).unwrap_or(false),
        "the revoked frame's copy stayed in the embryo's process table",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member_tcb, source] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process region did not come back");
    crate::memory_region::destroy(frames);
}

#[cfg(target_arch = "x86_64")]
pub(in crate::user) fn run_a_port_range_inserted_in_a_process_opens_no_port() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let program = super::x86_programs::port_out_then_exit(0x3FF, 0x5A);
    let (space, _) = lay_out(region, &[&program]);
    let (process, _) = create_process(region, space);
    let (member, member_tcb) = join(region, process, 0, STACK_VA);
    let supervisor_source = sched::grant(crate::capability_object::rendezvous_capability(
        supervisor,
        Rights::ALL,
    ))
    .expect("grant the supervision endpoint");
    call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        supervisor_source,
        Rights::READ.bits() as u64,
        moho_abi::fault::FAULT_RENDEZVOUS_SLOT + 1,
    )
    .expect("insert the supervision endpoint in the fault slot");
    let port_source = sched::grant(crate::capability_object::port_range_capability(
        crate::user::X86_COM1_PORT_BASE,
        crate::user::X86_COM1_PORT_COUNT,
        Rights::WRITE.union(Rights::GRANT),
    ))
    .expect("grant the port range");
    call(
        process,
        moho_abi::process::CAPABILITY_INSERT,
        port_source,
        Rights::WRITE.bits() as u64,
        0,
    )
    .expect("insert the port range into the process");

    sched::start_thread_control_block(member, [0; 4]).expect("start the member");
    let msg = sched::ipc_receive(supervisor);
    assert_eq!(
        msg[0],
        moho_abi::fault::EVENT_FAULT,
        "the member's out was permitted, so it exited instead of faulting: {msg:?}",
    );
    assert_eq!(
        msg[2],
        CODE_VA + super::x86_programs::PORT_OUT_PC_OFFSET,
        "the member faulted somewhere other than its out instruction: {msg:?}",
    );

    assert!(
        wait_for(5, || sched::reap_supervised(supervisor, member).is_ok()),
        "the supervised member was not reapable",
    );
    for slot in [process, member_tcb, supervisor_source, port_source] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(5, || crate::memory_region::region_bounds(region).is_none()),
        "the process region did not come back",
    );
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}
