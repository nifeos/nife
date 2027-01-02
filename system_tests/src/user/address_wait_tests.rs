//! `address_wait_tests`: `AddressSpace::WAIT` and `WAKE` (milestone 812 (`std::thread::spawn` runs real
//! threads in one address space), §269 (how threads share a process) fork 2).
//!
//! A user thread parks on a word of its own space and sleeps until it is woken; a word that no
//! longer holds what the waiter expected does not sleep; every form §269 reserves is refused; and
//! a waiter whose region is destroyed leaves the address wait table. One hand-written waiter per ISA, so
//! the same claims are proved on all three (§19 (architectural parity is a tenet)).

//! # BUGS
//!
//! - The waker is the kernel test, not a second user thread: two threads cannot share a space
//!   until the join is built (it waits on calef's ruling on pull request #1892), so the wake is
//!   `sched::address_wake` called directly, past the own-space check. The system call layer's checks are
//!   proved below, by a caller refused at each; the end-to-end proof is the milestone's exit test,
//!   four threads contending a `std::sync::Mutex`.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use moho_abi::Error;
use moho_abi::address_wait::{PRIVATE, WIDTH_32_BITS, WIDTH_64_BITS};

use super::*;
use crate::capability_object::Rights;
use crate::sched;
use crate::system_call::invoke;

const CODE_VA: u64 = moho_abi::layout::IMAGE_BASE_VIRTUAL_ADDRESS.get();
const STACK_VA: u64 = moho_abi::layout::STACK_TOP_PAGE_VIRTUAL_ADDRESS.get();
/// The page the waiter uses: the address wait word at `+0`, a count of returns at `+8`, and at `+16` the
/// OR of every `WAIT` result plus one, so a woken return (`0`) sets bit 0, a changed-word return
/// (`1`) sets bit 1, and any error (negative) sets high bits that cannot be mistaken for either.
const VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
    .start()
    .get();

/// Wakes at most one thread parked on the word at `va` in `space`, and returns how many it woke.
///
/// Name: provisional, minted 2026-12-24 (UTC) by lane/address-wait-address-kinds.
pub(super) fn wake_one(space: u64, va: u64) -> u64 {
    sched::address_wake(space, memory_address_kinds::VirtualCpuAddress::new(va), 1)
}

/// **The waiter.** Entry registers: its own space's capability slot, `VA`, the flags. Forever:
/// `WAIT(slot, VA, flags, expected 0)`, OR the result plus one into `+16`, count the return in
/// `+8`.
/// It never writes the sixth argument register, which `ADDRESS_WAIT` leaves undefined and so
/// must stay zero (decision 1128 step 10).
#[cfg(target_arch = "aarch64")]
pub(super) const WAITER: &[u32] = &[
    0xAA00_03F3,                                                         // mov  x19, x0
    0xAA01_03F4,                                                         // mov  x20, x1
    0xAA02_03F5,                                                         // mov  x21, x2
    0xAA13_03E0,                                                         // loop: mov x0, x19
    0xD280_0001 | ((moho_abi::address_space::ADDRESS_WAIT as u32) << 5), // movz x1, #ADDRESS_WAIT
    0xAA14_03E2,                                                         // mov  x2, x20
    0xAA15_03E3,                                                         // mov  x3, x21
    0xD280_0004, // mov  x4, #0            (expected)
    0xD280_0048, // mov  x8, #2            (SYSTEM_CALL_INVOKE)
    0xD400_0001, // svc  #0
    0x9100_0400, // add  x0, x0, #1
    0xF940_0A86, // ldr  x6, [x20, #16]
    0xAA00_00C6, // orr  x6, x6, x0
    0xF900_0A86, // str  x6, [x20, #16]
    0xF940_0687, // ldr  x7, [x20, #8]
    0x9100_04E7, // add  x7, x7, #1
    0xF900_0687, // str  x7, [x20, #8]
    0x17FF_FFF2, // b    loop
];
#[cfg(target_arch = "riscv64")]
pub(super) const WAITER: &[u32] = &[
    0x0005_0913,                                                          // mv   s2, a0
    0x0005_8993,                                                          // mv   s3, a1
    0x0006_0A13,                                                          // mv   s4, a2
    0x0009_0513,                                                          // loop: mv a0, s2
    0x0000_0593 | ((moho_abi::address_space::ADDRESS_WAIT as u32) << 20), // li a1, ADDRESS_WAIT
    0x0009_8613,                                                          // mv   a2, s3
    0x000A_0693,                                                          // mv   a3, s4
    0x0000_0713, // li   a4, 0             (expected)
    0x0020_0893, // li   a7, 2             (SYSTEM_CALL_INVOKE)
    0x0000_0073, // ecall
    0x0015_0513, // addi a0, a0, 1
    0x0109_B303, // ld   t1, 16(s3)
    0x00A3_6333, // or   t1, t1, a0
    0x0069_B823, // sd   t1, 16(s3)
    0x0089_B283, // ld   t0, 8(s3)
    0x0012_8293, // addi t0, t0, 1
    0x0059_B423, // sd   t0, 8(s3)
    0xFC9F_F06F, // j    loop
];
/// `mov r12, rdi; mov r13, rsi; mov r14, rdx; loop: mov rdi, r12; mov esi, ADDRESS_WAIT; mov rdx,
/// r13; mov r10, r14; xor r8d, r8d; mov eax, 2; system call; lea rax, [rdi + 1]; or [r13 + 16],
/// rax; inc qword [r13 + 8]; jmp loop`, then a `nop` to a word. Packed the way `user::x86_programs`
/// packs its listings. The result is read from `rdi`, where this ABI returns it (§124 (the `x86_64`
/// system call ABI)); `rax` still holds the system call number.
#[cfg(target_arch = "x86_64")]
pub(super) const WAITER: &[u32] = &[
    0x49FC_8949,
    0x8949_F589,
    0xE789_4CD6,
    0x0000_00BE | ((moho_abi::address_space::ADDRESS_WAIT as u32) << 8),
    0xEA89_4C00,
    0x45F2_894D,
    0x02B8_C031,
    0x0F00_0000,
    0x478D_4805,
    0x4509_4901,
    0x45FF_4910,
    0x90DA_EB08,
];

fn call(slot: u64, method: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, Error> {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    invoke(&mut frame, slot, method, a0, a1, a2)
}

/// Yield until `cond`, or until nothing else can still bring it about once every core has taken
/// `seconds` of ticks: [`crate::testing::wait_on_progress`]. `seconds` is a floor, not the wait's
/// length; a failure ends at the backstop when other work is still runnable.
fn wait_for(seconds: u64, cond: impl FnMut() -> bool) -> bool {
    crate::testing::wait_on_progress(seconds, cond).is_ok()
}

/// The word at `offset` in the waiter's page, through the direct map.
fn word(page: u64, offset: u64) -> u64 {
    // SAFETY: the waiter's own data frame, retyped for this test, through the direct map.
    unsafe {
        core::ptr::read_volatile(
            (mmu::phys_to_virt(PhysicalMemoryAddress::new(page)).get() + offset) as *const u64,
        )
    }
}

/// **A waiter, started and parked.** Its space, TCB and pages come from `region`; it holds a
/// `READ` capability to its own space in slot 0. Returns `(tid, space, data page)`.
fn start_waiter(region: u64) -> (u64, u64, u64) {
    let none = crate::revoke::PageMapSource::NoCapability;
    let name = user_address_space_create(region).expect("no address space");
    let code = code_page(region, WAITER);
    user_address_space_map(name, CODE_VA, code, Flags::user_code(), none).expect("map code");
    let stack = crate::memory_region::retype_page(region).expect("no stack frame");
    user_address_space_map(name, STACK_VA, stack, Flags::user_data(), none).expect("map stack");
    let page = crate::memory_region::retype_page(region).expect("no data frame");
    for offset in [0, 8, 16] {
        // SAFETY: a frame retyped for this test alone, through the direct map.
        unsafe {
            core::ptr::write_volatile((mmu::phys_to_virt(page).get() + offset) as *mut u64, 0);
        }
    }
    user_address_space_map(name, VA, page, Flags::user_data(), none).expect("map the word");

    let tid = sched::create_thread_control_block(region).expect("no tcb");
    sched::thread_control_block_insert_capability(
        tid,
        crate::capability_object::address_space_capability(name, Rights::READ),
        Some(0),
    )
    .expect("give the waiter its own space");
    sched::configure_thread_control_block(
        tid,
        VirtualCpuAddress::new(CODE_VA),
        VirtualCpuAddress::new(STACK_VA + page_frames::FRAME_BYTES),
        name,
    )
    .expect("configure");
    sched::start_thread_control_block(tid, [0, VA, PRIVATE | WIDTH_32_BITS, 0]).expect("start");
    assert!(
        wait_for(5, || sched::address_wait_waiters(
            name,
            VirtualCpuAddress::new(VA)
        ) == 1),
        "the waiter never parked on its word (it returned {} times, results {:#x})",
        word(page.get(), 8),
        word(page.get(), 16),
    );
    (tid, name, page.get())
}

fn stop(tid: u64, region: u64) {
    sched::kill_thread(tid);
    assert!(
        wait_for(5, || !sched::is_thread_present(tid)),
        "premise: the killed waiter was never reaped",
    );
    sched::reclaim_region(region).expect("the waiter's region did not come back");
}

/// A thread parked on a word sleeps until a wake names that word, and a changed word does not put
/// it to sleep.
///
/// The waiter's `WAIT` expects `0` and parks with no return at all (an address wait that returned on its
/// own would make every `std` lock a spin); a wake for the neighboring word wakes nobody. Then the
/// word becomes `1` and one wake releases it, and every later `WAIT` returns `1` at once. Its
/// results are exactly a wake (`0`) and changed words (`1`).
///
/// Falsification: replayable `system_tests/falsifications/user.address_wait_tests.a_waiter_sleeps_until_its_word_is_woken.patch`
#[test_case]
fn a_waiter_sleeps_until_its_word_is_woken() {
    let region = crate::memory_region::create(16).expect("no region");
    let (tid, name, page) = start_waiter(region);

    let deadline = crate::arch::timer::now() + crate::arch::timer::frequency() / 10;
    while crate::arch::timer::now() < deadline {
        sched::yield_now();
    }
    assert_eq!(word(page, 8), 0, "a parked waiter returned without a wake");
    assert_eq!(
        sched::address_wake(name, VirtualCpuAddress::new(VA + 4), u64::MAX),
        0,
        "a wake of the neighboring word woke somebody",
    );
    assert_eq!(
        sched::address_wait_waiters(name, VirtualCpuAddress::new(VA)),
        1,
        "the waiter left its word"
    );

    // The waker's half of the protocol: change the word, then wake.
    // SAFETY: the waiter's data frame through the direct map; the waiter only reads this word.
    unsafe {
        (*(mmu::phys_to_virt(PhysicalMemoryAddress::new(page)).get()
            as *const core::sync::atomic::AtomicU32))
            .store(1, core::sync::atomic::Ordering::Release);
    }
    assert_eq!(
        sched::address_wake(name, VirtualCpuAddress::new(VA), 1),
        1,
        "the wake found nobody on the word"
    );
    assert!(
        wait_for(5, || word(page, 8) >= 2),
        "the woken waiter did not return, or blocked again on a word that had changed",
    );
    let results = word(page, 16);
    stop(tid, region);
    assert_eq!(
        results, 0b11,
        "the waiter's WAIT results were {results:#x}: bit 0 is a wake, bit 1 a changed word, and \
         anything above them an error",
    );
}

/// **A waiter whose region is destroyed leaves the address wait table.** Left there, a later wake of the
/// same word would walk to a TCB page the region has already handed back.
///
/// Falsification: replayable `system_tests/falsifications/user.address_wait_tests.a_waiter_whose_region_is_destroyed_leaves_the_address_wait_table.patch`
#[test_case]
fn a_waiter_whose_region_is_destroyed_leaves_the_address_wait_table() {
    let region = crate::memory_region::create(16).expect("no region");
    let (tid, name, _) = start_waiter(region);
    let queued_before = sched::address_wait_queued();
    assert!(
        wait_for(5, || sched::reclaim_region(region).is_ok()),
        "the region of a thread parked on an address wait could not be destroyed",
    );
    assert!(
        !sched::is_thread_present(tid),
        "the parked waiter outlived its region"
    );
    assert_eq!(
        sched::address_wait_waiters(name, VirtualCpuAddress::new(VA)),
        0,
        "a destroyed waiter is still parked on its word",
    );
    // The count above asks each queued waiter its key, and a torn-down thread no longer has one,
    // so a dead TCB left linked would not be counted there. This counts links, whatever they are.
    assert_eq!(
        sched::address_wait_queued(),
        queued_before - 1,
        "a destroyed waiter's TCB is still linked on the address wait table",
    );
    assert_eq!(
        sched::address_wake(name, VirtualCpuAddress::new(VA), u64::MAX),
        0,
        "a wake found a waiter that no longer exists",
    );
}

/// **Every form §269 reserves is refused, and so is every word a caller has no business naming**,
/// each in the kernel's order: a shared address wait or another size (`InvalidArgument` here, where
/// the call skips the dispatcher, which faults such a caller), a capability without `READ`
/// (`NotPermitted`), a misaligned or kernel-half address (`BadPointer`), and a space that is not
/// the caller's own (`InvalidArgument`).
///
/// The caller is this test, a kernel thread with no space of its own, so the last refusal is the
/// one every well-formed call from it meets.
///
/// Falsification: replayable `system_tests/falsifications/user.address_wait_tests.the_reserved_address_wait_forms_and_foreign_words_are_refused.patch`
#[test_case]
fn the_reserved_address_wait_forms_and_foreign_words_are_refused() {
    let region = crate::memory_region::create(16).expect("no region");
    let name = user_address_space_create(region).expect("no address space");
    let reader = sched::grant(crate::capability_object::address_space_capability(
        name,
        Rights::READ,
    ))
    .expect("grant");
    let writer = sched::grant(crate::capability_object::address_space_capability(
        name,
        Rights::WRITE,
    ))
    .expect("grant");
    let good = PRIVATE | WIDTH_32_BITS;
    let kernel_half = mmu::phys_to_virt(PhysicalMemoryAddress::new(0)).get();

    for method in [
        moho_abi::address_space::ADDRESS_WAIT,
        moho_abi::address_space::ADDRESS_WAKE,
    ] {
        // Asked of a capability without READ: the flags are judged first, so an admitted form gets
        // the next check's `NotPermitted`. Through `reader` it would get the last check's
        // `InvalidArgument`, which reads the same as a refused form.
        for (flags, what) in [
            (WIDTH_32_BITS, "a shared address wait"),
            (PRIVATE | WIDTH_64_BITS, "a 64-bit address wait"),
            (good | 1 << 8, "an unknown flag"),
        ] {
            assert_eq!(
                call(writer, method, VA, flags, 0),
                Err(Error::InvalidArgument),
                "method {method}: {what} was not refused as a form this kernel does not answer",
            );
        }
        assert_eq!(
            call(writer, method, VA, good, 0),
            Err(Error::NotPermitted),
            "method {method}: a capability without READ was not refused",
        );
        for (va, what) in [
            (VA + 2, "a misaligned word"),
            (kernel_half, "a kernel address"),
        ] {
            assert_eq!(
                call(reader, method, va, good, 0),
                Err(Error::BadPointer),
                "method {method}: {what} was not refused",
            );
        }
        assert_eq!(
            call(reader, method, VA, good, 0),
            Err(Error::InvalidArgument),
            "method {method}: a word in a space that is not the caller's own was not refused",
        );
    }

    for slot in [reader, writer] {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the region did not come back");
}

/// **A word in device memory is refused, and the kernel never touches it.** `WAIT` on it is
/// `BadPointer`, and the exit word's store (`sched::clear_word`) leaves it alone, where both used
/// to reach the frame through the direct map whatever the mapping's type. On aarch64 a device page
/// the direct map does not cover made that a data abort at EL1, which is fatal; elsewhere it was a
/// device access the program never made.
///
/// The device-typed page here is a RAM frame mapped with `Flags::user_device()`, which every
/// architecture has and which the direct map reaches, so the word's value is what tells a refusal
/// from a read: it holds `1` and the wait expects `0`, so a kernel that read it would return `1`,
/// and one that stored to it would leave `0`. A RAM frame mapped as data beside it is read and
/// cleared, so the refusal is the device type's and not the page's. Where the machine has a
/// virtio-mmio window, a page of it is refused as well.
///
/// Falsification: replayable `system_tests/falsifications/user.address_wait_tests.a_word_in_device_memory_is_refused_and_left_alone.patch`
#[test_case]
fn a_word_in_device_memory_is_refused_and_left_alone() {
    const DATA_VA: u64 = moho_abi::layout::PAIR_PAGES
        .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
        .start()
        .get();
    const DEVICE_VA: u64 = moho_abi::layout::PAIR_PAGES
        .page(memory_address_kinds::VirtualCpuAddress::new(0x0070_0000))
        .start()
        .get();
    const WINDOW_VA: u64 = moho_abi::layout::PAIR_PAGES
        .page(memory_address_kinds::VirtualCpuAddress::new(0x0080_0000))
        .start()
        .get();
    let none = crate::revoke::PageMapSource::NoCapability;

    let mut space = AddressSpace::new(4).expect("no address space");
    let data = crate::memory::alloc().expect("no frame").physical_address();
    let device = crate::memory::alloc().expect("no frame").physical_address();
    for frame in [data, device] {
        // SAFETY: a frame allocated for this test alone, through the direct map.
        unsafe {
            (*(mmu::phys_to_virt(frame).get() as *const core::sync::atomic::AtomicU32))
                .store(1, core::sync::atomic::Ordering::Relaxed);
        }
    }
    space
        .map_physical(
            VirtualCpuAddress::new(DATA_VA),
            data,
            Flags::user_data(),
            none,
        )
        .expect("map the data word");
    space
        .map_physical(
            VirtualCpuAddress::new(DEVICE_VA),
            device,
            Flags::user_device(),
            none,
        )
        .expect("map the device-typed word");
    let window = mmu::VIRTUAL_IO_MMIO_BASE;
    if window != 0 {
        space
            .map_physical(
                VirtualCpuAddress::new(WINDOW_VA),
                PhysicalMemoryAddress::new(window),
                Flags::user_device(),
                none,
            )
            .expect("map a page of the virtio-mmio window");
    }

    // The space is installed, so the walk is this space's; none of these parks, since each is
    // refused or finds a word that differs.
    let (device_wait, device_cleared, window_wait, window_cleared, data_wait, data_cleared) = space
        .while_installed(|| {
            (
                sched::address_wait(0, VirtualCpuAddress::new(DEVICE_VA), 0),
                sched::clear_word(VirtualCpuAddress::new(DEVICE_VA)),
                (window != 0).then(|| sched::address_wait(0, VirtualCpuAddress::new(WINDOW_VA), 0)),
                window != 0 && sched::clear_word(VirtualCpuAddress::new(WINDOW_VA)),
                sched::address_wait(0, VirtualCpuAddress::new(DATA_VA), 0),
                sched::clear_word(VirtualCpuAddress::new(DATA_VA)),
            )
        });
    let read = |frame: PhysicalMemoryAddress| {
        // SAFETY: as above.
        unsafe {
            (*(mmu::phys_to_virt(frame).get() as *const core::sync::atomic::AtomicU32))
                .load(core::sync::atomic::Ordering::Relaxed)
        }
    };
    let (device_word, data_word) = (read(device), read(data));
    drop(space);
    for frame in [data, device] {
        crate::memory::free(PageFrame::from_physical_address(frame));
    }

    assert_eq!(
        device_wait,
        Err(Error::BadPointer),
        "a wait on a device-typed word was not refused",
    );
    assert!(
        !device_cleared,
        "the exit store reached a device-typed word"
    );
    assert_eq!(
        device_word, 1,
        "a device-typed word changed under the kernel"
    );
    assert_eq!(
        window_wait.unwrap_or(Err(Error::BadPointer)),
        Err(Error::BadPointer),
        "a wait on a word in the virtio-mmio window was not refused",
    );
    assert!(
        !window_cleared,
        "the exit store reached the virtio-mmio window"
    );
    assert_eq!(
        data_wait,
        Ok(1),
        "a wait on a data word that differs did not return at once"
    );
    assert!(data_cleared, "the exit store skipped a writable data word");
    assert_eq!(data_word, 0, "the exit store did not clear the data word");
}
