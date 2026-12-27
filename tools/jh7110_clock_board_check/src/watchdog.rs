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
use watchdog_clocks::{CLOCK_ENABLE, SYSTEM, SYSTEM_WINDOW, Step};

/// Silence this long resets the board.
const HANG_SECONDS: u64 = 300;
/// The wait after the last record, long enough for the UART to drain.
const END_SECONDS: u64 = 2;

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

/// Start the watchdog's clocks and arm it, from the tree `booti` passed. `false` leaves the run
/// unguarded, and the payload parks at its end as it does without the feature.
pub(crate) fn arm(device_tree: u64) -> bool {
    // SAFETY: `booti` passes the blob's physical address and paging is off; `from_pointer` checks
    // the magic before it trusts the length.
    let tree = unsafe { watchdog_tree::DeviceTreeBlob::from_pointer(device_tree as *const u8) };
    let Ok(Some(found)) = tree.map(|t| jh7110_watchdog::discover(&t).ok().flatten()) else {
        return false;
    };
    let location = SYSTEM_WINDOW.fallback();
    for step in found.clocks_and_resets().plan().steps() {
        match *step {
            Step::EnableClock(clock) => {
                let Some(address) = SYSTEM.clock_physical_address(&location, clock) else {
                    return false;
                };
                let word = address as *mut u32;
                // SAFETY: a word the SYS domain dedicates to this one clock, inside its window.
                unsafe { word.write_volatile(word.read_volatile() | CLOCK_ENABLE) };
            }
            Step::DeassertReset(reset) => {
                let Some(line) = SYSTEM.reset_bit_physical_addresses(&location, reset) else {
                    return false;
                };
                let word = line.assert_physical_address as *mut u32;
                // SAFETY: as above; only this line's bit of the assert word changes.
                unsafe { word.write_volatile(word.read_volatile() & !line.mask) };
            }
            _ => return false,
        }
    }
    let base = found.base_physical_address() as usize;
    let armed = arm_for(base, HANG_SECONDS);
    if armed {
        BASE.store(base, Ordering::Relaxed);
    }
    armed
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
