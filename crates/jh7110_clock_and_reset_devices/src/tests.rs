//! The device table and its walk, driven against arrays that behave as the silicon does: a clock
//! word keeps what is stored, and a reset's status bit sets once its assert bit is clear.
//!
//! Name: provisional.

use jh7110_clock_and_reset::CLOCK_MULTIPLEXER_MASK;

use super::*;

/// `gmac0_tx`, the always-on clock whose parent the Ethernet plan selects, and that parent,
/// `gmac0_rmii_rtx`: `jh7110_clock_and_reset`'s numbers, which it keeps to itself.
const ETHERNET_TRANSMIT_CLOCK: u32 = 5;
const ETHERNET_TRANSMIT_PARENT: u32 = 1;

/// What one store or read touched, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Read(WindowName, u64),
    Write(WindowName, u64, u32),
}

/// Four windows of one page each, and every access in order.
struct Fake {
    words: [[u32; 1024]; 4],
    held: [bool; 4],
    /// Reset status bits that never set, by window, for a reset that stays held.
    stuck: [u32; 4],
    /// A window whose stores are dropped and which reads zero: a gated or absent block.
    dead: [bool; 4],
    log: Vec<Access>,
}

fn slot(w: WindowName) -> usize {
    match w {
        WindowName::SystemTopGroup => 0,
        WindowName::System => 1,
        WindowName::AlwaysOn => 2,
        WindowName::SystemController => 3,
    }
}

impl Fake {
    /// Every window held, every clock gated, every reset asserted.
    fn new() -> Fake {
        let mut f = Fake {
            words: [[0; 1024]; 4],
            held: [true; 4],
            stuck: [0; 4],
            dead: [false; 4],
            log: Vec::new(),
        };
        for w in [
            WindowName::SystemTopGroup,
            WindowName::System,
            WindowName::AlwaysOn,
        ] {
            let d = w.domain().unwrap();
            for id in (0..d.resets()).step_by(32) {
                f.words[slot(w)][(d.reset_bit(id).unwrap().assert_offset / 4) as usize] = !0;
            }
        }
        f
    }

    fn word(&self, w: WindowName, offset: u64) -> u32 {
        self.words[slot(w)][(offset / 4) as usize]
    }

    /// Every write, without the reads.
    fn writes(&self) -> Vec<(WindowName, u64, u32)> {
        self.log
            .iter()
            .filter_map(|a| match *a {
                Access::Write(w, o, v) => Some((w, o, v)),
                Access::Read(..) => None,
            })
            .collect()
    }
}

impl Windows for Fake {
    fn is_held(&self, window: WindowName) -> bool {
        self.held[slot(window)]
    }

    fn read(&mut self, window: WindowName, offset: u64) -> u32 {
        assert!(self.is_held(window), "read of a window not held");
        assert!(offset < USED_WINDOW_BYTES && offset % 4 == 0);
        self.log.push(Access::Read(window, offset));
        if self.dead[slot(window)] {
            return 0;
        }
        // A status word reads as the complement of its assert word, less the stuck bits.
        if let Some(d) = window.domain() {
            let words = 4 * d.resets().div_ceil(32) as u64;
            if (u64::from(d.reset_status())..u64::from(d.reset_status()) + words).contains(&offset)
            {
                let assert = self.word(
                    window,
                    offset - u64::from(d.reset_status()) + u64::from(d.reset_assert()),
                );
                return !assert & !self.stuck[slot(window)];
            }
        }
        self.word(window, offset)
    }

    fn write(&mut self, window: WindowName, offset: u64, value: u32) {
        assert!(self.is_held(window), "write to a window not held");
        assert_ne!(
            window,
            WindowName::SystemController,
            "the syscon is never written"
        );
        assert!(offset < USED_WINDOW_BYTES && offset % 4 == 0);
        self.log.push(Access::Write(window, offset, value));
        if !self.dead[slot(window)] {
            self.words[slot(window)][(offset / 4) as usize] = value;
        }
    }
}

fn ethernet() -> &'static Device {
    Device::at(0x1603_0000).unwrap()
}

fn entropy_source() -> &'static Device {
    Device::at(0x1600_c000).unwrap()
}

#[test]
fn every_badge_names_one_device_and_zero_names_none() {
    assert_eq!(Device::at(0), None);
    assert_eq!(Device::at(0x1603_0001), None);
    for (n, d) in DEVICES.iter().enumerate() {
        assert_ne!(d.base_physical_address, 0);
        assert!(
            DEVICES[..n]
                .iter()
                .all(|e| e.base_physical_address != d.base_physical_address)
        );
        assert_eq!(Device::at(d.base_physical_address), Some(d));
    }
}

#[test]
fn every_plan_names_only_identifiers_its_domain_has() {
    for d in &DEVICES {
        let counts = d.bring_up(&mut Fake::new(), 1);
        assert_eq!(counts.refused, 0, "{d:?}");
    }
}

#[test]
fn the_ethernet_port_comes_up_as_the_ruling_example_says() {
    let mut f = Fake::new();
    let counts = ethernet().bring_up(&mut f, 4);
    assert_eq!(
        counts,
        Counts {
            clocks_in_plan: 6,
            clocks_running: 6,
            resets_in_plan: 2,
            resets_released: 2,
            already_up: false,
            refused: 0,
        }
    );
    // SYS 108, 111, 109, then the parent of AON 5, then AON 3, 2, 5, then AON resets 0 and 1.
    let clocks: Vec<_> = f.writes().into_iter().map(|(w, o, _)| (w, o)).collect();
    use WindowName::{AlwaysOn, System};
    let r0 = u64::from(ALWAYS_ON.reset_bit(0).unwrap().assert_offset);
    assert_eq!(
        clocks,
        [
            (System, 108 * 4),
            (System, 111 * 4),
            (System, 109 * 4),
            (AlwaysOn, 5 * 4),
            (AlwaysOn, 3 * 4),
            (AlwaysOn, 2 * 4),
            (AlwaysOn, 5 * 4),
            (AlwaysOn, r0),
            (AlwaysOn, r0),
        ]
    );
    let transmit = f.word(AlwaysOn, u64::from(ETHERNET_TRANSMIT_CLOCK) * 4);
    assert_eq!(
        (transmit & CLOCK_MULTIPLEXER_MASK) >> 24,
        ETHERNET_TRANSMIT_PARENT
    );
    assert!(ClockWord::from_bits(transmit).is_enabled());
}

#[test]
fn no_reset_is_released_before_every_clock_is_enabled() {
    for d in &DEVICES {
        let mut f = Fake::new();
        d.bring_up(&mut f, 1);
        let writes = f.writes();
        let first_reset = writes.iter().position(|&(w, o, _)| {
            let r = w.domain().unwrap();
            o >= u64::from(r.reset_assert()) && o < u64::from(r.reset_assert()) + 16
        });
        let last_clock = writes
            .iter()
            .rposition(|&(w, o, _)| o < 4 * u64::from(w.domain().unwrap().clocks()));
        if let (Some(reset), Some(clock)) = (first_reset, last_clock) {
            assert!(clock < reset, "{d:?}: a reset before a clock");
        }
    }
}

#[test]
fn a_parent_is_chosen_while_its_clock_is_still_gated() {
    let mut f = Fake::new();
    ethernet().bring_up(&mut f, 1);
    let transmit = u64::from(ETHERNET_TRANSMIT_CLOCK) * 4;
    let stores: Vec<u32> = f
        .writes()
        .into_iter()
        .filter(|&(w, o, _)| w == WindowName::AlwaysOn && o == transmit)
        .map(|(_, _, v)| v)
        .collect();
    assert_eq!(stores.len(), 2);
    assert!(
        !ClockWord::from_bits(stores[0]).is_enabled(),
        "the parent store ran a live clock"
    );
    assert!(ClockWord::from_bits(stores[1]).is_enabled());
}

#[test]
fn a_reset_store_keeps_the_other_31_lines_of_its_word() {
    let mut f = Fake::new();
    entropy_source().bring_up(&mut f, 1);
    let bit = SYSTEM_TOP_GROUP.reset_bit(3).unwrap();
    assert_eq!(
        f.word(WindowName::SystemTopGroup, u64::from(bit.assert_offset)),
        !bit.mask
    );
}

#[test]
fn a_second_bring_up_says_already_up_and_changes_nothing() {
    let mut f = Fake::new();
    let first = entropy_source().bring_up(&mut f, 1);
    assert!(!first.already_up);
    let words = f.words;
    let second = entropy_source().bring_up(&mut f, 1);
    assert!(second.already_up);
    assert_eq!(f.words, words);
    assert_eq!(
        Counts {
            already_up: false,
            ..second
        },
        first
    );
}

#[test]
fn one_device_never_touches_another_devices_bits() {
    for d in &DEVICES {
        let mut f = Fake::new();
        d.bring_up(&mut f, 1);
        let mine: Vec<(WindowName, u32)> = (0..).map_while(|i| d.clock(i)).collect();
        for (w, o, v) in f.writes() {
            let domain = w.domain().unwrap();
            if o < 4 * u64::from(domain.clocks()) {
                assert!(
                    mine.contains(&(w, (o / 4) as u32)),
                    "{d:?} wrote clock word {o:#x}"
                );
            } else {
                // A reset word: only this device's own bits may change.
                let mask: u32 = (0..)
                    .map_while(|i| d.reset(i))
                    .filter(|&(rw, _)| rw == w)
                    .filter_map(|(_, r)| domain.reset_bit(r))
                    .filter(|b| u64::from(b.assert_offset) == o)
                    .map(|b| b.mask)
                    .fold(0, |a, m| a | m);
                assert_eq!(
                    !v & !mask,
                    0,
                    "{d:?} changed another device's reset at {o:#x}"
                );
            }
        }
    }
}

#[test]
fn a_dead_window_reads_as_clocks_not_running_and_resets_held() {
    let mut f = Fake::new();
    f.dead[slot(WindowName::SystemTopGroup)] = true;
    let counts = entropy_source().bring_up(&mut f, 3);
    assert_eq!((counts.clocks_in_plan, counts.clocks_running), (2, 0));
    assert_eq!((counts.resets_in_plan, counts.resets_released), (1, 0));
    // The poll bound held: three status reads for the one reset, after the one before the write.
    let bit = SYSTEM_TOP_GROUP.reset_bit(3).unwrap();
    let polls = f
        .log
        .iter()
        .filter(|a| **a == Access::Read(WindowName::SystemTopGroup, u64::from(bit.status_offset)))
        .count();
    assert_eq!(polls, 1 + 3);
}

#[test]
fn a_stuck_reset_is_counted_held() {
    let mut f = Fake::new();
    f.stuck[slot(WindowName::AlwaysOn)] = ALWAYS_ON.reset_bit(1).unwrap().mask;
    let counts = ethernet().bring_up(&mut f, 2);
    assert_eq!((counts.resets_in_plan, counts.resets_released), (2, 1));
    assert_eq!(counts.clocks_running, 6);
}

#[test]
fn a_device_is_served_only_where_every_window_it_draws_on_is_held() {
    let mut f = Fake::new();
    f.held[slot(WindowName::AlwaysOn)] = false;
    assert!(!ethernet().is_served_by(&f));
    assert!(entropy_source().is_served_by(&f));
}

#[test]
fn a_read_reaches_the_devices_own_words_and_nothing_past_them() {
    let mut f = Fake::new();
    let d = ethernet();
    d.bring_up(&mut f, 1);
    assert_eq!(d.clock(0), Some((WindowName::System, 108)));
    assert_eq!(d.clock(5), Some((WindowName::AlwaysOn, 5)));
    assert_eq!(d.clock(6), None);
    assert!(ClockWord::from_bits(d.read_clock(&mut f, 5).unwrap()).is_enabled());
    assert_eq!(d.read_clock(&mut f, 9), None);
    assert_eq!(d.reset(1), Some((WindowName::AlwaysOn, 1)));
    assert_eq!(d.read_reset(&mut f, 1), Some(true));
    assert_eq!(d.read_reset(&mut f, 2), None);
    // Hold line 0 again: line 1's answer, from the same status word, does not move.
    let zero = ALWAYS_ON.reset_bit(0).unwrap();
    f.words[slot(WindowName::AlwaysOn)][(zero.assert_offset / 4) as usize] |= zero.mask;
    assert_eq!(d.read_reset(&mut f, 0), Some(false));
    assert_eq!(d.read_reset(&mut f, 1), Some(true));
}

/// The SYS words radon's firmware leaves, as the storage bench read them: `bus_root` on PLL2,
/// `axi_cfg0` divided by 2 and PLL2 in integer mode at 1188 megahertz, so the card clock's parent runs at
/// 594 megahertz, with the card clock's own divider left at 2.
fn radon_like() -> Fake {
    let mut f = Fake::new();
    let system = slot(WindowName::System);
    f.words[system][SYSTEM_CLOCK_BUS_ROOT as usize] = 1 << 24;
    f.words[system][SYSTEM_CLOCK_ADVANCED_EXTENSIBLE_INTERFACE_CONFIGURATION_0 as usize] = 2;
    let system_controller = slot(WindowName::SystemController);
    // DACPD and DSMPD set, FBDIV 99; POSTDIV1 0 (divide by 1); PREDIV 2.
    f.words[system_controller][0x2c / 4] = 1 << 15 | 1 << 16 | 99 << 17;
    f.words[system_controller][0x34 / 4] = 2;
    f.words[system][SYSTEM_CLOCK_SD_IO_SD_CARD[1] as usize] = CLOCK_ENABLE | 2;
    f
}

#[test]
fn a_rate_is_the_fastest_at_or_below_the_ask_and_keeps_the_enable_bit() {
    let mut f = radon_like();
    let card = Device::at(0x1602_0000).unwrap();
    let rate = card.set_rate(&mut f, 50_000_000).unwrap();
    assert_eq!(rate.parent_hertz, 594_000_000);
    assert_eq!(ClockWord::from_bits(rate.after).divider(), 12);
    assert_eq!(rate.hertz, 49_500_000);
    assert!(ClockWord::from_bits(rate.after).is_enabled());
    // Gated while the divider moved.
    let stores: Vec<u32> = f.writes().into_iter().map(|(_, _, v)| v).collect();
    assert_eq!(stores.len(), 2);
    assert!(!ClockWord::from_bits(stores[0]).is_enabled());
}

#[test]
fn a_rate_is_refused_where_no_divider_reaches_it_or_no_rated_clock_exists() {
    let mut f = radon_like();
    let card = Device::at(0x1602_0000).unwrap();
    // 594 megahertz over 15 is 39.6 megahertz, so 1 megahertz cannot be reached.
    assert_eq!(
        card.set_rate(&mut f, 1_000_000),
        Err(RateRefusal::NoRateAtOrBelow)
    );
    assert_eq!(
        ethernet().set_rate(&mut f, 50_000_000),
        Err(RateRefusal::NoRatedClock)
    );
    assert!(f.writes().is_empty());
    f.held[slot(WindowName::SystemController)] = false;
    assert_eq!(
        card.set_rate(&mut f, 50_000_000),
        Err(RateRefusal::NoRatedClock)
    );
}

#[test]
fn each_domain_ends_where_its_last_word_does() {
    // The reset status words end each domain: SYS has 190 clocks and 4 reset words, STG 29 and 1,
    // the always-on domain 14 and 1.
    assert_eq!(domain_end(&SYSTEM_TOP_GROUP), 0x7c);
    assert_eq!(domain_end(&SYSTEM), 0x318);
    assert_eq!(domain_end(&ALWAYS_ON), 0x40);
    // Domains the chip does not have, where the clocks or the assert words end last instead.
    let clocks_last = Domain::new(0x10, 0x14, 32, 100);
    assert_eq!(domain_end(&clocks_last), 0x190);
    let asserts_last = Domain::new(0x100, 0x10, 32, 1);
    assert_eq!(domain_end(&asserts_last), 0x104);
}

/// The TRNG's one reset line, released before anything runs.
fn released_entropy_reset(f: &mut Fake) {
    let bit = SYSTEM_TOP_GROUP
        .reset_bit(entropy_source().reset(0).unwrap().1)
        .unwrap();
    f.words[slot(WindowName::SystemTopGroup)][(bit.assert_offset / 4) as usize] &= !bit.mask;
}

#[test]
fn a_device_is_already_up_only_when_its_clocks_and_its_resets_both_were() {
    // Clocks gated, reset released.
    let mut f = Fake::new();
    released_entropy_reset(&mut f);
    assert!(!entropy_source().bring_up(&mut f, 1).already_up);
    // Clocks running, reset held.
    let mut f = Fake::new();
    entropy_source().bring_up(&mut f, 1);
    let bit = SYSTEM_TOP_GROUP
        .reset_bit(entropy_source().reset(0).unwrap().1)
        .unwrap();
    f.words[slot(WindowName::SystemTopGroup)][(bit.assert_offset / 4) as usize] |= bit.mask;
    assert!(!entropy_source().bring_up(&mut f, 1).already_up);
}

/// The TRNG's first clock and its reset, as `jh7110_clock_and_reset` numbers them in the STG domain.
const ENTROPY_CLOCK: u32 = 15;
const ENTROPY_RESET: u32 = 3;

#[test]
fn a_plan_of_clocks_alone_or_resets_alone_can_be_already_up_and_an_empty_one_cannot() {
    let (clock_window, clock) = entropy_source().clock(0).unwrap();
    let (reset_window, reset) = entropy_source().reset(0).unwrap();
    let clocks_alone = Device {
        base_physical_address: 0,
        parts: &[Part {
            window: WindowName::SystemTopGroup,
            plan: &[Step::EnableClock(ENTROPY_CLOCK)],
        }],
        rated_clock: None,
    };
    let resets_alone = Device {
        base_physical_address: 0,
        parts: &[Part {
            window: WindowName::SystemTopGroup,
            plan: &[Step::DeassertReset(ENTROPY_RESET)],
        }],
        rated_clock: None,
    };
    let nothing = Device {
        base_physical_address: 0,
        parts: &[],
        rated_clock: None,
    };
    assert_eq!(
        (clock_window, clock),
        (WindowName::SystemTopGroup, ENTROPY_CLOCK)
    );
    assert_eq!(
        (reset_window, reset),
        (WindowName::SystemTopGroup, ENTROPY_RESET)
    );
    let mut f = Fake::new();
    clocks_alone.bring_up(&mut f, 1);
    assert!(clocks_alone.bring_up(&mut f, 1).already_up);
    released_entropy_reset(&mut f);
    assert!(resets_alone.bring_up(&mut f, 1).already_up);
    assert!(!nothing.bring_up(&mut f, 1).already_up);
}

#[test]
fn a_step_its_domain_rejects_is_counted_refused_and_never_stored() {
    let bad = Device {
        base_physical_address: 0,
        parts: &[
            Part {
                window: WindowName::SystemTopGroup,
                plan: &[
                    Step::EnableClock(9_999),
                    Step::SelectParent {
                        clock: 9_999,
                        parent: 1,
                    },
                    Step::DeassertReset(9_999),
                ],
            },
            Part {
                window: WindowName::SystemController,
                plan: &[Step::EnableClock(0)],
            },
        ],
        rated_clock: None,
    };
    let mut f = Fake::new();
    let counts = bad.bring_up(&mut f, 1);
    assert_eq!(counts.refused, 4);
    assert_eq!(counts.clocks_in_plan + counts.resets_in_plan, 0);
    assert!(f.writes().is_empty());
}

#[test]
fn a_rate_exactly_the_slowest_divider_reaches_is_served() {
    let mut f = radon_like();
    let card = Device::at(0x1602_0000).unwrap();
    // 594 megahertz over 15.
    let rate = card.set_rate(&mut f, 39_600_000).unwrap();
    assert_eq!(rate.hertz, 39_600_000);
    assert_eq!(ClockWord::from_bits(rate.after).divider(), 15);
}

#[test]
fn a_reply_refuses_in_the_wires_order_before_anything_is_touched() {
    use jh7110_clock_and_reset_contract::{BRING_UP, READ_CLOCK, SET_RATE, VERSION_QUERY, request};
    let entropy = entropy_source().base_physical_address;
    let mut f = Fake::new();
    // Badge first: badge 0 and an unknown badge name no device, whatever the request.
    assert_eq!(
        answer(&mut f, 0, request(BRING_UP, 0), 0, 1).0,
        Status::UnknownDevice
    );
    assert_eq!(
        answer(&mut f, 0x1000_0000, request(0x7f, 9), 9, 1).0,
        Status::UnknownDevice
    );
    // Then the operation: the reserved version query and an unknown number.
    assert_eq!(
        answer(&mut f, entropy, request(VERSION_QUERY, 0), 0, 1).0,
        Status::UnknownOperation
    );
    assert_eq!(
        answer(&mut f, entropy, request(5, 1), 1, 1).0,
        Status::UnknownOperation
    );
    // Then the shape: bits 55:8, an index where none is taken, and word 1 off set rate.
    for (w0, w1) in [
        (request(READ_CLOCK, 0) | 1 << 20, 0),
        (request(BRING_UP, 1), 0),
        (request(READ_CLOCK, 0), 1),
        (request(SET_RATE, 2), 50_000_000),
    ] {
        assert_eq!(
            answer(&mut f, entropy, w0, w1, 1),
            (Status::MalformedRequest, 0)
        );
    }
    assert!(f.log.is_empty(), "a refused request read or stored nothing");
}

#[test]
fn a_reply_carries_the_bring_up_summary_one_clock_word_and_one_reset_bit() {
    use jh7110_clock_and_reset_contract::{BRING_UP, READ_CLOCK, READ_RESET, request};
    let entropy = entropy_source().base_physical_address;
    let mut f = Fake::new();
    let (status, word) = answer(&mut f, entropy, request(READ_RESET, 0), 0, 1);
    assert_eq!(
        (status, word),
        (Status::Done, 0),
        "held before the bring-up"
    );
    let (status, word) = answer(&mut f, entropy, request(BRING_UP, 0), 0, 1);
    assert_eq!(status, Status::Done);
    let summary = Summary::unpack(word).unwrap();
    assert_eq!((summary.clocks_running, summary.resets_released), (2, 1));
    assert_eq!(
        answer(&mut f, entropy, request(READ_RESET, 0), 0, 1),
        (Status::Done, 1)
    );
    let (status, word) = answer(&mut f, entropy, request(READ_CLOCK, 1), 0, 1);
    assert_eq!(status, Status::Done);
    assert!(ClockWord::from_bits(word as u32).is_enabled());
    assert_eq!(
        answer(&mut f, entropy, request(READ_CLOCK, 2), 0, 1),
        (Status::IndexOutOfRange, 0)
    );
    assert_eq!(
        answer(&mut f, entropy, request(READ_RESET, 1), 0, 1),
        (Status::IndexOutOfRange, 0)
    );
}

#[test]
fn a_reply_to_set_rate_is_the_hertz_or_the_refusal() {
    use jh7110_clock_and_reset_contract::{SET_RATE, request};
    let mut f = radon_like();
    let card = Device::at(0x1602_0000).unwrap().base_physical_address;
    assert_eq!(
        answer(&mut f, card, request(SET_RATE, 0), 50_000_000, 1),
        (Status::Done, 49_500_000)
    );
    assert_eq!(
        answer(&mut f, card, request(SET_RATE, 0), 1_000_000, 1),
        (Status::NoRateAtOrBelow, 0)
    );
    let ethernet = ethernet().base_physical_address;
    assert_eq!(
        answer(&mut f, ethernet, request(SET_RATE, 0), 50_000_000, 1),
        (Status::NoRatedClock, 0)
    );
}

// The kernel walk's report, moved here from `jh7110_clock_and_reset` with its tests.

#[test]
fn a_report_of_zeros_is_not_a_report_of_success() {
    // This is the shape of a first bring-up on a VisionFive 2, one level up: a window with nothing behind it accepts
    // every store and reads back zero, so `has_clocks_running` must be false on the *after*
    // words rather than on the fact that the writes returned.
    let dead = BringUpReport {
        clocks: 2,
        had_reset: true,
        ..BringUpReport::default()
    };
    assert!(!dead.has_clocks_running());
    assert!(!dead.was_already_up());
    assert!(!dead.released);
}

#[test]
fn a_report_with_no_clock_steps_claims_nothing() {
    // `clocks: 0` must not read as "all zero of my clocks are running", which is what a bare
    // `.iter().all()` would say. A plan that enabled nothing has proven nothing.
    assert!(!BringUpReport::default().has_clocks_running());
    assert!(!BringUpReport::default().was_already_up());
}

#[test]
fn clocks_running_does_not_imply_already_up_while_the_reset_is_still_asserted() {
    // Every existing "clocks true" fixture also has the reset already released, so the
    // `!self.had_reset || ...` clause in `was_already_up` never gets to matter: had_reset is
    // true and the release check is true, and deleting the `!` leaves that OR true either
    // way. Force the reset bit still SET in `reset_assert_before` (not yet deasserted) so the
    // real answer is false and only the reset half of the OR can produce it.
    let clocked_but_held = BringUpReport {
        clock_before: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
        clock_after: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
        clocks: 2,
        had_reset: true,
        reset_assert_before: 1 << jh7110_clock_and_reset::SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS,
        reset_assert_after: 0,
        ..BringUpReport::default()
    };
    assert!(clocked_but_held.has_clocks_running());
    assert!(
        !clocked_but_held.was_already_up(),
        "the reset bit was still asserted before this ran"
    );
}

#[test]
fn an_unrelated_bit_in_the_before_word_does_not_defeat_the_release_check() {
    // Complements the test above: here the target reset bit IS already clear (so the real
    // answer is true), but `reset_assert_before` carries an unrelated bit the mask does not
    // cover. `&` ignores it; `|` does not, which is what this catches.
    let released_with_noise = BringUpReport {
        clock_before: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
        clock_after: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
        clocks: 2,
        had_reset: true,
        reset_assert_before: 0x8000,
        reset_assert_after: 0x8000
            ^ (1 << jh7110_clock_and_reset::SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS),
        ..BringUpReport::default()
    };
    assert_eq!(
        released_with_noise.reset_mask(),
        1 << jh7110_clock_and_reset::SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS
    );
    assert!(
        released_with_noise.was_already_up(),
        "the target bit was already clear; the noise bit must not matter"
    );
}

#[test]
fn reset_mask_recovers_the_bit_that_changed_between_the_two_assert_words() {
    let r = BringUpReport {
        reset_assert_before: 0b1010,
        reset_assert_after: 0b0010,
        ..BringUpReport::default()
    };
    assert_eq!(
        r.reset_mask(),
        0b1000,
        "the bit that differs, not 0 or 1 or their union"
    );
}

#[test]
fn the_firmware_having_already_done_it_is_a_distinguishable_outcome() {
    // The one result that would refute the premise that the clocks were gated: the clocks were
    // already on and the reset already released before anything here ran, so the TRNG's zeros have
    // some other cause. A log of a bring-up has to be able to say this, which is why the report
    // keeps `before` words at all.
    let up = BringUpReport {
        clock_before: [CLOCK_ENABLE | 4, CLOCK_ENABLE | 4, 0, 0],
        clock_after: [CLOCK_ENABLE | 4, CLOCK_ENABLE | 4, 0, 0],
        clocks: 2,
        had_reset: true,
        reset_assert_before: 0,
        reset_assert_after: 0,
        reset_status_after: 1 << jh7110_clock_and_reset::SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS,
        released: true,
        polls: 1,
        ..BringUpReport::default()
    };
    assert!(up.has_clocks_running());
    assert!(up.was_already_up());
}

#[test]
fn a_device_this_run_actually_started_is_not_reported_as_already_up() {
    let started = BringUpReport {
        clock_before: [0, 0, 0, 0],
        clock_after: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
        clocks: 2,
        had_reset: true,
        reset_assert_before: 1 << jh7110_clock_and_reset::SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS,
        reset_assert_after: 0,
        reset_status_after: 1 << jh7110_clock_and_reset::SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS,
        released: true,
        polls: 3,
        ..BringUpReport::default()
    };
    assert!(started.has_clocks_running());
    assert!(!started.was_already_up(), "this run is what turned it on");
}

/// `all_resets_are_released` compares the two counts, so a plan with one reset that read back still
/// asserted is not released, and a plan with no reset step is (vacuously) released.
#[test]
fn all_resets_are_released_counts_the_released_against_the_planned() {
    assert!(BringUpReport::default().all_resets_are_released());
    let one_of_two = BringUpReport {
        resets: 2,
        resets_released: 1,
        ..BringUpReport::default()
    };
    assert!(!one_of_two.all_resets_are_released());
    let both = BringUpReport {
        resets: 2,
        resets_released: 2,
        ..BringUpReport::default()
    };
    assert!(both.all_resets_are_released());
}
