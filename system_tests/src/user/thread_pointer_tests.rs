//! `thread_pointer_tests`: each thread has its own thread pointer, set by the kernel (milestone 812
//! (`std::thread::spawn` runs real threads in one address space), §269 (how threads share a
//! process) fork 4).
//!
//! The kernel holds one value per thread, takes the first from `CONFIGURE`'s sixth argument
//! register, changes it through `ThreadControlBlock::SET_THREAD_POINTER`, and installs it at every
//! switch. One hand-written program per ISA proves it from user mode on all three architectures by
//! reading the word its thread pointer names (`fs:[0]`, `[TPIDR_EL0]`, `0(tp)`), not the register:
//! `x86_64` keeps `CR4.FSGSBASE` off (§269), so ring 3 can only address through its `FS` base. See
//! nifeos/record:notes/thread-pointer.md.

//! # BUGS
//!
//! - **Each thread here has its own address space**, laid out identically, so a thread reading
//!   another's pointer reads the other's word and the test sees it. Two threads of one space are
//!   the milestone's exit test's to show.
//! - **Nothing pins the spinners to one core.** More spinners than cores means at least two share
//!   one, but which two is the scheduler's choice, and a one-core boot puts them all together.

use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::Error;

use super::*;
use crate::capability_object::Rights;
use crate::sched;
use crate::system_call::invoke;

const CODE_VA: u64 = moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get();
const STACK_VA: u64 = moho_abi::layout::STACK_TOP_PAGE_VIRTUAL_ADDRESS.get();
/// The page of words the thread pointers name, identical in every spinner's space.
const VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
    .start()
    .get();

/// Word `i` of the page holds `1 << i`, and spinner `i`'s thread pointer is `VA + 8 * i`.
const SPINNERS: usize = 2 * crate::cpu::MAXIMUM_CPUS;
/// Where each spinner accumulates what it read, past the words it reads from.
const RESULT_OFFSET: u64 = 8 * 64;
/// A word holding only bit 63, which a self-setting spinner's first pointer names: if its own
/// `SET_THREAD_POINTER` did not take, it reads this.
const POISON_INDEX: u64 = 63;

/// **The spinner.** Entry registers: the result address, the spinner's own TCB slot plus one (zero
/// to skip), and a thread pointer. If the slot is given it first calls
/// `SET_THREAD_POINTER(slot, value)` on itself. Then forever: load the word its thread pointer
/// names, OR it into the result word. An OR is sticky, so a thread that ever read through another
/// thread's pointer keeps the other thread's bit.
#[cfg(target_arch = "aarch64")]
const SPINNER: &[u32] = &[
    0xAA00_03F3, // mov  x19, x0
    0xB400_00A1, // cbz  x1, loop
    0xD100_0420, // sub  x0, x1, #1
    0xD280_0001 | ((moho_abi::thread_control_block::SET_THREAD_POINTER as u32) << 5), // movz x1, #SET_THREAD_POINTER
    0xD280_0048, // mov  x8, #2            (SYSTEM_CALL_INVOKE)
    0xD400_0001, // svc  #0
    0xD53B_D043, // loop: mrs x3, tpidr_el0
    0xF940_0064, // ldr  x4, [x3]
    0xF940_0265, // ldr  x5, [x19]
    0xAA04_00A5, // orr  x5, x5, x4
    0xF900_0265, // str  x5, [x19]
    0x17FF_FFFB, // b    loop
];
#[cfg(target_arch = "riscv64")]
const SPINNER: &[u32] = &[
    0x0005_0913, // mv   s2, a0
    0x0005_8A63, // beqz a1, loop
    0xFFF5_8513, // addi a0, a1, -1
    0x0000_0593 | ((moho_abi::thread_control_block::SET_THREAD_POINTER as u32) << 20), // li a1, SET_THREAD_POINTER
    0x0020_0893, // li   a7, 2             (SYSTEM_CALL_INVOKE)
    0x0000_0073, // ecall
    0x0002_3283, // loop: ld t0, 0(tp)
    0x0009_3303, // ld   t1, 0(s2)
    0x0053_6333, // or   t1, t1, t0
    0x0069_3023, // sd   t1, 0(s2)
    0xFF1F_F06F, // j    loop
];
/// `mov r12, rdi; test rsi, rsi; jz loop; lea rdi, [rsi - 1]; mov esi, SET_THREAD_POINTER; mov eax,
/// 2; system call; loop: mov rax, fs:[0]; or [r12], rax; jmp loop`, then one `nop` to a word.
/// Packed the way `user::x86_programs` packs its listings.
#[cfg(target_arch = "x86_64")]
const SPINNER: &[u32] = &[
    0x48FC_8949,
    0x1074_F685,
    0xFF7E_8D48,
    0x0000_00BE | ((moho_abi::thread_control_block::SET_THREAD_POINTER as u32) << 8),
    0x0002_B800,
    0x050F_0000,
    0x048B_4864,
    0x0000_0025,
    0x0409_4900,
    0x90F1_EB24,
];

/// `invoke` through the real dispatcher, with the sixth argument register as given: the register
/// `CONFIGURE` reads its thread pointer from.
fn call6(slot: u64, method: u64, a: [u64; 3], sixth: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    frame.set_arg(5, sixth);
    invoke(&mut frame, slot, method, a[0], a[1], a[2])
}

/// A spinner's space: code, stack, and the page of words, returned as that page's physical address.
fn lay_out(region: u64, name: u64) -> u64 {
    let none = crate::revoke::PageMapSource::NoCapability;
    let code = memory_address_kinds::PhysicalMemoryAddress::new(code_page(region, SPINNER));
    user_address_space_map(name, CODE_VA, code, Flags::user_code(), none).expect("map code");
    let stack = crate::memory_region::retype_page(region).expect("no stack frame");
    user_address_space_map(name, STACK_VA, stack, Flags::user_data(), none).expect("map stack");
    let page = crate::memory_region::retype_page(region).expect("no data frame");
    let words = mmu::phys_to_virt(page).get() as *mut u64;
    for i in 0..64 {
        // SAFETY: a frame retyped for this test alone, named through the direct map, 512 words long.
        unsafe { words.add(i).write_volatile(1 << i) };
    }
    // SAFETY: as above; the result word starts clear.
    unsafe { words.add(RESULT_OFFSET as usize / 8).write_volatile(0) };
    user_address_space_map(name, VA, page, Flags::user_data(), none).expect("map the words");
    page.get()
}

fn result(page: u64) -> u64 {
    // SAFETY: the spinner's own data frame, through the direct map; only the spinner writes it.
    unsafe {
        core::ptr::read_volatile(
            (mmu::phys_to_virt(PhysicalMemoryAddress::new(page)).get() + RESULT_OFFSET)
                as *const u64,
        )
    }
}

/// Yield until `cond`, or until nothing else can still bring it about once every core has taken
/// `seconds` of ticks: [`crate::testing::wait_on_progress`]. `seconds` is a floor, not the wait's
/// length; a failure ends at the backstop when other work is still runnable.
fn wait_for(seconds: u64, cond: impl FnMut() -> bool) -> bool {
    crate::testing::wait_on_progress(seconds, cond).is_ok()
}

/// **Every thread reads through its own thread pointer, however the threads are switched**, and
/// both ways of giving a thread its pointer work: `CONFIGURE`'s sixth register for the even
/// spinners, the spinner's own `SET_THREAD_POINTER` on itself for the odd ones. Twice as many
/// spinners as the kernel has cpu ids run at once, so at least two share a core and are switched
/// by the timer, and each ORs what it reads into a sticky result. At the end spinner `i` must hold
/// exactly `1 << i`: a pointer that leaked across a switch shows as a foreign bit, one that never
/// arrived as the poison bit (a self-setter whose set did not take reads word 63) or as no bit.
///
/// Falsification: replayable `system_tests/falsifications/user.thread_pointer_tests.each_thread_reads_through_its_own_thread_pointer.patch`
#[test_case]
fn each_thread_reads_through_its_own_thread_pointer() {
    let region = crate::memory_region::create(16 * SPINNERS as u64).expect("no region");
    let mut spinners = [(0u64, 0u64, 0u64); SPINNERS];
    for (i, s) in spinners.iter_mut().enumerate() {
        let name = user_address_space_create(region).expect("no address space");
        let page = lay_out(region, name);
        let given = sched::grant(crate::capability_object::address_space_capability(
            name,
            Rights::WRITE,
        ))
        .expect("grant");
        let tid = sched::create_thread_control_block(region).expect("no tcb");
        let tcb = sched::grant(crate::capability_object::thread_control_block_capability(
            tid,
            Rights::ALL,
        ))
        .expect("grant");
        let mine = VA + 8 * i as u64;
        let self_setter = i % 2 == 1;
        let first = if self_setter {
            VA + 8 * POISON_INDEX
        } else {
            mine
        };
        assert_eq!(
            call6(
                tcb,
                moho_abi::thread_control_block::CONFIGURE,
                [CODE_VA, STACK_VA + page_frames::FRAME_BYTES, given],
                first,
            ),
            Ok(moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS.get() as i64),
            "CONFIGURE refused spinner {i}'s thread pointer {first:#x}",
        );
        let (slot_arg, value_arg) = if self_setter {
            // The spinner's own TCB, in its own slot 0, so it can name itself.
            sched::thread_control_block_insert_capability(
                tid,
                crate::capability_object::thread_control_block_capability(tid, Rights::WRITE),
                Some(0),
            )
            .expect("give the spinner its own TCB");
            (1, mine)
        } else {
            (0, 0)
        };
        sched::start_thread_control_block(tid, [VA + RESULT_OFFSET, slot_arg, value_arg, 0])
            .expect("start");
        *s = (tid, tcb, page);
    }

    // Every spinner has read at least once, then they all run on together for a while, switched
    // by the timer against each other and everything else on their cores.
    assert!(
        wait_for(5, || spinners.iter().all(|&(_, _, p)| result(p) != 0)),
        "a spinner never ran, or faulted on its first read",
    );
    let deadline = crate::arch::timer::now() + crate::arch::timer::frequency() / 4;
    while crate::arch::timer::now() < deadline {
        sched::yield_now();
    }

    // Another started thread is refused; nothing about a running thread is reachable that way.
    let (_, other, _) = spinners[0];
    assert_eq!(
        call6(
            other,
            moho_abi::thread_control_block::SET_THREAD_POINTER,
            [VA, 0, 0],
            0
        ),
        Err(Error::WrongState),
        "SET_THREAD_POINTER reached a running thread that is not the caller",
    );

    let read: [u64; SPINNERS] = core::array::from_fn(|i| result(spinners[i].2));
    for &(tid, tcb, _) in &spinners {
        sched::kill_thread(tid);
        let _ = sched::delete_current_capability(tcb);
    }
    assert!(
        wait_for(5, || spinners
            .iter()
            .all(|&(tid, _, _)| !sched::is_thread_present(tid))),
        "premise: a killed spinner was never reaped",
    );
    sched::reclaim_region(region).expect("the spinners' region did not come back");

    for (i, &got) in read.iter().enumerate() {
        assert_eq!(
            got,
            1 << i,
            "spinner {i} read {got:#x} through its thread pointer, not {:#x}: {}",
            1u64 << i,
            if got & (1 << POISON_INDEX) != 0 {
                "its own SET_THREAD_POINTER did not take"
            } else {
                "it read through another thread's pointer"
            },
        );
    }
}

/// **A thread pointer the kernel could not install is refused before anything changes**, by both
/// ways in: `CONFIGURE` leaves the embryo unbound (a good `CONFIGURE` then succeeds), and
/// `SET_THREAD_POINTER` leaves the value as it was.
///
/// A kernel-half address is the case that matters: on `x86_64` the `wrmsr` that installs a
/// non-canonical `FS` base raises `#GP` in the kernel, and the same rule holds on all three
/// architectures so a program refused on one is refused on each (§19).
///
/// Falsification: replayable `system_tests/falsifications/user.thread_pointer_tests.a_thread_pointer_outside_the_user_half_is_refused_and_changes_nothing.patch`
#[test_case]
fn a_thread_pointer_outside_the_user_half_is_refused_and_changes_nothing() {
    let region = crate::memory_region::create(16).expect("no region");
    let name = user_address_space_create(region).expect("no address space");
    let given = sched::grant(crate::capability_object::address_space_capability(
        name,
        Rights::WRITE,
    ))
    .expect("grant");
    let tid = sched::create_thread_control_block(region).expect("no tcb");
    let tcb = sched::grant(crate::capability_object::thread_control_block_capability(
        tid,
        Rights::ALL,
    ))
    .expect("grant");
    let kernel_half = crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(0)).get();
    let configure = |tp| {
        call6(
            tcb,
            moho_abi::thread_control_block::CONFIGURE,
            [CODE_VA, STACK_VA + page_frames::FRAME_BYTES, given],
            tp,
        )
    };

    assert_eq!(
        configure(kernel_half),
        Err(Error::BadPointer),
        "CONFIGURE took a kernel-half thread pointer",
    );
    assert!(
        sched::current_capability(given).is_ok(),
        "a refused CONFIGURE still consumed the address-space capability",
    );
    assert_eq!(
        call6(
            tcb,
            moho_abi::thread_control_block::SET_THREAD_POINTER,
            [kernel_half, 0, 0],
            0
        ),
        Err(Error::BadPointer),
        "SET_THREAD_POINTER took a kernel-half value",
    );
    assert_eq!(
        configure(VA),
        Ok(moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS.get() as i64),
        "a refused CONFIGURE left the embryo unable to be configured",
    );
    assert_eq!(
        call6(
            tcb,
            moho_abi::thread_control_block::SET_THREAD_POINTER,
            [VA + 8, 0, 0],
            0
        ),
        Ok(0),
        "an embryo's thread pointer could not be changed before it ran",
    );

    let _ = sched::delete_current_capability(tcb);
    sched::reclaim_region(region).expect("the region did not come back");
}
