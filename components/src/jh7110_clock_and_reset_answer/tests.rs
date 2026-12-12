//! The server's reply to each request, driven against arrays that behave as the silicon does: a
//! clock word keeps what is stored, and a reset's status bit sets once its assert bit is clear. The
//! fake is the one `jh7110_clock_and_reset_devices` tests its walk with.
//!
//! Name: provisional, minted 2026-12-12 (UTC) by lane/clock-and-reset-devices-leaves.

extern crate std;

use std::vec::Vec;

use jh7110_clock_and_reset::{
    ALWAYS_ON, CLOCK_ENABLE, ClockWord, Domain, ResetId, SYSTEM,
    SYSTEM_CLOCK_ADVANCED_EXTENSIBLE_INTERFACE_CONFIGURATION_0, SYSTEM_CLOCK_BUS_ROOT,
    SYSTEM_CLOCK_SD_IO_SD_CARD, SYSTEM_TOP_GROUP,
};
use jh7110_clock_and_reset_contract::{Status, Summary};
use jh7110_clock_and_reset_devices::{Device, USED_WINDOW_BYTES, WindowName, Windows};

use super::answer;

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

/// Any window's domain, for the fake to find words in without naming the domain's type.
struct Any;

fn domain(w: WindowName) -> Option<Domain<Any>> {
    fn any_domain<D>(d: &Domain<D>) -> Domain<Any> {
        Domain::new(
            d.reset_assert_offset(),
            d.reset_status_offset(),
            d.reset_count(),
            d.clock_count(),
        )
    }
    match w {
        WindowName::SystemTopGroup => Some(any_domain(&SYSTEM_TOP_GROUP)),
        WindowName::System => Some(any_domain(&SYSTEM)),
        WindowName::AlwaysOn => Some(any_domain(&ALWAYS_ON)),
        WindowName::SystemController => None,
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
            let d = domain(w).unwrap();
            for id in (0..d.reset_count()).step_by(32) {
                f.words[slot(w)]
                    [(d.reset_bit(ResetId::new(id)).unwrap().assert_offset / 4) as usize] = !0;
            }
        }
        f
    }

    fn word(&self, w: WindowName, offset: u64) -> u32 {
        self.words[slot(w)][(offset / 4) as usize]
    }
}

impl Windows for Fake {
    fn is_held(&self, window: WindowName) -> bool {
        self.held[slot(window)]
    }

    fn read(&mut self, window: WindowName, offset: u64) -> u32 {
        assert!(self.is_held(window), "read of a window not held");
        assert!(offset < USED_WINDOW_BYTES && offset.is_multiple_of(4));
        self.log.push(Access::Read(window, offset));
        if self.dead[slot(window)] {
            return 0;
        }
        // A status word reads as the complement of its assert word, less the stuck bits.
        if let Some(d) = domain(window) {
            let words = 4 * d.reset_count().div_ceil(32) as u64;
            if (u64::from(d.reset_status_offset())..u64::from(d.reset_status_offset()) + words)
                .contains(&offset)
            {
                let assert = self.word(
                    window,
                    offset - u64::from(d.reset_status_offset())
                        + u64::from(d.reset_assert_offset()),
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
        assert!(offset < USED_WINDOW_BYTES && offset.is_multiple_of(4));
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


/// The SYS words radon's firmware leaves, as the storage bench read them: `bus_root` on PLL2,
/// `axi_cfg0` divided by 2 and PLL2 in integer mode at 1188 megahertz, so the card clock's parent runs at
/// 594 megahertz, with the card clock's own divider left at 2.
fn radon_like() -> Fake {
    let mut f = Fake::new();
    let system = slot(WindowName::System);
    f.words[system][SYSTEM_CLOCK_BUS_ROOT.index() as usize] = 1 << 24;
    f.words[system][SYSTEM_CLOCK_ADVANCED_EXTENSIBLE_INTERFACE_CONFIGURATION_0.index() as usize] =
        2;
    let system_controller = slot(WindowName::SystemController);
    // DACPD and DSMPD set, FBDIV 99; POSTDIV1 0 (divide by 1); PREDIV 2.
    f.words[system_controller][0x2c / 4] = 1 << 15 | 1 << 16 | 99 << 17;
    f.words[system_controller][0x34 / 4] = 2;
    f.words[system][SYSTEM_CLOCK_SD_IO_SD_CARD[1].index() as usize] = CLOCK_ENABLE | 2;
    f
}


#[test]
fn the_version_query_is_answered_with_the_served_versions_and_touches_nothing() {
    use jh7110_clock_and_reset_contract::{VERSION, VERSION_QUERY, request};
    let entropy = entropy_source().base_physical_address;
    let mut f = Fake::new();
    assert_eq!(
        answer(&mut f, entropy, request(VERSION_QUERY, 0), 0, 1),
        (
            Status::Done,
            moho_abi::served_versions::ServedVersions::current_only(VERSION).word()
        )
    );
    assert!(f.log.is_empty(), "the version query read or stored nothing");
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
    // Then the operation: an unknown number.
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
        (request(VERSION_QUERY, 1), 0),
        (request(VERSION_QUERY, 0), 1),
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
