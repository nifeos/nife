//! The process tests' shared helpers and hand-written program stubs: the constants, the programs
//! each ISA runs, and `lay_out` and `create_process` for the tests here and in the sibling modules.
//!
//! Name: provisional, minted 2026-12-31 (UTC) by lane/5578-process-keeps-the-space-capability.

use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::Error;

use super::super::*;
use crate::capability_object::{Object, Rights};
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
