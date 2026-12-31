//! `process_tests`: the process object (milestone 812 (`std::thread::spawn` runs real threads in
//! one address space); §269 (how threads share a process) forks 1, 3 and 5, as calef ruled them on
//! pull request #1892).
//!
//! Two hand-written threads join one process through `CONFIGURE` with a `BIND` capability and
//! share its space, its capability table and an address wait; a sibling's `exit` ends the main thread and
//! its supervisor hears; `DESTROY` and a destroyed region end every member; and each refusal the
//! contract states is made. One stub per ISA for each program, so the same claims hold on all three
//! (§19 (architectural parity is a tenet)).

//! # BUGS
//!
//! - **A killed member runs on until its next preemption**, the §16 (object revocation) amendment's
//!   mechanism, so these tests wait for members to go rather than asserting they are gone the
//!   instant a process ends. `nifeos/record:notes/processes.md` records it.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use moho_abi::Error;
use moho_abi::address_wait::{PRIVATE, WIDTH_32_BITS};
use moho_abi::fault::{EVENT_EXIT, FAULT_RENDEZVOUS_SLOT};

use super::*;
use crate::capability_object::{Object, Rights};
use crate::sched;
use crate::system_call::invoke;

const CODE_VA: u64 = moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get();
pub(super) const STACK_VA: u64 = moho_abi::layout::STACK_TOP_PAGE_VIRTUAL_ADDRESS.get();
/// A second stack, two pages below the first so a guard page sits between them.
pub(super) const STACK_B_VA: u64 = STACK_VA - 2 * page_frames::FRAME_BYTES;
/// The shared page: the address wait word at `+0`, the waiter's return count at `+8` and results at
/// `+16` (as `address_wait_tests` lays them out), the waker's `WAKE` result at `+24`.
const VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
    .start()
    .get();

/// **The waker.** Entry registers: a capability slot, `VA`, the address wait flags. Stores `1` in the
/// word, `WAKE`s one waiter on it through the slot, stores the result at `+24`, zeroes argument
/// words 1 to 4 (a successful `WAKE` writes only word 0 back, and `SYSTEM_CALL_EXIT_THREAD` defines
/// word 0 alone), then `SYSTEM_CALL_EXIT_THREAD(0)`: it ends itself and not its process.
#[cfg(target_arch = "aarch64")]
const WAKER: &[u32] = &[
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
const WAKER: &[u32] = &[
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
const WAKER: &[u32] = &[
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
const EXITER: &[u32] = &[0xD280_0000, 0xD280_0008, 0xD400_0001, 0x1400_0000];
#[cfg(target_arch = "riscv64")]
const EXITER: &[u32] = &[0x0000_0513, 0x0000_0893, 0x0000_0073, 0x0000_006F];
/// `xor edi, edi; xor eax, eax; system call; jmp .`.
#[cfg(target_arch = "x86_64")]
const EXITER: &[u32] = &[0xC031_FF31, 0xFEEB_050F];

/// **The delegator**: invokes slot, method and two arguments as its start arguments give them, with
/// a zero third argument, then branches to itself.
#[cfg(target_arch = "aarch64")]
const DELEGATOR: &[u32] = &[
    0xD280_0004, // mov  x4, #0
    0xD280_0048, // mov  x8, #2            (SYSTEM_CALL_INVOKE)
    0xD400_0001, // svc  #0
    0x1400_0000, // b    .
];
#[cfg(target_arch = "riscv64")]
const DELEGATOR: &[u32] = &[
    0x0000_0713, // li   a4, 0
    0x0020_0893, // li   a7, 2             (SYSTEM_CALL_INVOKE)
    0x0000_0073, // ecall
    0x0000_006F, // j    .
];
/// `mov r10, rcx; mov eax, 2; system call; jmp .`. A start argument arrives in `rcx`, which the
/// system call overwrites, and `r8` starts zero.
#[cfg(target_arch = "x86_64")]
const DELEGATOR: &[u32] = &[0xB8CA_8949, 0x0000_0002, 0xFEEB_050F];

/// **The spinner**: a branch to itself. It never system calls, so only its process's end stops it.
#[cfg(target_arch = "aarch64")]
pub(super) const SPINNER: &[u32] = &[0x1400_0000];
#[cfg(target_arch = "riscv64")]
pub(super) const SPINNER: &[u32] = &[0x0000_006F];
/// `jmp .`, then `nop`s to a word.
#[cfg(target_arch = "x86_64")]
pub(super) const SPINNER: &[u32] = &[0x9090_FEEB];

pub(super) fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// Yield until `cond`, or until nothing else can still bring it about once every core has taken
/// `seconds` of ticks: [`crate::testing::wait_on_progress`]. `seconds` is a floor, not the wait's
/// length; a failure ends at the backstop when other work is still runnable.
pub(super) fn wait_for(seconds: u64, cond: impl FnMut() -> bool) -> bool {
    crate::testing::wait_on_progress(seconds, cond).is_ok()
}

fn word(page: u64, offset: u64) -> u64 {
    // SAFETY: a data frame retyped for this test, through the direct map.
    unsafe {
        core::ptr::read_volatile(
            (mmu::phys_to_virt(PhysicalMemoryAddress::new(page)).get() + offset) as *const u64,
        )
    }
}

/// A space in `region` with each of `programs` at its own code page from [`CODE_VA`], two stacks
/// and the zeroed shared page at [`VA`]. Returns `(space name, shared page)`.
pub(super) fn lay_out(region: u64, programs: &[&[u32]]) -> (u64, u64) {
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
pub(super) fn create_process(region: u64, space: u64) -> (u64, sched::ProcessId) {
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

/// **`RETYPE_OBJECT` of a process leaves the address space capability with the caller**, in its
/// slot with the same rights, and the process becomes the space's holder, so a second process
/// around the same space is refused `WrongState`.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.the_retype_keeps_the_space.patch`
#[test_case]
fn the_retype_keeps_the_space() {
    let region = crate::memory_region::create(32).expect("no region");
    let (space, _) = lay_out(region, &[SPINNER]);
    let untyped = sched::grant(crate::capability_object::memory_region_root_capability(
        region,
    ))
    .expect("grant");
    let given = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::WRITE,
    ))
    .expect("grant");
    let floor = (given & crate::capability_object::KEY_INDEX_MASK) + 4;
    let process = call(
        untyped,
        moho_abi::memory_region::RETYPE_OBJECT,
        moho_abi::object_type::PROCESS,
        given,
        floor,
    )
    .expect("RETYPE_OBJECT refused the process") as u64;
    assert!(
        matches!(
            sched::current_capability(process).map(|c| *c.object()),
            Ok(Object::Process(_))
        ),
        "the retype did not hand back a process capability",
    );
    assert!(
        matches!(
            sched::current_capability(given).map(|c| (*c.object(), c.rights())),
            Ok((Object::AddressSpace(name), rights)) if name == space && rights == Rights::WRITE
        ),
        "the retype did not leave the address-space capability with the caller",
    );
    assert_eq!(
        call(
            untyped,
            moho_abi::memory_region::RETYPE_OBJECT,
            moho_abi::object_type::PROCESS,
            given,
            floor,
        ),
        Err(Error::WrongState),
        "a second process took a space another already holds",
    );
    for slot in [process, given, untyped] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
}

/// **A full capability table refuses a process retype before the process is made**, leaving the
/// region unspent and the space unbound, so the process is never orphaned with the space bound to
/// it. Once a slot is freed the retype succeeds, the space capability stays in its slot, and the
/// process lands in the freed slot.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_full_table_is_refused_before_a_process_is_made.patch`
#[test_case]
fn a_full_table_is_refused_before_a_process_is_made() {
    let region = crate::memory_region::create(32).expect("no region");
    let (space, _) = lay_out(region, &[SPINNER]);
    let untyped = sched::grant(crate::capability_object::memory_region_root_capability(
        region,
    ))
    .expect("grant");
    let given = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::WRITE,
    ))
    .expect("grant");
    let mut filler = [0u64; crate::capability_object::CAPABILITY_TABLE_SLOTS];
    let mut filled = 0;
    while let Ok(slot) = sched::grant(crate::capability_object::memory_region_root_capability(
        region,
    )) {
        filler[filled] = slot;
        filled += 1;
    }
    let retype = |floor: u64| {
        call(
            untyped,
            moho_abi::memory_region::RETYPE_OBJECT,
            moho_abi::object_type::PROCESS,
            given,
            floor,
        )
    };
    let before = crate::memory_region::usage(region);
    assert_eq!(
        retype(0),
        Err(Error::TableFull),
        "a full table refused a process retype for another reason",
    );
    assert_eq!(
        crate::memory_region::usage(region),
        before,
        "a refused process retype spent a page of the region",
    );
    assert!(
        matches!(
            sched::current_capability(given).map(|c| (*c.object(), c.rights())),
            Ok((Object::AddressSpace(name), rights)) if name == space && rights == Rights::WRITE
        ),
        "a refused process retype did not leave the space capability in its slot",
    );

    let freed = filler[filled - 1];
    let _ = sched::delete_current_capability(freed);
    filled -= 1;
    let process = retype(0).expect("one freed slot did not let the process retype succeed") as u64;
    assert!(
        matches!(
            sched::current_capability(given).map(|c| (*c.object(), c.rights())),
            Ok((Object::AddressSpace(name), rights)) if name == space && rights == Rights::WRITE
        ),
        "a successful process retype did not leave the space capability in its slot",
    );
    assert_eq!(
        process & crate::capability_object::KEY_INDEX_MASK,
        freed & crate::capability_object::KEY_INDEX_MASK,
        "the process did not land in the freed slot",
    );

    let second = filler[filled - 1];
    let _ = sched::delete_current_capability(second);
    filled -= 1;
    assert_eq!(
        retype(0),
        Err(Error::WrongState),
        "a second process took a space another already holds",
    );

    for &slot in &filler[..filled] {
        let _ = sched::delete_current_capability(slot);
    }
    for slot in [process, given, untyped] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
}

/// **An embryo from `region`, joined to the process in `process_slot` through the real
/// `CONFIGURE`**, at program `index`'s code page and on `stack`. Returns `(tid, its TCB slot)`.
pub(super) fn join(region: u64, process_slot: u64, index: u64, stack: u64) -> (u64, u64) {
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
pub(super) fn try_join(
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

/// **Two threads of one process share its space, its capability table and an address wait.**
///
/// The waiter (`address_wait_tests`' program) and the waker run in one space, and the address wait word is one
/// word of it. Both pass slot 0 to `WAIT` and `WAKE`, inserted once through the waiter's TCB: the
/// waker can name it only because the table is the process's. The waker wakes the waiter (a
/// user-to-user handoff, where `address_wait_tests`' waker is the kernel), then ends itself with
/// `SYSTEM_CALL_EXIT_THREAD`, and the process goes on with one member. `DESTROY` then ends that member
/// too, and the space goes with the process.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.two_threads_of_one_process_share_its_space_its_table_and_an_address_wait.patch`
#[test_case]
fn two_threads_of_one_process_share_its_space_its_table_and_an_address_wait() {
    let region = crate::memory_region::create(32).expect("no region");
    let (space, page) = lay_out(region, &[super::address_wait_tests::WAITER, WAKER]);
    let (process, pid) = create_process(region, space);
    assert_eq!(
        sched::process_state(pid),
        Some((0, false)),
        "a new process has members"
    );

    let (waiter, waiter_tcb) = join(region, process, 0, STACK_VA);
    assert!(
        sched::current_capability(process).is_ok(),
        "CONFIGURE consumed the process capability it joined through",
    );
    let reader = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::READ.union(Rights::GRANT),
    ))
    .expect("grant");
    assert_eq!(
        call(
            waiter_tcb,
            moho_abi::thread_control_block::CAPABILITY_INSERT,
            reader,
            Rights::READ.bits() as u64,
            1, // slot 0
        ),
        Ok(0),
        "CAPABILITY_INSERT into a member refused",
    );
    let (waker, waker_tcb) = join(region, process, 1, STACK_B_VA);
    assert_eq!(
        sched::process_state(pid),
        Some((2, false)),
        "two joins, not two members"
    );

    let flags = PRIVATE | WIDTH_32_BITS;
    sched::start_thread_control_block(waiter, [0, VA, flags, 0]).expect("start the waiter");
    assert!(
        wait_for(5, || sched::address_wait_waiters(
            space,
            VirtualCpuAddress::new(VA)
        ) == 1),
        "the waiter never parked on the shared word",
    );
    sched::start_thread_control_block(waker, [0, VA, flags, 0]).expect("start the waker");
    assert!(
        wait_for(5, || !sched::is_thread_present(waker)),
        "the waker never ended itself with SYSTEM_CALL_EXIT_THREAD",
    );
    assert_eq!(
        word(page, 24),
        1,
        "the waker's WAKE through the shared slot 0 woke nobody",
    );
    assert!(
        wait_for(5, || word(page, 8) >= 2),
        "the woken waiter did not return",
    );
    assert_eq!(
        word(page, 16),
        0b11,
        "the waiter's results were {:#x}: a wake, then a changed word, and nothing else",
        word(page, 16),
    );
    assert_eq!(
        sched::process_state(pid),
        Some((1, false)),
        "one thread's SYSTEM_CALL_EXIT_THREAD ended its process, or left it with the wrong member count",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    assert!(
        wait_for(5, || !sched::is_thread_present(waiter)),
        "DESTROY did not end the process's last member",
    );
    assert_eq!(
        sched::process_state(pid),
        Some((0, true)),
        "the process outlived its members"
    );
    assert!(
        user_address_space_root(space).is_none(),
        "the process's space outlived the process and every member",
    );

    for slot in [process, waiter_tcb, waker_tcb, reader] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process's region did not come back");
}

/// **A member's `exit` ends its process, and the supervisor of its first member hears.**
///
/// The first member is supervised through the reserved fault slot of the process's table and spins
/// forever; the second calls `SYSTEM_CALL_EXIT`. The spinner is ended with its process, and its supervisor
/// receives the end, `EVENT_EXIT`, carried by the spinner it supervised, so `REAP` collects the
/// thread it built.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_members_exit_ends_its_process_and_the_supervisor_hears.patch`
#[test_case]
fn a_members_exit_ends_its_process_and_the_supervisor_hears() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER, EXITER]);
    let (process, pid) = create_process(region, space);

    let (spinner, spinner_tcb) = join(region, process, 0, STACK_VA);
    sched::thread_control_block_insert_capability(
        spinner,
        crate::capability_object::rendezvous_capability(supervisor, Rights::READ),
        Some(FAULT_RENDEZVOUS_SLOT),
    )
    .expect("insert the supervision endpoint");
    sched::start_thread_control_block(spinner, [0; 4]).expect("start the spinner");
    let (exiter, exiter_tcb) = join(region, process, 1, STACK_B_VA);
    sched::start_thread_control_block(exiter, [0; 4]).expect("start the exiter");

    // Bounded first, so a process the exit failed to end fails here rather than parking this test
    // in a receive nothing will ever answer.
    assert!(
        wait_for(5, || sched::with_binders(|b| b(spinner))
            != sched::Binder::CanRun),
        "the spinner outlived its process: a member's exit did not end it",
    );
    let msg = sched::ipc_receive(supervisor);
    assert_eq!(
        msg[0], EVENT_EXIT,
        "the supervisor heard {msg:?}, not the process's exit"
    );
    assert_eq!(
        msg[1], spinner,
        "the death came from thread {}, not the supervised member {spinner}",
        msg[1],
    );
    assert!(
        wait_for(5, || !sched::is_thread_present(exiter)),
        "the exiter never left"
    );
    sched::reap_supervised(supervisor, spinner).expect("the supervised member was not reapable");
    assert!(
        wait_for(5, || sched::process_state(pid)
            .is_none_or(|(m, ended)| m == 0 && ended)),
        "the process did not end with its members",
    );

    // `REAP` reclaims the region the supervised thread was built from, which here is the whole
    // process: its page, its space and both members.
    assert!(
        crate::memory_region::region_bounds(region).is_none(),
        "REAP left the process's region standing",
    );
    assert!(
        user_address_space_root(space).is_none(),
        "the space outlived its region"
    );
    for slot in [process, spinner_tcb, exiter_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// **A delegation a member was blocked sending dies with the member.** Its death is the only thing
/// its supervisor collects: `RECEIVE_CAPABILITY` installs nothing for a capability the member staged
/// for another endpoint.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_finished_members_staged_delegation_does_not_reach_its_supervisor.patch`
#[test_case]
fn a_finished_members_staged_delegation_does_not_reach_its_supervisor() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(3).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let door = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let secret = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[DELEGATOR, EXITER]);
    let (process, pid) = create_process(region, space);

    let (delegator, delegator_tcb) = join(region, process, 0, STACK_VA);
    for (slot, rendezvous, rights) in [
        (FAULT_RENDEZVOUS_SLOT, supervisor, Rights::READ),
        (0, door, Rights::WRITE),
        (1, secret, Rights::ALL),
    ] {
        sched::thread_control_block_insert_capability(
            delegator,
            crate::capability_object::rendezvous_capability(rendezvous, rights),
            Some(slot),
        )
        .expect("insert a capability");
    }
    let rights = moho_abi::rights::READ | moho_abi::rights::WRITE;
    let delegate = [0, moho_abi::rendezvous::SEND_CAPABILITY, 1, rights];
    sched::start_thread_control_block(delegator, delegate).expect("start the delegator");
    assert!(
        wait_for(5, || sched::rendezvous_waiting_senders(door) == 1),
        "the delegator never blocked in SEND_CAPABILITY",
    );
    let (exiter, exiter_tcb) = join(region, process, 1, STACK_B_VA);
    sched::start_thread_control_block(exiter, [0; 4]).expect("start the exiter");
    assert!(
        wait_for(5, || sched::rendezvous_waiting_senders(supervisor) == 1),
        "the delegator's death was never queued",
    );
    let msg = sched::inter_process_communication_receive_capability(supervisor);
    assert_eq!(
        msg[1],
        moho_abi::rendezvous::NO_CAPABILITY,
        "the supervisor was handed the delegation meant for another endpoint",
    );
    assert_eq!(
        [msg[0], msg[2]],
        [EVENT_EXIT, delegator],
        "the delivered words are not the delegator's death",
    );

    assert!(
        wait_for(5, || !sched::is_thread_present(exiter)),
        "the exiter never left"
    );
    sched::reap_supervised(supervisor, delegator).expect("the delegator was not reapable");
    assert!(
        wait_for(5, || sched::process_state(pid)
            .is_none_or(|(m, ended)| m == 0 && ended)),
        "the process did not end with its members",
    );
    for slot in [process, delegator_tcb, exiter_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// **The thread that ends itself**: `SYSTEM_CALL_EXIT_THREAD(0)`.
#[cfg(target_arch = "aarch64")]
pub(super) const THREAD_EXITER: &[u32] = &[0xD280_0000, 0xD280_0088, 0xD400_0001, 0x1400_0000];
#[cfg(target_arch = "riscv64")]
pub(super) const THREAD_EXITER: &[u32] = &[0x0000_0513, 0x0040_0893, 0x0000_0073, 0x0000_006F];
/// `xor edi, edi; mov eax, 4; system call; jmp .`, then a `nop`.
#[cfg(target_arch = "x86_64")]
pub(super) const THREAD_EXITER: &[u32] = &[0x04B8_FF31, 0x0F00_0000, 0x90FE_EB05];

/// The bytes of the current-CPU page `space` maps at `va`, through its own tables.
fn page_of(space: u64, va: u64) -> (u64, moho_abi::current_cpu::CurrentCpuPage) {
    let root = user_address_space_root(space).expect("the space is gone");
    let (phys, _) = crate::arch::mmu::translate_at(root, va).expect("no current-CPU page mapped");
    // SAFETY: a frame the space maps read-only for its thread, read here through the direct map;
    // the kernel is its only writer.
    let page = unsafe {
        moho_abi::current_cpu::CurrentCpuPage::new(mmu::phys_to_virt(phys).get() as *const _)
    };
    (phys.get(), page)
}

/// **Each member of a process has its own current-CPU page, carrying its own core and the
/// process's allowance** (§269 forks 6 and 7, and question 2 on pull request #1892).
///
/// `CONFIGURE` answers each joining thread's page: the first gets `PAGE_VA`, where every thread
/// read before, and the next the slot below it. The two pages are two frames, each running member's
/// names an online core, and both carry the allowance, which is the online count. A member that
/// ends gives its slot back to the next thread to join, and a process with every slot taken
/// refuses one more thread with `TableFull`.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.each_member_of_a_process_has_its_own_current_cpu_page.patch`
#[test_case]
fn each_member_of_a_process_has_its_own_current_cpu_page() {
    let region = crate::memory_region::create(64).expect("no region");
    let (space, _) = lay_out(region, &[SPINNER, THREAD_EXITER]);
    let (process, _) = create_process(region, space);
    let below = moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS.get() - page_frames::FRAME_BYTES;

    let (a, a_tcb, a_page) = try_join(region, process, 0, STACK_VA);
    let (b, b_tcb, b_page) = try_join(region, process, 0, STACK_B_VA);
    assert_eq!(
        a_page,
        Ok(moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS.get() as i64),
        "the first member's page"
    );
    assert_eq!(
        b_page,
        Ok(below as i64),
        "the second member's page is not the slot below"
    );
    sched::start_thread_control_block(a, [0; 4]).expect("start");
    sched::start_thread_control_block(b, [0; 4]).expect("start");

    let online = crate::smp::online_harts_mask();
    let ((a_phys, a_view), (b_phys, b_view)) = (
        page_of(space, moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS.get()),
        page_of(space, below),
    );
    assert_ne!(a_phys, b_phys, "two members read one current-CPU page");
    assert!(
        wait_for(5, || a_view.cpu().is_ok() && b_view.cpu().is_ok()),
        "a running member's page was never published",
    );
    for (who, view) in [("first", a_view), ("second", b_view)] {
        let cpu = view.cpu().expect("published above");
        assert!(
            online & (1 << cpu) != 0,
            "the {who} member's page names cpu {cpu}, not online"
        );
        assert_eq!(
            view.allowance().map(|n| n.get()),
            Ok(online.count_ones() as usize),
            "the {who} member's allowance is not the online count",
        );
    }

    // A member that ends gives its slot back: the next join takes the slot below again.
    let (exiter, exiter_tcb, exiter_page) = try_join(region, process, 1, STACK_B_VA);
    let third = below - page_frames::FRAME_BYTES;
    assert_eq!(exiter_page, Ok(third as i64), "the third member's page");
    sched::start_thread_control_block(exiter, [0; 4]).expect("start");
    assert!(
        wait_for(5, || !sched::is_thread_present(exiter)),
        "the exiter never left"
    );
    let (_, again_tcb, again_page) = try_join(region, process, 0, STACK_B_VA);
    assert_eq!(
        again_page,
        Ok(third as i64),
        "an ended member's slot was not reused"
    );

    // Fill every slot, then one more.
    let mut embryos = [0u64; moho_abi::current_cpu::THREAD_PAGE_SLOTS];
    let mut filled = 3;
    let refused = loop {
        let (_, tcb, page) = try_join(region, process, 0, STACK_B_VA);
        match page {
            Ok(_) => {
                embryos[filled] = tcb;
                filled += 1;
            }
            Err(e) => break (filled, e, tcb),
        }
    };
    assert_eq!(
        (refused.0, refused.1),
        (moho_abi::current_cpu::THREAD_PAGE_SLOTS, Error::TableFull),
        "a process took more threads than it has current-CPU page slots, or fewer",
    );

    assert_eq!(call(process, moho_abi::process::DESTROY, 0, 0, 0), Ok(0));
    assert!(
        wait_for(5, || !sched::is_thread_present(a)
            && !sched::is_thread_present(b)),
        "DESTROY did not end the running members",
    );
    for slot in [process, a_tcb, b_tcb, exiter_tcb, again_tcb, refused.2]
        .into_iter()
        .chain(embryos.into_iter().filter(|&s| s != 0))
    {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
}

/// **Every refusal the process contract states**, each with its error: `CONFIGURE` through a process
/// capability without `BIND` (`NotPermitted`), a second holder of a held space (`WrongState`), an
/// embryo whose own table holds a slot the process's table already holds (`SlotOccupied`), and, once
/// the process has ended, a join or a member's `START` (`Gone`). And what a clean join does with an
/// embryo's own capabilities: they move into the process's table, where every member sees them.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_process_refuses_what_its_contract_refuses.patch`
#[test_case]
fn a_process_refuses_what_its_contract_refuses() {
    let region = crate::memory_region::create(32).expect("no region");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, pid) = create_process(region, space);
    let tcb_of = |tid| {
        sched::grant(crate::capability_object::thread_control_block_capability(
            tid,
            Rights::ALL,
        ))
        .expect("grant")
    };
    let configure = |tcb, through| {
        call(
            tcb,
            moho_abi::thread_control_block::CONFIGURE,
            CODE_VA,
            STACK_VA + page_frames::FRAME_BYTES,
            through,
        )
    };

    let unbound = sched::grant(crate::capability_object::process_capability(
        pid,
        Rights::ALL.intersection(Rights::from_bits_truncate(!Rights::BIND.bits())),
    ))
    .expect("grant");
    let a = sched::create_thread_control_block(region).expect("no tcb");
    let a_tcb = tcb_of(a);
    assert_eq!(
        configure(a_tcb, unbound),
        Err(Error::NotPermitted),
        "a process capability without BIND joined a thread",
    );

    let untyped =
        sched::grant(crate::capability_object::memory_region_capability(region)).expect("grant");
    let again = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::WRITE,
    ))
    .expect("grant");
    assert_eq!(
        call(
            untyped,
            moho_abi::memory_region::RETYPE_OBJECT,
            moho_abi::object_type::PROCESS,
            again,
            0
        ),
        Err(Error::WrongState),
        "a second process took a space another already holds",
    );

    // b joins carrying slot 5 in its own table, which moves into the process's.
    let b = sched::create_thread_control_block(region).expect("no tcb");
    let b_tcb = tcb_of(b);
    sched::thread_control_block_insert_capability(
        b,
        crate::capability_object::memory_region_capability(region),
        Some(5),
    )
    .expect("insert into b's own table");
    assert!(configure(b_tcb, process).is_ok(), "premise: a clean join");
    assert!(
        sched::with_capability_table(b, |t| crate::capability_object::occupied_key(t, 5)
            .is_some())
        .unwrap_or(false),
        "a joining embryo's capability did not move into its process's table",
    );
    // a, carrying slot 5 too, would put two capabilities in one slot of the shared table.
    sched::thread_control_block_insert_capability(
        a,
        crate::capability_object::memory_region_capability(region),
        Some(5),
    )
    .expect("insert into a's own table");
    assert_eq!(
        configure(a_tcb, process),
        Err(Error::SlotOccupied),
        "an embryo joined a process whose table already held a slot it carries",
    );
    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    assert_eq!(
        sched::start_thread_control_block(b, [0; 4]),
        Err(Error::Gone),
        "a member of an ended process started",
    );
    let c = sched::create_thread_control_block(region).expect("no tcb");
    let c_tcb = tcb_of(c);
    assert_eq!(
        configure(c_tcb, process),
        Err(Error::Gone),
        "a thread joined an ended process",
    );

    for slot in [process, unbound, untyped, again, a_tcb, b_tcb, c_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
}

/// **`CONFIGURE` refuses a thread that already belongs to a process**, with `WrongState`: an
/// embryo that joined one is not given an address space of its own.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.configure_refuses_a_thread_that_belongs_to_a_process.patch`
#[test_case]
fn configure_refuses_a_thread_that_belongs_to_a_process() {
    let region = crate::memory_region::create(32).expect("no region");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, _) = create_process(region, space);
    let (_, member) = join(region, process, 0, STACK_VA);
    let (other, _) = lay_out(region, &[SPINNER]);
    let other = sched::grant(crate::capability_object::address_space_capability(
        other,
        Rights::WRITE,
    ))
    .expect("grant");
    assert_eq!(
        call(
            member,
            moho_abi::thread_control_block::CONFIGURE,
            CODE_VA,
            STACK_VA + page_frames::FRAME_BYTES,
            other,
        ),
        Err(Error::WrongState),
        "CONFIGURE took a thread that belongs to a process",
    );
    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    for slot in [process, member, other] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
}

/// **Destroying the region a process lives in ends it, members elsewhere included.** The process
/// and its space come from one region and its member's TCB from another, so the member is not a
/// resident of the region being destroyed. The first `DESTROY` of the region is refused while the
/// member runs and ends it; the owner's retry reclaims the region, and the space is gone with the
/// process.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_destroyed_region_ends_the_process_in_it_and_its_members.patch`
#[test_case]
fn a_destroyed_region_ends_the_process_in_it_and_its_members() {
    let region = crate::memory_region::create(32).expect("no region");
    let threads = crate::memory_region::create(2).expect("no thread region");
    let (space, _) = lay_out(region, &[SPINNER]);
    let (process, pid) = create_process(region, space);
    let (member, member_tcb) = join(threads, process, 0, STACK_VA);
    sched::start_thread_control_block(member, [0; 4]).expect("start");
    assert!(
        sched::reclaim_region(region).is_err(),
        "a region was reclaimed from under a process whose member still ran",
    );
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "the retry never reclaimed the process's region",
    );
    // The member's reaper leaves the process under the scheduler's lock, which is what lets the
    // retry succeed, and takes the thread out of the table after releasing it, on its own core.
    assert!(
        wait_for(5, || !sched::is_thread_present(member)),
        "the member outlived its process"
    );
    assert_eq!(
        sched::process_state(pid),
        None,
        "the process outlived its region"
    );
    assert!(
        user_address_space_root(space).is_none(),
        "the space outlived its process"
    );
    for slot in [process, member_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(threads).expect("the thread region did not come back");
}

/// Give `tid`, an embryo that has joined its process, `supervisor` as its supervision rendezvous.
pub(super) fn supervise(tid: u64, supervisor: sched::RendezvousId) {
    sched::thread_control_block_insert_capability(
        tid,
        crate::capability_object::rendezvous_capability(supervisor, Rights::READ),
        Some(FAULT_RENDEZVOUS_SLOT),
    )
    .expect("insert the supervision endpoint");
}

/// **A refused `REAP` keeps the corpse, its report and its retry.** The corpse and its process's
/// page come from one region and a running member's thread control block from another, so `REAP`
/// answers `WrongState` until that member is gone. The refusal leaves the member running, the
/// unread death message queued, the corpse supervised and the process live. Once the process's
/// holder destroys it, a later `REAP` collects the corpse.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_reap_refused_by_a_member_elsewhere_keeps_the_corpse_and_its_report.patch`
#[test_case]
fn a_reap_refused_by_a_member_elsewhere_keeps_the_corpse_and_its_report() {
    let region = crate::memory_region::create(32).expect("no region");
    let threads = crate::memory_region::create(2).expect("no thread region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER, THREAD_EXITER]);
    let (process, pid) = create_process(region, space);

    let (spinner, spinner_tcb) = join(threads, process, 0, STACK_VA);
    sched::start_thread_control_block(spinner, [0; 4]).expect("start the spinner");
    let (corpse, corpse_tcb) = join(region, process, 1, STACK_B_VA);
    supervise(corpse, supervisor);
    sched::start_thread_control_block(corpse, [0; 4]).expect("start the corpse");
    assert!(
        wait_for(5, || sched::with_binders(|b| b(corpse))
            != sched::Binder::CanRun),
        "the member never ended itself",
    );

    assert_eq!(
        sched::reap_supervised(supervisor, corpse),
        Err(Error::WrongState),
        "a corpse was reaped from under a process whose member still ran",
    );
    assert!(
        sched::is_thread_present(corpse),
        "a refused REAP removed the corpse",
    );
    assert_eq!(
        sched::rendezvous_waiting_senders(supervisor),
        1,
        "a refused REAP removed the unread death message",
    );
    assert_eq!(
        sched::with_binders(|b| b(spinner)),
        sched::Binder::CanRun,
        "a refused REAP ended the running member",
    );
    assert_eq!(
        sched::process_state(pid),
        Some((2, false)),
        "a refused REAP ended the process whose member still ran",
    );
    let msg = sched::ipc_receive(supervisor);
    assert_eq!(
        (msg[0], msg[1]),
        (EVENT_EXIT, corpse),
        "the supervisor heard {msg:?}, not the corpse's exit",
    );
    // Collecting a corpse is not killing: the member ends only when its process's holder ends it.
    sched::destroy_process(pid).expect("destroy the process");
    assert!(
        wait_for(5, || match sched::reap_supervised(supervisor, corpse) {
            Ok(()) => true,
            Err(refusal) => {
                assert_eq!(refusal, Error::WrongState, "a retried REAP lost the corpse");
                false
            }
        }),
        "the retry never reaped the corpse",
    );
    assert_eq!(
        sched::process_state(pid),
        None,
        "the process outlived its region"
    );
    assert!(
        wait_for(5, || !sched::is_thread_present(spinner)),
        "the running member outlived its process"
    );

    for slot in [process, spinner_tcb, corpse_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    for region in [threads, endpoints] {
        sched::reclaim_region(region).expect("a region did not come back");
    }
}

/// **`REAP` never ends a live thread that shares the corpse's region, and its refusal changes
/// nothing** (#4687). A running member's thread control block comes from the corpse's own region, so
/// collecting the corpse would reclaim it too. `REAP` is authorized by a read of the supervision
/// rendezvous, to collect a corpse and nothing more (§32 (a supervisor may collect a corpse
/// without being able to build one)), so it answers `WrongState` and leaves the member running
/// unkilled, the corpse present and its unread death message queued. It collects
/// the corpse once the process's holder has destroyed the process.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_reap_never_ends_a_live_thread_in_the_corpses_region.patch`
#[test_case]
fn a_reap_never_ends_a_live_thread_in_the_corpses_region() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[SPINNER, THREAD_EXITER]);
    let (process, pid) = create_process(region, space);

    let (spinner, spinner_tcb) = join(region, process, 0, STACK_VA);
    sched::start_thread_control_block(spinner, [0; 4]).expect("start the spinner");
    let (corpse, corpse_tcb) = join(region, process, 1, STACK_B_VA);
    supervise(corpse, supervisor);
    sched::start_thread_control_block(corpse, [0; 4]).expect("start the corpse");
    assert!(
        wait_for(5, || sched::with_binders(|b| b(corpse))
            != sched::Binder::CanRun),
        "the corpse never ended itself",
    );

    assert_eq!(
        sched::reap_supervised(supervisor, corpse),
        Err(Error::WrongState),
        "a corpse was reaped from under a live thread in its own region",
    );
    assert!(
        sched::is_thread_present(corpse),
        "a refused REAP removed the corpse",
    );
    assert_eq!(
        sched::rendezvous_waiting_senders(supervisor),
        1,
        "a refused REAP removed the unread death message",
    );
    // An armed kill ends the spinner at its next preemption, and two seconds of ticks charged to
    // the spinner itself are many preemptions, where a wait on progress ran to its 20-second
    // backstop because the spinner always counts as progress.
    assert!(
        crate::testing::wait_on_thread(spinner, || {
            sched::with_binders(|b| b(spinner)) != sched::Binder::CanRun
        })
        .is_err(),
        "a refused REAP ended the live thread in the corpse's region",
    );
    assert_eq!(
        sched::process_state(pid).map(|(_, ended)| ended),
        Some(false),
        "a refused REAP ended the process",
    );
    let msg = sched::ipc_receive(supervisor);
    assert_eq!(
        (msg[0], msg[1]),
        (EVENT_EXIT, corpse),
        "the supervisor heard {msg:?}, not the corpse's exit",
    );

    sched::destroy_process(pid).expect("destroy the process");
    assert!(
        wait_for(5, || match sched::reap_supervised(supervisor, corpse) {
            Ok(()) => true,
            Err(refusal) => {
                assert_eq!(refusal, Error::WrongState, "a retried REAP lost the corpse");
                false
            }
        }),
        "the retry never reaped the corpse",
    );
    assert!(
        !sched::is_thread_present(spinner),
        "the spinner outlived the region its page came from",
    );

    for slot in [process, spinner_tcb, corpse_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// **Two corpses, each a member of the process in the other's region, are both reapable.** A `REAP`
/// refuses only for a member that can still run, so neither corpse waits for the other.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.corpses_in_each_others_processes_are_both_reapable.patch`
#[test_case]
fn corpses_in_each_others_processes_are_both_reapable() {
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let regions = [(); 2].map(|()| crate::memory_region::create(32).expect("no region"));
    let processes = regions.map(|region| {
        let (space, _) = lay_out(region, &[THREAD_EXITER]);
        create_process(region, space).0
    });
    let corpses = [0, 1].map(|i| {
        let (tid, tcb) = join(regions[i], processes[1 - i], 0, STACK_VA);
        supervise(tid, supervisor);
        sched::start_thread_control_block(tid, [0; 4]).expect("start");
        assert!(
            wait_for(5, || sched::with_binders(|b| b(tid))
                != sched::Binder::CanRun),
            "the member never ended itself",
        );
        (tid, tcb)
    });
    for (tid, _) in corpses {
        // A corpse still leaving its core refuses, for a moment.
        assert!(
            wait_for(5, || sched::reap_supervised(supervisor, tid).is_ok()),
            "a corpse waited for the other to be reaped",
        );
    }
    for slot in [processes[0], processes[1], corpses[0].1, corpses[1].1] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// Give `waiter`, an embryo at [`super::address_wait_tests::WAITER`], `space` in slot 0, start it
/// and wait until it sleeps on its address wait, off its core. It is the only member of `pid`. The
/// wait lists a waiter before its switch, and a waiter killed in that gap finishes itself there.
fn park_waiter(waiter: u64, space: u64, pid: sched::ProcessId) {
    sched::thread_control_block_insert_capability(
        waiter,
        crate::capability_object::address_space_capability(space, Rights::READ),
        Some(0),
    )
    .expect("insert the address space");
    sched::start_thread_control_block(waiter, [0, VA, PRIVATE | WIDTH_32_BITS, 0]).expect("start");
    assert!(
        wait_for(5, || sched::address_wait_waiters(
            space,
            VirtualCpuAddress::new(VA)
        ) == 1),
        "the waiter never parked",
    );
    assert!(
        wait_for(5, || sched::is_process_asleep(pid)),
        "the waiter never left its core",
    );
}

/// **A blocked member elsewhere does not hold its process's region.** The process's page comes from
/// one region and a member's thread control block from another, and the member is parked on an
/// address wait. Destroying the process's region ends that member where it is blocked and succeeds;
/// the member's own region comes back afterwards.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_blocked_member_elsewhere_does_not_hold_the_region_of_its_process.patch`
#[test_case]
fn a_blocked_member_elsewhere_does_not_hold_the_region_of_its_process() {
    let region = crate::memory_region::create(32).expect("no region");
    let threads = crate::memory_region::create(2).expect("no thread region");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER]);
    let (process, pid) = create_process(region, space);
    let (waiter, waiter_tcb) = join(threads, process, 0, STACK_VA);
    park_waiter(waiter, space, pid);
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "a member that can never run again held its process's region",
    );
    assert_eq!(
        sched::process_state(pid),
        None,
        "the process outlived its region"
    );
    for slot in [process, waiter_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(5, || sched::reclaim_region(threads).is_ok()),
        "the member's region did not come back",
    );
}

/// **A member elsewhere that was killed on its way into a block does not hold its process's region.**
/// It is parked and killed, off its core, with nothing to wake it, so a pass that only waited for it
/// would refuse for good. `sched::strand_member` stages that outcome of a race.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_member_elsewhere_stranded_killed_does_not_hold_the_region_of_its_process.patch`
#[test_case]
fn a_member_elsewhere_stranded_killed_does_not_hold_the_region_of_its_process() {
    let region = crate::memory_region::create(32).expect("no region");
    let threads = crate::memory_region::create(2).expect("no thread region");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER]);
    let (process, pid) = create_process(region, space);
    let (waiter, waiter_tcb) = join(threads, process, 0, STACK_VA);
    park_waiter(waiter, space, pid);
    sched::strand_member(pid, waiter);
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "a stranded member held its process's region",
    );
    assert_eq!(
        sched::process_state(pid),
        None,
        "the process outlived its region"
    );
    for slot in [process, waiter_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(5, || sched::reclaim_region(threads).is_ok()),
        "the member's region did not come back",
    );
}

/// **A refused pass leaves a corpse elsewhere in its process**, whose own sweep then reaps it without
/// waiting for the corpse's region. One member is parked and one runs, both outside the region
/// being destroyed: the pass finishes the first and is refused by the second.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_refused_pass_leaves_a_corpse_elsewhere_to_its_process.patch`
#[test_case]
fn a_refused_pass_leaves_a_corpse_elsewhere_to_its_process() {
    let region = crate::memory_region::create(32).expect("no region");
    let threads = crate::memory_region::create(4).expect("no thread region");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER, SPINNER]);
    let (process, pid) = create_process(region, space);
    let (waiter, waiter_tcb) = join(threads, process, 0, STACK_VA);
    park_waiter(waiter, space, pid);
    let (spinner, spinner_tcb) = join(threads, process, 1, STACK_B_VA);
    sched::start_thread_control_block(spinner, [0; 4]).expect("start the spinner");
    assert!(
        sched::reclaim_region(region).is_err(),
        "a region was reclaimed from under a process whose member still ran",
    );
    assert!(
        wait_for(5, || !sched::is_thread_present(waiter)),
        "a refused pass took a corpse from the sweep of its process",
    );
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "the retry never reclaimed the process's region",
    );
    for slot in [process, waiter_tcb, spinner_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(5, || sched::reclaim_region(threads).is_ok()),
        "the thread region did not come back",
    );
}

/// **A corpse elsewhere keeps its unread report when its process's region goes.** The supervisor
/// receives it afterwards and reaps the corpse.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.an_unread_corpse_elsewhere_keeps_its_report.patch`
#[test_case]
fn an_unread_corpse_elsewhere_keeps_its_report() {
    let region = crate::memory_region::create(32).expect("no region");
    let threads = crate::memory_region::create(2).expect("no thread region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[THREAD_EXITER]);
    let (process, pid) = create_process(region, space);
    let (corpse, corpse_tcb) = join(threads, process, 0, STACK_VA);
    supervise(corpse, supervisor);
    sched::start_thread_control_block(corpse, [0; 4]).expect("start");
    assert!(
        wait_for(5, || sched::rendezvous_waiting_senders(supervisor) == 1),
        "the death was never queued",
    );
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "a corpse elsewhere held its process's region",
    );
    assert_eq!(
        sched::process_state(pid),
        None,
        "the process outlived its region"
    );
    assert_eq!(
        sched::rendezvous_waiting_senders(supervisor),
        1,
        "the unread death message went with the region",
    );
    let msg = sched::ipc_receive(supervisor);
    assert_eq!(
        (msg[0], msg[1]),
        (EVENT_EXIT, corpse),
        "the supervisor heard {msg:?}, not the corpse's exit",
    );
    sched::reap_supervised(supervisor, corpse).expect("the detached corpse was not reapable");
    for slot in [process, corpse_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// **A resident stranded killed on its way into a block reports its process's end.** The supervised
/// waiter is parked and killed, off its core, when its region's reclaim finishes it; a running member
/// refuses the pass, so its report is still queued afterwards. `sched::strand_member` stages the race's
/// outcome.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_stranded_resident_reports_the_end_of_its_process.patch`
#[test_case]
fn a_stranded_resident_reports_the_end_of_its_process() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER, SPINNER]);
    let (process, pid) = create_process(region, space);
    let (waiter, waiter_tcb) = join(region, process, 0, STACK_VA);
    supervise(waiter, supervisor);
    park_waiter(waiter, space, pid);
    let (spinner, spinner_tcb) = join(region, process, 1, STACK_B_VA);
    sched::start_thread_control_block(spinner, [0; 4]).expect("start the spinner");
    sched::strand_member(pid, waiter);
    assert!(
        sched::reclaim_region(region).is_err(),
        "a region was reclaimed from under a running resident",
    );
    assert_eq!(
        sched::rendezvous_waiting_senders(supervisor),
        1,
        "a stranded resident was finished with no report",
    );
    let msg = sched::ipc_receive(supervisor);
    assert_eq!(
        (msg[0], msg[1]),
        (EVENT_EXIT, waiter),
        "the supervisor heard {msg:?}, not the waiter's end",
    );
    for slot in [process, waiter_tcb, spinner_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "the region did not come back",
    );
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
}

/// **A corpse whose supervisor's rendezvous is destroyed waits on nothing.** Its unread report goes
/// with the rendezvous, and it names no queue that is gone.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_corpse_waits_on_nothing_once_its_rendezvous_is_destroyed.patch`
#[test_case]
fn a_corpse_waits_on_nothing_once_its_rendezvous_is_destroyed() {
    let region = crate::memory_region::create(32).expect("no region");
    let endpoints = crate::memory_region::create(1).expect("no endpoint region");
    let supervisor = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let (space, _) = lay_out(region, &[THREAD_EXITER]);
    let (process, _) = create_process(region, space);
    let (corpse, corpse_tcb) = join(region, process, 0, STACK_VA);
    supervise(corpse, supervisor);
    sched::start_thread_control_block(corpse, [0; 4]).expect("start");
    assert!(
        wait_for(5, || sched::rendezvous_waiting_senders(supervisor) == 1),
        "the death was never queued",
    );
    sched::reclaim_region(endpoints).expect("the endpoint region did not come back");
    let death =
        sched::thread_death_disposition(corpse).expect("the corpse went with the rendezvous");
    assert_eq!(death.state, crate::thread::State::Dead, "{death:?}");
    assert_eq!(
        death.wait_on, None,
        "the corpse still names a queue that is gone"
    );
    for slot in [process, corpse_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "the region did not come back",
    );
}

/// **A member stranded killed on an address wait is finished and reaped, not kept forever.** A member that
/// was mid-way into blocking when its process ended is marked killed rather than finished, because
/// it is still on its core; once its switch-out completes it is parked with nothing left to wake
/// it. CI's `thead-c906` leg met it as `rayon`'s workers, which spin and then sleep. The race cannot
/// be staged on demand, so this stages its outcome (`sched::strand_member`) and asks the sweep that
/// runs after a departing member's reap to clear it: the member is gone, nothing is left on the
/// address wait, and the process has no member and no space.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_member_stranded_killed_on_an_address_wait_is_finished_and_reaped.patch`
#[test_case]
fn a_member_stranded_killed_on_an_address_wait_is_finished_and_reaped() {
    let region = crate::memory_region::create(32).expect("no region");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER]);
    let (process, pid) = create_process(region, space);
    let (waiter, waiter_tcb) = join(region, process, 0, STACK_VA);
    let reader = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::READ.union(Rights::GRANT),
    ))
    .expect("grant");
    assert_eq!(
        call(
            waiter_tcb,
            moho_abi::thread_control_block::CAPABILITY_INSERT,
            reader,
            Rights::READ.bits() as u64,
            1, // slot 0
        ),
        Ok(0),
        "CAPABILITY_INSERT into a member refused",
    );
    sched::start_thread_control_block(waiter, [0, VA, PRIVATE | WIDTH_32_BITS, 0]).expect("start");
    assert!(
        wait_for(5, || sched::address_wait_waiters(
            space,
            VirtualCpuAddress::new(VA)
        ) == 1),
        "the waiter never parked",
    );
    assert!(
        wait_for(5, || sched::is_process_asleep(pid)),
        "the waiter never left its core",
    );

    sched::strand_member(pid, waiter);
    sched::reap_corpses_now(pid);
    assert!(
        wait_for(5, || !sched::is_thread_present(waiter)),
        "a member stranded killed on an address wait was never finished",
    );
    assert_eq!(
        sched::address_wait_waiters(space, VirtualCpuAddress::new(VA)),
        0,
        "the finished member is still on the address wait"
    );
    assert_eq!(
        sched::process_state(pid),
        Some((0, true)),
        "the process kept its member"
    );
    assert!(
        wait_for(5, || user_address_space_root(space).is_none()),
        "the process's space outlived its last member",
    );

    for slot in [process, waiter_tcb, reader] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "the process's region did not come back"
    );
}

/// **A member killed while still switching out into a block finishes itself once it is off its
/// core.** The race this stages: a member passes `schedule`'s kill check, blocks on an address wait,
/// and its process ends while its core is still switching away from it. The end can only mark it
/// killed, and the sweep after the end skips it, since it is still on its core; nothing will ever
/// wake it. This stages that moment (`sched::strand_member_mid_switch`), runs the sweep, which
/// must leave the member alone, and then ends the staged switch-out
/// (`sched::finish_switch_out_now`): the member is finished and reaped there, nothing is left on
/// the address wait, and the process has no member and no space.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_member_killed_while_switching_out_finishes_itself_once_off_its_core.patch`
#[test_case]
fn a_member_killed_while_switching_out_finishes_itself_once_off_its_core() {
    let region = crate::memory_region::create(32).expect("no region");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER]);
    let (process, pid) = create_process(region, space);
    let (waiter, waiter_tcb) = join(region, process, 0, STACK_VA);
    park_waiter(waiter, space, pid);

    sched::strand_member_mid_switch(pid, waiter);
    sched::reap_corpses_now(pid);
    assert!(
        sched::is_thread_present(waiter),
        "the sweep took a member that was still on its core",
    );
    sched::finish_switch_out_now(waiter);
    assert!(
        wait_for(5, || !sched::is_thread_present(waiter)),
        "a member killed while switching out was never finished",
    );
    assert_eq!(
        sched::address_wait_waiters(space, VirtualCpuAddress::new(VA)),
        0,
        "the finished member is still on the address wait"
    );
    assert_eq!(
        sched::process_state(pid),
        Some((0, true)),
        "the process kept its member"
    );
    assert!(
        wait_for(5, || user_address_space_root(space).is_none()),
        "the process's space outlived its last member",
    );

    for slot in [process, waiter_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "the process's region did not come back"
    );
}

/// How many members [`destroying_a_process_walks_the_thread_table_once_for_all_its_members`] parks.
const PARKED_MEMBERS: usize = 8;

/// **Destroying a process walks the thread table once for all its members, not once for each.**
/// Eight members are parked on one address wait, and the process is destroyed. Ending it and
/// reaping what it left each look at every thread at most once (`sched::take_teardown_visits`),
/// so the whole teardown looks at no more than twice the threads there are, give or take the eight.
/// A teardown that started its search again at the first thread after each member it ended would
/// look at the table's first threads eight times over.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.destroying_a_process_walks_the_thread_table_once_for_all_its_members.patch`
#[test_case]
fn destroying_a_process_walks_the_thread_table_once_for_all_its_members() {
    let region = crate::memory_region::create(48).expect("no region");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER]);
    let (process, pid) = create_process(region, space);
    // The waiter never touches its stack, so every member can be given the same one.
    let members: [(u64, u64); PARKED_MEMBERS] =
        core::array::from_fn(|_| join(region, process, 0, STACK_VA));
    // Members share their process's capability table, so one insert gives every one the space.
    sched::thread_control_block_insert_capability(
        members[0].0,
        crate::capability_object::address_space_capability(space, Rights::READ),
        Some(0),
    )
    .expect("insert the address space");
    for &(waiter, _) in &members {
        sched::start_thread_control_block(waiter, [0, VA, PRIVATE | WIDTH_32_BITS, 0])
            .expect("start");
    }
    assert!(
        wait_for(5, || sched::address_wait_waiters(
            space,
            VirtualCpuAddress::new(VA)
        ) == PARKED_MEMBERS),
        "the members never all parked",
    );
    assert!(
        wait_for(5, || sched::is_process_asleep(pid)),
        "a member never left its core",
    );

    let threads = sched::thread_count();
    let _ = sched::take_teardown_visits();
    sched::destroy_process(pid).expect("DESTROY");
    let visits = sched::take_teardown_visits();
    assert!(
        visits <= 2 * threads + PARKED_MEMBERS,
        "tearing down {PARKED_MEMBERS} members looked at {visits} threads, of {threads}",
    );
    for &(waiter, _) in &members {
        assert!(
            wait_for(5, || !sched::is_thread_present(waiter)),
            "a parked member outlived its process",
        );
    }
    assert_eq!(
        sched::process_state(pid),
        Some((0, true)),
        "the process kept a member"
    );

    let _ = sched::delete_current_capability(process);
    for &(_, tcb) in &members {
        let _ = sched::delete_current_capability(tcb);
    }
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "the process's region did not come back"
    );
}

/// **The replier.** Start arguments: a capability slot, the address of its own cell, a word, the
/// address of the go word. Stores `1` in its cell, spins until the go word is not zero, invokes
/// `REPLY` on the slot with the word, stores the result at `+8` of its cell, then
/// `SYSTEM_CALL_EXIT_THREAD(0)`.
#[cfg(target_arch = "aarch64")]
const REPLIER: &[u32] = &[
    0xAA00_03F3,                                          // mov  x19, x0
    0xAA01_03F4,                                          // mov  x20, x1
    0xAA02_03F5,                                          // mov  x21, x2
    0xD280_0029,                                          // mov  x9, #1
    0xF900_0289,                                          // str  x9, [x20]
    0xF940_006A,                                          // ldr  x10, [x3]
    0xB4FF_FFEA,                                          // cbz  x10, .-4
    0xAA13_03E0,                                          // mov  x0, x19
    0xD280_0001 | ((moho_abi::reply::REPLY as u32) << 5), // movz x1, #REPLY
    0xAA15_03E2,                                          // mov  x2, x21
    0xD280_0003,                                          // mov  x3, #0
    0xD280_0004,                                          // mov  x4, #0
    0xD280_0048,                                          // mov  x8, #2  (SYSTEM_CALL_INVOKE)
    0xD400_0001,                                          // svc  #0
    0xF900_0680,                                          // str  x0, [x20, #8]
    0xD280_0000,                                          // mov  x0, #0
    0xD280_0001,                                          // mov  x1, #0
    0xD280_0002,                                          // mov  x2, #0
    0xD280_0003,                                          // mov  x3, #0
    0xD280_0004,                                          // mov  x4, #0
    0xD280_0088,                                          // mov  x8, #4  (SYSTEM_CALL_EXIT_THREAD)
    0xD400_0001,                                          // svc  #0
    0x1400_0000,                                          // b    .
];
#[cfg(target_arch = "riscv64")]
const REPLIER: &[u32] = &[
    0x0005_0913,                                                        // mv   s2, a0
    0x0005_8993,                                                        // mv   s3, a1
    0x0006_0A13,                                                        // mv   s4, a2
    0x0010_0293,                                                        // li   t0, 1
    0x0059_B023,                                                        // sd   t0, 0(s3)
    0x0006_B303,                                                        // ld   t1, 0(a3)
    0xFE03_0EE3,                                                        // beqz t1, .-4
    0x0009_0513,                                                        // mv   a0, s2
    0x0000_05B7 | ((moho_abi::reply::REPLY as u32 + 0x800) & 0xF_F000), // lui a1, %hi(REPLY)
    0x0005_8593 | ((moho_abi::reply::REPLY as u32) << 20),              // addi a1, a1, %lo(REPLY)
    0x000A_0613,                                                        // mv   a2, s4
    0x0000_0693,                                                        // li   a3, 0
    0x0000_0713,                                                        // li   a4, 0
    0x0020_0893, // li   a7, 2             (SYSTEM_CALL_INVOKE)
    0x0000_0073, // ecall
    0x00A9_B423, // sd   a0, 8(s3)
    0x0000_0513, // li   a0, 0
    0x0000_0593, // li   a1, 0
    0x0000_0613, // li   a2, 0
    0x0000_0693, // li   a3, 0
    0x0000_0713, // li   a4, 0
    0x0040_0893, // li   a7, 4             (SYSTEM_CALL_EXIT_THREAD)
    0x0000_0073, // ecall
    0x0000_006F, // j    .
];
/// `mov r12, rdi; mov r13, rsi; mov r14, rdx; mov qword [r13], 1; mov rax, [rcx]; test rax, rax;
/// jz .-6; mov rdi, r12; mov esi, REPLY; mov rdx, r14; xor r10d, r10d; xor r8d, r8d; mov eax, 2;
/// system call; mov [r13 + 8], rdi; xor edi, edi; xor esi, esi; xor edx, edx; xor r10d, r10d;
/// xor r8d, r8d; mov eax, 4; system call; jmp .`, then `nop`s to a word.
#[cfg(target_arch = "x86_64")]
const REPLIER: &[u32] = &[
    0x49FC_8949,
    0x8949_F589,
    0x45C7_49D6,
    0x0000_0100,
    0x018B_4800,
    0x74C0_8548,
    0xE789_4CF8,
    0x0000_00BE | ((moho_abi::reply::REPLY as u32) << 8),
    0xF289_4C00,
    0x45D2_3145,
    0x02B8_C031,
    0x0F00_0000,
    0x7D89_4905,
    0x31FF_3108,
    0x45D2_31F6,
    0x3145_D231,
    0x0004_B8C0,
    0x050F_0000,
    0x9090_FEEB,
    0x9090_9090,
];

/// **Two threads of one process answer through one `Reply`, and exactly one answer is taken**
/// (milestone 959 (a reply is consumed and delivered under one hold)).
///
/// Each round, both members of the process spin until the go word is set, then `REPLY` on one slot
/// of the table they share. The client's next call is to a second server, which answers it only
/// after both members have finished, so an answer the second member delivered late would be what
/// that call returns. One member gets 0 and the other `NoSuchSlot`.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.one_of_two_threads_holding_one_reply_answers_and_the_other_has_no_such_slot.patch`
#[test_case]
fn one_of_two_threads_holding_one_reply_answers_and_the_other_has_no_such_slot() {
    use core::sync::atomic::{AtomicU64, Ordering};
    const ROUNDS: u64 = 32;
    const GO: u64 = 64;
    const SECOND: u64 = 0xB2;
    static ANSWERS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    static FINISHED: AtomicU64 = AtomicU64::new(0);
    FINISHED.store(0, Ordering::SeqCst);

    let endpoints = crate::memory_region::create(2).expect("no region for the rendezvous");
    let first = sched::create_rendezvous_from(endpoints).expect("no first rendezvous");
    let second = sched::create_rendezvous_from(endpoints).expect("no second rendezvous");
    let client = sched::spawn(move || {
        for round in 0..ROUNDS {
            let a = sched::ipc_call(first, [round, 0]);
            let b = sched::ipc_call(second, [round, 0]);
            ANSWERS[0].store(a[0], Ordering::SeqCst);
            ANSWERS[1].store(b[0], Ordering::SeqCst);
            FINISHED.fetch_add(1, Ordering::SeqCst);
        }
    })
    .expect("spawn the client");

    for round in 0..ROUNDS {
        // A process per round: it ends with the last of its two members.
        let region = crate::memory_region::create(32).expect("no region");
        let (space, page) = lay_out(region, &[REPLIER]);
        let store = |offset: u64, value: u64| {
            // SAFETY: a data frame retyped for this test, through the direct map.
            unsafe {
                core::ptr::write_volatile(
                    (mmu::phys_to_virt(PhysicalMemoryAddress::new(page)).get() + offset)
                        as *mut u64,
                    value,
                );
            }
        };
        store(GO, 0);
        let (process, _) = create_process(region, space);
        let members = [STACK_VA, STACK_B_VA].map(|stack| join(region, process, 0, stack));

        let own = sched::inter_process_communication_receive_capability(first)[1];
        let reply = sched::current_capability(own).expect("no Reply to the first call");
        let shared = sched::thread_control_block_insert_capability(members[0].0, reply, None)
            .expect("file the Reply in the table the members share");
        sched::delete_current_capability(own).expect("drop the test's own copy");
        for (i, (tid, _)) in members.iter().enumerate() {
            let i = i as u64;
            sched::start_thread_control_block(*tid, [shared, VA + 16 * i, 1 + i, VA + GO])
                .expect("start a member");
        }
        assert!(
            wait_for(5, || word(page, 0) == 1 && word(page, 16) == 1),
            "round {round}: a member never reached the go word",
        );
        store(GO, 1);

        let next = sched::inter_process_communication_receive_capability(second)[1];
        assert!(
            wait_for(5, || members.iter().all(|m| !sched::is_thread_present(m.0))),
            "round {round}: a member did not finish",
        );
        sched::ipc_reply(next, [SECOND, 0]).expect("answer the second call");
        assert!(
            wait_for(5, || FINISHED.load(Ordering::SeqCst) == round + 1),
            "round {round}: the client's second call did not return",
        );

        let results = [word(page, 8) as i64, word(page, 24) as i64];
        let refused = Error::NoSuchSlot as i64;
        let taken = match results {
            [0, r] if r == refused => 1,
            [r, 0] if r == refused => 2,
            _ => panic!("round {round}: the members' answers returned {results:?}"),
        };
        assert_eq!(
            ANSWERS[0].load(Ordering::SeqCst),
            taken,
            "round {round}: the first call returned the refused answer",
        );
        assert_eq!(
            ANSWERS[1].load(Ordering::SeqCst),
            SECOND,
            "round {round}: the second call returned an answer to the first",
        );
        for slot in [process, members[0].1, members[1].1] {
            let _ = sched::delete_current_capability(slot);
        }
        sched::reclaim_region(region).expect("the process's region did not come back");
    }

    assert!(
        wait_for(5, || !sched::is_thread_present(client)),
        "the client did not finish",
    );
    sched::reclaim_region(endpoints).expect("the rendezvous region did not come back");
}

/// **A member that has left its process no longer names the process's capability table.** A reaper
/// takes a member out of its process in one hold of the scheduler's lock and out of the thread table
/// in a later one. Between the two another core may destroy the region the process's page came from,
/// which nothing holds any more, and every revocation sweep reads the table each thread still in the
/// thread table names. The window cannot be staged on demand, so the reap runs with the region's
/// destruction in it: the region comes back, the thread is still there, and the table it names is
/// its own and not one in the freed page. It checks the pointer, and runs no sweep over the page.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_member_that_has_left_does_not_name_a_freed_table.patch`
#[test_case]
fn a_member_that_has_left_does_not_name_a_freed_table() {
    let region = crate::memory_region::create(32).expect("no region");
    let threads = crate::memory_region::create(2).expect("no thread region");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER]);
    let (process, pid) = create_process(region, space);
    let (waiter, waiter_tcb) = join(threads, process, 0, STACK_VA);
    let reader = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::READ.union(Rights::GRANT),
    ))
    .expect("grant");
    assert_eq!(
        call(
            waiter_tcb,
            moho_abi::thread_control_block::CAPABILITY_INSERT,
            reader,
            Rights::READ.bits() as u64,
            1, // slot 0
        ),
        Ok(0),
        "CAPABILITY_INSERT into a member refused",
    );
    sched::start_thread_control_block(waiter, [0, VA, PRIVATE | WIDTH_32_BITS, 0]).expect("start");
    assert!(
        wait_for(5, || sched::address_wait_waiters(
            space,
            VirtualCpuAddress::new(VA)
        ) == 1),
        "the waiter never parked",
    );
    assert!(
        wait_for(5, || sched::is_process_asleep(pid)),
        "the waiter never left its core",
    );
    assert_eq!(
        sched::names_its_own_table(waiter),
        Some(false),
        "a member does not name its process's table"
    );

    sched::strand_member(pid, waiter);
    let mut seen = None;
    sched::reap_stranded_member_around(waiter, || {
        let reclaimed = sched::reclaim_region(region).is_ok();
        seen = Some((reclaimed, sched::names_its_own_table(waiter)));
    });
    let (reclaimed, own) = seen.expect("the reap never ran");
    assert!(reclaimed, "the process's region did not come back");
    assert_eq!(
        own,
        Some(true),
        "a thread that left its process names a table in a freed page"
    );
    assert!(
        !sched::is_thread_present(waiter),
        "the member outlived its reap"
    );
    for slot in [process, waiter_tcb, reader] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(threads).expect("the thread region did not come back");
}

/// What a test client's one `CALL` came back with: nothing yet, an answer, or `Gone`.
const STILL_WAITING: u64 = 0;
const ANSWERED: u64 = 1;
const ANSWERED_GONE: u64 = 2;

/// **A client that makes one `CALL` to `ep`** and records in `returned` how it came back
/// ([`ANSWERED`] or [`ANSWERED_GONE`]), with the answer's first word in `word`.
fn one_call_client(
    ep: sched::RendezvousId,
    returned: &'static core::sync::atomic::AtomicU64,
    word: &'static core::sync::atomic::AtomicU64,
) -> u64 {
    use core::sync::atomic::Ordering;
    returned.store(STILL_WAITING, Ordering::SeqCst);
    word.store(0, Ordering::SeqCst);
    sched::spawn(move || {
        let answer = sched::ipc_call(ep, [1, 0]);
        let gone = sched::take_ipc_aborted();
        word.store(answer[0], Ordering::SeqCst);
        returned.store(
            if gone { ANSWERED_GONE } else { ANSWERED },
            Ordering::SeqCst,
        );
    })
    .expect("spawn the client")
}

/// **A member that ends alone leaves the call a sibling serves to that sibling** (#4694).
///
/// The test collects a client's `CALL` and files its `Reply` in the table the process's two
/// members share. The replier waits at the go word; the other member ends with
/// `SYSTEM_CALL_EXIT_THREAD` while the replier runs, so the process goes on. The replier then
/// answers, and its `REPLY` succeeds and the client gets the answer, not `Gone`: a member's
/// departure frees only the callers no member is left to answer.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.a_member_ending_alone_leaves_the_call_a_sibling_serves.patch`
#[test_case]
fn a_member_ending_alone_leaves_the_call_a_sibling_serves() {
    use core::sync::atomic::{AtomicU64, Ordering};
    const GO: u64 = 64;
    const ANSWER: u64 = 0xA4;
    static RETURNED: AtomicU64 = AtomicU64::new(STILL_WAITING);
    static WORD: AtomicU64 = AtomicU64::new(0);

    let endpoints = crate::memory_region::create(1).expect("no region for the rendezvous");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let client = one_call_client(ep, &RETURNED, &WORD);

    let region = crate::memory_region::create(32).expect("no region");
    let (space, page) = lay_out(region, &[REPLIER, THREAD_EXITER]);
    // SAFETY: a data frame retyped for this test, through the direct map.
    let store = |offset: u64, value: u64| unsafe {
        core::ptr::write_volatile(
            (mmu::phys_to_virt(PhysicalMemoryAddress::new(page)).get() + offset) as *mut u64,
            value,
        );
    };
    store(GO, 0);
    let (process, pid) = create_process(region, space);
    let (replier, replier_tcb) = join(region, process, 0, STACK_VA);
    let (exiter, exiter_tcb) = join(region, process, 1, STACK_B_VA);

    let own = sched::inter_process_communication_receive_capability(ep)[1];
    let reply = sched::current_capability(own).expect("no Reply to the client's call");
    let shared = sched::thread_control_block_insert_capability(replier, reply, None)
        .expect("file the Reply in the table the members share");
    sched::delete_current_capability(own).expect("drop the test's own copy");
    sched::start_thread_control_block(replier, [shared, VA, ANSWER, VA + GO])
        .expect("start the replier");
    assert!(
        wait_for(5, || word(page, 0) == 1),
        "the replier never reached the go word",
    );

    sched::start_thread_control_block(exiter, [0; 4]).expect("start the exiter");
    assert!(
        wait_for(5, || !sched::is_thread_present(exiter)),
        "the member that ends alone did not end",
    );
    assert_eq!(
        sched::process_state(pid).map(|(_, ended)| ended),
        Some(false),
        "one member's SYSTEM_CALL_EXIT_THREAD ended its process while another ran",
    );
    assert_eq!(
        RETURNED.load(Ordering::SeqCst),
        STILL_WAITING,
        "a sibling's SYSTEM_CALL_EXIT_THREAD freed the call the replier serves",
    );

    store(GO, 1);
    assert!(
        wait_for(5, || !sched::is_thread_present(replier)),
        "the replier did not finish",
    );
    assert_eq!(
        word(page, 8) as i64,
        0,
        "the replier's REPLY was refused after a sibling ended alone",
    );
    assert!(
        wait_for(5, || RETURNED.load(Ordering::SeqCst) != STILL_WAITING),
        "the client's call never returned",
    );
    assert_eq!(
        (RETURNED.load(Ordering::SeqCst), WORD.load(Ordering::SeqCst)),
        (ANSWERED, ANSWER),
        "the client's call did not return the replier's answer",
    );

    assert!(
        wait_for(5, || !sched::is_thread_present(client)),
        "the client did not finish",
    );
    for slot in [process, replier_tcb, exiter_tcb] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process's region did not come back");
    sched::reclaim_region(endpoints).expect("the rendezvous region did not come back");
}

/// **`DESTROY` of a process whose members all sleep frees the callers it collected** (#4695).
///
/// The process is unsupervised and has one member, parked on an address wait, with a client's
/// collected `Reply` in its table. `DESTROY` finishes the member where it sleeps, so no departure of
/// its own ever runs; the end of the process frees the client, whose `CALL` returns `Gone` rather
/// than waiting for an answer nobody can give.
///
/// Falsification: replayable `system_tests/falsifications/user.process_tests.destroying_a_process_whose_members_sleep_frees_the_callers_it_collected.patch`
#[test_case]
fn destroying_a_process_whose_members_sleep_frees_the_callers_it_collected() {
    use core::sync::atomic::{AtomicU64, Ordering};
    static RETURNED: AtomicU64 = AtomicU64::new(STILL_WAITING);
    static WORD: AtomicU64 = AtomicU64::new(0);

    let endpoints = crate::memory_region::create(1).expect("no region for the rendezvous");
    let ep = sched::create_rendezvous_from(endpoints).expect("no rendezvous");
    let client = one_call_client(ep, &RETURNED, &WORD);

    let region = crate::memory_region::create(32).expect("no region");
    let (space, _) = lay_out(region, &[super::address_wait_tests::WAITER]);
    let (process, pid) = create_process(region, space);
    let (waiter, waiter_tcb) = join(region, process, 0, STACK_VA);
    let reader = sched::grant(crate::capability_object::address_space_capability(
        space,
        Rights::READ.union(Rights::GRANT),
    ))
    .expect("grant");
    assert_eq!(
        call(
            waiter_tcb,
            moho_abi::thread_control_block::CAPABILITY_INSERT,
            reader,
            Rights::READ.bits() as u64,
            1, // slot 0
        ),
        Ok(0),
        "CAPABILITY_INSERT into a member refused",
    );
    let own = sched::inter_process_communication_receive_capability(ep)[1];
    let reply = sched::current_capability(own).expect("no Reply to the client's call");
    sched::thread_control_block_insert_capability(waiter, reply, None)
        .expect("file the Reply in the process's table");
    sched::delete_current_capability(own).expect("drop the test's own copy");

    sched::start_thread_control_block(waiter, [0, VA, PRIVATE | WIDTH_32_BITS, 0]).expect("start");
    assert!(
        wait_for(5, || sched::address_wait_waiters(
            space,
            VirtualCpuAddress::new(VA)
        ) == 1),
        "the waiter never parked",
    );
    assert!(
        wait_for(5, || sched::is_process_asleep(pid)),
        "the waiter never left its core",
    );
    assert_eq!(
        RETURNED.load(Ordering::SeqCst),
        STILL_WAITING,
        "the client's call returned before anything answered or ended it",
    );

    assert_eq!(
        call(process, moho_abi::process::DESTROY, 0, 0, 0),
        Ok(0),
        "DESTROY refused"
    );
    assert!(
        wait_for(5, || RETURNED.load(Ordering::SeqCst) != STILL_WAITING),
        "a caller the destroyed process collected was never freed",
    );
    assert_eq!(
        RETURNED.load(Ordering::SeqCst),
        ANSWERED_GONE,
        "a caller the destroyed process collected was answered, not freed with Gone",
    );
    assert!(
        wait_for(5, || !sched::is_thread_present(waiter)),
        "DESTROY did not end the sleeping member",
    );

    assert!(
        wait_for(5, || !sched::is_thread_present(client)),
        "the client did not finish",
    );
    for slot in [process, waiter_tcb, reader] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the process's region did not come back");
    sched::reclaim_region(endpoints).expect("the rendezvous region did not come back");
}
