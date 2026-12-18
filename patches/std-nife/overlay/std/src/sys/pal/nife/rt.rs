//! The std runtime contract, and the system call glue that meets it.
//!
//! This is the PAL's twin of the `user_mode_runtime` crate: the same `svc #0` / `ecall` / `system_call`
//! instructions and register convention, re-stated here because std cannot depend on an
//! out-of-tree crate. The ABI is not re-stated: `moho_abi.rs` next door is generated verbatim from
//! `nifeos/moho_abi/src/lib.rs` by `cargo xtask std-src`, with its `system_call` module, the typed
//! calls the method table generates, and every wrapper here builds its words with one of those. Only
//! the one trap, `trap6`, is hand-copied; if `user_mode_runtime`'s changes, change this.

//! # The std slot convention
//!
//! A std program's loader owes it the slots `crates/std_runtime_contract` lists (the out-of-band
//! rule of notes/abi.md §4). Two are always there: an untyped budget the allocator draws heap pages
//! from lazily (`memory_region::MAP`, at [`HEAP_BASE`], capped at [`HEAP_MAXIMUM`]), and the endpoint
//! `stdout` and `stderr` SEND to, 16 bytes per message (w0 = byte count, w1|w2 = the bytes,
//! little-endian), so out and err interleave. The rest are granted only to a program given that
//! authority, and an empty slot makes the std call answer that it has nothing: `Unsupported`,
//! `Err`, or a loud panic where the signature has no error channel (`SystemTime::now()`,
//! `SystemRng`). notes/std.md lists the slots.

// **The numbers themselves live in `crates/std_runtime_contract`** (milestone 595 (provisional)),
// generated into this PAL as `runtimeproto` by `cargo xtask std-src`, so the progenitor, the kernel
// test harness and this PAL read one file. Every address in it is a row of the user address-space
// map (`moho_abi::layout`, milestone 206): the three pages are runtime windows, above the
// net PAL's per-socket frames (0x1000_0000 upward, one page per socket id) and below the initial
// ramdisk window (0x2000_0000), and the heap is the map's heap band. That crate's tests pin each
// number to its band.
pub use super::runtimeproto::{
    ARGS_PAGE, ARGS_SLOT, CLOCK_PAGE, CLOCK_SLOT, CONFIG_PAGE, CONFIG_SLOT, ENTROPY_SLOT, FS_DIR_SLOT, FS_PAGE, HEAP_BASE,
    HEAP_MAXIMUM, MEMORY_REGION_SLOT, NET_MEMORY_REGION_SLOT, RESOLVER_PAGE, RESOLVER_SLOT, RESOLVER_SLOTS,
    STACK_SLOT, STDIN_READ_REQUEST, STDIN_SLOT, STDIN_STREAM_SLOT,
    STDOUT_SLOT,
};

use super::moho_abi;
use super::moho_abi::system_call as typed;
use crate::sys::pal::nife::memory_address_kinds::VirtualCpuAddress;

/// **The one trap** in this PAL, a twin of the `user_mode_runtime` crate's `trap6`, whose doc has
/// the contract: the number in `x8`/`a7`/`rax`, six words in and six back in `x0..x5`,
/// `a0..a5`, or `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9`.
///
/// **Every system call comes through here**: the kernel writes its result into the first register on
/// the way out of every system call, and some methods write the next five, so a wrapper declaring fewer
/// outputs lets the compiler keep a live value in a clobbered register
/// (nifeos/record:notes/job-mix/spawn-job-miscompiled-yield.md). No `nomem`: a `CALL` is how a shared page
/// changes hands (`sys/fs`'s `Page` relies on that), and a yield is when other threads write
/// memory this one shares with them.
#[inline(always)]
unsafe fn trap6(nr: u64, a: [u64; 6]) -> [u64; 6] {
    let mut w = a;
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") nr,
            inlateout("x0") w[0],
            inlateout("x1") w[1],
            inlateout("x2") w[2],
            inlateout("x3") w[3],
            inlateout("x4") w[4],
            inlateout("x5") w[5],
            options(nostack),
        );
    }
    #[cfg(target_arch = "riscv64")]
    unsafe {
        core::arch::asm!(
            "ecall",
            in("a7") nr,
            inlateout("a0") w[0],
            inlateout("a1") w[1],
            inlateout("a2") w[2],
            inlateout("a3") w[3],
            inlateout("a4") w[4],
            inlateout("a5") w[5],
            options(nostack),
        );
    }
    // `rcx` and `r11` are the `syscall` instruction's own: it writes the return address and
    // `RFLAGS` there unconditionally.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") nr,
            inlateout("rdi") w[0],
            inlateout("rsi") w[1],
            inlateout("rdx") w[2],
            inlateout("r10") w[3],
            inlateout("r8") w[4],
            inlateout("r9") w[5],
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    w
}

/// **Trap with one of `moho_abi`'s typed calls**: [`trap6`] with the call's number and six words,
/// returning the six words the kernel wrote back. A twin of `user_mode_runtime`'s `trap_call`.
#[inline(always)]
pub unsafe fn trap_call<A>(call: typed::Call<A>) -> [u64; 6] {
    unsafe { trap6(call.number, call.words) }
}

/// Whether a capability is in `slot`, without touching whatever it names. A twin of
/// `user_mode_runtime::is_granted`, whose doc has the contract: ask the slot for a region's size
/// (`memory_region::USAGE`), a read that changes nothing, and an empty slot answers `NoSuchSlot`
/// while any held object answers a size or `WrongObject`. A method number no object defines
/// cannot be the probe, since the kernel faults the caller for one.
pub fn is_granted(slot: u64) -> bool {
    // SAFETY: a read of a region's size, which changes nothing in any object.
    let r = unsafe { trap_call(typed::memory_region::usage(slot, moho_abi::usage::SIZE_PAGES))[0] as i64 };
    r != moho_abi::Error::NoSuchSlot as i64
}

/// SEND three words on the endpoint in `slot`. Blocks until a receiver takes them.
pub fn send(slot: u64, w0: u64, w1: u64, w2: u64) -> i64 {
    unsafe { trap_call(typed::rendezvous::send(slot, w0, w1, w2))[0] as i64 }
}

/// `RECEIVE` on the endpoint in `slot`: block until a sender's three words arrive. A twin of
/// `user_mode_runtime::receive`; standard input's byte stream is read with it.
///
/// On a system-call-level failure (an empty slot, no `READ`) the kernel returns a negative value in the
/// first word, which a byte-stream reader tells apart from a frame because every frame's first word
/// is a small opcode and length.
pub fn receive(slot: u64) -> (u64, u64, u64) {
    // SAFETY: RECEIVE returns the three message words in the first three registers.
    let w = unsafe { trap_call(typed::rendezvous::receive(slot)) };
    (w[0], w[1], w[2])
}

/// `CALL` the endpoint in `slot`: send two words and block until the server replies through the
/// one-shot Reply capability the kernel mints. Returns the two reply words. A twin of
/// `user_mode_runtime::call`; the net PAL (`sys/net`) drives the socket contract with it.
///
/// On a system-call-level failure (an empty slot, wrong rights) the kernel returns a negative value
/// in the first result register, which a caller distinguishes from a server reply by reading it
/// as `i64` (the net server never replies a negative word).
pub fn call(slot: u64, w0: u64, w1: u64) -> (u64, u64) {
    // SAFETY: CALL returns the two reply words in the first two registers.
    let w = unsafe { trap_call(typed::rendezvous::call(slot, w0, w1)) };
    (w[0], w[1])
}

/// [`call`], also returning the capability the server's reply carried, if it carried one (§255
/// (each socket is its own capability)): the net PAL's socket opens. A twin of
/// `user_mode_runtime::call_receiving`. A refused `CALL` writes only its code and zeroes the other
/// words, so its `x2` would read as slot 0; the net server never replies a negative word, so a
/// negative first word carries no capability. `CALL` leaves its fifth word undefined, so the typed
/// call sends zero there (decision 1128 step 10).
pub fn call_receiving(slot: u64, w0: u64, w1: u64) -> (u64, u64, Option<u64>) {
    // SAFETY: CALL returns the two reply words and the delivered slot in the first three registers.
    let w = unsafe { trap_call(typed::rendezvous::call(slot, w0, w1)) };
    let refused = (w[0] as i64) < 0;
    let delivered = !refused && w[2] != moho_abi::rendezvous::NO_CAPABILITY;
    (w[0], w[1], delivered.then_some(w[2]))
}

/// **`ThreadControlBlock::CONFIGURE` joining a process** (milestone 812 (`std::thread::spawn` runs
/// real threads in one address space)): the process capability in `process` with `BIND`, and the new
/// thread's thread pointer in the sixth register. The answer is the thread's current-CPU page, or a
/// negative `moho_abi::Error`.
pub fn configure_joining(tcb: u64, entry: u64, user_sp: u64, process: u64, thread_pointer: u64) -> i64 {
    let w = unsafe {
        trap_call(typed::thread_control_block::configure(
            tcb,
            VirtualCpuAddress::new(entry),
            VirtualCpuAddress::new(user_sp),
            process,
            VirtualCpuAddress::new(thread_pointer),
        ))
    };
    w[0] as i64
}

/// **`SYSTEM_CALL_EXIT_THREAD`** (milestone 812): end the calling thread, and its process only if it was
/// the last to run. `word`, if not zero, is cleared and its futex waiters woken once this thread
/// has left user mode for good.
pub fn exit_thread(word: u64) -> ! {
    let _ = unsafe { trap_call(typed::exit_thread(word)) };
    loop {
        core::hint::spin_loop();
    }
}

/// Drop the capability in `slot` (`SYSTEM_CALL_CAPABILITY_DELETE`). A twin of `user_mode_runtime::capability_delete`.
pub fn capability_delete(slot: u64) {
    let _ = unsafe { trap_call(typed::capability_delete(slot)) };
}

/// Give up the CPU (`SYSTEM_CALL_YIELD`); the timed sleep loop is built on this.
pub fn yield_now() {
    let _ = unsafe { trap_call(typed::yield_now()) };
}

/// Terminate this process (`SYSTEM_CALL_EXIT`). The kernel reaps the thread and frees the address space.
pub fn exit(code: i64) -> ! {
    let _ = unsafe { trap_call(typed::exit(code as u64)) };
    loop {
        core::hint::spin_loop();
    }
}

/// Fault on purpose (`brk` / `ebreak` / `ud2`): the kernel kills the process and reports where. This is
/// `abort()` on an OS whose failure story is "a fault the kernel attributes", and it is what
/// `panic!` reaches after printing, since the target is panic=abort.
pub fn abort() -> ! {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("brk #0", options(nostack, nomem));
    }
    #[cfg(target_arch = "riscv64")]
    unsafe {
        core::arch::asm!("ebreak", options(nostack, nomem));
    }
    // `ud2`, not `int3`, for the reason `user_mode_runtime::trap` measured: this kernel's IDT gates
    // are all DPL 0, so `int3` from ring 3 is refused as a #GP that names neither the instruction
    // nor the reason, where `ud2` is a fault the CPU raises with no gate involved.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("ud2", options(nostack, nomem));
    }
    loop {
        core::hint::spin_loop();
    }
}

/// The monotonic tick count: the one ambient readable this ABI grants (notes/abi.md, "the one
/// ambient thing"). aarch64 `CNTVCT_EL0`; RISC-V `rdtime`; `x86_64` `rdtsc`, which ring 3 may execute
/// because the kernel leaves `CR4.TSD` clear (see `user_mode_runtime::counter_ticks`'s `x86_64` arm for what that
/// costs).
pub fn now() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let t: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntvct_el0", out(reg) t, options(nomem, nostack));
        }
        t
    }
    #[cfg(target_arch = "riscv64")]
    {
        let t: u64;
        unsafe {
            core::arch::asm!("rdtime {}", out(reg) t, options(nomem, nostack));
        }
        t
    }
    #[cfg(target_arch = "x86_64")]
    {
        let (lo, hi): (u32, u32);
        unsafe {
            core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack));
        }
        ((hi as u64) << 32) | (lo as u64)
    }
}

/// Ticks per second. aarch64 reports it in `CNTFRQ_EL0`; RISC-V states it in the device tree and
/// `x86_64`'s TSC rate is measured or read from `CPUID`, so only the kernel knows it, and maps it
/// read-only at `moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS` into every process. This reads that page as
/// `user_mode_runtime::counter_hertz` does, so `std` and `no_std` programs agree about a second. Never
/// hardcoded (calef: only accurate numbers): radon (VisionFive 2) runs at 4 MHz, QEMU `virt` at 10.
///
/// # Panics
///
/// If the rate is unknown (a zeroed or unrecognized page), exactly as `user_mode_runtime::counter_hertz`
/// does: a silently scaled `Instant` reports durations nobody can tell from real ones.
pub fn cntfrq() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let f: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) f, options(nomem, nostack));
        }
        f
    }
    #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
    {
        // SAFETY: every path that builds a process on these architectures maps a page (real, or
        // zeroed when the rate was never learned) read-only at `PAGE_VIRTUAL_ADDRESS` before it runs.
        let page = unsafe { super::moho_abi::counter_frequency::CounterFrequencyPage::new() };
        page.hertz()
            .expect(
                "the counter frequency is unknown: this process's timebase page is zeroed, \
                 unrecognized or outside the plausible band",
            )
            .get()
    }
}
