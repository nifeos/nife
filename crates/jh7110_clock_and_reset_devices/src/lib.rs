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
    ALWAYS_ON, AlwaysOn, CLOCK_ENABLE, ClockId, ClockWord, Domain, ENTROPY_BRING_UP,
    GMAC0_BRING_UP, Gmac0BringUp, Gmac0Step, InterIntegratedCircuitClockWords,
    MAXIMUM_SD_CARD_DIVIDER, POWER_MANAGEMENT_CHIP_BUS_BRING_UP, Plan, ResetBit, ResetId,
    SD_IO_BRING_UP, SYSTEM, SYSTEM_CLOCK_ADVANCED_EXTENSIBLE_INTERFACE_CONFIGURATION_0,
    SYSTEM_CLOCK_ADVANCED_PERIPHERAL_BUS_FUNCTION, SYSTEM_CLOCK_BUS_ROOT,
    SYSTEM_CLOCK_SD_IO_SD_CARD,
    SYSTEM_CLOCK_SYSTEM_TOP_GROUP_ADVANCED_EXTENSIBLE_INTERFACE_ADVANCED_HIGH_PERFORMANCE_BUS,
    SYSTEM_TOP_GROUP, Step, System, SystemTopGroup, TransmitParent,
    advanced_extensible_interface_configuration_0_hertz, is_deasserted, sd_card_divider_for,
};
use jh7110_clock_and_reset_contract::{self as wire, Status, Summary};
use moho_abi::served_versions::ServedVersions;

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

/// **The bytes of each window a server touches**, counted from the window's base: every clock word
/// and every reset word of [`SYSTEM_TOP_GROUP`], [`SYSTEM`] and [`ALWAYS_ON`], and the syscon's
/// PLL2 words, lie in the window's first 4 KiB page, so a server needs one page of each.
///
/// Name: provisional.
pub const USED_WINDOW_BYTES: u64 = 0x1000;

/// The byte past a domain's last clock or reset word.
const fn domain_end<D>(domain: &Domain<D>) -> u64 {
    let clocks = 4 * domain.clock_count() as u64;
    let reset_words = 4 * domain.reset_count().div_ceil(32) as u64;
    let assert_end = domain.reset_assert_offset() as u64 + reset_words;
    let status_end = domain.reset_status_offset() as u64 + reset_words;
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

/// **One share of a device's bring-up**: a plan and the domain it is of, or the first Ethernet
/// port's steps, which cross two domains. The domain is part of each plan's type, so a plan cannot
/// be put in another domain's variant; which window a variant means is this type's own table.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Steps run against the STG window, in the order the silicon needs.
    SystemTopGroup(Plan<'static, SystemTopGroup>),
    /// Steps run against the SYS window, in the order the silicon needs.
    System(Plan<'static, System>),
    /// Steps run against the always-on window, in the order the silicon needs.
    AlwaysOn(Plan<'static, AlwaysOn>),
    /// The first gigabit Ethernet controller's steps, against the SYS and always-on windows.
    FirstEthernetPort(Gmac0BringUp),
}

impl Part {
    /// The `index`th step of this part, with the window it is stored through.
    fn step(&self, index: usize) -> Option<(WindowName, Action)> {
        match self {
            Part::SystemTopGroup(plan) => plan.steps().get(index).map(system_top_group),
            Part::System(plan) => plan.steps().get(index).map(system),
            Part::AlwaysOn(plan) => plan.steps().get(index).map(always_on),
            Part::FirstEthernetPort(bring_up) => {
                bring_up.steps().nth(index).map(|step| match step {
                    Gmac0Step::System(step) => system(&step),
                    Gmac0Step::AlwaysOn(step) => always_on(&step),
                })
            }
        }
    }
}

/// **A step whose domain is spent**: the words it reaches, so steps of different domains can be
/// walked as one list. `None` where the domain has no such clock or reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    EnableClock {
        clock: u32,
        offset: Option<u32>,
    },
    SelectParent {
        offset: Option<u32>,
        parent: u32,
    },
    DeassertReset {
        reset: u32,
        bit: Option<ResetBit>,
    },
    /// A kind of step `Step` gains later, which this crate does not know how to store.
    Unknown,
}

impl Action {
    /// `step` with its words found in `domain`, the one domain its type allows.
    fn new<D>(domain: &Domain<D>, step: &Step<D>) -> Action {
        match *step {
            Step::EnableClock(clock) => Action::EnableClock {
                clock: clock.index(),
                offset: domain.clock_offset(clock),
            },
            Step::SelectParent { clock, parent } => Action::SelectParent {
                offset: domain.clock_offset(clock),
                parent,
            },
            Step::DeassertReset(reset) => Action::DeassertReset {
                reset: reset.index(),
                bit: domain.reset_bit(reset),
            },
            _ => Action::Unknown,
        }
    }
}

fn system_top_group(step: &Step<SystemTopGroup>) -> (WindowName, Action) {
    (
        WindowName::SystemTopGroup,
        Action::new(&SYSTEM_TOP_GROUP, step),
    )
}

fn system(step: &Step<System>) -> (WindowName, Action) {
    (WindowName::System, Action::new(&SYSTEM, step))
}

fn always_on(step: &Step<AlwaysOn>) -> (WindowName, Action) {
    (WindowName::AlwaysOn, Action::new(&ALWAYS_ON, step))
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
    /// The one clock a client may set the rate of, a SYS clock, or `None`.
    pub rated_clock: Option<ClockId<System>>,
}

/// **What the second gigabit Ethernet controller needs**, wholly in the SYS domain. Identifiers
/// are mainline's `starfive,jh7110-crg.h` (`JH7110_SYSCLK_GMAC1_*`, `JH7110_SYSRST_GMAC1_*`), and
/// the order mirrors [`GMAC0_BRING_UP`]'s:
///
/// 1. The gigabit transmit gate (107) and the precision-time-protocol clock (102). The gigabit
///    transmit source (100) is a plain divider with no gate, so no step enables it.
/// 2. The transmit clock's parent, input 1 (`gmac1_rmii_rtx`, 101), while the clock is still
///    gated. The VisionFive 2 v1.3B tree assigns it for `gmac1` as for `gmac0`.
/// 3. The bus clocks (98 and 97) and the transmit clock (105). Its inverted twin (106) is an
///    inverter and has no gate.
/// 4. The two resets (66 and 67), released once every clock runs.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has not
/// named it. It belongs in `jh7110_clock_and_reset` beside `GMAC0_BRING_UP`, and moves there once
/// that crate has a release to pin.
pub const SECOND_ETHERNET_PORT_BRING_UP: Plan<'static, System> = Plan::new(&[
    Step::EnableClock(ClockId::new(107)),
    Step::EnableClock(ClockId::new(102)),
    Step::SelectParent {
        clock: ClockId::new(105),
        parent: 1,
    },
    Step::EnableClock(ClockId::new(98)),
    Step::EnableClock(ClockId::new(97)),
    Step::EnableClock(ClockId::new(105)),
    Step::DeassertReset(ResetId::new(66)),
    Step::DeassertReset(ResetId::new(67)),
]);

/// **The pulse-width-modulation audio converter's bring-up**, SYS domain: its bus clock (clock 157,
/// `JH7110_SYSCLK_PWMDAC_APB`), its core clock (158, `JH7110_SYSCLK_PWMDAC_CORE`), then its reset
/// (reset 96, `JH7110_SYSRST_PWMDAC_APB`). The clocks and reset Linux's `jh7110.dtsi` gives the
/// `pwmdac` node, numbered as its binding headers number them.
///
/// Name: provisional.
pub const PULSE_WIDTH_MODULATION_AUDIO_BRING_UP: Plan<'static, System> = Plan::new(&[
    Step::EnableClock(ClockId::new(157)),
    Step::EnableClock(ClockId::new(158)),
    Step::DeassertReset(ResetId::new(96)),
]);

/// **The DMA engine's bring-up**, STG domain: its two bus clocks (clocks 27 and 28,
/// `JH7110_STGCLK_DMA1P_AXI` and `JH7110_STGCLK_DMA1P_AHB`), then its two resets (5 and 6,
/// `JH7110_STGRST_DMA1P_AXI` and `JH7110_STGRST_DMA1P_AHB`). The clocks and resets Linux's
/// `jh7110.dtsi` gives the `dma-controller@16050000` node, numbered as its binding headers number
/// them.
///
/// Name: provisional.
pub const AUDIO_DIRECT_MEMORY_ACCESS_BRING_UP: Plan<'static, SystemTopGroup> = Plan::new(&[
    Step::EnableClock(ClockId::new(27)),
    Step::EnableClock(ClockId::new(28)),
    Step::DeassertReset(ResetId::new(5)),
    Step::DeassertReset(ResetId::new(6)),
]);

/// **Every device a server serves.** The TRNG and both GMAC ports, both SD/MMC controllers, I2C5
/// (the bus to the PMIC), the pulse-width-modulation audio converter and the DMA engine that feeds
/// it. The bases are the published trees' `reg`, which both agree on.
///
/// Name: provisional.
pub const DEVICES: [Device; 8] = [
    Device {
        base_physical_address: 0x1600_c000,
        parts: &[Part::SystemTopGroup(ENTROPY_BRING_UP)],
        rated_clock: None,
    },
    Device {
        base_physical_address: 0x1603_0000,
        parts: &[Part::FirstEthernetPort(
            GMAC0_BRING_UP
                .with_transmit_parent(TransmitParent::ReducedMediaIndependentInterfaceRtx),
        )],
        rated_clock: None,
    },
    Device {
        base_physical_address: 0x1604_0000,
        parts: &[Part::System(SECOND_ETHERNET_PORT_BRING_UP)],
        rated_clock: None,
    },
    Device {
        base_physical_address: 0x1601_0000,
        parts: &[Part::System(SD_IO_BRING_UP[0])],
        rated_clock: Some(SYSTEM_CLOCK_SD_IO_SD_CARD[0]),
    },
    Device {
        base_physical_address: 0x1602_0000,
        parts: &[Part::System(SD_IO_BRING_UP[1])],
        rated_clock: Some(SYSTEM_CLOCK_SD_IO_SD_CARD[1]),
    },
    Device {
        base_physical_address: 0x1205_0000,
        parts: &[Part::System(POWER_MANAGEMENT_CHIP_BUS_BRING_UP)],
        rated_clock: None,
    },
    Device {
        base_physical_address: 0x100b_0000,
        parts: &[Part::System(PULSE_WIDTH_MODULATION_AUDIO_BRING_UP)],
        rated_clock: None,
    },
    Device {
        base_physical_address: 0x1605_0000,
        parts: &[Part::SystemTopGroup(AUDIO_DIRECT_MEMORY_ACCESS_BRING_UP)],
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

/// Why [`Device::set_rate`] changed nothing.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateRefusal {
    /// The device has no rated clock, the server holds no syscon to compute one from, or
    /// a clock of the rate chain is outside its domain.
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
        self.steps().all(|(window, _)| windows.is_held(window))
    }

    /// The `index`th clock the plan enables, counted across the parts in order: its window and its
    /// domain's clock number.
    ///
    /// Name: provisional.
    #[must_use]
    pub fn clock(&self, index: u8) -> Option<(WindowName, u32)> {
        self.steps()
            .filter_map(|(window, action)| match action {
                Action::EnableClock { clock, .. } => Some((window, clock)),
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
            .filter_map(|(window, action)| match action {
                Action::DeassertReset { reset, .. } => Some((window, reset)),
                _ => None,
            })
            .nth(usize::from(index))
    }

    /// Every step of every part, with the part's window, in plan order.
    fn steps(&self) -> impl Iterator<Item = (WindowName, Action)> + '_ {
        self.parts
            .iter()
            .flat_map(|part| (0..).map_while(|index| part.step(index)))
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
        for (window, action) in self.steps() {
            match action {
                Action::EnableClock { offset, .. } => {
                    let Some(offset) = offset.map(u64::from) else {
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
                Action::SelectParent { offset, parent } => {
                    let Some(offset) = offset.map(u64::from) else {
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
                Action::DeassertReset { .. } => {}
                Action::Unknown => counts.refused += 1,
            }
        }
        for (window, action) in self.steps() {
            let Action::DeassertReset { bit, .. } = action else {
                continue;
            };
            let Some(bit) = bit else {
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
        let (window, offset) = self
            .steps()
            .filter_map(|(window, action)| match action {
                Action::EnableClock { offset, .. } => Some((window, offset)),
                _ => None,
            })
            .nth(usize::from(index))?;
        Some(windows.read(window, u64::from(offset?)))
    }

    /// **Whether the `index`th reset is released**, read from its own status bit alone, or `None`
    /// beyond the device's own resets. The other 31 lines of the status word belong to other
    /// devices, so nothing of them leaves this function.
    ///
    /// Name: provisional.
    pub fn read_reset(&self, windows: &mut impl Windows, index: u8) -> Option<bool> {
        let (window, bit) = self
            .steps()
            .filter_map(|(window, action)| match action {
                Action::DeassertReset { bit, .. } => Some((window, bit)),
                _ => None,
            })
            .nth(usize::from(index))?;
        let bit = bit?;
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
        let mut system = |clock| {
            SYSTEM
                .clock_offset(clock)
                .map(|offset| windows.read(WindowName::System, u64::from(offset)))
                .ok_or(RateRefusal::NoRatedClock)
        };
        let bus_root = system(SYSTEM_CLOCK_BUS_ROOT)?;
        let configuration_0 = system(SYSTEM_CLOCK_ADVANCED_EXTENSIBLE_INTERFACE_CONFIGURATION_0)?;
        let top_group = system(
            SYSTEM_CLOCK_SYSTEM_TOP_GROUP_ADVANCED_EXTENSIBLE_INTERFACE_ADVANCED_HIGH_PERFORMANCE_BUS,
        )?;
        let peripheral = system(SYSTEM_CLOCK_ADVANCED_PERIPHERAL_BUS_FUNCTION)?;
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
    if !matches!(
        operation,
        wire::VERSION_QUERY | wire::BRING_UP | wire::READ_CLOCK | wire::READ_RESET | wire::SET_RATE
    ) {
        return (Status::UnknownOperation, 0);
    }
    if !wire::is_well_formed(w0, w1) {
        return (Status::MalformedRequest, 0);
    }
    let index = wire::index(w0);
    let out_of_range = (Status::IndexOutOfRange, 0);
    match operation {
        wire::VERSION_QUERY => (
            Status::Done,
            ServedVersions::current_only(wire::VERSION).word(),
        ),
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
