#![cfg_attr(not(test), no_std)]
//! **The `StarFive` JH7110's watchdog, as pure logic**: its register offsets, the arm, pet and
//! disarm sequences, the timing arithmetic, and the device-tree query that finds it and its clocks.
//! The caller maps the window and walks each sequence's [`Access`]es with volatile accesses; this
//! crate touches no register.
//!
//! The block resembles Arm's `PrimeCell` watchdog module, part `SP805`, whose technical reference
//! manual is Arm document `DDI 0270`: its registers follow that part's layout, though it is not
//! shown to be that part. It counts down twice before it resets, so [`load_for`] halves the time
//! asked for. Writes are refused until [`UNLOCK_KEY`] is in [`LOCK`], so each sequence unlocks
//! first and locks last. Sources: NetBSD's `sys/arch/riscv/starfive/jh7110_wdt.c`
//! (revision 1.1, commit `b5c3b752fddf`) for the offsets, the control bits and the three
//! sequences; Arm's `DDI 0270` for what each `SP805` register does; NetBSD's
//! `sys/arch/riscv/starfive/jh7110_clkc.c` (revision 1.8, commit `f8eb5459e242`) for the core
//! clock's parent and the clock numbers; the JH7110 technical reference manual (`StarFive`
//! document `JH7110-TRMEN-001`, preliminary version 2) for the clock's rate and the reset numbers;
//! and `StarFive`'s U-Boot `jh7110.dtsi` for the vendor binding. OpenBSD has no driver for this
//! block.

//! # BUGS
//!
//! - Run on one `VisionFive` 2 board, netbooted only (2026-10-22); a reset back into a card boot is
//!   unseen. QEMU has no model of this block, so only a board tests the reset.
//! - No reset-cause register is known, so a second boot cannot say the watchdog ended the first.
//! - The core clock's rate is the clock driver's, not the tree's; [`rate_agrees`] checks it.
//! - [`pet_sequence`] has run on that board only with the count near full (2026-12-03): clearing
//!   a pending first expiry is unseen. It relies on `SP805`'s
//!   reload when [`INTERRUPT_CLEAR`] is written, as NetBSD's `jh7110_wdt_tickle` does.
//!
//! Name: provisional (milestone 593's lane, 2026-10-20 UTC). calef names crates.

// Runs the README's example as a doctest, so a stranger's first copy of it compiles.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

use jh7110_clock_and_reset::{
    ClockId, DeviceProperties, DeviceSpecifier, DeviceSpecifiers, Plan, Step, System,
};

/// `WDOGLOAD`: the count the timer starts from, and reloads from at each zero.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const LOAD: usize = 0x000;
/// `WDOGVALUE`: the count now. Read only.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const VALUE: usize = 0x004;
/// `WDOGCONTROL`: [`CONTROL_ENABLE`] and [`CONTROL_RESET_ENABLE`].
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const CONTROL: usize = 0x008;
/// `WDOGINTCLR`: any write clears the interrupt and reloads the counter from [`LOAD`].
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const INTERRUPT_CLEAR: usize = 0x00c;
/// `WDOGMIS`: nonzero while the first expiry's interrupt is raised, so the next zero resets. Arm's
/// `SP805` manual calls offset `0x014` `WDOGMIS`, the masked interrupt status, and NetBSD's
/// `jh7110_wdt.c` calls it `JH7110_WDT_MIS`.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog. Ruled 2026-11-01
/// (UTC): the register takes its name from the first source that confirms it, which is Arm's
/// `SP805` manual.
#[doc(alias = "interrupt status")]
#[doc(alias = "masked interrupt status")]
pub const WDOGMIS: usize = 0x014;
/// `WDOGLOCK`: [`UNLOCK_KEY`] opens every other register to writes; anything else closes them.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const LOCK: usize = 0xc00;
/// The unlock key of the `SP805` layout (Arm `DDI 0270`), which this block shares.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const UNLOCK_KEY: u32 = 0x1acc_e551;
/// Bit 0 of [`CONTROL`]: the counter runs and its interrupt is live. `SP805`'s `INTEN`, NetBSD's
/// `JH7110_WDT_CONTROL_INTEN`.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const CONTROL_ENABLE: u32 = 0b01;
/// Bit 1 of [`CONTROL`]: the second expiry asserts reset. `SP805`'s `RESEN`, NetBSD's
/// `JH7110_WDT_CONTROL_RESEN`.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const CONTROL_RESET_ENABLE: u32 = 1 << 1;

/// The part of the 64 KiB window the driver touches: every register above, [`LOCK`] last, is in
/// the first page.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const WINDOW_USED: u64 = 0x1000;

/// `wdt_core`'s rate: the 24 megahertz oscillator it gates. NetBSD's `jh7110_clkc.c` declares
/// `wdt_core` a gate whose parent is `osc`; the technical reference manual's `SYS CRG` table 124
/// (`Clock WDT`, offset `0x1ec`) gives it only a gate bit and no divider, and its `System PLL`
/// section gives the crystal reference as 24 megahertz.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const CORE_CLOCK_HERTZ: u64 = 24_000_000;

/// The binding NetBSD's `jh7110_wdt.c` matches (its `compat_data`). The block's 64 KiB window is
/// at `0x1307_0000`, the `WDT` row of the technical reference manual's system memory map.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const COMPATIBLE_MAINLINE: &[u8] = b"starfive,jh7110-wdt";
/// The binding `StarFive`'s U-Boot uses, `wdog@13070000`, which is the tree the `VisionFive` 2's
/// vendor firmware hands the kernel. Tried second, for the reason
/// `jh7110_clock_and_reset::RegisterWindow` gives.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub const COMPATIBLE_VENDOR: &[u8] = b"starfive,dskit-wdt";

/// One register access in a sequence the kernel walks in order.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Store `value` at `offset`.
    Write {
        /// Byte offset in the window.
        offset: usize,
        /// The word stored.
        value: u32,
    },
    /// Read the word at `offset`, set `mask`, store it back.
    Set {
        /// Byte offset in the window.
        offset: usize,
        /// The bits set.
        mask: u32,
    },
    /// Read the word at `offset`, clear `mask`, store it back.
    Clear {
        /// Byte offset in the window.
        offset: usize,
        /// The bits cleared.
        mask: u32,
    },
}

const UNLOCK: Access = Access::Write {
    offset: LOCK,
    value: UNLOCK_KEY,
};
const RELOCK: Access = Access::Write {
    offset: LOCK,
    value: !UNLOCK_KEY,
};
const CLEAR_INTERRUPT: Access = Access::Write {
    offset: INTERRUPT_CLEAR,
    value: 1,
};

/// **Arm the watchdog with `load`**, NetBSD's `jh7110_wdt_start`: stop it first so a timer
/// firmware left running cannot expire mid-sequence, enable the reset, clear a stale interrupt
/// (which would otherwise make the next zero the resetting one), load the count, and only then
/// start it.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[must_use]
pub const fn arm_sequence(load: u32) -> [Access; 7] {
    [
        UNLOCK,
        Access::Clear {
            offset: CONTROL,
            mask: CONTROL_ENABLE,
        },
        Access::Set {
            offset: CONTROL,
            mask: CONTROL_RESET_ENABLE,
        },
        CLEAR_INTERRUPT,
        Access::Write {
            offset: LOAD,
            value: load,
        },
        Access::Set {
            offset: CONTROL,
            mask: CONTROL_ENABLE,
        },
        RELOCK,
    ]
}

/// **Pet it**, NetBSD's `jh7110_wdt_tickle`: clear the interrupt. `SP805` reloads the counter from
/// [`LOAD`] on any write to `WDOGINTCLR`, and the clear drops a first expiry, so nothing else is
/// written.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[must_use]
pub const fn pet_sequence() -> [Access; 3] {
    [UNLOCK, CLEAR_INTERRUPT, RELOCK]
}

/// **Stop it**, NetBSD's `jh7110_wdt_stop`: the counter halts and neither expiry can happen.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[must_use]
pub const fn disarm_sequence() -> [Access; 3] {
    [
        UNLOCK,
        Access::Clear {
            offset: CONTROL,
            mask: CONTROL_ENABLE,
        },
        RELOCK,
    ]
}

/// **The count that resets `reset_after_seconds` after the last pet**, at `hertz`: half the ticks,
/// because the block counts twice. `None` when that is zero or does not fit the 32-bit register.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[must_use]
pub const fn load_for(reset_after_seconds: u64, hertz: u64) -> Option<u32> {
    let Some(ticks) = reset_after_seconds.checked_mul(hertz) else {
        return None;
    };
    let load = ticks / 2;
    if load == 0 || load > u32::MAX as u64 {
        None
    } else {
        Some(load as u32)
    }
}

/// The time from a pet to the reset for `load` at `hertz`, in tenths of a second, for the banner.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[must_use]
pub const fn reset_after_tenths(load: u32, hertz: u64) -> u64 {
    if hertz == 0 {
        return 0;
    }
    2 * load as u64 * 10 / hertz
}

/// The longest reset this block can arm at `hertz`, in whole seconds.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[must_use]
pub const fn maximum_reset_after_seconds(hertz: u64) -> u64 {
    if hertz == 0 {
        return 0;
    }
    2 * u32::MAX as u64 / hertz
}

/// **The counter's rate as measured**: it fell from `before` to `after` while the kernel's own
/// timer advanced `elapsed` ticks of `timer_hertz`. A counter that did not move, or moved up (it
/// reloaded), measures zero. A rate past `u64::MAX` answers `u64::MAX`.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[must_use]
pub const fn measured_hertz(before: u32, after: u32, elapsed: u64, timer_hertz: u64) -> u64 {
    if elapsed == 0 || after >= before {
        return 0;
    }
    let hertz = (before - after) as u128 * timer_hertz as u128 / elapsed as u128;
    if hertz > u64::MAX as u128 {
        u64::MAX
    } else {
        hertz as u64
    }
}

/// **Does the measured rate agree with the rate the count was computed for?** Within 5 %: wide
/// enough for a measurement over a fraction of a second, narrow enough that a counter on the wrong
/// clock (a divided bus clock, or a halted one) is refused rather than armed at the wrong time.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[must_use]
pub const fn rate_agrees(measured: u64, expected: u64) -> bool {
    let slack = expected / 20;
    measured >= expected - slack && measured <= expected.saturating_add(slack)
}

/// The steps [`ClocksAndResets`] holds: the published trees name two clocks and two resets.
const MAXIMUM_STEPS: usize = 4;

/// **The watchdog node's clocks and resets, as steps of the system (SYS) clock and reset domain**,
/// clocks first.
///
/// Name: provisional; considered: `WatchdogPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClocksAndResets {
    steps: [Step<System>; MAXIMUM_STEPS],
    step_entries: usize,
    /// Specifiers the node named that are not a SYS-domain clock or reset, so no step.
    pub skipped: usize,
    /// True when the node named more SYS-domain steps than are held.
    pub truncated: bool,
}

impl ClocksAndResets {
    /// The steps to walk, clocks before resets.
    ///
    /// Name: provisional; considered: `steps`.
    #[must_use]
    pub fn plan(&self) -> Plan<'_, System> {
        Plan::new(&self.steps[..self.step_entries])
    }

    /// The steps `specifiers` names, or its first error.
    fn from_specifiers<'a, E>(
        specifiers: impl Iterator<Item = Result<DeviceSpecifier<'a>, jh7110_clock_and_reset::Error<E>>>,
    ) -> Result<Self, jh7110_clock_and_reset::Error<E>> {
        let mut found = ClocksAndResets {
            steps: [Step::EnableClock(ClockId::new(0)); MAXIMUM_STEPS],
            step_entries: 0,
            skipped: 0,
            truncated: false,
        };
        for specifier in specifiers {
            let DeviceSpecifier::System(step) = specifier? else {
                found.skipped += 1;
                continue;
            };
            if let Some(slot) = found.steps.get_mut(found.step_entries) {
                *slot = step;
                found.step_entries += 1;
            } else {
                found.truncated = true;
            }
        }
        Ok(found)
    }
}

/// What [`discover`] found. Only [`discover`] builds one, so it is `#[non_exhaustive]`: a later
/// field breaks no caller.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Discovered {
    /// Physical base of the watchdog's window, from the node's `reg`.
    pub base: u64,
    /// The window's size in bytes, as the tree states it.
    pub size_bytes: u64,
    /// Which binding matched.
    pub compatible: &'static [u8],
    /// The node's own clocks and resets, as SYS-domain steps, clocks first.
    pub clocks_and_resets: ClocksAndResets,
}

/// **Find the JH7110 watchdog in `tree`**, the upstream binding first, then the vendor's. `None`
/// when the tree names neither, or names one with no `reg` or with `clocks` or `resets` that
/// `jh7110_clock_and_reset` refuses: there is no constant to fall back on, because a watchdog
/// nobody described is not one to arm.
///
/// # Errors
///
/// Propagates [`device_tree_blob::Error`] if the blob is malformed, and
/// [`device_tree_blob::ErrorKind::Untranslatable`] if the node's window sits behind a bus the tree
/// does not translate to a physical address.
///
/// Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.
pub fn discover(
    tree: &device_tree_blob::DeviceTreeBlob<'_>,
) -> Result<Option<Discovered>, device_tree_blob::Error> {
    for compatible in [COMPATIBLE_MAINLINE, COMPATIBLE_VENDOR] {
        let Some(node) = tree.find_compatible(compatible) else {
            continue;
        };
        let mut reg = [device_tree_blob::BusRegion::default(); 1];
        if node.register_regions(&mut reg)? == 0 {
            continue;
        }
        // The window is written to, so its base is the physical address after every `ranges`
        // above the node, and a node no `ranges` places is refused, not armed at its bus address.
        let window = node.translate_to_root(reg[0])?;
        let mut properties = DeviceProperties::new();
        if let Some(clocks) = node.property(b"clocks") {
            properties = properties.with_clocks(clocks);
        }
        if let Some(resets) = node.property(b"resets") {
            properties = properties.with_resets(resets);
        }
        let clocks_and_resets = match ClocksAndResets::from_specifiers(DeviceSpecifiers::new(
            properties,
            |phandle, name: &[u8]| tree.pointer_handle_property(phandle, name),
        )) {
            Ok(found) => found,
            Err(jh7110_clock_and_reset::Error::Lookup { source, .. }) => return Err(source),
            // Lists that are not whole specifiers describe no clock or reset this crate could
            // trust, so the node is passed over like one with no `reg`.
            Err(_) => continue,
        };
        return Ok(Some(Discovered {
            base: window.start(),
            size_bytes: window.size_bytes(),
            compatible,
            clocks_and_resets,
        }));
    }
    Ok(None)
}

#[cfg(test)]
mod tests;

#[cfg(kani)]
mod verification;
