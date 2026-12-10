//! **Time**: the counter and its frequency on each architecture, the cycle counter and what it
//! counts, the current CPU, and monotonic nanoseconds.
//!
//! The crate root re-exports every public item, so each keeps its crate-root path.
//!
//! Name: ratified 2026-11-20 (UTC); first minted, lane maintainer/files-over-1500 (#2017), 2026-10-12 (UTC), for the module and
//! the file. Named for the calls it holds, one module per seam of the old crate root; the pull
//! request records no other name considered.

use moho_abi::cycle_counter::CycleMeaning;

// The counter frequency page is mapped into every process, so it must be one whole page that lies
// in no band a program's own segments and windows use. Both addresses are checked on every
// architecture.
const _: () = {
    use moho_abi::counter_frequency::{PAGE_VIRTUAL_ADDRESS_RISCV64, PAGE_VIRTUAL_ADDRESS_X86_64};
    use moho_abi::layout::{BANDS, PAGE_BYTES};
    let pages = [PAGE_VIRTUAL_ADDRESS_X86_64, PAGE_VIRTUAL_ADDRESS_RISCV64];
    let mut page = 0;
    while page < pages.len() {
        assert!(pages[page].is_multiple_of(PAGE_BYTES));
        let mut band = 0;
        while band < BANDS.len() {
            assert!(pages[page].get() >= BANDS[band].1.end().get());
            band += 1;
        }
        page += 1;
    }
};

/// The virtual counter, `CNTVCT_EL0`: a monotonic tick count for self-timing. Readable at EL0 only
/// because the kernel sets `CNTKCTL_EL1.EL0VCTEN` when it starts the timer on each core; the
/// read is a plain register move, no system call. Pair with [`counter_hertz`] to turn tick deltas into seconds.
///
/// Name: ratified 2026-11-20 (UTC), replacing `now`, which stays as a `doc(alias)`: it returns
/// ticks, not a time, and the name says ticks.
#[cfg(target_arch = "aarch64")]
#[doc(alias = "now")]
pub fn counter_ticks() -> u64 {
    let t: u64;
    // SAFETY: reading a system register the kernel made EL0-readable. No side effects.
    unsafe {
        core::arch::asm!("mrs {}, cntvct_el0", out(reg) t, options(nomem, nostack));
    }
    t
}

/// The monotonic tick count (RISC-V): `rdtime`, which reads the `time` control and status register (CSR). Readable from U-mode
/// only because the kernel sets `scounteren.TM` in its per-hart timer init. Pair with [`counter_hertz`]
/// to get seconds.
///
/// Name: ratified 2026-11-20 (UTC), replacing `now`, which stays as a `doc(alias)`: it returns
/// ticks, not a time, and the name says ticks.
#[cfg(target_arch = "riscv64")]
#[doc(alias = "now")]
pub fn counter_ticks() -> u64 {
    let t: u64;
    // SAFETY: reading the time CSR the kernel made U-mode-readable. No side effects.
    unsafe {
        core::arch::asm!("rdtime {}", out(reg) t, options(nomem, nostack));
    }
    t
}

/// The counter frequency in Hz, `CNTFRQ_EL0`: how many [`counter_ticks`] ticks make a second. Constant for the
/// life of the machine (QEMU reports 62.5 megahertz under its Tiny Code Generator (TCG), and the host's counter frequency under hardware virtualization).
///
/// # Panics
/// If the register reads zero, as it does on firmware that never programmed it: see
/// [`counter_hertz_checked`], which is this without the panic. The other two architectures read a page the
/// kernel fills and report "unknown" the same way.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
#[cfg(target_arch = "aarch64")]
pub fn counter_hertz() -> u64 {
    counter_hertz_checked().expect(
        "the counter frequency is unknown: CNTFRQ_EL0 reads zero, which firmware left unprogrammed",
    )
}

/// The counter frequency in Hz, or `None` if this process cannot know it (aarch64: `CNTFRQ_EL0`
/// reads zero, which firmware that never programmed it leaves behind, and a rate of zero would
/// divide by zero in [`monotonic_nanoseconds`]).
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
#[cfg(target_arch = "aarch64")]
pub fn counter_hertz_checked() -> Option<u64> {
    let f: u64;
    // SAFETY: reading a system register; EL0-readable once EL0VCTEN is set.
    unsafe {
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) f, options(nomem, nostack));
    }
    (f != 0).then_some(f)
}

/// The counter frequency in Hz (RISC-V), read from the **timebase page** the kernel maps read-only
/// into every process at [`moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS`]: a plain load, no system call.
///
/// RISC-V has no register that reports the timebase, so the kernel reads the device tree's
/// `/cpus/timebase-frequency` on the boot hart and publishes it on that page. No constant stands
/// in: a VisionFive 2 runs its `time` register at 4 megahertz. See `docs/time.md`.
///
/// # Panics
/// If the rate is unknown: see [`counter_hertz_checked`], which is this without the panic.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
#[cfg(target_arch = "riscv64")]
pub fn counter_hertz() -> u64 {
    counter_hertz_checked().expect(
        "the counter frequency is unknown: this process's timebase page is zeroed or unrecognized",
    )
}

/// The counter frequency in Hz (RISC-V), or `None` if this process cannot know it, which includes a
/// page carrying a rate outside the plausible band. See [`counter_hertz`]
/// for where the number comes from and [`counter_hertz_checked`]'s `x86_64` twin for why "unknown" is a
/// state worth representing rather than papering over.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
#[cfg(target_arch = "riscv64")]
pub fn counter_hertz_checked() -> Option<u64> {
    // SAFETY: every path that builds a riscv64 process maps a page (real, or zeroed when the rate
    // was never learned) read-only at `moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS` before it
    // runs: the kernel for every space it builds, and a parent for each child it builds. That
    // module's `BUGS` section names the one shape that does not, which faults here on purpose.
    let page = unsafe { moho_abi::counter_frequency::CounterFrequencyPage::new() };
    // `hertz` refuses a rate outside the plausible band, as well as a page nobody wrote.
    page.hertz().ok().map(core::num::NonZeroU64::get)
}

/// The monotonic tick count (`x86_64`): `rdtsc`, readable from ring 3 because `CR4.TSD` is clear
/// at reset and the kernel never sets it. `rdtsc` answers in `edx:eax`, so this joins the halves;
/// one `out(reg)` would read only the low half. Not serialized: the reordering window is tens of
/// cycles. See `docs/time.md`.
///
/// Name: ratified 2026-11-20 (UTC), replacing `now`, which stays as a `doc(alias)`: it returns
/// ticks, not a time, and the name says ticks.
///
/// # BUGS
/// - The time stamp counter (TSC) is ambient, so every ring-3 program holds a fine timing instrument it was never
///   granted. Closing it means setting `CR4.TSD`, which needs a coarse monotonic page first, so
///   that a program can still read the time without the instruction.
#[cfg(target_arch = "x86_64")]
#[doc(alias = "now")]
pub fn counter_ticks() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: reading a counter ring 3 is permitted to read. No side effects, no memory touched.
    unsafe {
        core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack));
    }
    ((hi as u64) << 32) | (lo as u64)
}

/// The counter frequency in Hz (`x86_64`), read from the **timebase page** the kernel maps
/// read-only into every process at [`moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS`]: a plain load, no
/// system call. x86 has no architected rate ring 3 can ask for, so the kernel reads `CPUID` leaf
/// `0x15` or calibrates against a timer, and a child's page carries its
/// parent's rate. See `docs/time.md`.
///
/// # Panics
/// If the rate is unknown (a zeroed or unrecognized page), rather than guessing one: the panic
/// traps (see [`trap`](crate::trap)) and the kernel kills the process. [`counter_hertz_checked`] does not panic.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
#[cfg(target_arch = "x86_64")]
pub fn counter_hertz() -> u64 {
    counter_hertz_checked().expect(
        "the counter frequency is unknown: this process's timebase page is zeroed or unrecognized",
    )
}

/// The counter frequency in Hz (`x86_64`), or `None` if this process cannot know it: a zeroed page
/// (the rate was never measured, or the parent that built this process did not know it), one whose
/// magic does not match, or one carrying a rate outside
/// [`moho_abi::counter_frequency::is_plausible`]'s band. See [`counter_hertz`] for where the number comes from and why the
/// unchecked twin refuses rather than substituting a constant.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
#[cfg(target_arch = "x86_64")]
pub fn counter_hertz_checked() -> Option<u64> {
    // SAFETY: every path that builds an x86_64 process maps a page (real, or zeroed when the rate
    // was never learned) read-only at `moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS` before it
    // runs: the kernel for every space it builds, and a parent for each child it builds. That
    // module's `BUGS` section names the one shape that does not, which faults here on purpose.
    let page = unsafe { moho_abi::counter_frequency::CounterFrequencyPage::new() };
    // `hertz` refuses a rate outside the plausible band, as well as a page nobody wrote.
    page.hertz().ok().map(core::num::NonZeroU64::get)
}

/// **A cycle-counter read and what it counts**, returned together by [`cycle_reading`].
///
/// The count alone is not a quantity a reader can compare across machines: aarch64 and riscv64
/// count core cycles (over different privilege levels), and `x86_64` counts reference cycles at a
/// constant rate. So the count never travels without its [`CycleMeaning`].
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted by the lane for milestone 353 (the aarch64 half of 74) on 2026-10-07
/// (UTC), the noun for what
/// [`cycle_reading`] returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CycleReading {
    /// The raw counter value. **Only a difference of two reads means anything**, and only when
    /// both were taken on the same core (aarch64 and riscv64 counters are per core and start at
    /// different times).
    pub count: u64,
    /// What [`Self::count`] counts on this architecture.
    pub meaning: CycleMeaning,
}

/// **Read the CPU's cycle counter from user mode, paired with what it counts.** One instruction
/// per architecture, no system call: the counter is a grant the kernel makes per thread, so the
/// read stays a single instruction. On aarch64 and riscv64 only a thread granted the counter may
/// call it; an ungranted call traps and the thread is killed. See `docs/time.md`.
///
/// | architecture | instruction | [`CycleMeaning`] |
/// |---|---|---|
/// | aarch64 | `mrs PMCCNTR_EL0` | [`CycleMeaning::CoreCyclesUserAndKernel`]: `EL0` and `EL1`, not `EL2` |
/// | riscv64 | `csrr cycle` | [`CycleMeaning::CoreCyclesEveryMode`]: every privilege mode |
/// | `x86_64` | `rdtsc` | [`CycleMeaning::ConstantRateReferenceCycles`]: not core cycles |
///
/// # Examples
///
/// ```no_run
/// let before = user_mode_runtime::cycle_reading();
/// // ... the work being measured ...
/// let after = user_mode_runtime::cycle_reading();
/// let spent = after.count.wrapping_sub(before.count);
/// if !after.meaning.is_core_cycles() {
///     // x86_64: `spent` is reference cycles at the TSC's constant rate, not core cycles.
/// }
/// # let _ = spent;
/// ```
///
/// # BUGS
/// - No manifest field grants the counter yet, so only the kernel's own test may call this on
///   aarch64 or riscv64.
/// - riscv64's `cycle` is `mcycle`, and the kernel's probe may hold `hpmcounter3`; a program has
///   no way yet to ask whether it may read the counter.
/// - Under QEMU every count is emulator time, never a measurement of a core.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted by milestone 353's lane on 2026-10-07 (UTC), Rust's getter shape.
/// Refused `cycles` (the kernel's `arch::pmu::cycles` means core cycles, and the TSC is not).
/// Refused `read_cycle_counter` (a verb, and the fixture's private name).
pub fn cycle_reading() -> CycleReading {
    CycleReading {
        count: read_cycle_counter(),
        meaning: CYCLE_MEANING,
    }
}

/// What [`cycle_reading`] counts here: core cycles at `EL0` and `EL1`, under the `PMCCFILTR_EL0` of
/// zero the kernel writes on every core.
#[cfg(target_arch = "aarch64")]
const CYCLE_MEANING: CycleMeaning = CycleMeaning::CoreCyclesUserAndKernel;
/// What [`cycle_reading`] counts here: `mcycle`, every privilege mode.
#[cfg(target_arch = "riscv64")]
const CYCLE_MEANING: CycleMeaning = CycleMeaning::CoreCyclesEveryMode;
/// What [`cycle_reading`] counts here: the TSC, constant-rate reference cycles.
#[cfg(target_arch = "x86_64")]
const CYCLE_MEANING: CycleMeaning = CycleMeaning::ConstantRateReferenceCycles;

#[cfg(target_arch = "aarch64")]
fn read_cycle_counter() -> u64 {
    let value: u64;
    // SAFETY: `mrs` from `PMCCNTR_EL0` reads a counter and touches no memory. It is UNDEFINED at
    // EL0 unless `PMUSERENR_EL0` permits it, which is the grant `cycle_reading`'s caller must hold;
    // an ungranted read traps and the kernel kills the thread, which is not memory unsafety.
    unsafe {
        core::arch::asm!("mrs {}, pmccntr_el0", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

#[cfg(target_arch = "riscv64")]
fn read_cycle_counter() -> u64 {
    let value: u64;
    // SAFETY: `csrr` from the `cycle` CSR reads a counter and touches no memory. It is an illegal
    // instruction in U-mode unless `scounteren.CY` permits it; see the aarch64 twin above.
    unsafe {
        core::arch::asm!("csrr {}, cycle", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// The TSC. The same instruction [`counter_ticks`] executes on this architecture, kept separate because
/// the two answer different questions: `counter_ticks` is the clock, this is the counter with its meaning.
#[cfg(target_arch = "x86_64")]
fn read_cycle_counter() -> u64 {
    counter_ticks()
}

/// **Which CPU this thread is running on**, or `None` if this process has no page to read it from
/// or has somehow not been switched in yet. A plain load, no system call: a thread observing itself
/// reads a page the kernel keeps current; `moho_abi::current_cpu` carries the layout and the
/// ordering argument.
///
/// The answer can be stale before it is used, since the kernel may migrate the thread right after
/// the load, so a per-CPU cache built on it must stay correct on the previous core's answer. The
/// value is a CPU id, not an index: size a per-CPU array by
/// [`moho_abi::current_cpu::CPU_ID_BOUND`]. See `docs/time.md`.
///
/// # EXAMPLES
///
/// ```no_run
/// # use user_mode_runtime::current_cpu;
/// let mut per_cpu = [0u64; moho_abi::current_cpu::CPU_ID_BOUND];
/// if let Some(cpu) = current_cpu() {
///     per_cpu[cpu] += 1;
/// }
/// ```
///
/// # BUGS
/// - A process whose address space was never bound to a thread control block (TCB) has no page here, and this faults on
///   an unmapped read rather than answering `None`. Only a space with no thread in it lacks the
///   page, and a fault is the one failure a caller cannot handle.
pub fn current_cpu() -> Option<usize> {
    own_current_cpu_page().cpu().ok()
}

/// This thread's first current-CPU page, which [`current_cpu`] and [`tick_hertz`] read.
fn own_current_cpu_page() -> moho_abi::current_cpu::CurrentCpuPage {
    // SAFETY: the kernel maps a page it owns, read-only, at `moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS` into
    // every address space that a TCB binds, before that thread's first instruction runs. See
    // `current_cpu`'s BUGS section for the one shape that has no page.
    unsafe {
        moho_abi::current_cpu::CurrentCpuPage::new(
            moho_abi::current_cpu::PAGE_VIRTUAL_ADDRESS.get() as *const _,
        )
    }
}

/// **The scheduler tick's rate in Hz**, the resolution of every timed wait, from this thread's
/// current-CPU page, or `None` if the page carries none. A [`timer_arm`](crate::timer_arm)
/// deadline fires at the first tick at or after it, so a program that must not lose a tick to a
/// sleep reads this rather than assuming the kernel's rate
/// (`moho_abi::current_cpu::CurrentCpuPage::tick_hertz`).
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-10-21 (UTC) by milestone 53 (the board's own peripherals)'s
/// receive-rate lane.
pub fn tick_hertz() -> Option<core::num::NonZeroU64> {
    own_current_cpu_page().tick_hertz().ok()
}

/// **Monotonic nanoseconds since boot**, from [`counter_ticks`] and [`counter_hertz`].
///
/// The conversion splits into whole seconds and a remainder, because `ticks * 1_000_000_000`
/// overflows a `u64` about five minutes into a boot at 62.5 megahertz. No capability is needed: the
/// counter is ambient, so any process can measure a duration. The wall clock is what needs one:
/// it is this plus an offset only the kernel's clock page carries.
pub fn monotonic_nanoseconds() -> u64 {
    ticks_to_nanoseconds(counter_ticks(), counter_hertz())
}

/// `ticks` at `hertz` ticks per second, in nanoseconds, split into whole seconds and a remainder
/// so the product never overflows. `hertz` is non-zero: [`counter_hertz`] refuses zero.
fn ticks_to_nanoseconds(ticks: u64, hertz: u64) -> u64 {
    use moho_abi::clock::NANOSECONDS_PER_SECOND;
    let seconds = ticks / hertz;
    let remainder = ticks % hertz;
    seconds * NANOSECONDS_PER_SECOND + remainder * NANOSECONDS_PER_SECOND / hertz
}

#[cfg(test)]
mod tests {
    use super::ticks_to_nanoseconds;

    #[test]
    fn one_second_of_ticks_is_one_billion_nanoseconds() {
        assert_eq!(ticks_to_nanoseconds(62_500_000, 62_500_000), 1_000_000_000);
    }

    #[test]
    fn a_long_uptime_does_not_overflow() {
        // A day at 62.5 MHz: `ticks * 1_000_000_000` alone would pass `u64::MAX`.
        let day = 86_400u64;
        assert_eq!(
            ticks_to_nanoseconds(day * 62_500_000, 62_500_000),
            day * 1_000_000_000
        );
    }

    #[test]
    fn the_remainder_is_scaled_not_dropped() {
        assert_eq!(ticks_to_nanoseconds(1, 4_000_000), 250);
        assert_eq!(ticks_to_nanoseconds(0, 4_000_000), 0);
    }
}
