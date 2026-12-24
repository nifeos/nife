//! The keyboard served: report reads queued, their completions decoded, and the bytes sent on.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/1060-xhci-bench-probe.

use components::usb_keyboard_key_codes::evdev_code;
use memory_address_kinds::VirtualDeviceAddress;

use super::*;

impl Host {
    /// Queue one report read into `buffer`. Nothing is queued when the interrupt ring is full,
    /// which only a controller that completes TRBs it never consumed can bring about.
    pub(super) fn queue_report(&mut self, k: Attached, buffer: u64) {
        let Some(count) = TransferByteCount::new(REPORT_BYTES as u32) else {
            return;
        };
        if Host::place(
            &mut self.interrupt,
            direct_memory_access::INTERRUPT_RING * PAGE_BYTES,
            TransferRequestBlock::normal(VirtualDeviceAddress::new(buffer), count),
        )
        .is_some()
        {
            #[cfg(feature = "xhci_port_probe")]
            self.probe_interrupt_ring(k);
            self.ring_doorbell(k.slot.get(), u32::from(k.dci.get()));
        }
    }

    /// **Type every keyboard report that arrived**, oldest first.
    pub(super) fn service_reports(&mut self, out: u64) {
        while let Some((trb, residual, code)) = self.reports[0].take() {
            self.reports.rotate_left(1);
            self.report_arrived(out, trb, residual, code);
        }
    }

    /// **Do everything the events taken so far ask for**, and everything that arrives meanwhile,
    /// until nothing remembered is left. Keyboard reports go first each time round, so a hub that
    /// never stops changing delays them by one round of its ports, and never for good.
    pub(super) fn service(&mut self, out: u64) {
        loop {
            while let Some(e) = self.poll_event() {
                self.remember(&e);
                self.service_reports(out);
            }
            self.service_reports(out);
            self.service_lights();
            if self.ports_changed {
                self.ports_changed = false;
                self.service_ports();
            } else if let Some(d) = self.statuses.iter().position(Option::is_some) {
                if let Some((trb, residual, code)) = self.statuses[d].take() {
                    self.status_arrived(d, trb, residual, code);
                }
            } else if self.reports[0].is_none() {
                return;
            }
        }
    }

    /// **One interrupt-endpoint completion**: decode the report, type what changed, requeue.
    pub(super) fn report_arrived(
        &mut self,
        out: u64,
        trb: u64,
        residual: u32,
        code: CompletionCode,
    ) {
        let Some(k) = self.keyboard else { return };
        if code != CompletionCode::SUCCESS && code != CompletionCode::SHORT_PACKET {
            // A halted endpoint: reset it and queue fresh reads. A device that left is noticed by
            // its port change instead, and this fails harmlessly. The failed TRB and those before
            // it are consumed; the reads after it are abandoned by the dequeue move, and the next
            // completion frees them.
            let _ = self.interrupt.complete(VirtualDeviceAddress::new(trb));
            self.repeat.stop();
            if self
                .recover(k.slot, k.dci, self.interrupt.dequeue_pointer())
                .is_ok()
            {
                for i in 0..direct_memory_access::REPORTS_QUEUED {
                    self.queue_report(
                        k,
                        self.phys(direct_memory_access::REPORT_BUFFERS)
                            + u64::from(i) * direct_memory_access::REPORT_SLOT,
                    );
                }
            }
            return;
        }
        // Which buffer: the TRB that completed names it, so read it back off the ring.
        let base = self.phys(direct_memory_access::INTERRUPT_RING);
        let Some(index) = trb.checked_sub(base).map(|o| o / 16) else {
            return;
        };
        if index >= u64::from(direct_memory_access::RING_ENTRIES) {
            return;
        }
        // A completion for a TRB that is not outstanding (one already reported, or never queued)
        // queues nothing, so the reads outstanding never exceed the ring.
        if self
            .interrupt
            .complete(VirtualDeviceAddress::new(trb))
            .is_err()
        {
            return;
        }
        let sent = Host::read_trb(
            direct_memory_access::INTERRUPT_RING * PAGE_BYTES,
            index as u16,
        );
        let words = sent.double_words();
        let buffer = u64::from(words[0]) | u64::from(words[1]) << 32;
        let Some(offset) = buffer.checked_sub(self.phys(direct_memory_access::REPORT_BUFFERS))
        else {
            return;
        };
        if offset + direct_memory_access::REPORT_SLOT > PAGE_BYTES {
            return;
        }
        barrier();
        let mut bytes = [0u8; REPORT_BYTES];
        let got = REPORT_BYTES.saturating_sub(residual as usize);
        for (i, b) in bytes.iter_mut().enumerate().take(got) {
            *b = mapped(&DMA).read_volatile::<u8>(
                direct_memory_access::REPORT_BUFFERS * PAGE_BYTES + offset + i as u64,
            );
        }
        if let Some(now) = BootReport::parse(&bytes[..got]) {
            self.type_changes(out, now);
        } else {
            // What is held is not known until the next report that can be read.
            self.repeat.stop();
        }
        self.queue_report(k, buffer);
    }

    /// **Type what changed between the last report and `now`.**
    fn type_changes(&mut self, out: u64, now: BootReport) {
        let mut typed = Typed::new(out);
        for change in changes(&self.last, &now) {
            let pressed = change.action() == KeyAction::Press;
            let code = evdev_code(change.usage());
            // A usage with no evdev code types nothing, but a press of it still ends a repeat.
            let bytes = code.and_then(|c| self.keys.event(EV_KEY, c, u32::from(pressed)));
            self.repeat
                .change(code, pressed, bytes.is_some(), monotonic_nanoseconds());
            for &c in bytes.iter().flat_map(|b| b.as_slice()) {
                typed.push(c);
            }
        }
        typed.flush();
        self.last = now;
    }

    /// **Type the held key again if its time has come.** Call it after [`Host::service`], so a
    /// release that already arrived is seen first.
    pub(super) fn repeat_held_key(&mut self, out: u64) {
        if let Some(code) = self.repeat.take_due(monotonic_nanoseconds())
            && let Some(bytes) = self.keys.event(EV_KEY, code, REPEATED)
        {
            let mut typed = Typed::new(out);
            for &c in bytes.as_slice() {
                typed.push(c);
            }
            typed.flush();
        }
    }

    /// **Have the interrupt wait end when the held key is due**, or not at all for that. A fire that
    /// raced the cancel ends one wait early, which finds nothing to do.
    pub(super) fn arm_repeat(&self) {
        let Some(due) = self.repeat.due() else {
            timer_cancel(REPEAT_TIMER);
            return;
        };
        let wait = due.saturating_sub(monotonic_nanoseconds());
        let ticks = moho_abi::timer::counter_ticks_for(
            wait / moho_abi::clock::NANOSECONDS_PER_SECOND,
            (wait % moho_abi::clock::NANOSECONDS_PER_SECOND) as u32,
            counter_hertz(),
        );
        timer_arm(
            REPEAT_TIMER,
            counter_ticks().saturating_add(ticks),
            REPEAT_WAKE,
            1,
        );
    }
}

/// The evdev value of a key that is still down and types again.
const REPEATED: u32 = 2;

/// **Bytes for the line discipline, eight to a `CALL`**: `Operation::BYTES` packs up to eight in
/// one word, the framing `input` and `keyboard_driver` already use on the same endpoint.
pub(super) struct Typed {
    pub(super) out: u64,
    pub(super) buf: [u8; 8],
    pub(super) n: usize,
}

impl Typed {
    pub(super) fn new(out: u64) -> Typed {
        Typed {
            out,
            buf: [0; 8],
            n: 0,
        }
    }

    pub(super) fn push(&mut self, b: u8) {
        self.buf[self.n] = b;
        self.n += 1;
        if self.n == self.buf.len() {
            self.flush();
        }
    }

    pub(super) fn flush(&mut self) {
        if self.n == 0 {
            return;
        }
        let mut word = 0u64;
        for (i, &b) in self.buf[..self.n].iter().enumerate() {
            word |= u64::from(b) << (8 * i);
        }
        call(
            self.out,
            proto::request(proto::Operation::BYTES, self.n).expect("a count the operation takes"),
            word,
        );
        self.n = 0;
    }
}
