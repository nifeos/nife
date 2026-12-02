//! **A polled Synopsys `DesignWare` I2C master** for one transaction class: write bytes to a 7-bit
//! target, optionally read bytes back, one transfer, every wait bounded.
//!
//! The register sequence lives here and the register file does not: the caller supplies a
//! [`Registers`], which a userspace driver implements over its mapped controller page and a test
//! implements over a simulated controller. Every register offset and bit is vendor U-Boot's
//! `drivers/i2c/designware_i2c.{c,h}` at `starfive-tech/u-boot` `1539c1fb5a49`, and the sequence
//! follows its `__dw_i2c_init`, `i2c_xfer_init`, `__dw_i2c_write`, `__dw_i2c_read` and
//! `i2c_xfer_finish`. It takes no interrupt, lock or global. See `nifeos/record:notes/board-reboot.md`.
//!
//! # BUGS
//!
//! - Standard mode only, from a [`Timing`] the caller computed (with
//!   [`standard_mode_100_kilohertz`], or by hand); there is no fast mode.
//! - Every bound is a count of register reads, not a duration.
//! - One controller has run it: the JH7110's I2C5, on radon, as the kernel's own copy of this
//!   sequence before this crate held it.
//!
//! Name: provisional. The `DesignWare` block's vendor name and the bus spelled out, as
//! `designware_mobile_storage` spells its bus.

#![cfg_attr(not(test), no_std)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExample;

#[cfg(test)]
mod tests;

/// `IC_CON`, the control word.
///
/// Name: provisional.
#[doc(alias = "IC_CON")]
pub const CONTROL: u32 = 0x00;
/// `IC_TAR`, the target: the 7-bit bus number of the chip a transfer goes to.
///
/// Name: provisional.
#[doc(alias = "IC_TAR")]
pub const TARGET: u32 = 0x04;
/// `IC_DATA_CMD`: a byte to write, or [`READ_COMMAND`] to ask for one.
///
/// Name: provisional.
#[doc(alias = "IC_DATA_CMD")]
pub const DATA_COMMAND: u32 = 0x10;
/// `IC_SS_SCL_HCNT`, the standard-speed clock's high count.
///
/// Name: provisional.
#[doc(alias = "IC_SS_SCL_HCNT")]
pub const STANDARD_SPEED_CLOCK_HIGH_COUNT: u32 = 0x14;
/// `IC_SS_SCL_LCNT`, the standard-speed clock's low count.
///
/// Name: provisional.
#[doc(alias = "IC_SS_SCL_LCNT")]
pub const STANDARD_SPEED_CLOCK_LOW_COUNT: u32 = 0x18;
/// `IC_RAW_INTR_STAT`: the unmasked interrupt status, readable with every interrupt disabled.
///
/// Name: provisional.
#[doc(alias = "IC_RAW_INTR_STAT")]
pub const RAW_INTERRUPT_STATUS: u32 = 0x34;
/// `IC_RX_TL`, the receive watermark, set to zero so one byte triggers.
///
/// Name: provisional.
#[doc(alias = "IC_RX_TL")]
pub const RECEIVE_THRESHOLD: u32 = 0x38;
/// `IC_TX_TL`, the transmit watermark, set to zero so the empty queue triggers.
///
/// Name: provisional.
#[doc(alias = "IC_TX_TL")]
pub const TRANSMIT_THRESHOLD: u32 = 0x3c;
/// `IC_CLR_TX_ABRT`: a read clears a transmit abort.
///
/// Name: provisional.
#[doc(alias = "IC_CLR_TX_ABRT")]
pub const CLEAR_TRANSMIT_ABORT: u32 = 0x54;
/// `IC_CLR_STOP_DET`: a read clears the stop-detected bit.
///
/// Name: provisional.
#[doc(alias = "IC_CLR_STOP_DET")]
pub const CLEAR_STOP_DETECTED: u32 = 0x60;
/// `IC_ENABLE`.
///
/// Name: provisional.
#[doc(alias = "IC_ENABLE")]
pub const ENABLE: u32 = 0x6c;
/// `IC_STATUS`.
///
/// Name: provisional.
#[doc(alias = "IC_STATUS")]
pub const STATUS: u32 = 0x70;
/// `IC_SDA_HOLD`, the data line's hold time in input-clock counts.
///
/// Name: provisional.
#[doc(alias = "IC_SDA_HOLD")]
pub const DATA_HOLD: u32 = 0x7c;
/// `IC_TX_ABRT_SOURCE`: why the last transmit aborted, one bit per cause.
///
/// Name: provisional.
#[doc(alias = "IC_TX_ABRT_SOURCE")]
pub const TRANSMIT_ABORT_SOURCE: u32 = 0x80;
/// `IC_ENABLE_STATUS`, whose bit 0 says whether the controller took the enable word.
///
/// Name: provisional.
#[doc(alias = "IC_ENABLE_STATUS")]
pub const ENABLE_STATUS: u32 = 0x9c;
/// `IC_COMP_TYPE`: the block's own identity, [`COMPONENT_TYPE_DESIGNWARE`] in every build of it.
///
/// Name: provisional.
#[doc(alias = "IC_COMP_TYPE")]
pub const COMPONENT_TYPE: u32 = 0xfc;

/// What every `DesignWare` I2C block answers in [`COMPONENT_TYPE`] (`DW_I2C_COMP_TYPE`, the
/// letters `DW` and a number).
///
/// Name: provisional.
#[doc(alias = "DW_I2C_COMP_TYPE")]
pub const COMPONENT_TYPE_DESIGNWARE: u32 = 0x4457_0140;

/// [`DATA_COMMAND`]'s read bit (`IC_CMD`).
///
/// Name: provisional.
#[doc(alias = "IC_CMD")]
pub const READ_COMMAND: u32 = 1 << 8;
/// [`DATA_COMMAND`]'s stop bit (`IC_STOP`).
///
/// Name: provisional.
#[doc(alias = "IC_STOP")]
pub const STOP_COMMAND: u32 = 1 << 9;
/// [`ENABLE`]'s enable bit (`IC_ENABLE_0B`).
const ENABLE_BIT: u32 = 1;
/// [`STATUS`]'s master-activity bit (`IC_STATUS_MA`).
const STATUS_MASTER_ACTIVITY: u32 = 1 << 5;
/// [`STATUS`]'s receive-not-empty bit (`IC_STATUS_RFNE`).
const STATUS_RECEIVE_NOT_EMPTY: u32 = 1 << 3;
/// [`STATUS`]'s transmit-empty bit (`IC_STATUS_TFE`).
const STATUS_TRANSMIT_EMPTY: u32 = 1 << 2;
/// [`STATUS`]'s transmit-not-full bit (`IC_STATUS_TFNF`).
const STATUS_TRANSMIT_NOT_FULL: u32 = 1 << 1;
/// [`RAW_INTERRUPT_STATUS`]'s stop-detected bit (`IC_STOP_DET`).
const INTERRUPT_STOP_DETECTED: u32 = 1 << 9;
/// [`RAW_INTERRUPT_STATUS`]'s transmit-abort bit (`IC_TX_ABRT`).
const INTERRUPT_TRANSMIT_ABORT: u32 = 1 << 6;

/// The controller's register file, 32-bit words at byte offsets from its base.
///
/// A driver implements it over its mapped controller page with volatile accesses; a test
/// implements it over a simulated controller.
///
/// Name: provisional.
pub trait Registers {
    /// Read the word at `offset`.
    fn read(&mut self, offset: u32) -> u32;
    /// Write `value` to the word at `offset`.
    fn write(&mut self, offset: u32, value: u32);
}

/// The standard-mode timing a caller computed from the controller's input clock: the four words
/// the sequence writes before it enables the controller.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timing {
    /// The [`CONTROL`] word: master mode, restart enable, target mode disabled, standard speed.
    pub control: u32,
    /// [`STANDARD_SPEED_CLOCK_HIGH_COUNT`].
    pub high_count: u32,
    /// [`STANDARD_SPEED_CLOCK_LOW_COUNT`].
    pub low_count: u32,
    /// [`DATA_HOLD`].
    pub data_hold: u32,
}

/// The `IC_CON` word for a standard-speed master, written as one literal so no operator is left
/// to mutate (the fields do not overlap, so `|` and `^` would give the same word). Bit 0 is
/// master mode (`IC_CON_MM`), the speed field in bits 2:1 holds `0b01` for standard speed
/// (`IC_CON_SPD_SS`, bit 1 set), bit 5 is restart enable (`IC_CON_RE`) and bit 6 is slave disable
/// (`IC_CON_SD`).
const STANDARD_MODE_CONTROL: u32 = 0b0110_0011;
/// Standard mode's minimum SCL high time, in nanoseconds.
const STANDARD_HIGH_NANOSECONDS: u128 = 4_000;
/// Standard mode's minimum SCL low time, in nanoseconds.
const STANDARD_LOW_NANOSECONDS: u128 = 4_700;
/// The smallest `IC_SS_SCL_HCNT` the controller accepts. \[zephyr-dw-header\]'s
/// `I2C_MIN_SCL_HCNT(spk)` gives the spike suppression length plus 6 (section 2.14.1 of the
/// databook it cites, for a controller built without `IC_CLK_FREQ_OPTIMIZATION`; one built with it
/// accepts less). This crate does not program `IC_FS_SPKLEN`, so it takes the length 1, the
/// shortest that suppresses a spike.
const MINIMUM_STANDARD_HIGH_COUNT: u32 = 1 + 6;
/// The smallest `IC_SS_SCL_LCNT` the controller accepts: \[zephyr-dw-header\]'s
/// `I2C_MIN_SCL_LCNT(spk)`, the spike suppression length plus 8, at the length 1 as
/// [`MINIMUM_STANDARD_HIGH_COUNT`] takes it.
const MINIMUM_STANDARD_LOW_COUNT: u32 = 1 + 8;
/// The `SDA` hold a device provides to bridge SCL's undefined falling edge, in nanoseconds.
const STANDARD_SDA_HOLD_NANOSECONDS: u128 = 300;
/// The bus rate this module programs, in hertz.
const STANDARD_BUS_HERTZ: u128 = 100_000;

/// The smallest count of input-clock periods lasting at least `period_nanoseconds`, never below 1 (zero is
/// not a count a controller can be programmed with) and never above `u32::MAX`.
const fn counts(clock_frequency: u64, period_nanoseconds: u128) -> u32 {
    let ticks = (clock_frequency as u128 * period_nanoseconds).div_ceil(1_000_000_000);
    // The saturation subtracts the excess instead of comparing, so no boundary is left to
    // mutate: `ticks` minus whatever lies above `u32::MAX` is `min(ticks, u32::MAX)`.
    let ticks = ticks - ticks.saturating_sub(u32::MAX as u128);
    if ticks == 0 { 1 } else { ticks as u32 }
}

/// **The 100 kHz standard-mode programming for a `DesignWare` I2C controller**: counts of the
/// controller's input clock for the I2C standard mode's minimum serial clock line (SCL) high time (4000 ns) and
/// minimum SCL low time (4700 ns), stretched so one SCL period is at least 10 microseconds, and a
/// 300 ns hold on the `SDA` (serial data) line, in input-clock counts. The control word is master mode, restart enable, slave
/// disable, standard speed.
///
/// The limits are the I2C-bus specification's standard-mode figures (the `NXP` specification and
/// user manual `UM10204`, table of timing characteristics: `tHIGH` 4.0 us, `tLOW` 4.7 us, and the
/// 300 ns internal `SDA` hold a device must provide to bridge the undefined falling edge of SCL).
/// The counts treat a phase as lasting at least its count of input-clock periods, which is how the
/// `DesignWare` databook's `IC_SS_SCL_HCNT` and `IC_SS_SCL_LCNT` registers are described. No
/// permissively licensed driver that this crate could cite states the equations (OpenBSD's
/// `dwiic.c` takes the counts from firmware and FreeBSD has no `DesignWare` I2C driver), so they
/// are derived here from those two sources and from nothing else. The smallest counts the
/// controller accepts come from Zephyr's driver (\[zephyr-dw-header\]).
///
/// [zephyr-dw-header]: https://github.com/zephyrproject-rtos/zephyr/blob/1b3f4f14ad2002beb743dba17b455a1f0c688639/drivers/i2c/i2c_dw.h
///
/// 100 kHz rather than a faster mode, because the `AXP15060`'s datasheet timing is met by every
/// standard-mode controller and the failure this answers was OpenSBI trusting a controller at
/// reset defaults; slower than the specification floor is safe, faster is not.
///
/// `clock_frequency` is the controller's input clock in hertz, the databook's `ic_clk`.
///
/// The controller spends a few cycles more than the programmed count in each phase (Linux's
/// `i2c_dw_scl_hcnt` and `i2c_dw_scl_lcnt` account for `HCNT + 3` and `LCNT + 1`), so the bus runs
/// slightly under 100 kHz, which is the safe direction. The high count is never below 7 and the low
/// count never below 9, the smallest counts the controller accepts; only an input clock under
/// 2 MHz reaches either floor, and there the bus runs slower still.
///
/// Each phase is rounded up to a whole count, so it never falls short of its specification
/// minimum: the high count covers 4000 ns and the low count covers 4700 ns. Those two alone make a
/// bus faster than 100 kHz, so the fill is this crate's choice and as simple as it can be: when the two
/// minimums add to fewer counts than one 10 microsecond period, the whole shortfall goes to the
/// low count. A longer low time is always legal (standard mode has no maximum, and a slave may
/// hold SCL low for longer anyway), and the high count stays at the specification minimum. The
/// result guarantees that `high_count + low_count` counts never span less than 10 microseconds, so the bus
/// never runs faster than 100 kHz, and that each phase meets its minimum. Rise and fall times on
/// the wire only add to the period. An input clock below 100 kHz still yields the floor counts
/// and cannot reach 100 kHz; a caller that logs the computed input clock makes that case visible
/// as one.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset`, which no longer holds it, and
/// returns this crate's [`Timing`] rather than its own `StandardMode` of the same four words;
/// considered: keeping a second type with the same fields.
#[must_use]
pub const fn standard_mode_100_kilohertz(clock_frequency: u64) -> Timing {
    // Each count is the larger of the specification's and the controller's minimum, written as the
    // controller's floor plus whatever the specification's count exceeds it by.
    let high_count = MINIMUM_STANDARD_HIGH_COUNT
        + counts(clock_frequency, STANDARD_HIGH_NANOSECONDS)
            .saturating_sub(MINIMUM_STANDARD_HIGH_COUNT);
    let minimum_low_count = MINIMUM_STANDARD_LOW_COUNT
        + counts(clock_frequency, STANDARD_LOW_NANOSECONDS)
            .saturating_sub(MINIMUM_STANDARD_LOW_COUNT);
    let period = counts(clock_frequency, 1_000_000_000 / STANDARD_BUS_HERTZ);
    let shortfall = period.saturating_sub(high_count);
    // The larger of the two, written as the minimum plus whatever the shortfall exceeds it by.
    let low_count = minimum_low_count + shortfall.saturating_sub(minimum_low_count);
    Timing {
        control: STANDARD_MODE_CONTROL,
        high_count,
        low_count,
        data_hold: counts(clock_frequency, STANDARD_SDA_HOLD_NANOSECONDS),
    }
}

/// How a transfer ended, when it did not end well. Every field is a register word, because the
/// caller's answer is to report the state and fall back, not to recover.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// [`COMPONENT_TYPE`] did not read as a `DesignWare` I2C block: the page is not this controller.
    NotADesignWare(u32),
    /// The controller never took an enable or disable word ([`ENABLE_STATUS`] last read).
    EnableStuck(u32),
    /// The bus never looked free ([`STATUS`] last read).
    BusBusy(u32),
    /// A transmit queue slot never opened ([`STATUS`] last read).
    TransmitterStuck(u32),
    /// A read byte never arrived ([`STATUS`] last read).
    ReceiverStuck(u32),
    /// The stop condition never arrived ([`RAW_INTERRUPT_STATUS`] last read).
    StopNeverDetected(u32),
    /// The controller aborted the transfer. Bit 7 of `source` is a target that did not answer its
    /// address, bit 9 one that refused a data byte.
    TransmitAborted {
        /// [`TRANSMIT_ABORT_SOURCE`].
        source: u32,
        /// [`RAW_INTERRUPT_STATUS`].
        raw: u32,
    },
}

impl Failure {
    /// **A small number naming the failure's kind**, 1 to 7 in declaration order, for a reply word
    /// that carries it across a process boundary.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn kind(&self) -> u8 {
        match self {
            Failure::NotADesignWare(_) => 1,
            Failure::EnableStuck(_) => 2,
            Failure::BusBusy(_) => 3,
            Failure::TransmitterStuck(_) => 4,
            Failure::ReceiverStuck(_) => 5,
            Failure::StopNeverDetected(_) => 6,
            Failure::TransmitAborted { .. } => 7,
        }
    }

    /// **The register word the failure last read**: the abort source for an aborted transfer.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn word(&self) -> u32 {
        match *self {
            Failure::NotADesignWare(w)
            | Failure::EnableStuck(w)
            | Failure::BusBusy(w)
            | Failure::TransmitterStuck(w)
            | Failure::ReceiverStuck(w)
            | Failure::StopNeverDetected(w) => w,
            Failure::TransmitAborted { source, .. } => source,
        }
    }
}

/// **One `DesignWare` I2C controller**, over registers the caller owns, with every wait bounded by
/// `bound` register reads.
///
/// Name: provisional.
#[derive(Debug)]
pub struct Controller<R: Registers> {
    registers: R,
    bound: u32,
}

impl<R: Registers> Controller<R> {
    /// Wrap `registers`. Writes nothing. `bound` is how many reads each wait makes before it gives
    /// up; a million is far more than a 100 kHz transfer of a few bytes needs.
    ///
    /// Name: provisional.
    pub const fn new(registers: R, bound: u32) -> Self {
        Self { registers, bound }
    }

    /// The register file, back, for a test that inspects what was written.
    ///
    /// Name: provisional.
    pub fn into_registers(self) -> R {
        self.registers
    }

    /// [`COMPONENT_TYPE`], so a wrong page says so before anything is written.
    ///
    /// Name: provisional.
    pub fn component_type(&mut self) -> u32 {
        self.registers.read(COMPONENT_TYPE)
    }

    /// Wait, at most `bound` reads, until `done` holds of the word at `offset`; the last word read
    /// on failure.
    fn wait(&mut self, offset: u32, done: impl Fn(u32) -> bool) -> Result<(), u32> {
        let mut last = 0;
        for _ in 0..self.bound {
            last = self.registers.read(offset);
            if done(last) {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(last)
    }

    fn set_enable(&mut self, on: bool) -> Result<(), Failure> {
        let want = if on { ENABLE_BIT } else { 0 };
        self.registers.write(ENABLE, want);
        self.wait(ENABLE_STATUS, |w| w & ENABLE_BIT == want)
            .map_err(Failure::EnableStuck)
    }

    fn push(&mut self, command: u32) -> Result<(), Failure> {
        self.wait(STATUS, |w| w & STATUS_TRANSMIT_NOT_FULL != 0)
            .map_err(Failure::TransmitterStuck)?;
        self.registers.write(DATA_COMMAND, command);
        Ok(())
    }

    /// **Write `write`, then read `read` back, from the 7-bit `target`**, one transfer at
    /// `timing`; the [`Failure`] if it did not end well.
    ///
    /// The steps: check the identity, disable, program the timing and the target, enable, wait
    /// for a free bus, queue the bytes and then one [`READ_COMMAND`] per byte to read, with
    /// [`STOP_COMMAND`] on the last command of all, wait for the stop, disable.
    ///
    /// Name: provisional.
    pub fn write_read(
        &mut self,
        timing: &Timing,
        target: u8,
        write: &[u8],
        read: &mut [u8],
    ) -> Result<(), Failure> {
        let identity = self.component_type();
        if identity != COMPONENT_TYPE_DESIGNWARE {
            return Err(Failure::NotADesignWare(identity));
        }
        self.set_enable(false)?;
        self.registers.write(CONTROL, timing.control);
        self.registers.write(RECEIVE_THRESHOLD, 0);
        self.registers.write(TRANSMIT_THRESHOLD, 0);
        self.registers
            .write(STANDARD_SPEED_CLOCK_HIGH_COUNT, timing.high_count);
        self.registers
            .write(STANDARD_SPEED_CLOCK_LOW_COUNT, timing.low_count);
        self.registers.write(DATA_HOLD, timing.data_hold);
        self.registers.write(TARGET, u32::from(target & 0x7f));
        self.set_enable(true)?;
        self.wait(STATUS, |w| {
            w & STATUS_MASTER_ACTIVITY == 0 && w & STATUS_TRANSMIT_EMPTY != 0
        })
        .map_err(Failure::BusBusy)?;

        let last_write = write.len().saturating_sub(1);
        for (n, byte) in write.iter().enumerate() {
            let stop = if read.is_empty() && n == last_write {
                STOP_COMMAND
            } else {
                0
            };
            self.push(u32::from(*byte) | stop)?;
        }
        let reads = read.len();
        for (n, byte) in read.iter_mut().enumerate() {
            let stop = if n + 1 == reads { STOP_COMMAND } else { 0 };
            self.push(READ_COMMAND | stop)?;
            self.wait(STATUS, |w| w & STATUS_RECEIVE_NOT_EMPTY != 0)
                .map_err(Failure::ReceiverStuck)?;
            *byte = self.registers.read(DATA_COMMAND) as u8;
        }

        let mut raw = 0;
        for _ in 0..self.bound {
            raw = self.registers.read(RAW_INTERRUPT_STATUS);
            if raw & INTERRUPT_TRANSMIT_ABORT != 0 {
                let source = self.registers.read(TRANSMIT_ABORT_SOURCE);
                let _ = self.registers.read(CLEAR_TRANSMIT_ABORT);
                let _ = self.set_enable(false);
                return Err(Failure::TransmitAborted { source, raw });
            }
            if raw & INTERRUPT_STOP_DETECTED != 0 {
                let _ = self.registers.read(CLEAR_STOP_DETECTED);
                return self.set_enable(false);
            }
            core::hint::spin_loop();
        }
        let _ = self.set_enable(false);
        Err(Failure::StopNeverDetected(raw))
    }

    /// **Read the target's one-byte register `register`**, a write of its number then a read.
    ///
    /// Name: provisional.
    pub fn read_register(
        &mut self,
        timing: &Timing,
        target: u8,
        register: u8,
    ) -> Result<u8, Failure> {
        let mut value = [0u8; 1];
        self.write_read(timing, target, &[register], &mut value)?;
        Ok(value[0])
    }

    /// **Write `value` to the target's one-byte register `register`**, in one transfer.
    ///
    /// Name: provisional.
    pub fn write_register(
        &mut self,
        timing: &Timing,
        target: u8,
        register: u8,
        value: u8,
    ) -> Result<(), Failure> {
        self.write_read(timing, target, &[register, value], &mut [])
    }
}

/// **`value` with bit `bit` set and every other bit as found**, the write a read-modify-write of
/// one register makes.
///
/// Name: provisional.
#[must_use]
pub const fn with_bit(value: u8, bit: u8) -> u8 {
    value | (1 << (bit & 7))
}
