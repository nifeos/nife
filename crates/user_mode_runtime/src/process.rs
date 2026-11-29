//! **A process's own lifetime**: yielding, exiting, trapping on a failed check, and the panic
//! handler every program declares with one macro.
//!
//! The crate root re-exports every public item, so each keeps its crate-root path.
//!
//! Name: ratified 2026-11-20 (UTC); first minted, lane maintainer/files-over-1500 (#2017), 2026-10-12 (UTC), for the module and
//! the file. Named for the calls it holds, one module per seam of the old crate root; the pull
//! request records no other name considered.

use moho_abi::system_call as typed;

use crate::system_call::trap_call;

/// Give up the CPU (`SYSTEM_CALL_YIELD`). Returns when the scheduler runs this thread again; if another
/// thread is ready, control goes there and back, which is one context-switch round trip.
///
/// Not `nomem`: while this thread is away others write memory it shares with them, which a caller
/// spinning on a shared word with `yield_now` relies on. Through the six-word trap, because the kernel
/// writes its result into `x0`/`a0`/`rdi` on the way out of a yield too.
pub fn yield_now() {
    // SAFETY: SYSTEM_CALL_YIELD gives up the CPU and comes back; it reads no argument and touches no
    // memory of this thread's own.
    let _ = unsafe { trap_call(typed::yield_now()) };
}

/// Terminate this process. The kernel reaps the thread and frees its whole address space. Never
/// returns; the trailing spin is only there to satisfy the `-> !` type if the trap ever came back.
///
/// There is no `exit_thread` beside it: the std overlay and the system tests invoke
/// `SYSTEM_CALL_EXIT_THREAD` directly, and no `no_std` program needs a wrapper.
pub fn exit() -> ! {
    // SAFETY: the system call never returns; the trailing spin only satisfies the `-> !` type.
    let _ = unsafe { trap_call(typed::exit(0)) };
    loop {
        core::hint::spin_loop();
    }
}

/// **Die where the mistake was.** Raise a breakpoint (`brk #0`, `ebreak`, `ud2`) the kernel turns
/// into a fault, which reports `EVENT_FAULT` to a supervisor where [`exit`] reports `EVENT_EXIT`
/// on the fault endpoint, so a panic must take this path. The trailing spin only satisfies
/// `-> !`; calling `exit` would make an impossible return look like a clean death.
///
/// A verb, like `send`, `receive`, `reap_thread` and `exit`: the naming tenet's noun rule is about crates,
/// programs and modules, not the things they do.
///
/// # BUGS
/// - Every trap prints the same fault line (one `pc`); `docs/design.md` has the fix.
pub fn trap() -> ! {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `brk` traps; the kernel turns a trap from userspace into a kill. The options promise
    // it touches neither memory nor the stack.
    unsafe {
        core::arch::asm!("brk #0", options(nostack, nomem));
    };
    #[cfg(target_arch = "riscv64")]
    // SAFETY: `ebreak` traps; the kernel turns a trap from userspace into a kill. The options
    // promise it touches neither memory nor the stack.
    unsafe {
        core::arch::asm!("ebreak", options(nostack, nomem));
    };
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `ud2` faults; the kernel turns a fault from ring 3 into a kill. The options promise
    // it touches neither memory nor the stack.
    //
    // **`ud2` rather than `int3`, and this was measured rather than chosen.**
    // `int3` is the obvious transliteration of `brk`/`ebreak` and it does not work from ring 3
    // here: a *software* interrupt is refused unless the IDT gate's DPL admits the caller's
    // privilege level, and this kernel's gates are all DPL 0, so `int3` from a process raises
    // **#GP with error code 0x1a** (`(3 << 3) | 2`, the vector it was refused, tagged as an IDT
    // selector) instead of #BP. The process does die, so the first version of this looked like it
    // worked; what it reported was a general protection fault at address zero, which names neither
    // the instruction nor the reason and would have sent the next reader hunting a segmentation
    // bug.
    //
    // Opening vector 3 to ring 3 is the other fix and Linux takes it, because Linux has ptrace and
    // wants a debugger to be able to plant breakpoints. There is no debugger here, so that would
    // widen what a process may do to buy nothing. `ud2` is a **fault the CPU raises** on an opcode
    // permanently reserved to be invalid, so no gate DPL is involved, and "this must never execute"
    // is exactly what the instruction means.
    unsafe {
        core::arch::asm!("ud2", options(nostack, nomem));
    };
    loop {
        core::hint::spin_loop();
    }
}

/// Require that `condition` holds, or die on the line that does not. The one way a program says
/// "no": there is no error value to return, and limping past a failed check turns a detected
/// mistake into an undetected one, so this [`trap`]s at the call.
///
/// # Examples
/// ```no_run
/// use user_mode_runtime::require;
/// # let (reply, frame) = (0u64, 0u64);
/// require(reply == 0);
/// require(frame < 4096);
/// ```
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted by milestone 408 (one home for `fn check(ok: bool)`) on
/// 2026-10-15 (UTC). The kernel spends `require` on a mismatch that must not be recovered from
/// (`trust::require`, which halts), so the same idea one privilege level down wears the same
/// word. Refused `check`, what every copy was called, because
/// it is one of the generic words design/naming.md names a failure mode: half the tree checks
/// something, and the crate every program links is the worst place to spend a vague word. Refused
/// `insist` (unusual enough to need explaining) and `must` (reads as a modal verb at the call
/// site, so the line parses as a fragment rather than a call).
pub fn require(condition: bool) {
    if !condition {
        trap()
    }
}

/// **The panic handler every `no_std` program wants**, as a macro so it stays per-final-binary.
///
/// Write `user_mode_runtime::panic_handler!();` once at the top level of a binary and it expands to a
/// `#[panic_handler]` that calls [`trap`]. A library that defined the handler would force it on
/// every binary that links the library; a macro defines nothing until a binary asks.
///
/// # Examples
///
/// Not compiled as a test: a doctest links a host executable, and this one defines its own entry
/// point and panic handler.
///
/// ```ignore
/// #![no_std]
/// #![no_main]
///
/// user_mode_runtime::panic_handler!();
/// user_mode_runtime::program_entry!(start);
///
/// fn start(_arg0: u64, _arg1: u64, _arg2: u64) -> ! {
///     user_mode_runtime::exit()
/// }
/// ```
///
/// # BUGS
/// It takes no arguments and ignores the `PanicInfo`, because a program with no console cannot
/// print one. A program that *can* print (it holds a terminal endpoint) and wants the message on
/// the way down still writes its own handler; this macro is the default, not a mandate.
///
/// Named for the item it expands to, which is the one thing a reader needs it to say.
#[macro_export]
macro_rules! panic_handler {
    () => {
        #[panic_handler]
        fn panic(_: &::core::panic::PanicInfo) -> ! {
            $crate::trap()
        }
    };
}

/// **The process entry point, entered with the stack the C ABI promises**: `_start`, calling
/// `$entry` with the start words its spawner set.
///
/// Every `no_std` program writes `user_mode_runtime::program_entry!(start);` once, where `start` is
/// a `fn(u64, u64, u64) -> !` taking start words 0 to 2, or a `fn(u64, u64, u64, u64) -> !` taking
/// all four. Only the first program reads start word 3, the kernel's version pair. The kernel
/// enters a new thread with the stack pointer at the top of its stack page, 16-byte aligned. On
/// `x86_64` the psABI promises `rsp % 16 == 8` at a function's first instruction, the return address
/// a `call` pushes, so a plain `extern "C" fn _start` would run every frame eight bytes off and
/// misplace every 16-byte-aligned local. On `x86_64` this expands to a one-`call` shim, as the
/// standard library's own entry for the target does; aarch64 and riscv64 push nothing on a call
/// and get a plain `_start`. A program should use this macro rather than write its own `_start`.
/// See `docs/design.md`, "Entering a process".
///
/// # Examples
///
/// Not compiled as a test, for the reason [`panic_handler!`] gives.
///
/// ```ignore
/// user_mode_runtime::program_entry!(start);
///
/// fn start(arg0: u64, _arg1: u64, _arg2: u64) -> ! {
///     user_mode_runtime::exit()
/// }
/// ```
///
/// The macro calls through [`ProgramEntry`], which is how it accepts either shape.
///
/// Name: ratified 2026-11-20 (UTC). Refused `entry!` alone (every crate has entries) and `start!` (reads as an
/// imperative at the call site).
#[macro_export]
macro_rules! program_entry {
    ($entry:path) => {
        /// The process entry point `program_entry!` writes, the symbol the link script's
        /// `ENTRY(_start)` reads.
        ///
        /// Name: recorded (crates/user_mode_runtime/link.ld, its `ENTRY` line). The Executable and Linkable Format (ELF) entry
        /// symbol every toolchain uses.
        #[cfg(any(not(target_arch = "x86_64"), kani))]
        #[unsafe(no_mangle)]
        pub extern "C" fn _start(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> ! {
            $crate::ProgramEntry::enter($entry, [arg0, arg1, arg2, arg3])
        }

        #[cfg(all(target_arch = "x86_64", not(kani)))]
        extern "C" fn __program_entry(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> ! {
            $crate::ProgramEntry::enter($entry, [arg0, arg1, arg2, arg3])
        }

        // The `call` pushes the return address the psABI expects at entry; the argument registers
        // pass through untouched. The `ud2` is unreachable, because the entry diverges. Kani
        // cannot compile `global_asm!`, so under it the plain `_start` above stands in.
        #[cfg(all(target_arch = "x86_64", not(kani)))]
        ::core::arch::global_asm!(
            ".pushsection .text._start, \"ax\", @progbits",
            ".globl _start",
            "_start:",
            "call {entry}",
            "ud2",
            ".popsection",
            entry = sym __program_entry,
        );
    };
}

/// **A program's entry function, of either shape [`program_entry!`] accepts**: one taking start
/// words 0 to 2, or one taking all four. `Words` tells the two impls apart, so the compiler picks
/// the one the function's arity matches and a program never names this trait.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane 1128-step-9-version-pair, for the role the
/// trait plays in the macro.
#[doc(hidden)]
pub trait ProgramEntry<Words> {
    /// Call the entry with the start words it takes, dropping the rest.
    fn enter(self, words: [u64; 4]) -> !;
}

/// **The type a diverging function returns**, spelled through a function pointer's output so
/// that a bound can name it: a bare `!` in a bound needs the unstable `never_type` feature, which
/// the Kani toolchain refuses, while `fn() -> !` is a stable type whose output is the same `!`.
type Diverges = <fn() -> ! as Returns>::Output;

/// The output of a function pointer type; [`Diverges`] reads `!` out of `fn() -> !` with it.
trait Returns {
    type Output;
}

impl<T> Returns for fn() -> T {
    type Output = T;
}

impl<F: FnOnce(u64, u64, u64) -> Diverges> ProgramEntry<(u64, u64, u64)> for F {
    fn enter(self, words: [u64; 4]) -> ! {
        self(words[0], words[1], words[2])
    }
}

impl<F: FnOnce(u64, u64, u64, u64) -> Diverges> ProgramEntry<(u64, u64, u64, u64)> for F {
    fn enter(self, words: [u64; 4]) -> ! {
        self(words[0], words[1], words[2], words[3])
    }
}
