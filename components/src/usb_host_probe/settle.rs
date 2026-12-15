//! **The settle wait before a storage device's first class request**, parametric so the bench can
//! run the ladder of waits (0, 500, 1000, 2000 microseconds) without rebuilding the probe. The value comes
//! from the kernel command line token `usb_settle_microseconds=<microseconds>`, parsed here so the
//! bench can change it at boot time without a rebuild. The default with nothing set remains 1000
//! milliseconds.
//! Linux's `usb_storage` waits `delay_use`, one second by default, before its first class request,
//! and a drive that times out on `GET_MAX_LUN` sent at once is what
//! `partsfoundry/universal_serial_bus_host#80` tests.
//!
//! The kernel parses the same token from its command line (the DTB path in `kernel/src/memory.rs`
//! and the PVH path in `kernel/src/arch/x86_64/machine.rs` both call its `record`, which mirrors
//! [`parse_cmdline`] because the kernel cannot depend on `components`) and passes the wait to the
//! prober in spawn word 2.
//!
//! Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder, after the wait it
//! names.

/// The default settle wait when the kernel command line does not name one: 1000 milliseconds, in microseconds.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
pub const DEFAULT_SETTLE_MICROSECONDS: u32 = 1_000 * 1_000;

/// The kernel command line token that names the settle wait in microseconds, e.g.
/// `usb_settle_microseconds=2000`.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
pub const TOKEN: &str = "usb_settle_microseconds=";

/// Parse the settle wait in microseconds from `cmdline`, or the default if the token is absent or
/// its value does not parse as a `u32` of ASCII digits.
///
/// The token may appear anywhere in the line. The value ends at the first non-digit. A value of `0`
/// is permitted and means no wait.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
#[must_use]
pub fn parse_cmdline(cmdline: &str) -> u32 {
    let Some(start) = cmdline.find(TOKEN) else {
        return DEFAULT_SETTLE_MICROSECONDS;
    };
    let rest = &cmdline[start + TOKEN.len()..];
    let mut value: u32 = 0;
    let mut any = false;
    for byte in rest.bytes() {
        let Some(digit) = char::from(byte).to_digit(10) else {
            break;
        };
        any = true;
        value = value.saturating_mul(10).saturating_add(digit);
    }
    if any {
        value
    } else {
        DEFAULT_SETTLE_MICROSECONDS
    }
}

/// The ladder of settle waits the bench runs (parts foundry issue 125): 0, 500, 1000, 2000 microseconds.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
pub const LADDER: [u32; 4] = [0, 500, 1000, 2000];

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    use super::{DEFAULT_SETTLE_MICROSECONDS, LADDER, parse_cmdline};

    #[test]
    fn nothing_set_means_the_default_thousand_milliseconds() {
        assert_eq!(parse_cmdline(""), DEFAULT_SETTLE_MICROSECONDS);
        assert_eq!(
            parse_cmdline("root=/dev/sda quiet"),
            DEFAULT_SETTLE_MICROSECONDS
        );
        assert_eq!(
            parse_cmdline("usb_settle_microseconds"),
            DEFAULT_SETTLE_MICROSECONDS
        );
        assert_eq!(
            parse_cmdline("usb_settle_microseconds="),
            DEFAULT_SETTLE_MICROSECONDS
        );
        assert_eq!(
            parse_cmdline("usb_settle_microseconds=abc"),
            DEFAULT_SETTLE_MICROSECONDS
        );
    }

    #[test]
    fn every_ladder_rung_parses_including_zero() {
        assert_eq!(parse_cmdline("usb_settle_microseconds=0"), 0);
        assert_eq!(parse_cmdline("usb_settle_microseconds=500"), 500);
        assert_eq!(parse_cmdline("usb_settle_microseconds=1000"), 1000);
        assert_eq!(parse_cmdline("usb_settle_microseconds=2000"), 2000);
    }

    #[test]
    fn the_token_may_stand_anywhere_in_the_line() {
        assert_eq!(parse_cmdline("quiet usb_settle_microseconds=500 ro"), 500);
        assert_eq!(parse_cmdline("usb_settle_microseconds=2000 quiet"), 2000);
        assert_eq!(parse_cmdline("root=x usb_settle_microseconds=0"), 0);
    }

    #[test]
    fn the_value_ends_at_the_first_non_digit() {
        assert_eq!(parse_cmdline("usb_settle_microseconds=750ms"), 750);
        assert_eq!(parse_cmdline("usb_settle_microseconds=42x"), 42);
    }

    #[test]
    fn the_ladder_is_what_the_issue_names() {
        assert_eq!(LADDER, [0, 500, 1000, 2000]);
    }
}
