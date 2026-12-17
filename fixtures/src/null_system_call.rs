//! **`null_system_call`: the cost of crossing into the kernel and back**, measured from EL0 the lmbench
//! way (`lat_system_call null`), as a command (milestone 961 (the kernel's special boots become commands typed at the production shell) step 1).
//!
//! It makes [`primitive_benchmark_contract::NULL_SYSTEM_CALL_ITERATIONS`] traps of
//! `CAPABILITY_DELETE` on an empty slot, which the interface defines as a no-op that answers 0 (no
//! scheduler, one slot read), so the loop isolates trap, dispatch and return. It times the loop with
//! `user_mode_runtime::counter_ticks` and writes one row, `bench-production: null_system_call <ticks> <iters>`,
//! to its output. The bench boot spawns the same program with startup word
//! [`primitive_benchmark_contract::QUIET_BOOT_STARTUP_WORD`] and reads the row as `bench: ...`, so
//! the gated instrument and the typed one are one binary. The row reports ticks, not converted
//! time; the boot log's counter-frequency line converts them.
//!
//! # Capability contract
//!
//! | slot | what | why |
//! |---|---|---|
//! | 0 | the output sink, `WRITE` | where the row goes |
//! | 1 | nothing, and it must stay empty | the slot each null call deletes |
//!
//! No argument, no memory grant, no file, no input.
//!
//! # EXAMPLES
//!
//! ```text
//! $ null_system_call
//!   bench-production: null_system_call 1048576 20000
//! ```
//!
//! # BUGS
//!
//! - A production-shell row competes with the console, `net_stack` and the shell for the core. It
//!   is a different measure from the bench boot's quiet row and is recorded beside it, never gated
//!   (milestone 961, decision D6).
//!
//! Name: provisional (milestone 961 step 1, 2026-10-31 UTC). The row's own name, which is what a
//! lmbench reader looks for; the order of a ratified calef name is not claimed.

#![no_std]
// Program entry points, not the crates/ library surface the missing-docs ratchet tracks: each
// `[[bin]]` is its own crate root with one `_start`, and documenting an OS-facing ABI entry point
// on every one is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use moho_abi::SYSTEM_CALL_CAPABILITY_DELETE;
use primitive_benchmark_contract::{NULL_SYSTEM_CALL_ITERATIONS, Prefix, write_row};
use user_mode_runtime::{counter_ticks, exit, send};

/// Slot 0: where the row goes. An endpoint with `WRITE`, the sink contract's framing.
const OUTPUT: u64 = 0;

/// Slot 1: empty by the manifest, so deleting it is the null call.
const EMPTY: u64 = 1;

user_mode_runtime::program_entry!(start);

fn start(startup_word: u64, _a1: u64, _a2: u64) -> ! {
    let start = counter_ticks();
    for _ in 0..NULL_SYSTEM_CALL_ITERATIONS {
        null_system_call();
    }
    let ticks = counter_ticks().wrapping_sub(start);
    write_row(
        |w0, w1, w2| moho_abi::byte_sink::classify(send(OUTPUT, w0, w1, w2)),
        Prefix::from_startup_word(startup_word),
        "null_system_call",
        ticks,
        NULL_SYSTEM_CALL_ITERATIONS,
    );
    exit();
}

/// One null system call: `CAPABILITY_DELETE` on [`EMPTY`], which the interface defines as a no-op
/// that answers 0. We are timing the crossing, not the result. aarch64 `svc` + `x8`, RISC-V
/// `ecall` + `a7`, `x86_64` `system_call` + `rax`.
///
/// Not an undefined number: from decision 1128 step 10 the kernel ends a thread that makes an
/// undefined system call (`nifeos/moho_abi@c4032173d`), and every word a call does not define must
/// be zero, so words 1 to 5 go in as zero rather than whatever the registers held.
#[inline(never)]
fn null_system_call() {
    // SAFETY: `CAPABILITY_DELETE` on a slot the manifest leaves empty changes nothing and answers
    // 0. The ABI lets the kernel answer in six registers, and helpers/system_call_asm.py holds
    // every trap to that; this function is `#[inline(never)]` and these are caller-saved, so the
    // measured code is the trap alone.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYSTEM_CALL_CAPABILITY_DELETE,
            inlateout("x0") EMPTY => _,
            inlateout("x1") 0u64 => _,
            inlateout("x2") 0u64 => _,
            inlateout("x3") 0u64 => _,
            inlateout("x4") 0u64 => _,
            inlateout("x5") 0u64 => _,
            options(nostack, nomem),
        );
    }
    #[cfg(target_arch = "riscv64")]
    // SAFETY: as the aarch64 arm: a delete of an empty slot, and the options promise it touches
    // neither memory nor the stack.
    unsafe {
        core::arch::asm!(
            "ecall",
            in("a7") SYSTEM_CALL_CAPABILITY_DELETE,
            inlateout("a0") EMPTY => _,
            inlateout("a1") 0u64 => _,
            inlateout("a2") 0u64 => _,
            inlateout("a3") 0u64 => _,
            inlateout("a4") 0u64 => _,
            inlateout("a5") 0u64 => _,
            options(nostack, nomem),
        );
    }
    #[cfg(target_arch = "x86_64")]
    // SAFETY: as the aarch64 arm. `rcx` and `r11` are the instruction's own clobbers, declared here
    // for the same reason every other `system_call` site declares them (the `user_mode_runtime` crate).
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") SYSTEM_CALL_CAPABILITY_DELETE,
            inlateout("rdi") EMPTY => _,
            inlateout("rsi") 0u64 => _,
            inlateout("rdx") 0u64 => _,
            inlateout("r10") 0u64 => _,
            inlateout("r8") 0u64 => _,
            inlateout("r9") 0u64 => _,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack, nomem),
        );
    }
}

user_mode_runtime::panic_handler!();
