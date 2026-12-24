//! Hubs: one configured, the ports below it walked, its status changes served, and what is below it
//! torn down when it goes.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/1060-xhci-bench-probe.

use memory_address_kinds::VirtualDeviceAddress;

use super::*;

impl Host {
    /// **Configure device `d` as a hub** (USB 2.0 section 11.12): its configuration and hub
    /// descriptor, then Configure Endpoint with the slot context's hub fields and the status
    /// change endpoint, one status read queued, and every port powered.
    pub(super) fn configure_hub(
        &mut self,
        d: usize,
        hub: universal_serial_bus_host::hub::Hub,
        bus: descriptor::Speed,
    ) -> Result<(), Fail> {
        let Some(device) = self.devices[d] else {
            return Err((BringUpStep::NoRoomForDevice, 0));
        };
        // A hub may not take the last free device page: that one is the keyboard's.
        if self.devices.iter().all(Option::is_some) {
            return Err((BringUpStep::NoRoomForDevice, 0));
        }
        let speed = device.context.speed;
        self.transfer(d, SetupPacket::set_configuration(hub.configuration_value()))?;
        let n = self.transfer(d, hub_descriptor_request(bus))?;
        // SAFETY: as in `configure`.
        let hub_descriptor =
            match parse_hub_descriptor(bus, &unsafe { control_buffer().as_slice() }[..n]) {
                Ok(descriptor) => descriptor,
                Err(refusal) => return Err((BringUpStep::HubFailed, hub_code(refusal))),
            };
        if let Some(request) = hub_depth_request(&hub_descriptor, device.context.route)
            .map_err(|route| (BringUpStep::NoRoomForDevice, route.get()))?
        {
            self.transfer(d, request)?;
        }

        let endpoint = context::endpoint_index(hub.endpoint());
        let slot_context = SlotContext {
            context_entries: endpoint,
            hub: Some(slot_context_hub(&hub_descriptor)),
            ..device.context
        };
        let status = ProducerRing::new(
            VirtualDeviceAddress::new(
                self.dma_phys + device_base(d) + direct_memory_access::STATUS_RING_OFFSET_BYTES,
            ),
            direct_memory_access::STATUS_RING_ENTRIES,
        );
        zero_page(direct_memory_access::INPUT_CONTEXT);
        self.input_context(0, context::input_control(1 | 1 << endpoint.get(), 0));
        self.input_context(1, slot_context.double_words());
        self.input_context(
            endpoint.get() + 1,
            hub_status_endpoint_context(&hub, &hub_descriptor, speed, status.dequeue_pointer()),
        );
        self.command(TransferRequestBlock::configure_endpoint(
            VirtualDeviceAddress::new(self.phys(direct_memory_access::INPUT_CONTEXT)),
            device.slot,
        ))?;
        if let Some(device) = self.devices[d].as_mut() {
            device.context = slot_context;
            device.role = Role::Hub(HubState {
                descriptor: hub_descriptor,
                endpoint,
                address: hub.endpoint(),
                status,
            });
        }
        self.queue_status(d);

        match &hub_descriptor {
            HubDescriptors::HighSpeed(descriptor) => {
                self.power_hub_ports(d, power_on_all_ports(descriptor))?;
            }
            HubDescriptors::SuperSpeed(descriptor) => {
                self.power_hub_ports(d, power_on_all_super_speed_ports(descriptor))?;
            }
        }
        sleep_milliseconds(u64::from(hub_power_good_milliseconds(&hub_descriptor)));
        Ok(())
    }

    /// Power every port of hub `d` from `setups`. A port whose power request is refused reads as
    /// unpowered and is refused in its turn; a hub that does not answer has been given back.
    fn power_hub_ports(
        &mut self,
        d: usize,
        setups: impl Iterator<Item = SetupPacket>,
    ) -> Result<(), Fail> {
        for setup in setups {
            match self.transfer(d, setup) {
                Err((BringUpStep::TransferFailed, _)) => {}
                answered => {
                    answered?;
                }
            }
        }
        Ok(())
    }

    /// Queue one status change read on hub `d`. Nothing is queued when its ring is full.
    pub(super) fn queue_status(&mut self, d: usize) {
        let Some(Device {
            slot,
            role: Role::Hub(mut hub),
            ..
        }) = self.devices[d]
        else {
            return;
        };
        let Some(count) =
            TransferByteCount::new(hub.descriptor.status_change_bitmap_size_bytes() as u32)
        else {
            return;
        };
        let buffer =
            self.dma_phys + device_base(d) + direct_memory_access::STATUS_BUFFER_OFFSET_BYTES;
        let placed = Host::place(
            &mut hub.status,
            device_base(d) + direct_memory_access::STATUS_RING_OFFSET_BYTES,
            TransferRequestBlock::normal(VirtualDeviceAddress::new(buffer), count),
        )
        .is_some();
        if let Some(Device {
            role: Role::Hub(state),
            ..
        }) = self.devices[d].as_mut()
        {
            state.status = hub.status;
        }
        if placed {
            self.ring_doorbell(slot.get(), u32::from(hub.endpoint.get()));
        }
    }

    /// **Bring up every port of hub `first`**, and of each hub found below it, depth first,
    /// enumerating each device as its port comes up. It stops once a keyboard is served.
    pub(super) fn walk(&mut self, first: usize) {
        if !matches!(
            self.devices[first],
            Some(Device {
                role: Role::Hub(_),
                ..
            })
        ) {
            return;
        }
        // Each entry is a hub and the next of its ports to look at. Every entry is a different
        // device, so the stack never holds more than there are device pages.
        let mut stack = [(0usize, 1u16); DEVICES];
        stack[0] = (first, 1);
        let mut depth = 1;
        while depth > 0 && self.keyboard.is_none() {
            let (hub, next) = stack[depth - 1];
            let Some(Device {
                role: Role::Hub(state),
                ..
            }) = self.devices[hub]
            else {
                depth -= 1;
                continue;
            };
            let descriptor = state.descriptor;
            let ports = descriptor.ports();
            let Some(port) = NonZeroU8::new(next as u8).filter(|_| next <= u16::from(ports)) else {
                depth -= 1;
                continue;
            };
            stack[depth - 1].1 = next + 1;
            match self.bring_up_port(hub, HubPortConnection::new(&descriptor, port)) {
                Ok(Some(d)) => {
                    let is_hub = matches!(
                        self.devices[d],
                        Some(Device {
                            role: Role::Hub(_),
                            ..
                        })
                    );
                    if is_hub && depth < DEVICES {
                        stack[depth] = (d, 1);
                        depth += 1;
                    }
                }
                Ok(None) => {}
                Err(f) => self.refuse(hub, f),
            }
        }
    }

    /// **Drive `plan` on hub `d`'s port** and enumerate the device if the port comes up enabled.
    /// The device's index, `None` when the port is empty or did not change, or why not.
    pub(super) fn bring_up_port(
        &mut self,
        d: usize,
        plan: HubPortConnection,
    ) -> Result<Option<usize>, Fail> {
        let port = plan.port();
        match self.drive_port(d, plan)? {
            HubPortProgress::Enabled { speed } => self.enumerate_on_hub(d, port, speed).map(Some),
            _ => Ok(None),
        }
    }

    /// Enumerate the device on hub `d`'s enabled `port`, and settle the port if it is refused:
    /// a USB 2.0 port clears `PORT_ENABLE`, and a USB 3 port suspends a trained link in `U3` or
    /// leaves another link state alone, so its device stays quiet and the hub still reports a
    /// change later.
    pub(super) fn enumerate_on_hub(
        &mut self,
        d: usize,
        port: NonZeroU8,
        speed: descriptor::Speed,
    ) -> Result<usize, Fail> {
        let found = match port_speed(speed) {
            Some(speed) => self.enumerate(Some(d), port.get(), speed),
            None => Err((BringUpStep::UnknownSpeed, 0)),
        };
        if found.is_err() {
            self.settle_failed_port(d, port);
        }
        found
    }

    /// Disable hub `d`'s `port` deliberately, as when a keyboard is already served and another
    /// device must not answer at address 0: `ClearPortFeature(PORT_ENABLE)` on a USB 2.0 port and
    /// `SetPortFeature(PORT_LINK_STATE, Disabled)` on a USB 3 port. A hub that refuses is left as
    /// it is: nothing more can be done.
    pub(super) fn disable_port(&mut self, d: usize, port: NonZeroU8) {
        let Some(Device {
            role: Role::Hub(state),
            ..
        }) = self.devices[d]
        else {
            return;
        };
        if let Some(request) = disable_port_request(&state.descriptor, port) {
            let _ = self.transfer(d, request);
        }
    }

    /// **Settle hub `d`'s `port` after a failed bring-up** (ruling option D): a USB 2.0 port
    /// clears `PORT_ENABLE` as before; a USB 3 port reads its status and suspends a trained link
    /// in `U3`, leaving every other link state alone. A status read that fails leaves the link
    /// state alone.
    pub(super) fn settle_failed_port(&mut self, d: usize, port: NonZeroU8) {
        let Some(Device {
            role: Role::Hub(state),
            ..
        }) = self.devices[d]
        else {
            return;
        };
        let descriptor = state.descriptor;
        let link_state = match port_failure_status_request(&descriptor, port) {
            Some(request) => match self.transfer(d, request) {
                Ok(n) => {
                    // SAFETY: the controller finished writing the buffer before the status
                    // stage's completion, which `transfer` waited for and fenced; nothing writes
                    // it until the next transfer.
                    SuperSpeedPort::parse(&unsafe { control_buffer().as_slice() }[..n])
                        .ok()
                        .map(|status| status.link_state())
                }
                Err(_) => None,
            },
            None => None,
        };
        // U3 keeps the device quiet and keeps the port reporting a link change; leaving an
        // untrained link alone keeps the hub reporting attach and detach, where Disabled stops
        // both.
        if let Some(request) = port_failure_request(&descriptor, port, link_state) {
            let _ = self.transfer(d, request);
        }
    }

    /// Carry out `plan` on hub `d`'s port to its end. However it fails, the hub may have enabled
    /// the port with a device at address 0, and what was on it before may be gone, so the devices
    /// on the port are given back and the port is settled: a USB 2.0 port clears `PORT_ENABLE`,
    /// and a USB 3 port suspends a trained link in `U3` or leaves another link state alone.
    pub(super) fn drive_port(
        &mut self,
        d: usize,
        plan: HubPortConnection,
    ) -> Result<HubPortProgress, Fail> {
        let port = plan.port();
        let end = self.run_plan(d, plan);
        if end.is_err() {
            self.tear_down_below(Some(d), port.get());
            self.settle_failed_port(d, port);
        }
        end
    }

    /// Carry out `plan`'s requests on hub `d` and its waits, until it ends or
    /// [`HUB_PORT_TIMEOUT_MILLISECONDS`] pass.
    pub(super) fn run_plan(
        &mut self,
        d: usize,
        mut plan: HubPortConnection,
    ) -> Result<HubPortProgress, Fail> {
        let end = deadline(HUB_PORT_TIMEOUT_MILLISECONDS);
        while !past(end) {
            let n = match plan.action() {
                PortAction::Request(setup) => self.transfer(d, setup)?,
                PortAction::Wait { milliseconds } => {
                    sleep_milliseconds(u64::from(milliseconds));
                    0
                }
            };
            // SAFETY: as in `configure`; after a wait or a request with no data stage, `n` is 0.
            let reply = &unsafe { control_buffer().as_slice() }[..n];
            let super_speed = plan.is_super_speed();
            match plan.advance(reply) {
                Ok(HubPortProgress::Continue(next)) => plan = next,
                Ok(end) => return Ok(end),
                Err(refusal) => return Err(port_failure(super_speed, refusal)),
            }
        }
        Err((BringUpStep::HubFailed, HUB_PORT_TIMED_OUT))
    }

    /// Remember why a device below hub `d` was refused, for the report.
    pub(super) fn refuse(&mut self, d: usize, (step, detail): Fail) {
        let root = self.devices[d].map_or(0, |x| x.context.root_hub_port.get());
        self.refused = report::failure_report(step, root, detail);
    }

    /// **Give back device `d`'s slot and page.** Its children keep theirs; see
    /// [`Host::tear_down_below`].
    pub(super) fn release(&mut self, d: usize) {
        let Some(device) = self.devices[d] else {
            return;
        };
        let _ = self.command(TransferRequestBlock::disable_slot(device.slot));
        self.set_device_context(device.slot, 0);
        self.devices[d] = None;
        self.statuses[d] = None;
        if self.keyboard.is_some_and(|k| k.device == d) {
            self.keyboard = None;
            self.found = None;
            self.repeat.stop();
            self.reports = [None; direct_memory_access::REPORTS_QUEUED as usize];
        }
    }

    /// Whether device `d` is on port `port` of `parent` (a hub's index, or `None` for a root
    /// port), or below a hub that is.
    pub(super) fn is_below(&self, d: usize, parent: Option<usize>, port: u8) -> bool {
        let mut at = d;
        for _ in 0..DEVICES {
            let Some(device) = self.devices[at] else {
                return false;
            };
            if device.parent == parent && device.port == port {
                return true;
            }
            match device.parent {
                Some(up) => at = up,
                None => return false,
            }
        }
        false
    }

    /// **Give back every device on port `port` of `parent`**, and every device below it.
    pub(super) fn tear_down_below(&mut self, parent: Option<usize>, port: u8) {
        // Every one is found before any is released: releasing a hub breaks the chain its
        // children are found by.
        let mut doomed = [false; DEVICES];
        for (d, doomed) in doomed.iter_mut().enumerate() {
            *doomed = self.is_below(d, parent, port);
        }
        for (d, doomed) in doomed.into_iter().enumerate() {
            if doomed {
                self.release(d);
            }
        }
    }

    /// **One status change read of hub `d` completed** (USB 2.0 section 11.12.4): serve each port
    /// and hub change its bitmap names, then queue the next read.
    pub(super) fn status_arrived(
        &mut self,
        d: usize,
        trb: u64,
        residual: u32,
        code: CompletionCode,
    ) {
        let Some(Device {
            slot,
            role: Role::Hub(mut hub),
            ..
        }) = self.devices[d]
        else {
            return;
        };
        // A completion for a read that is not outstanding queues nothing, so the reads
        // outstanding never exceed the ring.
        if hub.status.complete(VirtualDeviceAddress::new(trb)).is_err() {
            return;
        }
        if let Some(Device {
            role: Role::Hub(state),
            ..
        }) = self.devices[d].as_mut()
        {
            state.status = hub.status;
        }
        if code != CompletionCode::SUCCESS && code != CompletionCode::SHORT_PACKET {
            // A halted endpoint: clear the halt on both sides and queue a fresh read. A hub that
            // left is noticed by the port change above it instead, and this fails harmlessly.
            let cleared = self.transfer(d, clear_endpoint_halt(hub.address));
            if cleared.is_ok()
                && self
                    .recover(slot, hub.endpoint, hub.status.dequeue_pointer())
                    .is_ok()
            {
                self.queue_status(d);
            }
            return;
        }
        barrier();
        let mut bitmap = [0u8; 32];
        let got = hub
            .descriptor
            .status_change_bitmap_size_bytes()
            .saturating_sub(residual as usize)
            .min(bitmap.len());
        for (i, b) in bitmap.iter_mut().enumerate().take(got) {
            *b = mapped(&DMA).read_volatile::<u8>(
                device_base(d) + direct_memory_access::STATUS_BUFFER_OFFSET_BYTES + i as u64,
            );
        }
        if let Ok(changes) = hub.descriptor.status_changes(&bitmap[..got]) {
            for change in changes {
                // Serving a port can give back slots; this hub keeps its own.
                if self.devices[d].map(|x| x.slot) != Some(slot) {
                    return;
                }
                match change {
                    StatusChange::Hub => self.service_hub(d),
                    StatusChange::Port(port) => self.service_hub_port(d, port),
                }
            }
        }
        if self.devices[d].map(|x| x.slot) == Some(slot) {
            self.queue_status(d);
        }
    }

    /// Hub `d`'s own status changed: clear what changed. Nothing else is done about it.
    pub(super) fn service_hub(&mut self, d: usize) {
        let Ok(n) = self.transfer(d, get_hub_status()) else {
            return;
        };
        // SAFETY: as in `configure`.
        let Ok(status) = HubStatus::parse(&unsafe { control_buffer().as_slice() }[..n]) else {
            return;
        };
        for change in [HubChange::LocalPower, HubChange::OverCurrent] {
            if status.has_changed(change) {
                let _ = self.transfer(d, clear_hub_change(change));
            }
        }
    }

    /// **Port `port` of hub `d` changed**: give back what left it, and bring up a device that
    /// arrived when no keyboard is being served. One that arrives while a keyboard is served has
    /// its port disabled, so it never answers at address 0 beside the next device brought up.
    pub(super) fn service_hub_port(&mut self, d: usize, port: NonZeroU8) {
        let Some(Device {
            role: Role::Hub(state),
            ..
        }) = self.devices[d]
        else {
            return;
        };
        let descriptor = state.descriptor;
        match self.drive_port(d, HubPortConnection::after_status_change(&descriptor, port)) {
            Ok(HubPortProgress::Enabled { speed }) => {
                // A connection change on a port that still holds devices is a replug.
                self.tear_down_below(Some(d), port.get());
                if self.keyboard.is_some() {
                    self.disable_port(d, port);
                    return;
                }
                if let Ok(child) = self.enumerate_on_hub(d, port, speed) {
                    self.walk(child);
                }
            }
            Ok(HubPortProgress::Empty) => self.tear_down_below(Some(d), port.get()),
            // Not a connection change. A port the hub disabled or stopped powering has lost its
            // device all the same (USB 2.0 section 11.24.2.7.2.2).
            Ok(HubPortProgress::OtherChange(status))
                if !(status.is_connected() && status.is_enabled() && status.is_powered()) =>
            {
                self.tear_down_below(Some(d), port.get());
            }
            _ => {}
        }
    }
}

/// `CLEAR_FEATURE(ENDPOINT_HALT)` on the endpoint at `address` (USB 2.0 section 9.4.1; the
/// feature selector is 0, Table 9-6).
pub(super) fn clear_endpoint_halt(address: u8) -> SetupPacket {
    SetupPacket {
        request_type: RequestType::new(
            request::Direction::HostToDevice,
            RequestKind::Standard,
            Recipient::Endpoint,
        ),
        request: request::CLEAR_FEATURE,
        value: 0,
        index: u16::from(address),
        length_bytes: 0,
    }
}
