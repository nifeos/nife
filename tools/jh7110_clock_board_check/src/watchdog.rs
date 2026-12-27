//! The JH7110's watchdog for an unattended board check (feature `self_reset`): armed on entry, pet
//! on every record, and armed short when the run ends, so the board resets into its netboot script
//! whether the checks finish or hang. Both JH7110 board-check payloads compile this one file.
//!
//! A reset this way is not a power cycle. Blocks a check reads "as found" may hold what the run
//! before left, so a result that depends on reset state comes from a run after power-on.
//!
//! Name: provisional.

use core::sync::atomic::{AtomicUsize, Ordering};

use jh7110_watchdog::{Access, CORE_CLOCK_HERTZ};
use watchdog_clocks::{CLOCK_ENABLE, ClockId, ResetId, SYSTEM, SYSTEM_WINDOW, Step, System};

/// Silence this long resets the board.
const HANG_SECONDS: u64 = 300;
/// The wait after the last record, long enough for the UART to drain.
const END_SECONDS: u64 = 2;

/// The block's window on a JH7110, and the SYS clocks and resets its mainline tree node names, for
/// a tree the watchdog crate does not accept.
const FALLBACK_BASE: u64 = 0x1307_0000;
const FALLBACK_STEPS: [Step<System>; 4] = [
    Step::EnableClock(ClockId::new(122)),
    Step::EnableClock(ClockId::new(123)),
    Step::DeassertReset(ResetId::new(109)),
    Step::DeassertReset(ResetId::new(110)),
];

/// The watchdog's physical base once it is armed, zero before. Paging is off, so it is the address.
static BASE: AtomicUsize = AtomicUsize::new(0);

fn walk(base: usize, sequence: &[Access]) {
    for access in sequence {
        // SAFETY: `base` is the watchdog window the tree named, its clocks on and resets released
        // by `arm`, and every offset the crate's sequences name is inside its first page.
        unsafe {
            let at = |offset: u32| (base + offset as usize) as *mut u32;
            match *access {
                Access::Write { offset, value } => at(offset).write_volatile(value),
                Access::Set { offset, mask } => {
                    at(offset).write_volatile(at(offset).read_volatile() | mask);
                }
                Access::Clear { offset, mask } => {
                    at(offset).write_volatile(at(offset).read_volatile() & !mask);
                }
            }
        }
    }
}

fn arm_for(base: usize, seconds: u64) -> bool {
    let Ok(load) = jh7110_watchdog::load_for(seconds, CORE_CLOCK_HERTZ) else {
        return false;
    };
    walk(base, &jh7110_watchdog::arm_sequence(load));
    true
}

/// Start the watchdog's clocks and arm it. Answers where the description came from, `tree` or
/// `fallback`, or `none` if the counter is not running, which leaves the run unguarded.
pub(crate) fn arm(device_tree: u64) -> &'static str {
    // SAFETY: `booti` passes the blob's physical address and paging is off; `from_pointer` checks
    // the magic before it trusts the length.
    let tree = unsafe { watchdog_tree::DeviceTreeBlob::from_pointer(device_tree as *const u8) };
    let found = tree
        .ok()
        .and_then(|t| jh7110_watchdog::discover(&t).ok().flatten());
    let (source, base, plan) = match &found {
        Some(f) => (
            "tree",
            f.base_physical_address(),
            f.clocks_and_resets().plan().steps(),
        ),
        None => ("fallback", FALLBACK_BASE, &FALLBACK_STEPS[..]),
    };
    let location = SYSTEM_WINDOW.fallback();
    for step in plan {
        match *step {
            Step::EnableClock(clock) => {
                let Some(address) = SYSTEM.clock_physical_address(&location, clock) else {
                    return "none";
                };
                let word = address as *mut u32;
                // SAFETY: a word the SYS domain dedicates to this one clock, inside its window.
                unsafe { word.write_volatile(word.read_volatile() | CLOCK_ENABLE) };
            }
            Step::DeassertReset(reset) => {
                let Some(line) = SYSTEM.reset_bit_physical_addresses(&location, reset) else {
                    return "none";
                };
                let word = line.assert_physical_address as *mut u32;
                // SAFETY: as above; only this line's bit of the assert word changes.
                unsafe { word.write_volatile(word.read_volatile() & !line.mask) };
            }
            _ => return "none",
        }
    }
    let base = base as usize;
    if !arm_for(base, HANG_SECONDS) || !counting(base) {
        return "none";
    }
    BASE.store(base, Ordering::Relaxed);
    source
}

/// Whether the count goes down, read twice about a thousand ticks of the `time` CSR apart.
fn counting(base: usize) -> bool {
    let count = (base + jh7110_watchdog::REMAINING_COUNT_REGISTER as usize) as *const u32;
    // SAFETY: as `walk`: the armed watchdog's window.
    let first = unsafe { count.read_volatile() };
    let start = crate::machine::ticks();
    while crate::machine::ticks() - start < 1_000 {}
    // SAFETY: as above.
    let second = unsafe { count.read_volatile() };
    second < first
}

/// Restart the count. Nothing before `arm` succeeds.
pub(crate) fn pet() {
    let base = BASE.load(Ordering::Relaxed);
    if base != 0 {
        walk(base, &jh7110_watchdog::pet_sequence());
    }
}

/// The run is over: reset in `END_SECONDS`, if the watchdog was ever armed.
pub(crate) fn reset_soon() {
    let base = BASE.swap(0, Ordering::Relaxed);
    if base != 0 {
        arm_for(base, END_SECONDS);
    }
}
