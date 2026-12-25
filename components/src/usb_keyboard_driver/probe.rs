//! **The driver's half of the xHCI bench probe** (milestone 1060 (the outside review's findings
//! land before its first release)), compiled only under `components/xhci_port_probe`: it sends what
//! only the driver sees to the kernel as `driver_process_contract`'s probe records, and the kernel
//! prints them. It also does two things the driver otherwise never does: a storm of No Op commands
//! at bring-up, to lap the command ring twice, and a request on endpoint 0 that the device must
//! stall, after each device is addressed.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.

use core::cell::Cell;

use driver_process_contract::extensible_host_controller_interface::{
    BringUpStep, WORK_PAGES, direct_memory_access,
};
pub(super) use driver_process_contract::extensible_host_controller_interface_probe::ControlStallStep;
use driver_process_contract::extensible_host_controller_interface_probe::{
    self as probe, ProbeRecordKind,
};
use extensible_host_controller_interface::{
    CompletionCode, DeviceContextIndex, PortNumber, SlotId, TransferRequestBlock, context,
    registers,
};
use moho_abi::layout::PAGE_BYTES;
use universal_serial_bus_host::descriptor::{self, DeviceDescriptor};
use universal_serial_bus_host::request::{
    Direction, Recipient, RequestKind, RequestType, SetupPacket,
};

use super::{Attached, DMA, Fail, Host, REPORT, control_buffer, mapped, send};

/// `DEVICE_QUALIFIER` (USB 2.0 Table 9-5), which a full- or low-speed-only device answers with a
/// Request Error (a stall): USB 2.0 section 9.6.2. A USB 3 drive on xenon answered it with 10 bytes
/// at speed id 4 (`bench/xenon-2026-12-02`), so a USB 3 device is not counted on to refuse it.
const DEVICE_QUALIFIER: u8 = 6;

/// **The fallback request every device must refuse**: a standard device-to-host request with
/// `bRequest` 0xff, which USB 2.0 Table 9-4 does not define, so section 9.2.7 makes it a Request
/// Error. Sent only when the device answered `DEVICE_QUALIFIER`.
const UNDEFINED_REQUEST: SetupPacket = SetupPacket {
    request_type: RequestType::new(
        Direction::DeviceToHost,
        RequestKind::Standard,
        Recipient::Device,
    ),
    request: 0xff,
    value: 0,
    index: 0,
    length_bytes: 2,
};

/// What the probe counts between records.
pub(super) struct Counts {
    event_laps: u32,
    interrupt_laps: u32,
    /// The last [`Host::hold_still`]'s outcome: settled, bounces, samples, milliseconds.
    debounce: Cell<(bool, u16, u16, u64)>,
}

impl Counts {
    pub(super) const fn new() -> Counts {
        Counts {
            event_laps: 0,
            interrupt_laps: 0,
            debounce: Cell::new((false, 0, 0, 0)),
        }
    }
}

fn record(kind: ProbeRecordKind, count: u32, word_one: u64, word_two: u64) {
    let _ = send(REPORT, probe::probe_record(kind, count), word_one, word_two);
}

/// A command's completion code: Success, the failing code, or 0 for none that arrived.
fn code_of(result: &Result<Option<SlotId>, Fail>) -> u64 {
    match result {
        Ok(_) => u64::from(CompletionCode::SUCCESS.get()),
        Err((BringUpStep::CommandFailed, code)) => u64::from(*code),
        Err(_) => 0,
    }
}

impl Host {
    /// **After bring-up**: the scratchpads the controller was given, then the No Op storm.
    pub(super) fn probe_bring_up(&mut self) {
        self.probe_scratchpads();
        self.probe_no_operation_storm();
    }

    /// Check 4: read back slot array entry 0 and each scratchpad array entry, and say how many
    /// name the page `lay_out` meant them to, with `USBSTS` now that the controller runs.
    fn probe_scratchpads(&self) {
        let array = direct_memory_access::SCRATCHPAD_ARRAY * PAGE_BYTES;
        let mut matching = 0u32;
        for i in 0..u64::from(self.capabilities.scratchpads()) {
            let entry = mapped(&DMA).read_volatile::<u64>(array + 8 * i);
            let meant = self.phys(WORK_PAGES + i);
            matching += u32::from(entry == meant);
        }
        let slot_zero = mapped(&DMA)
            .read_volatile::<u64>(direct_memory_access::DEVICE_CONTEXT_ARRAY * PAGE_BYTES);
        let usbsts = self.reg(self.op(registers::USB_STATUS_REGISTER));
        record(
            ProbeRecordKind::Scratchpads,
            matching,
            slot_zero,
            u64::from(usbsts),
        );
    }

    /// Check 6: enough No Op commands, one at a time, to lap the command ring twice and reach
    /// its first entry a third time. Stops at the first that does not complete with Success.
    fn probe_no_operation_storm(&mut self) {
        let total = probe::no_operation_storm_commands(direct_memory_access::RING_ENTRIES);
        let base = self
            .commands
            .entry_direct_memory_access_bus_address(0)
            .get();
        let (mut successes, mut laps, mut wrapped, mut failure) = (0u32, 0u16, 0u16, 0u64);
        for _ in 0..total {
            let at = self.commands.dequeue_pointer() & !0xf;
            let result = self.command(TransferRequestBlock::from_double_words(
                probe::no_operation_command(),
            ));
            laps += u16::from(self.commands.dequeue_pointer() & !0xf == base);
            if result.is_err() {
                failure = code_of(&result);
                break;
            }
            successes += 1;
            wrapped += u16::from(at == base && laps > 0);
        }
        let link = Host::read_trb(
            direct_memory_access::COMMAND_RING * PAGE_BYTES,
            direct_memory_access::RING_ENTRIES - 1,
        );
        record(
            ProbeRecordKind::NoOperationStorm,
            total,
            probe::storm_report(successes, laps, wrapped),
            u64::from(link.double_words()[3]) | failure << 32,
        );
    }

    /// Check 5: at each event ring lap, the `ERDP` just written and what reads back.
    pub(super) fn probe_event_ring(&mut self, written: u64) {
        if self.events.index() != 0 {
            return;
        }
        self.probe.event_laps += 1;
        let at = self
            .capabilities
            .interrupter(registers::EVENT_RING_DEQUEUE_POINTER_REGISTER);
        let read = u64::from(self.reg(at)) | u64::from(self.reg(at + 4)) << 32;
        record(
            ProbeRecordKind::EventRingLap,
            self.probe.event_laps,
            written,
            read,
        );
    }

    /// Check 5: a report read was just placed; at each lap of the interrupt ring, say so.
    pub(super) fn probe_interrupt_ring(&mut self, k: Attached) {
        let pointer = self.interrupt.dequeue_pointer();
        if pointer & !0xf
            != self
                .interrupt
                .entry_direct_memory_access_bus_address(0)
                .get()
        {
            return;
        }
        self.probe.interrupt_laps += 1;
        record(
            ProbeRecordKind::InterruptRingLap,
            self.probe.interrupt_laps,
            u64::from(k.slot.get()) | u64::from(k.dci.get()) << 8,
            pointer,
        );
    }

    /// A new device's interrupt ring starts at lap 0.
    pub(super) fn probe_new_device(&mut self) {
        self.probe.interrupt_laps = 0;
    }

    /// Check 3: port `n` has a device, seen at `when` (0 the boot scan, 1 a connect change, 2
    /// after its port reset).
    pub(super) fn probe_connect(&self, n: PortNumber, when: u64) {
        record(
            ProbeRecordKind::Connect,
            n.get().into(),
            u64::from(self.port_status(n)),
            when,
        );
    }

    /// Check 2: [`Host::hold_still`] finished; `port` is the one it watched, 0 for all.
    pub(super) fn probe_debounced(&self, port: u8) {
        let (settled, bounces, samples, milliseconds) = self.probe.debounce.get();
        record(
            ProbeRecordKind::Debounce,
            port.into(),
            probe::debounce_report(settled, bounces, samples),
            milliseconds,
        );
    }

    /// Kept by [`Host::hold_still`] for [`Host::probe_debounced`].
    pub(super) fn probe_hold_still(
        &self,
        settled: bool,
        bounces: u16,
        samples: u16,
        milliseconds: u64,
    ) {
        self.probe
            .debounce
            .set((settled, bounces, samples, milliseconds));
    }

    /// Check 7: a control transfer failed with `code`, before its recovery.
    pub(super) fn probe_transfer_failed(setup: SetupPacket, code: CompletionCode) {
        record(
            ProbeRecordKind::ControlStall,
            ControlStallStep::TransferFailed as u32,
            code.get().into(),
            setup.to_u64(),
        );
    }

    /// Check 7: each recovery command's completion code, on endpoint 0 alone: an interrupt
    /// endpoint is also recovered, when its device is unplugged.
    pub(super) fn probe_recovery(
        dci: DeviceContextIndex,
        step: ControlStallStep,
        result: &Result<Option<SlotId>, Fail>,
        detail: u64,
    ) {
        if dci != context::endpoint_index(0) {
            return;
        }
        record(
            ProbeRecordKind::ControlStall,
            step as u32,
            code_of(result),
            detail,
        );
    }

    /// Check 7: with device `d` addressed, ask for what it must refuse, which `transfer` and
    /// `recover` record as it stalls and recovers, then read its device descriptor again.
    pub(super) fn probe_control_stall(&mut self, d: usize) {
        for setup in [
            SetupPacket::get_descriptor(DEVICE_QUALIFIER, 0, 10),
            UNDEFINED_REQUEST,
        ] {
            match self.transfer(d, setup) {
                Ok(n) => record(
                    ProbeRecordKind::ControlStall,
                    ControlStallStep::Answered as u32,
                    n as u64,
                    setup.to_u64(),
                ),
                Err(_) => break,
            }
        }
        let again = self.transfer(
            d,
            SetupPacket::get_descriptor(
                descriptor::DEVICE,
                0,
                descriptor::DEVICE_DESCRIPTOR_BYTES as u16,
            ),
        );
        let (code, detail) = match again {
            Ok(n) => {
                // SAFETY: as in `configure`: the transfer's status stage completed and was
                // fenced.
                let bytes = unsafe { control_buffer().as_slice() };
                match DeviceDescriptor::parse(&bytes[..n]) {
                    Ok(d) => (
                        CompletionCode::SUCCESS.get(),
                        n as u64 | u64::from(d.vendor_id()) << 16 | u64::from(d.product_id()) << 32,
                    ),
                    Err(_) => (CompletionCode::SUCCESS.get(), n as u64),
                }
            }
            Err((BringUpStep::TransferFailed, code)) => (code as u8, 0),
            Err(_) => (0, 0),
        };
        record(
            ProbeRecordKind::ControlStall,
            ControlStallStep::Reread as u32,
            code.into(),
            detail,
        );
    }
}
