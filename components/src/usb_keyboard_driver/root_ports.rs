//! The controller brought up, and its root ports powered, debounced, scanned and served.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/1060-xhci-bench-probe.

use memory_address_kinds::VirtualDeviceAddress;

use super::*;

impl Host {
    /// **Halt, reset, lay out, run.** The controller is the driver's from here; the kernel only
    /// found it, took it from the firmware and confined it.
    pub(super) fn bring_up(h: Handoff) -> Result<Host, Fail> {
        let capabilities = Capabilities::decode(
            mapped(&REGS)
                .read_volatile::<u32>(registers::CAPABILITY_REGISTERS_LENGTH_BYTES_REGISTER),
            mapped(&REGS).read_volatile::<u32>(registers::STRUCTURAL_PARAMETERS_1_REGISTER),
            mapped(&REGS).read_volatile::<u32>(registers::STRUCTURAL_PARAMETERS_2_REGISTER),
            mapped(&REGS).read_volatile::<u32>(registers::CAPABILITY_PARAMETERS_1_REGISTER),
            mapped(&REGS).read_volatile::<u32>(registers::DOORBELL_OFFSET_REGISTER),
            mapped(&REGS).read_volatile::<u32>(registers::RUNTIME_REGISTER_SPACE_OFFSET_REGISTER),
        );
        let phys = |page: u64| h.data_plane_physical_address + page * PAGE_BYTES;
        let host = Host {
            capabilities,
            dma_phys: h.data_plane_physical_address,
            commands: ProducerRing::new(
                VirtualDeviceAddress::new(phys(direct_memory_access::COMMAND_RING)),
                direct_memory_access::RING_ENTRIES,
            ),
            events: EventRing::new(
                VirtualDeviceAddress::new(phys(direct_memory_access::EVENT_RING)),
                direct_memory_access::RING_ENTRIES,
            ),
            interrupt: ProducerRing::new(
                VirtualDeviceAddress::new(phys(direct_memory_access::INTERRUPT_RING)),
                direct_memory_access::RING_ENTRIES,
            ),
            ports_changed: false,
            devices: [None; DEVICES],
            statuses: [None; DEVICES],
            keyboard: None,
            reports: [None; direct_memory_access::REPORTS_QUEUED as usize],
            found: None,
            refused: 0,
            last: BootReport::RELEASED,
            keys: Keyboard::new(),
            repeat: KeyRepeat::new(),
            lights: KeyboardLights::new(),
            lights_halted: false,
            #[cfg(feature = "xhci_port_probe")]
            probe: probe::Counts::new(),
        };
        host.halt_and_reset(h.direct_memory_access_pages)?;
        host.lay_out();
        host.run()?;
        host.power_ports();
        Ok(host)
    }

    /// Halt the controller (the firmware may have left it running), reset it, and check it can
    /// use this driver's pages and that `dma_pages` holds everything it will lay out.
    pub(super) fn halt_and_reset(&self, dma_pages: u32) -> Result<(), Fail> {
        let usbcmd = self.op(registers::USB_COMMAND_REGISTER);
        let usbsts = self.op(registers::USB_STATUS_REGISTER);

        // Halt (the firmware may have left it running), then reset.
        self.set_reg(usbcmd, self.reg(usbcmd) & !registers::COMMAND_RUN);
        let end = deadline(HALT_TIMEOUT_MILLISECONDS);
        while self.reg(usbsts) & registers::STATUS_HALTED == 0 {
            if past(end) {
                return Err((BringUpStep::HaltTimeout, self.reg(usbsts)));
            }
            core::hint::spin_loop();
        }
        self.set_reg(usbcmd, registers::COMMAND_RESET);
        let end = deadline(CONTROLLER_RESET_TIMEOUT_MILLISECONDS);
        while self.reg(usbcmd) & registers::COMMAND_RESET != 0
            || self.reg(usbsts) & registers::STATUS_NOT_READY != 0
        {
            if past(end) {
                return Err((BringUpStep::ResetTimeout, self.reg(usbsts)));
            }
            core::hint::spin_loop();
        }
        if self.reg(self.op(registers::SUPPORTED_PAGE_SIZE_ORDER_REGISTER)) & 1 == 0 {
            return Err((
                BringUpStep::NoFourKibibytePages,
                self.reg(self.op(registers::SUPPORTED_PAGE_SIZE_ORDER_REGISTER)),
            ));
        }
        if u64::from(dma_pages)
            < driver_process_contract::extensible_host_controller_interface::region_pages(
                self.capabilities.scratchpads(),
            )
        {
            return Err((
                BringUpStep::RegionTooSmall,
                self.capabilities.scratchpads().into(),
            ));
        }
        Ok(())
    }

    /// Lay out the slot array, the command ring and the event ring, and enable interrupter 0.
    pub(super) fn lay_out(&self) {
        let phys = |page: u64| self.dma_phys + page * PAGE_BYTES;
        // A slot for each device page: the keyboard and the hubs above it.
        let slots = self
            .capabilities
            .maximum_slots()
            .min(direct_memory_access::MAXIMUM_DEVICES);
        let config = self.op(registers::CONFIGURATION_REGISTER);
        self.set_reg(config, (self.reg(config) & !0xff) | u32::from(slots));

        // The slot array, its entry 0 the scratchpad array when the controller wants one.
        if self.capabilities.scratchpads() > 0 {
            for i in 0..u64::from(self.capabilities.scratchpads()) {
                mapped(&DMA).write_volatile::<u64>(
                    direct_memory_access::SCRATCHPAD_ARRAY * PAGE_BYTES + 8 * i,
                    phys(
                        driver_process_contract::extensible_host_controller_interface::WORK_PAGES
                            + i,
                    ),
                );
            }
            mapped(&DMA).write_volatile::<u64>(
                direct_memory_access::DEVICE_CONTEXT_ARRAY * PAGE_BYTES,
                phys(direct_memory_access::SCRATCHPAD_ARRAY),
            );
        }
        barrier();
        self.set_reg64(
            self.op(registers::DEVICE_CONTEXT_BASE_PHYSICAL_ADDRESS_ARRAY_POINTER_REGISTER),
            phys(direct_memory_access::DEVICE_CONTEXT_ARRAY),
        );
        self.set_reg64(
            self.op(registers::COMMAND_RING_CONTROL_REGISTER),
            self.commands.dequeue_pointer(),
        );

        // The event ring: its one segment table entry, then interrupter 0, base last.
        let entry = self.events.segment_table_entry();
        for (i, w) in entry.iter().enumerate() {
            mapped(&DMA).write_volatile::<u32>(
                direct_memory_access::EVENT_SEGMENT_TABLE * PAGE_BYTES + 4 * i as u64,
                *w,
            );
        }
        barrier();
        self.set_reg(
            self.capabilities
                .interrupter(registers::EVENT_RING_SEGMENT_TABLE_SIZE_ENTRIES_REGISTER),
            1,
        );
        self.set_reg64(
            self.capabilities
                .interrupter(registers::EVENT_RING_DEQUEUE_POINTER_REGISTER),
            self.events.dequeue_pointer().get(),
        );
        self.set_reg64(
            self.capabilities
                .interrupter(registers::EVENT_RING_SEGMENT_TABLE_BASE_PHYSICAL_ADDRESS_REGISTER),
            phys(direct_memory_access::EVENT_SEGMENT_TABLE),
        );
        self.set_reg(
            self.capabilities
                .interrupter(registers::INTERRUPTER_MANAGEMENT_REGISTER),
            registers::INTERRUPTER_MANAGEMENT_ENABLE | registers::INTERRUPTER_MANAGEMENT_PENDING,
        );
    }

    /// Set the controller running with interrupts on, and wait for it to leave the halted state.
    pub(super) fn run(&self) -> Result<(), Fail> {
        let usbcmd = self.op(registers::USB_COMMAND_REGISTER);
        let usbsts = self.op(registers::USB_STATUS_REGISTER);
        self.set_reg(
            usbcmd,
            registers::COMMAND_RUN | registers::COMMAND_INTERRUPT_ENABLE,
        );
        let end = deadline(RUN_TIMEOUT_MILLISECONDS);
        while self.reg(usbsts) & registers::STATUS_HALTED != 0 {
            if past(end) {
                return Err((BringUpStep::RunTimeout, self.reg(usbsts)));
            }
            core::hint::spin_loop();
        }
        Ok(())
    }

    /// Power every port that is not powered (only on a controller with port power control), and
    /// then wait [`port::POWER_ON_WAIT_MILLISECONDS`] before anything changes a port's state.
    pub(super) fn power_ports(&self) {
        let mut powered = false;
        for n in ports(self.capabilities.maximum_ports()) {
            let Some(at) = self.capabilities.port_status_and_control(n) else {
                continue;
            };
            let sc = self.reg(at);
            if sc & port::POWER == 0 {
                self.set_reg(at, port::write_value(sc, port::POWER));
                powered = true;
            }
        }
        if powered {
            sleep_milliseconds(port::POWER_ON_WAIT_MILLISECONDS);
        }
    }

    /// **Wait until every root port's connection has held still** ([`port::PortDebounce`]), so the
    /// boot-time scan reads what is plugged in rather than what the controller has re-detected
    /// so far. `false` when the ports were still changing at the timeout. Nothing here is the
    /// answer: a device that arrives later is attached from its connect change, in
    /// [`Host::service_ports`].
    pub(super) fn settle_ports(&self) -> bool {
        let settled = self.hold_still(&|h: &Host| h.connections());
        #[cfg(feature = "xhci_port_probe")]
        self.probe_debounced(0);
        settled
    }

    /// **Debounce one port** whose connect change just arrived, as USB 2.0 section 7.1.7.3
    /// (TATTDB) asks of the system before it resets a new device. OpenBSD's `uhub_port_connect`
    /// sleeps a fixed `USB_PORT_POWERUP_DELAY` there instead. `true` when the connection held for
    /// [`port::DEBOUNCE_STABLE_MILLISECONDS`] and the port is still connected. A bouncing plug is
    /// reset once it stops bouncing, not mid-bounce.
    pub(super) fn debounce(&self, n: PortNumber) -> bool {
        let only = |h: &Host| {
            let mut bits = [0u32; 8];
            if h.port_status(n) & port::CONNECTED != 0 {
                bits[usize::from(n.get() / 32)] = 1 << (n.get() % 32);
            }
            bits
        };
        let held = self.hold_still(&only);
        #[cfg(feature = "xhci_port_probe")]
        self.probe_debounced(n.get());
        held && self.port_status(n) & port::CONNECTED != 0
    }

    /// Read `read` every [`port::DEBOUNCE_STEP_MILLISECONDS`] until [`port::PortDebounce`] says it held still
    /// (`true`) or gave up (`false`).
    pub(super) fn hold_still(&self, read: &dyn Fn(&Host) -> port::Connections) -> bool {
        let began = monotonic_nanoseconds() / NANOSECONDS_PER_MILLISECOND;
        let first = read(self);
        let mut settle = port::PortDebounce::new(began, first);
        #[cfg(feature = "xhci_port_probe")]
        let (mut previous, mut bounces, mut samples) = (first, 0u16, 0u16);
        loop {
            sleep_milliseconds(port::DEBOUNCE_STEP_MILLISECONDS);
            let now = monotonic_nanoseconds() / NANOSECONDS_PER_MILLISECOND;
            let seen = read(self);
            #[cfg(feature = "xhci_port_probe")]
            {
                samples = samples.saturating_add(1);
                bounces = bounces.saturating_add(u16::from(seen != previous));
                previous = seen;
            }
            let held = match settle.sample(now, seen) {
                port::DebounceVerdict::Pending => continue,
                port::DebounceVerdict::Settled => true,
                port::DebounceVerdict::TimedOut => false,
                // A verdict this driver does not know is a reason to stop waiting.
                _ => false,
            };
            #[cfg(feature = "xhci_port_probe")]
            self.probe_hold_still(held, bounces, samples, now - began);
            return held;
        }
    }

    /// Port `n`'s status and control register, or 0 for a port the controller does not have (so it
    /// reads as not connected and with no change pending).
    pub(super) fn port_status(&self, n: PortNumber) -> u32 {
        self.capabilities
            .port_status_and_control(n)
            .map_or(0, |at| self.reg(at))
    }

    /// Every root port's `CCS`, one bit per port.
    pub(super) fn connections(&self) -> port::Connections {
        let mut bits = [0u32; 8];
        for n in ports(self.capabilities.maximum_ports()) {
            if self.port_status(n) & port::CONNECTED != 0 {
                bits[usize::from(n.get() / 32)] |= 1 << (n.get() % 32);
            }
        }
        bits
    }

    /// **Try every connected root port, and the hubs below it, until a keyboard is served.** How
    /// many root ports are connected; the last refusal is in [`Host::refused`].
    pub(super) fn scan(&mut self) -> u8 {
        let mut connected = 0;
        for n in ports(self.capabilities.maximum_ports()) {
            if self.port_status(n) & port::CONNECTED == 0 {
                continue;
            }
            connected += 1;
            #[cfg(feature = "xhci_port_probe")]
            self.probe_connect(n, 0);
            if self.keyboard.is_some() {
                continue;
            }
            if let Err((step, detail)) = self.attach(n) {
                self.refused = report::failure_report(step, n.get(), detail);
            }
        }
        connected
    }

    /// **A root port changed**: give back the slots of every device that left with it, and look
    /// at a port that gained a device when no keyboard is being served.
    pub(super) fn service_ports(&mut self) {
        for n in ports(self.capabilities.maximum_ports()) {
            let Some(at) = self.capabilities.port_status_and_control(n) else {
                continue;
            };
            let sc = self.reg(at);
            let changed = sc & port::CHANGES;
            if changed == 0 {
                continue;
            }
            self.set_reg(at, port::write_value(sc, changed));
            if sc & port::CONNECTED == 0 {
                self.tear_down_below(None, n.get());
                continue;
            }
            if changed & port::CONNECT_CHANGE != 0 {
                #[cfg(feature = "xhci_port_probe")]
                self.probe_connect(n, 1);
                // A connect change on a port that still holds devices is a replug.
                self.tear_down_below(None, n.get());
                if self.keyboard.is_none() && self.debounce(n) {
                    let _ = self.attach(n);
                }
            }
        }
    }
}
