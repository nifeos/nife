//! **When a held key types again** (milestone 1213 (USB keyboard Caps Lock, LEDs and key repeat)):
//! `usb_keyboard_driver`'s decision, kept here so host tests step its clock.
//!
//! Every doubt stops the repeat, because one that outlives its key types into a shell: the caller
//! calls [`KeyRepeat::stop`] for a report it could not read, and [`KeyRepeat::take_due`] answers once
//! however late it is asked, so a driver that was busy does not type what it missed.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.

/// How long a key is held before it types again: OpenBSD's `REP_DELAY1` in `wskbd.c`.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
pub const REPEAT_DELAY_NANOSECONDS: u64 = 400_000_000;

/// How long between one repeat and the next, 25 a second. Linux's default is 33 ms and OpenBSD's
/// 100 ms; a person at xenon is the judge.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
pub const REPEAT_INTERVAL_NANOSECONDS: u64 = 40_000_000;

/// **The one key that repeats, if any, and when it next does.** Times are nanoseconds on one clock.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyRepeat {
    held: Option<(u16, u64)>,
}

impl KeyRepeat {
    /// Nothing held.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub const fn new() -> KeyRepeat {
        KeyRepeat { held: None }
    }

    /// Key `code` went down at `now`. It replaces any key that was repeating; a key that types
    /// nothing (`types` is false: a modifier, a lock key) replaces it with none.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub const fn press(&mut self, code: u16, types: bool, now: u64) {
        self.held = if types {
            Some((code, now.saturating_add(REPEAT_DELAY_NANOSECONDS)))
        } else {
            None
        };
    }

    /// One key change, whatever the key. `code` is its evdev code, or `None` for a usage with no
    /// code (nothing to type, nothing to release). A press of such a key still ends the repeat,
    /// because another key went down; a release of it changes nothing.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by maintainer/keyboard-repeat-stop.
    pub fn change(&mut self, code: Option<u16>, pressed: bool, types: bool, now: u64) {
        match (code, pressed) {
            (Some(code), true) => self.press(code, types, now),
            (Some(code), false) => self.release(code),
            (None, true) => self.stop(),
            (None, false) => {}
        }
    }

    /// Key `code` went up.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub fn release(&mut self, code: u16) {
        if self.held.is_some_and(|(held, _)| held == code) {
            self.held = None;
        }
    }

    /// The keyboard left, or it is no longer known what is held.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub const fn stop(&mut self) {
        self.held = None;
    }

    /// When the next repeat is due, for a timer.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub fn due(&self) -> Option<u64> {
        self.held.map(|(_, due)| due)
    }

    /// The key to type again if its time has come at `now`, once: the next is an interval after
    /// `now`.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub fn take_due(&mut self, now: u64) -> Option<u16> {
        match self.held {
            Some((code, due)) if now >= due => {
                self.held = Some((code, now.saturating_add(REPEAT_INTERVAL_NANOSECONDS)));
                Some(code)
            }
            _ => None,
        }
    }
}

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    use super::{KeyRepeat, REPEAT_DELAY_NANOSECONDS, REPEAT_INTERVAL_NANOSECONDS};

    const A: u16 = 30;
    const B: u16 = 48;

    #[test]
    fn a_held_key_repeats_after_the_delay_then_at_the_interval_until_it_goes_up() {
        let mut r = KeyRepeat::new();
        r.press(A, true, 1000);
        let first = 1000 + REPEAT_DELAY_NANOSECONDS;
        assert_eq!(r.due(), Some(first));
        assert_eq!(r.take_due(first - 1), None);
        assert_eq!(r.take_due(first), Some(A));
        assert_eq!(r.take_due(first), None);
        assert_eq!(r.take_due(first + REPEAT_INTERVAL_NANOSECONDS), Some(A));
        r.release(A);
        assert_eq!((r.due(), r.take_due(u64::MAX)), (None, None));
    }

    /// A driver away for ten seconds types one byte, not the 250 the interval would have made.
    #[test]
    fn a_late_look_types_once() {
        let mut r = KeyRepeat::new();
        r.press(A, true, 0);
        let late = 10_000_000_000;
        assert_eq!(r.take_due(late), Some(A));
        assert_eq!(r.take_due(late), None);
        assert_eq!(r.due(), Some(late + REPEAT_INTERVAL_NANOSECONDS));
    }

    #[test]
    fn the_last_key_down_is_the_one_that_repeats() {
        let mut r = KeyRepeat::new();
        r.press(A, true, 0);
        r.press(B, true, 7);
        assert_eq!(r.due(), Some(7 + REPEAT_DELAY_NANOSECONDS));
        // The key it replaced going up does not stop it, and its own does.
        r.release(A);
        assert_eq!(r.take_due(7 + REPEAT_DELAY_NANOSECONDS), Some(B));
        r.release(B);
        assert_eq!(r.due(), None);
    }

    #[test]
    fn a_key_that_types_nothing_stops_the_repeat_and_starts_none() {
        let mut r = KeyRepeat::new();
        r.press(A, true, 0);
        r.press(58, false, 1);
        assert_eq!((r.due(), r.take_due(u64::MAX)), (None, None));
    }

    #[test]
    fn a_press_of_a_key_with_no_code_ends_the_repeat_and_its_release_does_not() {
        let mut r = KeyRepeat::new();
        r.change(Some(A), true, true, 0);
        r.change(None, false, false, 1);
        assert_eq!(r.due(), Some(REPEAT_DELAY_NANOSECONDS));
        r.change(None, true, false, 2);
        assert_eq!((r.due(), r.take_due(u64::MAX)), (None, None));
    }

    #[test]
    fn stopping_forgets_the_key() {
        let mut r = KeyRepeat::new();
        r.press(A, true, 0);
        r.stop();
        assert_eq!((r.due(), r.take_due(u64::MAX)), (None, None));
    }
}
