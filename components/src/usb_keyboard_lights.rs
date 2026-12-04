//! **When to tell a keyboard what its lights show** (milestone 1213 (USB keyboard Caps Lock, LEDs
//! and key repeat)): `usb_keyboard_driver`'s decision, kept here so host tests drive it.
//!
//! The driver never waits for a lights transfer: one is in flight at a time, and the change that
//! happens meanwhile is sent when it ends. So a keyboard that never answers loses its lights and
//! nothing else, where a wait would stop the typing for the five seconds a control request may take.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.

use universal_serial_bus_host::boot_keyboard::Lights;

/// What one endpoint 0 completion means for the lights.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightsCompletion {
    /// No transfer is in flight, or this is an earlier stage of one.
    Unfinished,
    /// The transfer ended.
    Sent,
    /// The transfer failed, and the endpoint is halted until it is reset.
    Halted,
}

/// **One keyboard's lights**: what it was last told, and the transfer telling it.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyboardLights {
    /// What the last transfer said, whether or not the keyboard took it.
    told: Option<Lights>,
    /// The status stage of the transfer in flight.
    in_flight: Option<u64>,
    given_up: bool,
}

impl KeyboardLights {
    /// A keyboard just attached, told nothing, so the first [`KeyboardLights::next`] answers.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub const fn new() -> KeyboardLights {
        KeyboardLights {
            told: None,
            in_flight: None,
            given_up: false,
        }
    }

    /// What to send now so the keyboard shows `wanted`, or `None`: it was told that already, a
    /// transfer is in flight, or it was given up on.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub fn next(&self, wanted: Lights) -> Option<Lights> {
        if self.given_up || self.in_flight.is_some() || self.told == Some(wanted) {
            None
        } else {
            Some(wanted)
        }
    }

    /// A transfer saying `lights` was placed, its status stage at `status_at`.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub const fn placed(&mut self, lights: Lights, status_at: u64) {
        self.told = Some(lights);
        self.in_flight = Some(status_at);
    }

    /// Endpoint 0 completed the block at `at`, having `failed` or not. A failed transfer is not
    /// repeated until the lights next change, so a keyboard that refuses them is asked once a press.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub fn completed(&mut self, at: u64, failed: bool) -> LightsCompletion {
        match self.in_flight {
            Some(_) if failed => {
                self.in_flight = None;
                LightsCompletion::Halted
            }
            Some(status_at) if status_at == at => {
                self.in_flight = None;
                LightsCompletion::Sent
            }
            _ => LightsCompletion::Unfinished,
        }
    }

    /// The halted endpoint could not be reset, or the ring had no room: send nothing more until the
    /// keyboard is replugged.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub const fn give_up(&mut self) {
        self.given_up = true;
    }
}

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    use universal_serial_bus_host::boot_keyboard::Lights;

    use super::{KeyboardLights, LightsCompletion};

    const OFF: Lights = Lights {
        num_lock: false,
        caps_lock: false,
        scroll_lock: false,
        compose: false,
        kana: false,
    };
    const ON: Lights = Lights {
        caps_lock: true,
        ..OFF
    };

    /// A replugged keyboard with its lamp still lit is told it is off, which no change would do.
    #[test]
    fn a_keyboard_is_told_once_on_attach_and_once_for_each_change() {
        let mut k = KeyboardLights::new();
        assert_eq!(k.next(OFF), Some(OFF));
        k.placed(OFF, 0x20);
        assert_eq!(k.completed(0x10, false), LightsCompletion::Unfinished);
        assert_eq!(k.next(ON), None);
        assert_eq!(k.completed(0x20, false), LightsCompletion::Sent);
        assert_eq!(k.next(OFF), None);
        assert_eq!(k.next(ON), Some(ON));
    }

    /// Pressed twice while a transfer runs: the keyboard already has the answer. Once: it is told
    /// when the transfer ends.
    #[test]
    fn a_change_during_a_transfer_is_sent_after_it() {
        let mut k = KeyboardLights::new();
        k.placed(OFF, 0x20);
        assert_eq!(k.next(ON), None);
        let _ = k.completed(0x20, false);
        assert_eq!(k.next(OFF), None);
        assert_eq!(k.next(ON), Some(ON));
    }

    #[test]
    fn a_refused_transfer_is_tried_again_only_at_the_next_change() {
        let mut k = KeyboardLights::new();
        k.placed(OFF, 0x20);
        assert_eq!(k.completed(0x10, true), LightsCompletion::Halted);
        assert_eq!(k.next(OFF), None);
        assert_eq!(k.next(ON), Some(ON));
        k.give_up();
        assert_eq!(k.next(ON), None);
    }

    /// A completion with nothing in flight is not this module's, failed or not.
    #[test]
    fn a_stray_completion_changes_nothing() {
        let mut k = KeyboardLights::new();
        assert_eq!(k.completed(0x20, true), LightsCompletion::Unfinished);
        assert_eq!(k.next(OFF), Some(OFF));
    }
}
