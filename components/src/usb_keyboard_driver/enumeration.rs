//! A new device, from its address to the keyboard's interrupt endpoint, and the bus speed names two
//! crates spell differently.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/1060-xhci-bench-probe.

use super::*;

impl Host {
    pub(super) fn input_context(&self, index: u8, words: [u32; 8]) {
        let at = direct_memory_access::INPUT_CONTEXT * PAGE_BYTES
            + context::input_offset(index, self.capabilities.context_size_bytes());
        for (i, w) in words.iter().enumerate() {
            mapped(&DMA).write_volatile::<u32>(at + 4 * i as u64, *w);
        }
    }

    /// Point slot `slot`'s entry in the device context base address array at `address`, or at
    /// nothing with 0.
    pub(super) fn set_device_context(&self, slot: SlotId, address: u64) {
        mapped(&DMA).write_volatile::<u64>(
            direct_memory_access::DEVICE_CONTEXT_ARRAY * PAGE_BYTES + 8 * u64::from(slot.get()),
            address,
        );
    }

    /// **Bring one connected root port's device up**, and the hubs and devices below it if it is
    /// a hub, or say why not.
    pub(super) fn attach(&mut self, port_number: PortNumber) -> Result<usize, Fail> {
        let Some(portsc) = self.capabilities.port_status_and_control(port_number) else {
            // No such port, so its status reads as all zeros: not enabled.
            return Err((BringUpStep::PortNotEnabled, 0));
        };
        let sc = self.reg(portsc);
        // Acknowledge every change pending, so a stale connect change does not bring us back.
        self.set_reg(portsc, port::write_value(sc, sc & port::CHANGES));
        if sc & port::ENABLED == 0 {
            self.set_reg(portsc, port::write_value(sc, port::RESET));
            let end = deadline(port::RESET_TIMEOUT_MILLISECONDS);
            while self.reg(portsc) & port::RESET_CHANGE == 0 {
                if past(end) {
                    return Err((BringUpStep::PortResetTimeout, u32::from(port_number.get())));
                }
                core::hint::spin_loop();
            }
            let sc = self.reg(portsc);
            self.set_reg(portsc, port::write_value(sc, port::RESET_CHANGE));
            if sc & port::ENABLED == 0 {
                return Err((BringUpStep::PortNotEnabled, sc));
            }
            #[cfg(feature = "xhci_port_probe")]
            self.probe_connect(port_number, 2);
        }
        let Some(speed) = port::speed_of(self.reg(portsc)) else {
            return Err((BringUpStep::UnknownSpeed, 0));
        };
        let d = self.enumerate(None, port_number.get(), speed)?;
        self.walk(d);
        Ok(d)
    }

    /// **Give a device that answers at address 0 a slot, a device page and an address**, read its
    /// descriptors, and configure it as the keyboard or as a hub. The device's index in
    /// [`Host::devices`], or why it was refused, with its slot given back.
    pub(super) fn enumerate(
        &mut self,
        parent: Option<usize>,
        port: u8,
        speed: PortSpeed,
    ) -> Result<usize, Fail> {
        let Some(d) = self.devices.iter().position(Option::is_none) else {
            return Err((BringUpStep::NoRoomForDevice, 0));
        };
        let control0 = context::endpoint_index(0);
        let slot_context = match parent {
            None => {
                let Some(n) = PortNumber::new(port) else {
                    return Err((BringUpStep::PortNotEnabled, 0));
                };
                SlotContext::on_root_port(speed, n, control0)
            }
            Some(h) => {
                let Some(hub) = self.devices[h] else {
                    return Err((BringUpStep::NoRoomForDevice, 0));
                };
                // `None` past the fifth hub: a route has five tiers.
                hub.context
                    .behind_hub(hub.slot, port, speed, control0)
                    .ok_or((BringUpStep::NoRoomForDevice, hub.context.route.get()))?
            }
        };
        let Some(packet0) = port::default_control_packet(speed) else {
            return Err((BringUpStep::UnknownSpeed, u32::from(speed.get())));
        };
        // The controller names the slot it chose; a success that names none is a failure.
        let Some(slot) = self.command(TransferRequestBlock::enable_slot())? else {
            return Err((BringUpStep::CommandFailed, 0));
        };
        // A fresh page: a stale TRB carrying the new lap's cycle bit would be run by the
        // controller as if it had just been written.
        zero_page(direct_memory_access::DEVICE_PAGES + d as u64);
        self.devices[d] = Some(Device {
            slot,
            control: ProducerRing::new(
                self.dma_phys + device_base(d) + direct_memory_access::CONTROL_RING_OFFSET_BYTES,
                direct_memory_access::CONTROL_RING_ENTRIES,
            ),
            context: slot_context,
            parent,
            port,
            role: Role::Enumerating,
        });
        match self.configure(d, packet0) {
            Ok(()) => Ok(d),
            Err(f) => {
                self.release(d);
                Err(f)
            }
        }
    }

    /// **Address device `d` and read its descriptors**, then configure it as the keyboard or as a
    /// hub.
    pub(super) fn configure(&mut self, d: usize, packet0: u16) -> Result<(), Fail> {
        let Some(device) = self.devices[d] else {
            return Err((BringUpStep::NoRoomForDevice, 0));
        };
        let slot = device.slot;
        let speed = device.context.speed;
        self.set_device_context(
            slot,
            self.dma_phys + device_base(d) + direct_memory_access::DEVICE_CONTEXT_OFFSET_BYTES,
        );

        // Address Device: the slot context and endpoint 0.
        zero_page(direct_memory_access::INPUT_CONTEXT);
        self.input_context(0, context::input_control(0b11, 0));
        self.input_context(1, device.context.double_words());
        self.input_context(
            2,
            context::control_endpoint(packet0, device.control.dequeue_pointer()),
        );
        self.command(TransferRequestBlock::address_device(
            self.phys(direct_memory_access::INPUT_CONTEXT),
            slot,
        ))?;

        // The first eight bytes say endpoint 0's real packet size.
        let n = self.transfer(d, SetupPacket::get_descriptor(descriptor::DEVICE, 0, 8))?;
        if n < 8 {
            return Err((BringUpStep::BadDeviceDescriptor, n as u32));
        }
        let b0 = control_buffer().read_volatile::<u8>(7);
        let Some(bus) = bus_speed(speed) else {
            return Err((BringUpStep::BadControlPacket, b0.into()));
        };
        let Some(packet) = descriptor::control_maximum_packet_size_bytes(b0, bus) else {
            return Err((BringUpStep::BadControlPacket, b0.into()));
        };
        if packet != packet0 {
            let pointer = self.devices[d].map_or(0, |x| x.control.dequeue_pointer());
            zero_page(direct_memory_access::INPUT_CONTEXT);
            self.input_context(0, context::input_control(0b10, 0));
            self.input_context(2, context::control_endpoint(packet, pointer));
            self.command(TransferRequestBlock::evaluate_context(
                self.phys(direct_memory_access::INPUT_CONTEXT),
                slot,
            ))?;
        }

        let n = self.transfer(
            d,
            SetupPacket::get_descriptor(
                descriptor::DEVICE,
                0,
                descriptor::DEVICE_DESCRIPTOR_BYTES as u16,
            ),
        )?;
        // SAFETY: the controller finished writing the buffer before the status stage's completion,
        // which `transfer` waited for and fenced; nothing writes it until the next transfer.
        let device_descriptor =
            DeviceDescriptor::parse(&unsafe { control_buffer().as_slice() }[..n])
                .map_err(|_| (BringUpStep::BadDeviceDescriptor, n as u32))?;
        #[cfg(feature = "xhci_port_probe")]
        self.probe_control_stall(d);

        let n = self.transfer(
            d,
            SetupPacket::get_descriptor(
                descriptor::CONFIGURATION,
                0,
                descriptor::CONFIGURATION_HEADER_BYTES as u16,
            ),
        )?;
        // SAFETY: as above.
        let header = ConfigurationHeader::parse(&unsafe { control_buffer().as_slice() }[..n])
            .map_err(|r| (BringUpStep::NotABootKeyboard, descriptor_code(r)))?;
        let total = header.total_length_bytes().min(PAGE_BYTES as u16);
        let n = self.transfer(
            d,
            SetupPacket::get_descriptor(descriptor::CONFIGURATION, 0, total),
        )?;
        // SAFETY: as above.
        let configuration = &unsafe { control_buffer().as_slice() }[..n];
        let keyboard = find_boot_keyboard(configuration);
        let hub = find_hub(configuration);
        match (keyboard, hub) {
            (Ok(keyboard), _) if self.keyboard.is_none() => {
                self.configure_keyboard(d, keyboard, device_descriptor)
            }
            (_, Ok(hub)) => self.configure_hub(d, hub, bus),
            (Err(refusal), Err(HubError::NoHub)) => {
                Err((BringUpStep::NotABootKeyboard, boot_keyboard_code(refusal)))
            }
            (Err(_), Err(refusal)) => Err((BringUpStep::HubFailed, hub_code(refusal))),
            // A second keyboard while one is served.
            (Ok(_), Err(_)) => Err((BringUpStep::NotABootKeyboard, 0)),
        }
    }

    /// **Configure device `d` as the keyboard**: its configuration, boot protocol, and interrupt
    /// `IN` endpoint, with reports queued.
    pub(super) fn configure_keyboard(
        &mut self,
        d: usize,
        keyboard: BootKeyboard,
        device_descriptor: DeviceDescriptor,
    ) -> Result<(), Fail> {
        let Some(device) = self.devices[d] else {
            return Err((BringUpStep::NoRoomForDevice, 0));
        };
        let speed = device.context.speed;
        self.transfer(
            d,
            SetupPacket::set_configuration(keyboard.configuration_value()),
        )?;
        // Both tolerated when stalled: some keyboards refuse SET_PROTOCOL and report boot anyway,
        // and SET_IDLE is optional for a boot device (HID 1.11 section 7.2.4).
        let _ = self.transfer(d, set_boot_protocol(keyboard.interface()));
        let _ = self.transfer(d, set_idle_forever(keyboard.interface()));

        // Configure Endpoint: the interrupt IN endpoint, its ring, its interval.
        zero_page(direct_memory_access::INTERRUPT_RING);
        self.interrupt = ProducerRing::new(
            self.phys(direct_memory_access::INTERRUPT_RING),
            direct_memory_access::RING_ENTRIES,
        );
        #[cfg(feature = "xhci_port_probe")]
        self.probe_new_device();
        let dci = context::endpoint_index(keyboard.endpoint());
        let slot_context = SlotContext {
            entries: dci,
            ..device.context
        };
        zero_page(direct_memory_access::INPUT_CONTEXT);
        self.input_context(0, context::input_control(1 | 1 << dci.get(), 0));
        self.input_context(1, slot_context.double_words());
        self.input_context(
            dci.get() + 1,
            context::endpoint(
                context::EndpointType::InterruptIn,
                keyboard.maximum_packet_size_bytes(),
                extensible_host_controller_interface::interrupt_interval(
                    speed,
                    keyboard.interval(),
                ),
                self.interrupt.dequeue_pointer(),
                REPORT_BYTES as u16,
            ),
        );
        self.command(TransferRequestBlock::configure_endpoint(
            self.phys(direct_memory_access::INPUT_CONTEXT),
            device.slot,
        ))?;
        let Some(configured) = self.devices[d].as_mut() else {
            // It did not answer one of the requests above, and was given back.
            return Err((BringUpStep::TransferTimeout, 0));
        };
        configured.context = slot_context;
        configured.role = Role::Keyboard;

        let attached = Attached {
            device: d,
            slot: device.slot,
            dci,
            interface: keyboard.interface(),
        };
        self.keyboard = Some(attached);
        for i in 0..direct_memory_access::REPORTS_QUEUED {
            self.queue_report(
                attached,
                self.phys(direct_memory_access::REPORT_BUFFERS)
                    + u64::from(i) * direct_memory_access::REPORT_SLOT,
            );
        }
        // A new keyboard starts with nothing held. `last` and `keys` reset together: the release
        // events that would have cleared a held Shift or Control went to a keyboard that is gone,
        // and without this the next one types as if they were still down.
        self.last = BootReport::RELEASED;
        self.keys = Keyboard::new();
        self.repeat.stop();
        self.lights = KeyboardLights::new();
        self.lights_halted = false;
        self.found = Some((
            device_descriptor.vendor_id(),
            device_descriptor.product_id(),
            speed.get(),
        ));
        Ok(())
    }
}

/// **The bus speed `universal_serial_bus_host` checks endpoint 0's packet size against**, from an
/// xHCI port speed (xHCI 1.2 Table 7-13). Low and high speed are told apart by the default packet
/// size the controller crate gives each one. `None` for a speed it does not know.
pub(super) fn bus_speed(speed: PortSpeed) -> Option<descriptor::Speed> {
    if context::is_superspeed(speed) {
        return Some(descriptor::Speed::Super);
    }
    if speed == PortSpeed::FULL {
        return Some(descriptor::Speed::Full);
    }
    match port::default_control_packet(speed) {
        Some(8) => Some(descriptor::Speed::Low),
        Some(64) => Some(descriptor::Speed::High),
        _ => None,
    }
}

/// **The xHCI speed id of a device a hub port reports** (xHCI 1.2 Table 7-13's defaults). `None`
/// for USB 3 speeds, which a USB 2 hub never reports.
pub(super) fn port_speed(speed: descriptor::Speed) -> Option<PortSpeed> {
    match speed {
        descriptor::Speed::Full => Some(PortSpeed::FULL),
        descriptor::Speed::Low => Some(PortSpeed::LOW),
        descriptor::Speed::High => Some(PortSpeed::HIGH),
        _ => None,
    }
}
