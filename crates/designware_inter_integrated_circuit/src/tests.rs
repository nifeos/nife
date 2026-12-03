//! The sequence against a simulated controller and one target with a register file: what is
//! written in which order, what a read returns, and that every stuck wait ends at its bound.
//!
//! Name: provisional.

use super::*;

/// A simulated controller wired to one target, which holds 256 one-byte registers.
struct Simulated {
    identity: u32,
    enabled: u32,
    /// The enable status never follows the enable word.
    enable_stuck: bool,
    /// The transfer aborts with this source instead of stopping.
    abort: Option<u32>,
    /// The stop condition never arrives.
    never_stops: bool,
    /// Every write, in order, as (offset, value).
    writes: Vec<(u32, u32)>,
    /// The target's registers, and the register its next byte is.
    target: [u8; 256],
    pointer: Option<u8>,
    /// Bytes read back, waiting at [`DATA_COMMAND`].
    received: Vec<u8>,
    stopped: bool,
    /// The status register reads exactly this, whatever the queues hold.
    status: Option<u32>,
}

impl Simulated {
    fn new() -> Self {
        Self {
            identity: COMPONENT_TYPE_DESIGNWARE,
            enabled: 0,
            enable_stuck: false,
            abort: None,
            never_stops: false,
            writes: Vec::new(),
            target: [0; 256],
            pointer: None,
            received: Vec::new(),
            stopped: false,
            status: None,
        }
    }

    fn data_commands(&self) -> Vec<u32> {
        self.writes
            .iter()
            .filter(|(o, _)| *o == DATA_COMMAND)
            .map(|(_, v)| *v)
            .collect()
    }
}

impl Registers for Simulated {
    fn read(&mut self, offset: u32) -> u32 {
        match offset {
            COMPONENT_TYPE => self.identity,
            ENABLE_STATUS => {
                if self.enable_stuck {
                    self.enabled ^ 1
                } else {
                    self.enabled
                }
            }
            STATUS if self.status.is_some() => self.status.unwrap_or(0),
            STATUS => {
                let mut w = STATUS_TRANSMIT_NOT_FULL | STATUS_TRANSMIT_EMPTY;
                if !self.received.is_empty() {
                    w |= STATUS_RECEIVE_NOT_EMPTY;
                }
                w
            }
            DATA_COMMAND => u32::from(self.received.remove(0)),
            RAW_INTERRUPT_STATUS => {
                if self.abort.is_some() {
                    INTERRUPT_TRANSMIT_ABORT
                } else if self.stopped && !self.never_stops {
                    INTERRUPT_STOP_DETECTED
                } else {
                    0
                }
            }
            TRANSMIT_ABORT_SOURCE => self.abort.unwrap_or(0),
            _ => 0,
        }
    }

    fn write(&mut self, offset: u32, value: u32) {
        self.writes.push((offset, value));
        match offset {
            ENABLE => self.enabled = value & 1,
            DATA_COMMAND => {
                if value & READ_COMMAND != 0 {
                    let register = self.pointer.unwrap_or(0);
                    self.received.push(self.target[usize::from(register)]);
                    self.pointer = Some(register.wrapping_add(1));
                } else {
                    let byte = value as u8;
                    match self.pointer {
                        None => self.pointer = Some(byte),
                        Some(register) => {
                            self.target[usize::from(register)] = byte;
                            self.pointer = Some(register.wrapping_add(1));
                        }
                    }
                }
                if value & STOP_COMMAND != 0 {
                    self.stopped = true;
                }
            }
            _ => {}
        }
    }
}

const TIMING: Timing = Timing {
    control: 0x63,
    high_count: 0xd8,
    low_count: 0xfd,
    data_hold: 0x0f,
};

fn controller(sim: Simulated) -> Controller<Simulated> {
    Controller::new(sim, 64)
}

#[test]
fn a_register_read_writes_its_number_then_one_read_with_the_stop_on_it() {
    let mut sim = Simulated::new();
    sim.target[0x32] = 0x24;
    let mut c = controller(sim);
    assert_eq!(c.read_register(&TIMING, 0x36, 0x32), Ok(0x24));
    let sim = c.into_registers();
    assert_eq!(sim.data_commands(), [0x32, READ_COMMAND | STOP_COMMAND]);
    assert!(sim.writes.contains(&(TARGET, 0x36)));
}

#[test]
fn the_timing_and_the_target_are_programmed_while_the_controller_is_disabled() {
    let mut c = controller(Simulated::new());
    c.write_register(&TIMING, 0x36, 0x32, 0x64).unwrap();
    let sim = c.into_registers();
    let at = |offset| sim.writes.iter().position(|(o, _)| *o == offset).unwrap();
    let disabled = sim.writes.iter().position(|w| *w == (ENABLE, 0)).unwrap();
    let enabled = sim.writes.iter().position(|w| *w == (ENABLE, 1)).unwrap();
    for offset in [
        CONTROL,
        STANDARD_SPEED_CLOCK_HIGH_COUNT,
        STANDARD_SPEED_CLOCK_LOW_COUNT,
        DATA_HOLD,
        TARGET,
    ] {
        assert!(disabled < at(offset) && at(offset) < enabled, "{offset:#x}");
    }
    assert!(
        sim.writes
            .contains(&(STANDARD_SPEED_CLOCK_HIGH_COUNT, 0xd8))
    );
    assert!(sim.writes.contains(&(DATA_HOLD, 0x0f)));
    // Disabled again once the stop arrived.
    assert_eq!(sim.writes.last(), Some(&(ENABLE, 0)));
}

#[test]
fn a_register_write_sends_both_bytes_with_the_stop_on_the_second() {
    let mut c = controller(Simulated::new());
    c.write_register(&TIMING, 0x36, 0x32, 0x64).unwrap();
    let sim = c.into_registers();
    assert_eq!(sim.data_commands(), [0x32, 0x64 | STOP_COMMAND]);
    assert_eq!(sim.target[0x32], 0x64);
}

#[test]
fn a_read_modify_write_keeps_every_other_bit() {
    assert_eq!(with_bit(0x24, 6), 0x64);
    assert_eq!(with_bit(0x64, 6), 0x64);
    assert_eq!(with_bit(0x00, 7), 0x80);
}

#[test]
fn a_page_that_is_not_the_controller_is_refused_before_anything_is_written() {
    let mut sim = Simulated::new();
    sim.identity = 0;
    let mut c = controller(sim);
    assert_eq!(
        c.read_register(&TIMING, 0x36, 0x32),
        Err(Failure::NotADesignWare(0))
    );
    assert!(c.into_registers().writes.is_empty());
}

#[test]
fn a_controller_that_never_takes_the_enable_word_fails_at_the_bound() {
    let mut sim = Simulated::new();
    sim.enable_stuck = true;
    let mut c = controller(sim);
    assert!(matches!(
        c.write_register(&TIMING, 0x36, 0x32, 0x64),
        Err(Failure::EnableStuck(_))
    ));
}

#[test]
fn an_aborted_transfer_names_its_source_and_disables_the_controller() {
    let mut sim = Simulated::new();
    sim.abort = Some(1 << 7);
    let mut c = controller(sim);
    let failure = c.write_register(&TIMING, 0x36, 0x32, 0x64).unwrap_err();
    assert_eq!(
        failure,
        Failure::TransmitAborted {
            source: 1 << 7,
            raw: INTERRUPT_TRANSMIT_ABORT
        }
    );
    assert_eq!(failure.kind(), 7);
    assert_eq!(failure.word(), 1 << 7);
    assert_eq!(c.into_registers().writes.last(), Some(&(ENABLE, 0)));
}

#[test]
fn a_stop_that_never_arrives_fails_at_the_bound_and_disables_the_controller() {
    let mut sim = Simulated::new();
    sim.never_stops = true;
    let mut c = controller(sim);
    assert_eq!(
        c.write_register(&TIMING, 0x36, 0x32, 0x64),
        Err(Failure::StopNeverDetected(0))
    );
    assert_eq!(c.into_registers().writes.last(), Some(&(ENABLE, 0)));
}

#[test]
fn each_failure_kind_has_its_own_number() {
    let kinds = [
        Failure::NotADesignWare(0).kind(),
        Failure::EnableStuck(0).kind(),
        Failure::BusBusy(0).kind(),
        Failure::TransmitterStuck(0).kind(),
        Failure::ReceiverStuck(0).kind(),
        Failure::StopNeverDetected(0).kind(),
        Failure::TransmitAborted { source: 0, raw: 0 }.kind(),
    ];
    assert_eq!(kinds, [1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn the_register_map_is_vendor_u_boots() {
    assert_eq!(
        [
            CONTROL,
            TARGET,
            DATA_COMMAND,
            RAW_INTERRUPT_STATUS,
            ENABLE,
            STATUS
        ],
        [0x00, 0x04, 0x10, 0x34, 0x6c, 0x70]
    );
    assert_eq!([ENABLE_STATUS, COMPONENT_TYPE], [0x9c, 0xfc]);
    assert_eq!(COMPONENT_TYPE_DESIGNWARE, 0x4457_0140);
}

/// Each status bit the sequence waits on is read on its own: with only the other bits set, the
/// wait runs to its bound and names its own failure.
#[test]
fn each_status_bit_is_waited_on_by_itself() {
    let ready = STATUS_TRANSMIT_NOT_FULL | STATUS_TRANSMIT_EMPTY;
    let run = |status| {
        let mut sim = Simulated::new();
        sim.status = Some(status);
        controller(sim).read_register(&TIMING, 0x36, 0x32)
    };
    assert!(
        matches!(
            run(ready | STATUS_MASTER_ACTIVITY),
            Err(Failure::BusBusy(_))
        ),
        "a busy bus"
    );
    assert!(
        matches!(run(STATUS_TRANSMIT_NOT_FULL), Err(Failure::BusBusy(_))),
        "a transmitter that is not empty"
    );
    assert!(
        matches!(
            run(STATUS_TRANSMIT_EMPTY),
            Err(Failure::TransmitterStuck(_))
        ),
        "a full transmit queue"
    );
    assert!(
        matches!(run(ready), Err(Failure::ReceiverStuck(_))),
        "a receive queue that stays empty"
    );
    assert_eq!(
        run(ready | STATUS_RECEIVE_NOT_EMPTY),
        Ok(0),
        "the receive bit with the ready bits is enough to read"
    );
}

/// Whether `count` input-clock periods at `clock_frequency` last at least `minimum_nanoseconds`.
fn covers(clock_frequency: u64, count: u32, minimum_nanoseconds: u128) -> bool {
    u128::from(count) * 1_000_000_000 >= u128::from(clock_frequency) * minimum_nanoseconds
}

#[test]
fn the_standard_mode_timing_meets_the_specification_minimums_at_every_clock() {
    // The board's 49.5 MHz, 24 MHz (the oscillator), 48 MHz, 50 MHz, 100 MHz, 198 MHz and a
    // clock that is not a whole number of kilohertz.
    for clock in [
        49_500_000u64,
        24_000_000,
        48_000_000,
        50_000_000,
        100_000_000,
        198_000_000,
        1_000_000_000,
        33_333_333,
        1_000_001,
        1_000_000,
    ] {
        let t = standard_mode_100_kilohertz(clock);
        assert!(covers(clock, t.high_count, 4_000), "high time at {clock}");
        assert!(covers(clock, t.low_count, 4_700), "low time at {clock}");
        assert!(covers(clock, t.data_hold, 300), "SDA hold at {clock}");
        // Never faster than 100 kHz: the two counts alone span at least 10 microseconds.
        assert!(
            (u128::from(t.high_count) + u128::from(t.low_count)) * 100_000 >= u128::from(clock),
            "period at {clock}"
        );
        assert_eq!(t.control, 0b0110_0011);
    }
}

#[test]
fn the_standard_mode_fill_is_one_stretched_low_count() {
    // 24 MHz: high ceil(96) = 96, low ceil(112.8) = 113, hold ceil(7.2) = 8, period 240, so the
    // low count takes the shortfall 240 - 96 = 144.
    let t = standard_mode_100_kilohertz(24_000_000);
    assert_eq!((t.high_count, t.low_count, t.data_hold), (96, 144, 8));
    // 49.5 MHz, the board: high 198, low minimum 233 (232.65), hold 15 (14.85), period 495, so
    // the low count is 495 - 198 = 297.
    let t = standard_mode_100_kilohertz(49_500_000);
    assert_eq!((t.high_count, t.low_count, t.data_hold), (198, 297, 15));
    // 48 MHz: high 192, low minimum 226 (225.6), period 480, so low 480 - 192 = 288; hold 15 (14.4).
    let t = standard_mode_100_kilohertz(48_000_000);
    assert_eq!((t.high_count, t.low_count, t.data_hold), (192, 288, 15));
}

#[test]
fn a_slow_input_clock_gets_the_controllers_smallest_counts() {
    // 1 MHz: the specification asks for high 4 and low 5 in a period of 10, both under the
    // controller's floors, so the counts are the floors 7 and 9; the hold stays 1.
    let t = standard_mode_100_kilohertz(1_000_000);
    assert_eq!((t.high_count, t.low_count, t.data_hold), (7, 9, 1));
    // 2 MHz is above both floors: high 8, low minimum 10 (9.4), period 20, so low 20 - 8 = 12.
    let t = standard_mode_100_kilohertz(2_000_000);
    assert_eq!((t.high_count, t.low_count, t.data_hold), (8, 12, 1));
    // Below 100 kHz of input every count is a floor; nothing divides by zero or wraps.
    for clock in [0u64, 1, 1_000, 99_999] {
        let t = standard_mode_100_kilohertz(clock);
        assert_eq!(
            (t.high_count, t.low_count, t.data_hold),
            (7, 9, 1),
            "at {clock}"
        );
    }
    // The widest input saturates instead of wrapping.
    let t = standard_mode_100_kilohertz(u64::MAX);
    assert_eq!(t.high_count, u32::MAX);
}
