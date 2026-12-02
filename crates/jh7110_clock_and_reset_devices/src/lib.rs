//! **One device's clocks and resets, named by the device's register base**: what a server holding
//! the shared windows needs to bring one device up for a client and to touch nothing else.
//!
//! A [`Device`] is one block of the chip, keyed by the physical address its own registers start at,
//! with the plan that brings it up in each domain it draws on. [`Device::at`] finds it by that
//! address, the badge a client's capability carries. Every store and read goes through a
//! [`Windows`] the caller implements, so this crate dereferences no pointer and a host test
//! drives it against an array. See `nifeos/record:notes/jh7110-clock-and-reset.md`.
//!
//! # BUGS
//!
//! - Each device's plan is this crate's constant, never the device tree's `clocks` and `resets`.
//!   A board whose tree wires a device differently gets the constant plan.
//! - The first gigabit Ethernet controller's transmit clock is fed from its reduced
//!   media-independent interface clock, the parent a VisionFive 2 v1.3B tree assigns, on every
//!   board. `jh7110_clock_and_reset::gmac0_transmit_parent` reads a
//!   tree's own assignment, and a server is not yet given its answer.
//!
//! Name: provisional. The crate whose plans it walks, `jh7110_clock_and_reset`, with `_devices`
//! for the table it adds.

#![cfg_attr(not(test), no_std)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExample;

use jh7110_clock_and_reset::{
    ALWAYS_ON, CLOCK_ENABLE, ClockWord, Domain, ENTROPY_BRING_UP, GMAC0_ALWAYS_ON_BRING_UP,
    GMAC0_SYSTEM_BRING_UP, GMAC0_TRANSMIT_PARENT_REDUCED_MEDIA_INDEPENDENT_INTERFACE_RTX,
    InterIntegratedCircuitClockWords, MAXIMUM_SD_CARD_DIVIDER, POWER_MANAGEMENT_CHIP_BUS_BRING_UP,
    SD_IO_BRING_UP, SYSTEM, SYSTEM_CLOCK_ADVANCED_EXTENSIBLE_INTERFACE_CONFIGURATION_0,
    SYSTEM_CLOCK_ADVANCED_PERIPHERAL_BUS_FUNCTION, SYSTEM_CLOCK_BUS_ROOT,
    SYSTEM_CLOCK_SD_IO_SD_CARD,
    SYSTEM_CLOCK_SYSTEM_TOP_GROUP_ADVANCED_EXTENSIBLE_INTERFACE_ADVANCED_HIGH_PERFORMANCE_BUS,
    SYSTEM_TOP_GROUP, Step, advanced_extensible_interface_configuration_0_hertz, is_deasserted,
    sd_card_divider_for,
};
use jh7110_clock_and_reset_contract::{self as wire, Status, Summary};

/// **Which window a word lives in**: one of the three clock and reset domains a device draws on,
/// or the SYS syscon, whose PLL words a rate needs.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowName {
    /// The STG domain, [`SYSTEM_TOP_GROUP`].
    SystemTopGroup,
    /// The SYS domain, [`SYSTEM`].
    System,
    /// The always-on domain, [`ALWAYS_ON`].
    AlwaysOn,
    /// The SYS syscon, read for PLL2's rate and never written.
    SystemController,
}

impl WindowName {
    /// The clock and reset domain this window holds, or `None` for the syscon, which holds none.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn domain(self) -> Option<&'static Domain> {
        match self {
            WindowName::SystemTopGroup => Some(&SYSTEM_TOP_GROUP),
            WindowName::System => Some(&SYSTEM),
            WindowName::AlwaysOn => Some(&ALWAYS_ON),
            WindowName::SystemController => None,
        }
    }
}

/// **The bytes of each window a server touches**, counted from the window's base: every clock word
/// and every reset word of [`SYSTEM_TOP_GROUP`], [`SYSTEM`] and [`ALWAYS_ON`], and the syscon's
/// PLL2 words, lie in the window's first 4 KiB page, so a server needs one page of each.
///
/// Name: provisional.
pub const USED_WINDOW_BYTES: u64 = 0x1000;

/// The byte past a domain's last clock or reset word.
const fn domain_end(domain: &Domain) -> u64 {
    let clocks = 4 * domain.clocks() as u64;
    let reset_words = 4 * domain.resets().div_ceil(32) as u64;
    let assert_end = domain.reset_assert() as u64 + reset_words;
    let status_end = domain.reset_status() as u64 + reset_words;
    let resets = if assert_end > status_end {
        assert_end
    } else {
        status_end
    };
    if clocks > resets { clocks } else { resets }
}

const _: () = assert!(domain_end(&SYSTEM_TOP_GROUP) <= USED_WINDOW_BYTES);
const _: () = assert!(domain_end(&SYSTEM) <= USED_WINDOW_BYTES);
const _: () = assert!(domain_end(&ALWAYS_ON) <= USED_WINDOW_BYTES);

/// The SYS syscon's PLL2 words, as `InterIntegratedCircuitClockWords` names them.
const PHASE_LOCKED_LOOP_2_WORDS: [u64; 3] = [0x2c, 0x30, 0x34];
const _: () = assert!(PHASE_LOCKED_LOOP_2_WORDS[2] + 4 <= USED_WINDOW_BYTES);

/// **The windows a server holds**, one word at a time. A host test implements it over arrays; the
/// server over its mapped pages.
///
/// Name: provisional.
pub trait Windows {
    /// Whether the server holds `window`. A device drawing on a window it does not hold is a
    /// device it does not serve.
    fn is_held(&self, window: WindowName) -> bool;
    /// The word at byte `offset` of `window`, below [`USED_WINDOW_BYTES`] and 4-aligned.
    fn read(&mut self, window: WindowName, offset: u64) -> u32;
    /// Store `value` at byte `offset` of `window`. Never called for the syscon.
    fn write(&mut self, window: WindowName, offset: u64, value: u32);
}

/// **One domain's share of a device's bring-up**: the window, and the plan run against it.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    /// The domain's window.
    pub window: WindowName,
    /// The steps, in the order the silicon needs.
    pub plan: &'static [Step],
}

/// **A block of the chip that a server brings up**, keyed by the physical address its registers
/// start at.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Device {
    /// The device tree's `reg` base for the block: the badge a client's capability carries.
    pub base_physical_address: u64,
    /// What it needs, domain by domain.
    pub parts: &'static [Part],
    /// The one clock a client may set the rate of, a SYS clock index, or `None`.
    pub rated_clock: Option<u32>,
}

/// **Every device a server serves.** The TRNG and the first GMAC port, both SD/MMC controllers, and
/// I2C5, the bus to the PMIC. The bases are the published trees' `reg`, which both agree on.
///
/// Name: provisional.
pub const DEVICES: [Device; 5] = [
    Device {
        base_physical_address: 0x1600_c000,
        parts: &[Part {
            window: WindowName::SystemTopGroup,
            plan: ENTROPY_BRING_UP,
        }],
        rated_clock: None,
    },
    Device {
        base_physical_address: 0x1603_0000,
        parts: &[
            Part {
                window: WindowName::System,
                plan: GMAC0_SYSTEM_BRING_UP,
            },
            // The transmit clock's parent goes first, while that clock is still gated.
            Part {
                window: WindowName::AlwaysOn,
                plan: &[GMAC0_TRANSMIT_PARENT_REDUCED_MEDIA_INDEPENDENT_INTERFACE_RTX],
            },
            Part {
                window: WindowName::AlwaysOn,
                plan: GMAC0_ALWAYS_ON_BRING_UP,
            },
        ],
        rated_clock: None,
    },
    Device {
        base_physical_address: 0x1601_0000,
        parts: &[Part {
            window: WindowName::System,
            plan: SD_IO_BRING_UP[0],
        }],
        rated_clock: Some(SYSTEM_CLOCK_SD_IO_SD_CARD[0]),
    },
    Device {
        base_physical_address: 0x1602_0000,
        parts: &[Part {
            window: WindowName::System,
            plan: SD_IO_BRING_UP[1],
        }],
        rated_clock: Some(SYSTEM_CLOCK_SD_IO_SD_CARD[1]),
    },
    Device {
        base_physical_address: 0x1205_0000,
        parts: &[Part {
            window: WindowName::System,
            plan: POWER_MANAGEMENT_CHIP_BUS_BRING_UP,
        }],
        rated_clock: None,
    },
];

/// **What a device's bring-up did**, counted: the numbers the wire's summary carries.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    /// `EnableClock` steps in the plan.
    pub clocks_in_plan: u8,
    /// Of those, the clocks whose enable bit read back set.
    pub clocks_running: u8,
    /// `DeassertReset` steps in the plan.
    pub resets_in_plan: u8,
    /// Of those, the resets that read released within the poll bound.
    pub resets_released: u8,
    /// Every clock read enabled and every reset released before anything was written.
    pub already_up: bool,
    /// Steps whose identifier the domain rejected, or whose kind the walk does not know, and so
    /// never stored.
    pub refused: u8,
}

/// How many `EnableClock` steps a report keeps words for. Two is what the TRNG needs; four is
/// slack for the next device, and a plan with more simply stops recording rather than growing the
/// report, which is what [`BringUpReport::truncated`] says out loud.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset`, which no longer holds it, with
/// [`BringUpReport`]; considered: keeping the crate's spelling.
pub const MAXIMUM_RECORDED_CLOCKS: usize = 4;

/// What the hardware said, in enough detail that a log of it is diagnosable without a second trip
/// to the machine.
///
/// **The `before` words are the load-bearing ones.** If the clocks read back already enabled and
/// the reset already released, then a gated clock or a held reset was not the cause, and an
/// all-zero TRNG register window has some other one. That is the outcome a first
/// bring-up most needs to be able to tell apart, and only a before-and-after can tell it.
///
/// [`Counts`] is the server's answer to the same question, counted for the wire; this keeps the
/// words, for a caller that walks a plan itself and logs what it read.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset`, which no longer holds it, since
/// its one writer walks a plan as this crate's [`Device::bring_up`] does; considered: keeping the
/// crate's spelling, and folding it into [`Counts`], which a wire summary fixes the shape of.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct BringUpReport {
    /// Each `EnableClock` step's word as it read *before* anything was written, in plan order.
    pub clock_before: [u32; MAXIMUM_RECORDED_CLOCKS],
    /// The same words read back *after* the enable bit was stored.
    pub clock_after: [u32; MAXIMUM_RECORDED_CLOCKS],
    /// How many entries of the two arrays above are meaningful.
    pub clocks: usize,
    /// True when the plan had more clock steps than [`MAXIMUM_RECORDED_CLOCKS`]. They were still
    /// performed; only the recording stopped.
    pub truncated: bool,
    /// The reset-assert word as it read *before* the plan's last `DeassertReset` step wrote it.
    /// Zero when the plan had none, which [`BringUpReport::had_reset`] distinguishes from a real zero.
    pub reset_assert_before: u32,
    /// The same word read back after the step's bit was cleared.
    pub reset_assert_after: u32,
    /// The status word as the poll last saw it. A set bit means out of reset; see
    /// [`is_deasserted`], whose doc records why that sense is the opposite of what the name
    /// suggests.
    pub reset_status_after: u32,
    /// True when the plan contained a `DeassertReset` at all, so a reader can tell "no reset in
    /// this plan" from "a reset whose registers all read zero".
    pub had_reset: bool,
    /// True when the status word said the line was out of reset before the poll gave up.
    pub released: bool,
    /// How many status reads the deassert took. A count equal to the caller's poll limit means the
    /// line never came out.
    pub polls: u32,
    /// Steps whose identifier this domain rejected, which would mean the plan and the domain
    /// disagree: a programming error, not a hardware condition. Nonzero here invalidates the rest.
    pub rejected: usize,
    /// How many `DeassertReset` steps the plan took. The fields above describe the last of them;
    /// this and [`BringUpReport::resets_released`] cover a plan with more than one (`gmac0`'s
    /// has two).
    pub resets: u32,
    /// How many of those read as released before the poll gave up.
    pub resets_released: u32,
    /// The last `SelectParent` step's clock word before it was written, and
    /// [`BringUpReport::select_parent_after`] the word read back. Both zero when the plan had none, which
    /// [`BringUpReport::had_select_parent`] distinguishes.
    pub select_parent_before: u32,
    /// See [`BringUpReport::select_parent_before`].
    pub select_parent_after: u32,
    /// True when the plan contained a `SelectParent`.
    pub had_select_parent: bool,
}

impl BringUpReport {
    /// **Did every reset step read as released?** True for a plan with none.
    ///
    /// Name: provisional. Moved with the type; considered: keeping the crate's spelling.
    #[must_use]
    pub fn all_resets_are_released(&self) -> bool {
        self.resets_released == self.resets
    }

    /// **Did every clock this plan named read its enable bit back?** A clock that does not is a
    /// window with nothing behind it, or a base address that is not this controller.
    ///
    /// Name: provisional. Moved with the type; considered: keeping the crate's spelling.
    #[must_use]
    pub fn has_clocks_running(&self) -> bool {
        self.clocks > 0
            && self.clock_after[..self.clocks]
                .iter()
                .all(|&w| ClockWord::from_bits(w).is_enabled())
    }

    /// **Was the device already up before this ran?** True when every recorded clock was enabled
    /// and, if the plan had a reset, the plan's last reset was already released. A plan with two
    /// resets is judged by the last alone; [`BringUpReport::all_resets_are_released`] counts them
    /// all. See the type's own doc for why this is the question a first bring-up asks first.
    ///
    /// Name: provisional. Moved with the type; considered: keeping the crate's spelling.
    #[must_use]
    pub fn was_already_up(&self) -> bool {
        let clocks = self.clocks > 0
            && self.clock_before[..self.clocks]
                .iter()
                .all(|&w| ClockWord::from_bits(w).is_enabled());
        clocks && (!self.had_reset || self.reset_assert_before & self.reset_mask() == 0)
    }

    /// The bit the reset step used, recoverable from the two assert words. Zero when there was no
    /// reset step or when the bit was already clear, which is why `was_already_up` reads the
    /// before-word rather than trusting this alone.
    const fn reset_mask(&self) -> u32 {
        self.reset_assert_before ^ self.reset_assert_after
    }
}

/// Why [`Device::set_rate`] changed nothing.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateRefusal {
    /// The device has no rated clock, or the server holds no syscon to compute one from.
    NoRatedClock,
    /// Even the largest divider runs the clock faster than asked.
    NoRateAtOrBelow,
}

/// What [`Device::set_rate`] did: the clock's word before and after, and the rates.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    /// The clock's word before the store.
    pub before: u32,
    /// The word read back after it.
    pub after: u32,
    /// The parent's rate, from the silicon's own words.
    pub parent_hertz: u64,
    /// The rate the clock now runs at.
    pub hertz: u64,
}

impl Device {
    /// **The device whose registers start at `base_physical_address`**, or `None`, which a badge
    /// of 0 always is.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn at(base_physical_address: u64) -> Option<&'static Device> {
        DEVICES
            .iter()
            .find(|d| d.base_physical_address == base_physical_address)
    }

    /// Whether `windows` holds every window this device's plan draws on. [`Device::set_rate`] also
    /// needs the SYS window and the syscon, and checks for them itself.
    ///
    /// Name: provisional.
    pub fn is_served_by(&self, windows: &impl Windows) -> bool {
        self.parts.iter().all(|p| windows.is_held(p.window))
    }

    /// The `index`th clock the plan enables, counted across the parts in order: its window and its
    /// domain's clock number.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn clock(&self, index: u8) -> Option<(WindowName, u32)> {
        self.steps()
            .filter_map(|(window, step)| match step {
                Step::EnableClock(clock) => Some((window, clock)),
                _ => None,
            })
            .nth(usize::from(index))
    }

    /// The `index`th reset the plan releases, counted as [`Device::clock`] counts.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn reset(&self, index: u8) -> Option<(WindowName, u32)> {
        self.steps()
            .filter_map(|(window, step)| match step {
                Step::DeassertReset(reset) => Some((window, reset)),
                _ => None,
            })
            .nth(usize::from(index))
    }

    /// Every step of every part, with the part's window, in plan order.
    fn steps(&self) -> impl Iterator<Item = (WindowName, Step)> + '_ {
        self.parts
            .iter()
            .flat_map(|p| p.plan.iter().map(move |s| (p.window, *s)))
    }

    /// **Bring the device up**: every clock step of every part first (each parent choice where the
    /// plan puts it, before its clock's enable), then every reset, each polled at most
    /// `poll_limit` times. Idempotent. The caller has checked [`Device::is_served_by`].
    ///
    /// Name: provisional.
    pub fn bring_up(&self, windows: &mut impl Windows, poll_limit: u32) -> Counts {
        let mut counts = Counts::default();
        let mut up_before = true;
        // Clocks before resets across the whole device, not part by part: a reset in one domain
        // may need a clock in another, and Linux's reset driver warns that a deassert against a
        // gated clock can hang.
        for (window, step) in self.steps() {
            let Some(domain) = window.domain() else {
                counts.refused += 1;
                continue;
            };
            match step {
                Step::EnableClock(clock) => {
                    let Some(offset) = domain.clock_offset(clock).map(u64::from) else {
                        counts.refused += 1;
                        continue;
                    };
                    let before = windows.read(window, offset);
                    up_before &= ClockWord::from_bits(before).is_enabled();
                    windows.write(window, offset, before | CLOCK_ENABLE);
                    counts.clocks_in_plan += 1;
                    counts.clocks_running +=
                        u8::from(ClockWord::from_bits(windows.read(window, offset)).is_enabled());
                }
                Step::SelectParent { clock, parent } => {
                    let Some(offset) = domain.clock_offset(clock).map(u64::from) else {
                        counts.refused += 1;
                        continue;
                    };
                    let before = windows.read(window, offset);
                    // A parent too wide for the multiplexer field is refused, not cut to another.
                    let Ok(word) = ClockWord::from_bits(before).with_parent(parent) else {
                        counts.refused += 1;
                        continue;
                    };
                    windows.write(window, offset, word.to_bits());
                }
                Step::DeassertReset(_) => {}
                // A kind of step `Step` gains later, which this walk does not know how to store.
                _ => counts.refused += 1,
            }
        }
        for (window, step) in self.steps() {
            let (Some(domain), Step::DeassertReset(reset)) = (window.domain(), step) else {
                continue;
            };
            let Some(bit) = domain.reset_bit(reset) else {
                counts.refused += 1;
                continue;
            };
            counts.resets_in_plan += 1;
            let (assert_offset, status_offset) =
                (u64::from(bit.assert_offset), u64::from(bit.status_offset));
            up_before &= is_deasserted(windows.read(window, status_offset), bit.mask);
            // A read-modify-write: the word holds 31 other resets, and the server is the one
            // writer of every reset word it holds.
            let assert = windows.read(window, assert_offset);
            windows.write(window, assert_offset, assert & !bit.mask);
            let released = (0..poll_limit.max(1))
                .any(|_| is_deasserted(windows.read(window, status_offset), bit.mask));
            counts.resets_released += u8::from(released);
        }
        counts.already_up = up_before && counts.clocks_in_plan + counts.resets_in_plan > 0;
        counts
    }

    /// **The `index`th clock's raw word**, or `None` beyond the device's own clocks.
    ///
    /// Name: provisional.
    pub fn read_clock(&self, windows: &mut impl Windows, index: u8) -> Option<u32> {
        let (window, clock) = self.clock(index)?;
        let offset = window.domain()?.clock_offset(clock)?;
        Some(windows.read(window, u64::from(offset)))
    }

    /// **Whether the `index`th reset is released**, read from its own status bit alone, or `None`
    /// beyond the device's own resets. The other 31 lines of the status word belong to other
    /// devices, so nothing of them leaves this function.
    ///
    /// Name: provisional.
    pub fn read_reset(&self, windows: &mut impl Windows, index: u8) -> Option<bool> {
        let (window, reset) = self.reset(index)?;
        let bit = window.domain()?.reset_bit(reset)?;
        Some(is_deasserted(
            windows.read(window, u64::from(bit.status_offset)),
            bit.mask,
        ))
    }

    /// **Run the rated clock at no more than `most_hertz`**: the smallest divider that does, the
    /// clock gated while the divider moves so the device never sees a half-switched clock, and its
    /// enable bit as found. The parent's rate comes from the SYS window's bus words and the
    /// syscon's PLL2 words.
    ///
    /// # Errors
    ///
    /// [`RateRefusal`] says why nothing was stored.
    ///
    /// Name: provisional.
    pub fn set_rate(
        &self,
        windows: &mut impl Windows,
        most_hertz: u64,
    ) -> Result<Rate, RateRefusal> {
        let clock = self.rated_clock.ok_or(RateRefusal::NoRatedClock)?;
        if !windows.is_held(WindowName::System) || !windows.is_held(WindowName::SystemController) {
            return Err(RateRefusal::NoRatedClock);
        }
        let mut system = |index: u32| windows.read(WindowName::System, u64::from(index) * 4);
        let bus_root = system(SYSTEM_CLOCK_BUS_ROOT);
        let configuration_0 = system(SYSTEM_CLOCK_ADVANCED_EXTENSIBLE_INTERFACE_CONFIGURATION_0);
        let top_group = system(
            SYSTEM_CLOCK_SYSTEM_TOP_GROUP_ADVANCED_EXTENSIBLE_INTERFACE_ADVANCED_HIGH_PERFORMANCE_BUS,
        );
        let peripheral = system(SYSTEM_CLOCK_ADVANCED_PERIPHERAL_BUS_FUNCTION);
        let [
            phase_locked_loop_0,
            phase_locked_loop_1,
            phase_locked_loop_2,
        ] = PHASE_LOCKED_LOOP_2_WORDS.map(|o| windows.read(WindowName::SystemController, o));
        let parent_hertz = advanced_extensible_interface_configuration_0_hertz(
            &InterIntegratedCircuitClockWords {
                bus_root,
                advanced_extensible_interface_configuration_0: configuration_0,
                system_top_group_advanced_extensible_interface_advanced_high_performance_bus:
                    top_group,
                advanced_peripheral_bus_function: peripheral,
                phase_locked_loop_2_dacpd_dsmpd_and_feedback_divider_word: phase_locked_loop_0,
                phase_locked_loop_2_post_divider_1_word: phase_locked_loop_1,
                phase_locked_loop_2_pre_divider_word: phase_locked_loop_2,
            },
        );
        if parent_hertz / u64::from(MAXIMUM_SD_CARD_DIVIDER) > most_hertz {
            return Err(RateRefusal::NoRateAtOrBelow);
        }
        let offset = SYSTEM
            .clock_offset(clock)
            .map(u64::from)
            .ok_or(RateRefusal::NoRatedClock)?;
        let before = windows.read(WindowName::System, offset);
        // The divider is at most `MAXIMUM_SD_CARD_DIVIDER`, well inside the 24-bit field, so the
        // refusal is never taken; it maps to the nearest wire answer rather than a panic.
        let gated = ClockWord::from_bits(before & !CLOCK_ENABLE)
            .with_divider(sd_card_divider_for(parent_hertz, most_hertz))
            .map_err(|_| RateRefusal::NoRateAtOrBelow)?
            .to_bits();
        windows.write(WindowName::System, offset, gated);
        windows.write(WindowName::System, offset, gated | (before & CLOCK_ENABLE));
        let after = windows.read(WindowName::System, offset);
        Ok(Rate {
            before,
            after,
            parent_hertz,
            hertz: parent_hertz / u64::from(ClockWord::from_bits(after).divider().max(1)),
        })
    }
}

/// **Answer one request on the wire** from the device `badge` names: reply word 0's status and
/// reply word 1. A server's whole dispatch, in the order the wire gives: a badge that names no
/// device it serves gets [`Status::UnknownDevice`], an operation it does not serve
/// [`Status::UnknownOperation`], and a request setting a bit its operation gives no meaning
/// [`Status::MalformedRequest`], each before anything is read or stored.
///
/// Name: provisional.
pub fn answer(
    windows: &mut impl Windows,
    badge: u64,
    w0: u64,
    w1: u64,
    poll_limit: u32,
) -> (Status, u64) {
    let Some(device) = Device::at(badge).filter(|d| d.is_served_by(windows)) else {
        return (Status::UnknownDevice, 0);
    };
    let operation = wire::operation(w0);
    // `VERSION_QUERY` is not served until its reply exists (the contract crate's BUGS).
    if !matches!(
        operation,
        wire::BRING_UP | wire::READ_CLOCK | wire::READ_RESET | wire::SET_RATE
    ) {
        return (Status::UnknownOperation, 0);
    }
    if !wire::is_well_formed(w0, w1) {
        return (Status::MalformedRequest, 0);
    }
    let index = wire::index(w0);
    let out_of_range = (Status::IndexOutOfRange, 0);
    match operation {
        wire::BRING_UP => {
            let c = device.bring_up(windows, poll_limit);
            let summary = Summary {
                clocks_in_plan: c.clocks_in_plan,
                clocks_running: c.clocks_running,
                resets_in_plan: c.resets_in_plan,
                resets_released: c.resets_released,
                already_up: c.already_up,
                refused: c.refused,
            };
            (summary.status(), summary.pack())
        }
        wire::READ_CLOCK => device
            .read_clock(windows, index)
            .map_or(out_of_range, |word| (Status::Done, u64::from(word))),
        wire::READ_RESET => device
            .read_reset(windows, index)
            .map_or(out_of_range, |released| (Status::Done, u64::from(released))),
        _ => match device.set_rate(windows, w1) {
            Ok(rate) => (Status::Done, rate.hertz),
            Err(RateRefusal::NoRatedClock) => (Status::NoRatedClock, 0),
            Err(RateRefusal::NoRateAtOrBelow) => (Status::NoRateAtOrBelow, 0),
        },
    }
}

#[cfg(test)]
mod tests;
