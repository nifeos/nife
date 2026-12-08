//! A test seam that makes every switch on one core take three tick periods, standing in for a
//! switch slowed by a contended `IPC_TABLES`. The system-test image's own scaffolding
//! (`cfg(feature = "system_tests")`): the kernel image has none of it, so `.cargo/mutants.toml`
//! leaves it out of mutation. The test it serves is `slow_switch_tests` in `system_tests`.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/teardown-lost-wake.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::cpu;

/// The core [`slow_every_switch_on`] slows, or `u64::MAX` for none.
static SLOW_SWITCH_CORE: AtomicU64 = AtomicU64::new(u64::MAX);

/// **Make every switch on core `core` take three tick periods, or stop doing so (`None`).** The
/// delay is a spin with interrupts masked, after the lock is released and before `switch_to`, so
/// the incoming thread resumes with a tick already pending.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/teardown-lost-wake.
pub fn slow_every_switch_on(core: Option<usize>) {
    SLOW_SWITCH_CORE.store(core.map_or(u64::MAX, |c| c as u64), Ordering::SeqCst);
}

/// [`slow_every_switch_on`]'s delay, on the armed core only. Called by `schedule` with interrupts
/// masked.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/teardown-lost-wake.
#[inline(never)]
pub(super) fn slow_switch_seam() {
    if SLOW_SWITCH_CORE.load(Ordering::Relaxed) == cpu::id() as u64 {
        crate::arch::timer::spin_for(
            3 * crate::arch::timer::frequency() / crate::arch::timer::TICK_HERTZ,
        );
    }
}
