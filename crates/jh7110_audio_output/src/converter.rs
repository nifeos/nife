//! **The PWMDAC**: the pulse-width-modulation digital-to-analog converter at `0x100b_0000` whose two
//! outputs, filtered on the board, are the headphone jack's left and right.
//!
//! It has two registers: a sample port and a control word. Each stereo frame is one 32-bit store
//! to the port, and the converter turns each sample into a pulse width over a period of
//! [`PERIOD_CLOCKS`] core clocks, divided again by the control word's divider. It raises no
//! interrupt; the DMA engine feeds it through handshake [`DIRECT_MEMORY_ACCESS_HANDSHAKE`]. The register meanings come
//! from Linux's `sound/soc/starfive/jh7110_pwmdac.c`, read for facts only; the clock, reset and
//! pin-mux facts come from the JH7110 technical reference manual, cited by table.
//!
//! Name: provisional. Considered: `pulse_width_modulation_converter` (longer, and the crate's name
//! already says which converter).

/// The block's base, `0x100b_0000`: the `PWMDAC` row of the manual's system memory map, which gives
/// it a 64 KiB window, and Linux's `jh7110.dtsi` agrees on the base.
///
/// Name: provisional.
pub const BASE_PHYSICAL_ADDRESS: u64 = 0x100b_0000;

/// The binding Linux's `jh7110.dtsi` gives the block.
///
/// Name: provisional.
pub const COMPATIBLE: &[u8] = b"starfive,jh7110-pwmdac";

/// **The sample port**, offset `0x00`, Linux's `JH7110_PWMDAC_WDATA`: one 32-bit store is one
/// stereo frame of two signed 16-bit samples.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_WDATA")]
pub const SAMPLE_PORT: usize = 0x00;

/// **The control word**, offset `0x04`, Linux's `JH7110_PWMDAC_CTRL`.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_CTRL")]
pub const CONTROL: usize = 0x04;

/// Bit 0 of [`CONTROL`]: the converter runs. Linux's `JH7110_PWMDAC_ENABLE`.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_ENABLE")]
pub const CONTROL_ENABLE: u32 = 1;

/// Bit 1 of [`CONTROL`]: a 10-bit pulse width rather than 8. Linux's `JH7110_PWMDAC_SHIFT`, which
/// its driver leaves clear.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_SHIFT")]
pub const CONTROL_TEN_BIT_WIDTH: u32 = 1 << 1;

/// The lowest bit of [`CONTROL`]'s two-bit duty-cycle position field, bits 3:2. Linux's
/// `JH7110_PWMDAC_DUTY_CYCLE_LOW`.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_DUTY_CYCLE_LOW")]
pub const CONTROL_DUTY_CYCLE_SHIFT: u32 = 2;

/// Where in its period a pulse sits: the values of [`CONTROL`] bits 3:2.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DutyCycle {
    /// The pulse starts the period. Linux's `PWMDAC_CYCLE_LEFT`.
    Left = 0,
    /// The pulse ends it. Linux's `PWMDAC_CYCLE_RIGHT`.
    Right = 1,
    /// The pulse is centered in it, which Linux's driver chooses. `PWMDAC_CYCLE_CENTER`.
    Center = 2,
}

/// The lowest bit of [`CONTROL`]'s nine-bit divider field, bits 12:4, which holds the divider
/// minus one. Linux's `JH7110_PWMDAC_CNT_N_LOW`.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_CNT_N_LOW")]
pub const CONTROL_DIVIDER_SHIFT: u32 = 4;

/// The largest divider bits 12:4 hold.
///
/// Name: provisional.
pub const MAXIMUM_DIVIDER: u32 = 1 << 9;

/// Bit 13 of [`CONTROL`]: data change. Linux's `JH7110_PWMDAC_DATA_CHANGE`, which its driver
/// leaves clear; what it does is a bench question.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_DATA_CHANGE")]
pub const CONTROL_DATA_CHANGE: u32 = 1 << 13;

/// Bit 14 of [`CONTROL`]: the converter inverts each sample's top bit, turning a signed sample
/// into the unsigned pulse width it needs, so a zero sample is half width, which is silence.
/// Linux's `JH7110_PWMDAC_DATA_MODE`, which its driver sets.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_DATA_MODE")]
pub const CONTROL_INVERT_MOST_SIGNIFICANT_BIT: u32 = 1 << 14;

/// The lowest bit of [`CONTROL`]'s three-bit left-shift field, bits 17:15. Linux's
/// `JH7110_PWMDAC_DATA_SHIFT_LOW`; this crate leaves it 0, as Linux's driver does.
///
/// Name: provisional.
#[doc(alias = "JH7110_PWMDAC_DATA_SHIFT_LOW")]
pub const CONTROL_LEFT_SHIFT_SHIFT: u32 = 15;

/// Core clocks per sample at a divider of 1: the rate is the core clock over this and over the
/// divider. Linux's driver computes its rates this way.
///
/// Name: provisional.
pub const PERIOD_CLOCKS: u64 = 256;

/// The DMA engine's request line for the converter, the `tx` entry of Linux's `jh7110.dtsi`
/// `dmas` property.
///
/// Name: provisional.
pub const DIRECT_MEMORY_ACCESS_HANDSHAKE: u32 = 22;

/// **The control word that runs the converter at `divider`**: enabled, 8-bit width, the pulse
/// centered, the divider, the top bit inverted, no shift. `None` for a divider of 0 or past
/// [`MAXIMUM_DIVIDER`].
///
/// Name: provisional.
#[must_use]
pub const fn control_word(divider: u32) -> Option<u32> {
    if divider == 0 || divider > MAXIMUM_DIVIDER {
        return None;
    }
    Some(
        CONTROL_ENABLE
            | (DutyCycle::Center as u32) << CONTROL_DUTY_CYCLE_SHIFT
            | (divider - 1) << CONTROL_DIVIDER_SHIFT
            | CONTROL_INVERT_MOST_SIGNIFICANT_BIT,
    )
}

/// **The sample rate `core_hertz` gives at `divider`**, rounded to the nearest hertz, which is
/// the rate the driver reports to its client. 0 for a divider of 0.
///
/// Name: provisional.
#[must_use]
pub const fn sample_rate_hertz(core_hertz: u64, divider: u32) -> u64 {
    if divider == 0 {
        return 0;
    }
    let clocks = PERIOD_CLOCKS * divider as u64;
    (core_hertz + clocks / 2) / clocks
}

/// **The divider whose rate is nearest `wanted_hertz`**, from 1 to [`MAXIMUM_DIVIDER`]; the lower
/// divider on a tie. This is the converter's half of fork 1's "the driver sets the nearest".
///
/// Name: provisional.
#[must_use]
pub const fn nearest_divider(core_hertz: u64, wanted_hertz: u64) -> u32 {
    let mut best = 1;
    let mut best_error = u64::MAX;
    let mut divider = 1;
    while divider <= MAXIMUM_DIVIDER {
        let rate = sample_rate_hertz(core_hertz, divider);
        let error = rate.abs_diff(wanted_hertz);
        if error < best_error {
            best = divider;
            best_error = error;
        }
        divider += 1;
    }
    best
}

/// **The core clock's rate**, from the rate of phase-locked loop (PLL) 2 and the two dividers between it and the
/// converter: `clk_audio_root` (system clock word `0x40`, the manual's table 2-66, divider 2 to 8)
/// and `clk_u0_pwmdac_core` (word `0x278`, table 2-208, divider 12 to 256). Each divider is the
/// word's bits 23:0. `None` for a divider of 0.
///
/// Name: provisional.
#[must_use]
pub const fn core_clock_hertz(
    phase_locked_loop_2_hertz: u64,
    audio_root_divider: u32,
    core_divider: u32,
) -> Option<u64> {
    if audio_root_divider == 0 || core_divider == 0 {
        return None;
    }
    Some(phase_locked_loop_2_hertz / audio_root_divider as u64 / core_divider as u64)
}

/// **One stereo frame as the port takes it**: `left` in bits 15:0 and `right` in 31:16, which is
/// how two interleaved signed 16-bit little-endian samples read as one little-endian word. Which
/// half the converter plays on the left is a bench question.
///
/// Name: provisional.
#[must_use]
pub const fn stereo_word(left: i16, right: i16) -> u32 {
    (left as u16 as u32) | (right as u16 as u32) << 16
}

/// The left output's pad, GPIO33, which the VisionFive 2 schematic routes to the jack.
///
/// Name: provisional.
pub const LEFT_PIN: u32 = 33;
/// The right output's pad, GPIO34.
///
/// Name: provisional.
pub const RIGHT_PIN: u32 = 34;
/// The output signal index of `u0_pwmdac_pwmdac_left_output`, the manual's GPIO output list
/// (table 2-41, which lists output signals as well as enables).
///
/// Name: provisional.
pub const LEFT_OUTPUT_SIGNAL: u32 = 28;
/// The output signal index of `u0_pwmdac_pwmdac_right_output`.
///
/// Name: provisional.
pub const RIGHT_OUTPUT_SIGNAL: u32 = 29;

/// The system pin mux's base, `0x1304_0000`, the `System IOMUX` row of the manual's memory map.
///
/// Name: provisional.
pub const PIN_MULTIPLEXER_BASE_PHYSICAL_ADDRESS: u64 = 0x1304_0000;

/// The first output-enable word, `FMUX 0`: each word holds four pads, one byte each, a six-bit
/// enable-signal index in the low bits of its byte. The manual's table 2-587 (`FMUX 8`, offset
/// `0x20`, GPIO32 to GPIO35) shows the layout. Index 0 drives the pad always, as the manual's
/// "Configuring for Output" example writes it.
///
/// Name: provisional.
#[doc(alias = "sys_iomux_gpo_doen_cfg")]
pub const PIN_OUTPUT_ENABLE: usize = 0x00;

/// The first output-select word, `FMUX 16`: four pads a word, one byte each, a seven-bit output
/// signal index in the low bits of its byte. The manual's table 2-603 (`FMUX 24`, offset `0x60`,
/// GPIO32 to GPIO35) shows the layout.
///
/// Name: provisional.
#[doc(alias = "sys_iomux_gpo_dout_cfg")]
pub const PIN_OUTPUT_SELECT: usize = 0x40;

/// One read-modify-write of a 32-bit pin-mux word: the word at `offset` keeps every bit outside
/// `mask` and takes `value` inside it. The other pads of the word belong to other devices.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldStore {
    /// Byte offset in the pin-mux window.
    pub offset: usize,
    /// The field's bits.
    pub mask: u32,
    /// The field's new value, already shifted into place.
    pub value: u32,
}

impl FieldStore {
    /// The word `old` with this store applied.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn apply(self, old: u32) -> u32 {
        (old & !self.mask) | (self.value & self.mask)
    }
}

/// The store that selects `signal` as `pin`'s output.
const fn select(pin: u32, signal: u32) -> FieldStore {
    let shift = (pin % 4) * 8;
    FieldStore {
        offset: PIN_OUTPUT_SELECT + 4 * (pin / 4) as usize,
        mask: 0x7f << shift,
        value: signal << shift,
    }
}

/// The store that drives `pin` always.
const fn drive(pin: u32) -> FieldStore {
    let shift = (pin % 4) * 8;
    FieldStore {
        offset: PIN_OUTPUT_ENABLE + 4 * (pin / 4) as usize,
        mask: 0x3f << shift,
        value: 0,
    }
}

/// **The four stores that route the converter to the jack**: each output's signal selected first,
/// then each pad driven, so a pad never drives the signal it held before.
///
/// Name: provisional.
#[must_use]
pub const fn pin_routing() -> [FieldStore; 4] {
    [
        select(LEFT_PIN, LEFT_OUTPUT_SIGNAL),
        select(RIGHT_PIN, RIGHT_OUTPUT_SIGNAL),
        drive(LEFT_PIN),
        drive(RIGHT_PIN),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PLL2's rate under Linux's only preset, 1,188 megahertz.
    const PHASE_LOCKED_LOOP_2_HERTZ: u64 = 1_188_000_000;

    #[test]
    fn control_word_sets_each_field() {
        let word = control_word(1).unwrap();
        assert_eq!(word & CONTROL_ENABLE, CONTROL_ENABLE);
        assert_eq!(word & CONTROL_TEN_BIT_WIDTH, 0);
        assert_eq!((word >> CONTROL_DUTY_CYCLE_SHIFT) & 0b11, 2);
        assert_eq!((word >> CONTROL_DIVIDER_SHIFT) & 0x1ff, 0);
        assert_eq!(word & CONTROL_DATA_CHANGE, 0);
        assert_ne!(word & CONTROL_INVERT_MOST_SIGNIFICANT_BIT, 0);
        assert_eq!((word >> CONTROL_LEFT_SHIFT_SHIFT) & 0b111, 0);
        assert_eq!(word, 0x4009);
        assert_eq!(
            (control_word(MAXIMUM_DIVIDER).unwrap() >> CONTROL_DIVIDER_SHIFT) & 0x1ff,
            0x1ff
        );
        assert_eq!(control_word(0), None);
        assert_eq!(control_word(MAXIMUM_DIVIDER + 1), None);
    }

    #[test]
    fn the_control_flags_are_distinct_single_bits() {
        let flags = [
            CONTROL_ENABLE,
            CONTROL_TEN_BIT_WIDTH,
            CONTROL_DATA_CHANGE,
            CONTROL_INVERT_MOST_SIGNIFICANT_BIT,
        ];
        assert!(flags.iter().all(|flag| flag.is_power_of_two()));
        assert_eq!(flags.iter().fold(0, |all, flag| all | flag).count_ones(), 4);
    }

    #[test]
    fn the_recorded_clocks_give_48_340_hertz() {
        // PLL2 at 1,188 megahertz, divided by 8 and 12, is 12.375 MHz; over 256 that is 48,339.84 Hz.
        let core = core_clock_hertz(PHASE_LOCKED_LOOP_2_HERTZ, 8, 12).unwrap();
        assert_eq!(core, 12_375_000);
        assert_eq!(nearest_divider(core, 48_000), 1);
        assert_eq!(sample_rate_hertz(core, 1), 48_340);
        // Within the 1 percent bound of 48 kHz that milestone 1172 (audio on radon: a tone out of
        // the 3.5 mm jack, then I2S) sets.
        assert!(sample_rate_hertz(core, 1).abs_diff(48_000) * 100 < 48_000);
    }

    #[test]
    fn the_divider_absorbs_a_faster_core_clock() {
        // The same PLL2 with the audio root left at its manual default of 2: four times the core
        // rate, so a divider of 4 gives the same sample rate.
        let core = core_clock_hertz(PHASE_LOCKED_LOOP_2_HERTZ, 2, 12).unwrap();
        assert_eq!(nearest_divider(core, 48_000), 4);
        assert_eq!(sample_rate_hertz(core, 4), 48_340);
    }

    #[test]
    fn nearest_divider_is_nearest() {
        for wanted in [8_000, 11_025, 22_050, 44_100, 48_000, 96_000, 192_000] {
            let core = 12_288_000;
            let chosen = nearest_divider(core, wanted);
            let error = sample_rate_hertz(core, chosen).abs_diff(wanted);
            for divider in 1..=MAXIMUM_DIVIDER {
                assert!(sample_rate_hertz(core, divider).abs_diff(wanted) >= error);
            }
        }
        assert_eq!(nearest_divider(12_288_000, 48_000), 1);
        // 36,255 Hz lies halfway between dividers 1 (48,340 Hz) and 2 (24,170 Hz): the lower wins.
        assert_eq!(nearest_divider(12_375_000, 36_255), 1);
        assert_eq!(sample_rate_hertz(12_288_000, 1), 48_000);
        assert_eq!(sample_rate_hertz(12_288_000, 0), 0);
        assert_eq!(core_clock_hertz(1, 0, 12), None);
    }

    #[test]
    fn stereo_word_puts_left_low() {
        assert_eq!(stereo_word(1, -1), 0xffff_0001);
        assert_eq!(stereo_word(0, 0), 0);
        assert_eq!(stereo_word(i16::MIN, i16::MAX), 0x7fff_8000);
    }

    #[test]
    fn pin_routing_touches_only_the_two_pads() {
        let [left, right, left_enable, right_enable] = pin_routing();
        // The manual's table 2-603: GPIO33 is bits 14:8 and GPIO34 bits 22:16 of FMUX 24 at 0x60.
        assert_eq!(
            (left.offset, left.mask, left.value),
            (0x60, 0x7f00, 28 << 8)
        );
        assert_eq!(
            (right.offset, right.mask, right.value),
            (0x60, 0x7f_0000, 29 << 16)
        );
        // Table 2-587: bits 13:8 and 21:16 of FMUX 8 at 0x20.
        assert_eq!((left_enable.offset, left_enable.mask), (0x20, 0x3f00));
        assert_eq!((right_enable.offset, right_enable.mask), (0x20, 0x3f_0000));
        // The manual's reset value of FMUX 24 keeps its GPIO35 byte.
        let word = right.apply(left.apply(0x0d00_0000));
        assert_eq!(word, 0x0d1d_1c00);
        assert_eq!(right_enable.apply(left_enable.apply(u32::MAX)), 0xffc0_c0ff);
    }
}
