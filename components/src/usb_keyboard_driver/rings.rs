//! Registers, rings and events: how a command or a transfer is placed, waited for and recovered.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/1060-xhci-bench-probe.

use components::usb_control_transfer::status_stage_direction;

use super::*;

impl Host {
    pub(super) fn reg(&self, off: u64) -> u32 {
        mapped(&REGS).read_volatile::<u32>(off)
    }

    pub(super) fn set_reg(&self, off: u64, v: u32) {
        mapped(&REGS).write_volatile::<u32>(off, v);
    }

    /// A 64-bit register as two aligned dwords, low first, which xHCI 1.2 section 5.1 allows.
    pub(super) fn set_reg64(&self, off: u64, v: u64) {
        mapped(&REGS).write_volatile::<u32>(off, v as u32);
        mapped(&REGS).write_volatile::<u32>(off + 4, (v >> 32) as u32);
    }

    pub(super) fn op(&self, off: u64) -> u64 {
        self.capabilities.operational() + off
    }

    pub(super) fn phys(&self, page: u64) -> u64 {
        self.dma_phys + page * PAGE_BYTES
    }

    /// Ring doorbell `doorbell` (0 is the command ring's, a slot's number is that slot's). A
    /// doorbell the controller does not have is not rung.
    pub(super) fn ring_doorbell(&self, doorbell: u8, target: u32) {
        barrier();
        if let Some(at) = self.capabilities.doorbell(doorbell) {
            self.set_reg(at, target);
        }
    }

    /// Write one TRB of the ring that starts `base` bytes into the DMA region, the cycle dword
    /// last.
    pub(super) fn write_trb(base: u64, index: u16, t: TransferRequestBlock) {
        let at = base + u64::from(index) * 16;
        let words = t.double_words();
        mapped(&DMA).write_volatile::<u32>(at, words[0]);
        mapped(&DMA).write_volatile::<u32>(at + 4, words[1]);
        mapped(&DMA).write_volatile::<u32>(at + 8, words[2]);
        barrier();
        mapped(&DMA).write_volatile::<u32>(at + 12, words[3]);
    }

    pub(super) fn read_trb(base: u64, index: u16) -> TransferRequestBlock {
        let at = base + u64::from(index) * 16;
        let d3 = mapped(&DMA).read_volatile::<u32>(at + 12);
        barrier();
        TransferRequestBlock::from_double_words([
            mapped(&DMA).read_volatile::<u32>(at),
            mapped(&DMA).read_volatile::<u32>(at + 4),
            mapped(&DMA).read_volatile::<u32>(at + 8),
            d3,
        ])
    }

    pub(super) fn put(base: u64, p: TransferRequestBlockPlacement) {
        Host::write_trb(base, p.index, p.transfer_request_block);
        if let Some((at, link)) = p.link {
            Host::write_trb(base, at, link);
        }
    }

    /// Take the next event off the ring, if the controller has written one, and tell it so.
    pub(super) fn poll_event(&mut self) -> Option<Event> {
        let t = Host::read_trb(
            direct_memory_access::EVENT_RING * PAGE_BYTES,
            self.events.index(),
        );
        if !self.events.is_ready(&t) {
            return None;
        }
        self.events.advance();
        self.set_reg64(
            self.capabilities
                .interrupter(registers::EVENT_RING_DEQUEUE_POINTER_REGISTER),
            self.events.dequeue_pointer() | registers::EVENT_RING_DEQUEUE_POINTER_BUSY,
        );
        #[cfg(feature = "xhci_port_probe")]
        self.probe_event_ring(
            self.events.dequeue_pointer() | registers::EVENT_RING_DEQUEUE_POINTER_BUSY,
        );
        let e = Event::decode(t);
        // Every command completion frees its entry and those before it, a late one included, so
        // a command that timed out stops counting against the ring once anything after it lands.
        if let Event::Command {
            transfer_request_block,
            ..
        } = e
        {
            // A completion that names no outstanding command (a stale or foreign one) changes
            // nothing, and the event itself is still returned.
            let _ = self.commands.complete(transfer_request_block);
        }
        Some(e)
    }

    /// The hub whose status change endpoint is `endpoint` of `slot`, if any.
    pub(super) fn hub_status_of(
        &self,
        slot: Option<SlotId>,
        endpoint: Option<DeviceContextIndex>,
    ) -> Option<usize> {
        self.devices.iter().position(|d| {
            matches!(d, Some(Device { slot: s, role: Role::Hub(h), .. })
                if Some(*s) == slot && Some(h.endpoint) == endpoint)
        })
    }

    /// **Keep what an event says for later**: a port change, a hub's status change read, or a
    /// keyboard report read.
    /// Everything else is dropped.
    pub(super) fn remember(&mut self, e: &Event) {
        match *e {
            Event::PortStatus { .. } => self.ports_changed = true,
            Event::Transfer {
                transfer_request_block,
                residual_bytes,
                code,
                slot,
                endpoint,
                ..
            } => {
                let completion = (transfer_request_block, residual_bytes, code);
                if self
                    .keyboard
                    .is_some_and(|k| Some(k.slot) == slot && Some(k.dci) == endpoint)
                {
                    // No room only when the controller reports a read it was never given.
                    if let Some(free) = self.reports.iter_mut().find(|r| r.is_none()) {
                        *free = Some(completion);
                    }
                } else if let Some(d) = self.hub_status_of(slot, endpoint) {
                    self.statuses[d] = Some(completion);
                }
            }
            _ => {}
        }
    }

    /// Poll for an event `wanted` accepts until the [`deadline`] `end`, remembering port
    /// changes, hub status changes and keyboard reports and dropping the rest. `None` once `end` passes, however many other
    /// events keep arriving.
    pub(super) fn wait_for(&mut self, end: u64, wanted: &dyn Fn(&Event) -> bool) -> Option<Event> {
        loop {
            if let Some(e) = self.poll_event() {
                if wanted(&e) {
                    return Some(e);
                }
                self.remember(&e);
            } else {
                core::hint::spin_loop();
            }
            if past(end) {
                return None;
            }
        }
    }

    /// **Place one TRB on `ring`**, which starts `base` bytes into the DMA region, if it has
    /// room. A full ring means the controller has not consumed [`ProducerRing::capacity`] TRBs
    /// already placed, and placing another would overwrite one of them.
    pub(super) fn place(
        ring: &mut ProducerRing,
        base: u64,
        trb: TransferRequestBlock,
    ) -> Option<TransferRequestBlockPlacement> {
        let p = ring.try_enqueue(trb)?;
        Host::put(base, p);
        Some(p)
    }

    /// **One command, to its completion.** The slot the completion names (`None` for a command
    /// that names none), on success.
    /// A full command ring is a [`BringUpStep::CommandTimeout`]: earlier commands were never
    /// completed.
    pub(super) fn command(&mut self, trb: TransferRequestBlock) -> Result<Option<SlotId>, Fail> {
        let Some(p) = Host::place(
            &mut self.commands,
            direct_memory_access::COMMAND_RING * PAGE_BYTES,
            trb,
        ) else {
            return Err((BringUpStep::CommandTimeout, trb.kind() as u32));
        };
        let at = self.commands.entry_physical_address(p.index);
        self.ring_doorbell(0, 0);
        match self.wait_for(
            deadline(COMMAND_COMPLETION_TIMEOUT_MILLISECONDS),
            &|e| matches!(e, Event::Command { transfer_request_block, .. } if *transfer_request_block == at),
        ) {
            Some(Event::Command { code, slot, .. }) if code == CompletionCode::SUCCESS => Ok(slot),
            Some(Event::Command { code, .. }) => {
                Err((BringUpStep::CommandFailed, u32::from(code.get())))
            }
            _ => Err((BringUpStep::CommandTimeout, trb.kind() as u32)),
        }
    }

    /// **One control transfer on endpoint 0 of device `d`**, data into the control buffer. The
    /// number of bytes the data stage moved, on success. A device that does not answer in time is
    /// given back, with every device below it.
    pub(super) fn transfer(&mut self, d: usize, setup: SetupPacket) -> Result<usize, Fail> {
        let Some(device) = self.devices.get(d).copied().flatten() else {
            return Err((BringUpStep::TransferTimeout, u32::from(setup.request)));
        };
        let mut ring = device.control;
        let moved = self.transfer_on(
            &mut ring,
            device_base(d) + direct_memory_access::CONTROL_RING_OFFSET_BYTES,
            device.slot,
            setup,
        );
        if let Some(device) = self.devices[d].as_mut() {
            device.control = ring;
        }
        if matches!(moved, Err((BringUpStep::TransferTimeout, _))) {
            // The controller may still run the transfer, into the control buffer every device
            // shares. Disabling the slot stops it.
            self.tear_down_below(device.parent, device.port);
        }
        moved
    }

    /// **One control transfer on `ring`**, endpoint 0 of `slot`, which starts `base` bytes into
    /// the DMA region. A full ring is a [`BringUpStep::TransferTimeout`]: earlier transfers were
    /// never completed.
    pub(super) fn transfer_on(
        &mut self,
        ring: &mut ProducerRing,
        base: u64,
        slot: SlotId,
        setup: SetupPacket,
    ) -> Result<usize, Fail> {
        let timeout = (BringUpStep::TransferTimeout, u32::from(setup.request));
        let len = setup.length.min(PAGE_BYTES as u16);
        let inbound = setup.is_device_to_host();
        let transfer_type = match (len > 0, inbound) {
            (false, _) => TransferType::NoDataStage,
            (true, true) => TransferType::DeviceToHost,
            (true, false) => TransferType::HostToDevice,
        };
        // Every stage or none: a ring with room for only part of them is refused before anything
        // is written, so the controller never sees a setup stage with no status stage. The ring is
        // `Copy`, so the trial places on a copy and writes nothing.
        let mut trial = *ring;
        let stages = 2 + usize::from(len > 0);
        if (0..stages).any(|_| {
            trial
                .try_enqueue(TransferRequestBlock::status(status_stage_direction(
                    transfer_type,
                )))
                .is_none()
        }) {
            return Err(timeout);
        }
        let Some(_) = Host::place(
            ring,
            base,
            TransferRequestBlock::setup(setup.to_u64(), transfer_type),
        ) else {
            return Err(timeout);
        };
        let mut data_at = None;
        if len > 0 {
            let buffer = self.phys(direct_memory_access::CONTROL_BUFFER);
            let Some(count) = TransferByteCount::new(u32::from(len)) else {
                return Err(timeout);
            };
            let direction = if inbound {
                Direction::In
            } else {
                Direction::Out
            };
            let Some(p) = Host::place(
                ring,
                base,
                TransferRequestBlock::data(buffer, count, direction),
            ) else {
                return Err(timeout);
            };
            data_at = Some(ring.entry_physical_address(p.index));
        }
        let Some(p) = Host::place(
            ring,
            base,
            TransferRequestBlock::status(status_stage_direction(transfer_type)),
        ) else {
            return Err(timeout);
        };
        let status_at = ring.entry_physical_address(p.index);
        self.ring_doorbell(slot.get(), 1);

        let mut moved = usize::from(len);
        // One deadline for the whole transfer, so events for its earlier stages cannot keep
        // renewing it.
        let end = deadline(CONTROL_TRANSFER_TIMEOUT_MILLISECONDS);
        loop {
            let e = self.wait_for(end, &|e| {
                matches!(
                    e,
                    Event::Transfer { slot: s, endpoint: Some(endpoint), .. }
                        if *s == Some(slot) && *endpoint == context::endpoint_index(0)
                )
            });
            let Some(Event::Transfer {
                transfer_request_block: trb,
                residual_bytes: residual,
                code,
                ..
            }) = e
            else {
                return Err(timeout);
            };
            // A stall consumed the TRB it names too; the reset and dequeue move in `recover`
            // abandon the rest, and the next transfer's completion frees them.
            let _ = ring.complete(trb);
            match code {
                CompletionCode::SUCCESS | CompletionCode::SHORT_PACKET if trb == status_at => {
                    barrier();
                    return Ok(moved);
                }
                CompletionCode::SUCCESS | CompletionCode::SHORT_PACKET if Some(trb) == data_at => {
                    moved = usize::from(len).saturating_sub(residual as usize);
                }
                CompletionCode::SUCCESS | CompletionCode::SHORT_PACKET => {}
                code => {
                    #[cfg(feature = "xhci_port_probe")]
                    Host::probe_transfer_failed(setup, code);
                    // A stall halts the endpoint; until it is reset and its ring moved past what
                    // the failed transfer left, nothing else on endpoint 0 runs.
                    self.recover(slot, context::endpoint_index(0), ring.dequeue_pointer())?;
                    return Err((BringUpStep::TransferFailed, u32::from(code.get())));
                }
            }
        }
    }

    /// Reset a halted endpoint and point it at `pointer`, its ring's next free entry.
    pub(super) fn recover(
        &mut self,
        slot: SlotId,
        dci: DeviceContextIndex,
        pointer: u64,
    ) -> Result<(), Fail> {
        let reset = self.command(TransferRequestBlock::reset_endpoint(slot, dci));
        #[cfg(feature = "xhci_port_probe")]
        Host::probe_recovery(
            dci,
            probe::ControlStallStep::ResetEndpoint,
            &reset,
            u64::from(slot.get()) | u64::from(dci.get()) << 8,
        );
        reset?;
        let moved = self.command(TransferRequestBlock::set_dequeue(pointer, slot, dci));
        #[cfg(feature = "xhci_port_probe")]
        Host::probe_recovery(dci, probe::ControlStallStep::SetDequeue, &moved, pointer);
        moved?;
        Ok(())
    }
}
