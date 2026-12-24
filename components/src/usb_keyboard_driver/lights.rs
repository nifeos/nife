//! The keyboard's lights: a `SET_REPORT` placed on endpoint 0 and not waited for.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.

use components::usb_control_transfer::place_control_transfer;
use components::usb_keyboard_lights::LightsCompletion;
use memory_address_kinds::VirtualDeviceAddress;
use universal_serial_bus_host::boot_keyboard::{Lights, set_lights};

use super::*;

impl Host {
    /// **Tell the keyboard what its lights show**, if that changed, first resetting an endpoint 0
    /// that refused the last telling. Neither waits for the keyboard.
    pub(super) fn service_lights(&mut self) {
        let Some(k) = self.keyboard else { return };
        if self.lights_halted {
            self.lights_halted = false;
            let pointer = self.devices[k.device].map_or(0, |d| d.control.dequeue_pointer());
            if self
                .recover(k.slot, context::endpoint_index(0), pointer)
                .is_err()
            {
                self.lights.give_up();
            }
        }
        let wanted = Lights {
            caps_lock: self.keys.is_capitals_lock_on(),
            ..Lights::default()
        };
        if let Some(lights) = self.lights.next(wanted) {
            self.send_lights(k, lights);
        }
    }

    fn send_lights(&mut self, k: Attached, lights: Lights) {
        // Not the control buffer: a transfer to another device would overwrite it in flight.
        let buffer = direct_memory_access::REPORT_BUFFERS * PAGE_BYTES
            + direct_memory_access::LIGHTS_BUFFER_OFFSET_BYTES;
        for (i, b) in (0..).zip(lights.to_le_bytes()) {
            mapped(&DMA).write_volatile::<u8>(buffer + i, b);
        }
        let Some(device) = self.devices[k.device].as_mut() else {
            return;
        };
        let setup = set_lights(k.interface);
        match place_control_transfer(
            &mut device.control,
            setup,
            self.dma_phys + buffer,
            setup.length_bytes,
            |placement| {
                Host::put(
                    device_base(k.device) + direct_memory_access::CONTROL_RING_OFFSET_BYTES,
                    placement,
                );
            },
        ) {
            Some(placed) => {
                self.lights.placed(lights, placed.status_at);
                self.ring_doorbell(k.slot.get(), 1);
            }
            None => self.lights.give_up(),
        }
    }

    /// One completion on the served keyboard's endpoint 0, outside [`Host::transfer_on`].
    pub(super) fn lights_completed(&mut self, k: Attached, trb: u64, code: CompletionCode) {
        if let Some(device) = self.devices[k.device].as_mut() {
            let _ = device.control.complete(VirtualDeviceAddress::new(trb));
        }
        let failed = code != CompletionCode::SUCCESS && code != CompletionCode::SHORT_PACKET;
        if self.lights.completed(trb, failed) == LightsCompletion::Halted {
            self.lights_halted = true;
        }
    }
}
