//! **The USB keyboard driver** (milestone 242 (USB host and HID, because on commodity hardware the
//! keyboard is not a UART); nifeos/record:notes/usb.md): a confined userspace xHCI driver that finds a boot
//! keyboard on a root port and turns its reports into the bytes a terminal understands.
//! ```text
//!   a USB keyboard ──xHCI (PCIe, behind the IOMMU)──► usb_keyboard_driver ──OPERATION_BYTES, CALL──► line_editor
//! ```
//! It is milestone 192 (a keyboard on real silicon)'s option B: a third keystroke source beside
//! `input` (the UART) and `keyboard_driver` (virtio-input), in the same `OPERATION_BYTES` framing
//! to the same terminal endpoint, so nothing downstream can tell which source a key came from.
//! What it does, in order, is nifeos/record:notes/usb.md, "What the driver does, in order".

//! # Its whole authority
//!
//! - slot 0, the controller's **interrupt** (`Interrupt`);
//! - slot 1, an **attach** endpoint (READ): one message ever arrives, carrying `WRITE` on the
//!   terminal endpoint from the progenitor, the only destination this program can name;
//! - slot 2, a **report** endpoint (WRITE): one bring-up report to the kernel;
//! - mapped: the xHCI register file **less the MSI-X pages**, and the eleven work pages of its DMA
//!   region. The IOMMU confines the controller to the region and any firmware-reserved region (an
//!   RMRR) VT-d requires mapped, so an address written into a ring reaches nothing else.
//! - denied: the matching list is in `kernel/src/user/usb_keyboard_service.rs`.

//! # BUGS
//!
//! - **Root ports only.** A keyboard behind a hub, or with one inside it, is not found; the hub
//!   is refused as not a keyboard.
//! - **One keyboard.** The first found is served; a second is ignored until the first is unplugged.
//! - **No key repeat, no lock keys, no LEDs** (`partsfoundry/universal_serial_bus`'s BUGS): holding a key types it once.
//! - **Bring-up polls the event ring**, with bounds from the specification (nifeos/record:notes/usb.md).
//!   A wait that reaches its bound fails the step it was in; it never hangs.
//! - **Only port changes survive a command wait**; a key pressed meanwhile is lost (nifeos/record:notes/usb.md).
//! - **A lying controller can silence the keyboard.** A transfer event naming a TRB or a buffer
//!   this driver never queued is dropped without queuing a report buffer again, so a few of them
//!   use up the queue. It could do that anyway by staying silent.
//!
//! Name: ratified 2026-10-17 (calef, a program-naming session). Kept, with the acronym, because
//! "USB" is the everyday word and the expansion adds nothing a newcomer can use. He weighed
//! `universal_serial_bus_keyboard_driver`, then answered "`usb_keyboard_driver`". Refused
//! `universal_serial_bus_keyboard_driver` (the expansion). It is the `<device>_driver` shape of
//! `keyboard_driver` and `block_driver`; the controller crate's name
//! (`extensible_host_controller_interface`, 36 bytes) does not fit `nifefs`'s 32-byte program name,
//! and the program is for a keyboard rather than for the controller in general.

#![no_std]
// A program entry point, not the crates/ library surface milestone 68 (code-quality gates: one lint
// policy)'s ratchet tracks (DECISIONS §107 (`missing_docs` moves to `workspace.lints.rust`)).
#![allow(missing_docs)]
#![no_main]

use driver_process_contract::extensible_host_controller_interface::{
    self as report, BringUpStep, Handoff,
};
use extensible_host_controller_interface::{
    COMMAND_COMPLETION_TIMEOUT_MILLISECONDS, CONTROLLER_RESET_TIMEOUT_MILLISECONDS, Capabilities,
    Event, EventRing, HALT_TIMEOUT_MILLISECONDS, PAGE_BYTES, ProducerRing, TransferRequestBlock,
    TransferRequestBlockPlacement, TransferType, completion, context, direct_memory_access, port,
    registers,
};
use startup_page_contract::StartupWindow;
use terminal_contract as proto;
use usb::boot_keyboard::{BootReport, REPORT_BYTES, changes, evdev_code};
use usb::descriptor::{self, ConfigurationHeader, DeviceDescriptor};
use usb::request::SetupPacket;
use user_mode_runtime::mapped_window::MappedWindow;
use user_mode_runtime::{
    call, exit, interrupt_acknowledge, interrupt_wait, monotonic_nanoseconds, receive_capability,
    send,
};
use video_terminal::keymap::{EV_KEY, Keyboard};

/// Capability slots, by convention with `kernel/src/user/usb_keyboard_service.rs`.
#[doc(alias = "irq")]
const INTERRUPT: u64 = 0;
const ATTACH: u64 = 1;
const REPORT: u64 = 2;

// SAFETY: the kernel lists the register window on the startup page and maps the pages its register
// mask chose before `_start` runs; this program reads only the capability, operational, port,
// interrupter-0 and doorbell registers, which `register_window` refused to start it without.
static REGS: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::extensible_host_controller_interface::REGISTER_KIND,
        driver_process_contract::extensible_host_controller_interface::MAXIMUM_REGISTER_PAGES
            * PAGE_BYTES,
    )
};
// SAFETY: the kernel lists the DMA window and maps its WORK_PAGES pages read/write before `_start`.
static DMA: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::extensible_host_controller_interface::WORK_KIND,
        driver_process_contract::extensible_host_controller_interface::WORK_PAGES * PAGE_BYTES,
    )
};

/// A window from the startup page, as a bounds-checked [`MappedWindow`] of the length its static
/// declares.
fn mapped(window: &StartupWindow) -> MappedWindow {
    // SAFETY: each `StartupWindow` here was declared on the spawner's promise that it maps the
    // window read/write for the life of the process, which is what `MappedWindow::new` asks.
    unsafe { MappedWindow::new(window.virtual_address(), window.length_bytes()) }
}

/// The control buffer page, inside [`DMA`].
fn control_buffer() -> MappedWindow {
    mapped(&DMA).window(
        direct_memory_access::CONTROL_BUFFER * PAGE_BYTES,
        PAGE_BYTES,
    )
}

/// One millisecond, in the units [`monotonic_nanoseconds`] counts.
const NANOSECONDS_PER_MILLISECOND: u64 = 1_000_000;

/// **How long to wait for a control transfer's status stage** after ringing its doorbell. The
/// controller crate has no bound for a transfer; this is USB 2.0's for a standard request (section
/// 9.2.6.4, five seconds) and Linux's `USB_CTRL_GET_TIMEOUT`.
const CONTROL_TRANSFER_TIMEOUT_MILLISECONDS: u64 = 5000;

/// **How long to wait for the controller to leave the halted state** after setting
/// [`registers::COMMAND_RUN`]. The specification sets no bound, and the controller crate has none;
/// Linux's `xhci_start` waits [`HALT_TIMEOUT_MILLISECONDS`] (its `XHCI_MAX_HALT_USEC`), the bound
/// on the opposite transition, and so does this.
const RUN_TIMEOUT_MILLISECONDS: u64 = HALT_TIMEOUT_MILLISECONDS;

/// **Order ring writes before the doorbell, and a cycle bit's read before the payload it gates.**
/// The NVMe server's barrier and for its reason (`components/src/non_volatile_memory_express.rs`
/// says why it is local rather than shared): the doorbell is a direct store to a device page.
fn barrier() {
    // No `nomem`. The Rust reference (Inline assembly, Options) defines it as a block that "does not
    // read or write to any memory accessible outside of the `asm!` block", which lets the compiler
    // cache values in registers and move loads and stores across it, and it adds that the compiler
    // "also assumes that this `asm!` block does not perform any kind of synchronization with other
    // threads, e.g. via fences". A barrier exists to order memory, so it must not claim either.
    // SAFETY: a barrier has no operands and cannot be unsound; it only constrains ordering.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dmb sy", options(nostack, preserves_flags));
    }
    // SAFETY: as above.
    #[cfg(target_arch = "riscv64")]
    unsafe {
        core::arch::asm!("fence", options(nostack, preserves_flags));
    }
    // SAFETY: as above.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mfence", options(nostack, preserves_flags));
    }
    #[cfg(not(any(
        target_arch = "aarch64",
        target_arch = "riscv64",
        target_arch = "x86_64"
    )))]
    compile_error!("barrier(): name the instruction that orders a ring write before a doorbell");
}

/// A failure: where, and one word of detail.
type Fail = (BringUpStep, u32);

/// The keyboard being served.
#[derive(Clone, Copy)]
struct Attached {
    slot: u8,
    port: u8,
    dci: u8,
}

/// **The driver's whole state.**
struct Host {
    capabilities: Capabilities,
    dma_phys: u64,
    commands: ProducerRing,
    events: EventRing,
    control: ProducerRing,
    interrupt: ProducerRing,
    /// A port change event arrived and has not been looked at.
    ports_changed: bool,
    keyboard: Option<Attached>,
    /// The served keyboard's vendor, product and speed, for the report.
    found: Option<(u16, u16, u8)>,
    last: BootReport,
    keys: Keyboard,
    #[cfg(feature = "xhci_port_probe")]
    probe: probe::Counts,
}

fn deadline(milliseconds: u64) -> u64 {
    monotonic_nanoseconds().saturating_add(milliseconds * NANOSECONDS_PER_MILLISECOND)
}

fn past(deadline: u64) -> bool {
    monotonic_nanoseconds() > deadline
}

fn zero_page(page: u64) {
    for off in (0..PAGE_BYTES).step_by(8) {
        mapped(&DMA).write_volatile::<u64>(page * PAGE_BYTES + off, 0);
    }
}

impl Host {
    fn reg(&self, off: u64) -> u32 {
        mapped(&REGS).read_volatile::<u32>(off)
    }

    fn set_reg(&self, off: u64, v: u32) {
        mapped(&REGS).write_volatile::<u32>(off, v);
    }

    /// A 64-bit register as two aligned dwords, low first, which xHCI 1.2 section 5.1 allows.
    fn set_reg64(&self, off: u64, v: u64) {
        mapped(&REGS).write_volatile::<u32>(off, v as u32);
        mapped(&REGS).write_volatile::<u32>(off + 4, (v >> 32) as u32);
    }

    fn op(&self, off: u64) -> u64 {
        self.capabilities.operational + off
    }

    fn phys(&self, page: u64) -> u64 {
        self.dma_phys + page * PAGE_BYTES
    }

    fn ring_doorbell(&self, slot: u8, target: u32) {
        barrier();
        self.set_reg(self.capabilities.doorbell(slot), target);
    }

    /// Write one TRB, the cycle dword last.
    fn write_trb(page: u64, index: u16, t: TransferRequestBlock) {
        let at = page * PAGE_BYTES + u64::from(index) * 16;
        mapped(&DMA).write_volatile::<u32>(at, t.0[0]);
        mapped(&DMA).write_volatile::<u32>(at + 4, t.0[1]);
        mapped(&DMA).write_volatile::<u32>(at + 8, t.0[2]);
        barrier();
        mapped(&DMA).write_volatile::<u32>(at + 12, t.0[3]);
    }

    fn read_trb(page: u64, index: u16) -> TransferRequestBlock {
        let at = page * PAGE_BYTES + u64::from(index) * 16;
        let d3 = mapped(&DMA).read_volatile::<u32>(at + 12);
        barrier();
        TransferRequestBlock([
            mapped(&DMA).read_volatile::<u32>(at),
            mapped(&DMA).read_volatile::<u32>(at + 4),
            mapped(&DMA).read_volatile::<u32>(at + 8),
            d3,
        ])
    }

    fn put(page: u64, p: TransferRequestBlockPlacement) {
        Host::write_trb(page, p.index, p.transfer_request_block);
        if let Some((at, link)) = p.link {
            Host::write_trb(page, at, link);
        }
    }

    /// Take the next event off the ring, if the controller has written one, and tell it so.
    fn poll_event(&mut self) -> Option<Event> {
        let t = Host::read_trb(direct_memory_access::EVENT_RING, self.events.index());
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
            self.commands.complete(transfer_request_block);
        }
        Some(e)
    }

    /// Poll for an event `wanted` accepts until the [`deadline`] `end`, remembering port changes
    /// and dropping the rest. `None` once `end` passes, however many other events keep arriving.
    fn wait_for(&mut self, end: u64, wanted: &dyn Fn(&Event) -> bool) -> Option<Event> {
        loop {
            if let Some(e) = self.poll_event() {
                if wanted(&e) {
                    return Some(e);
                }
                if matches!(e, Event::PortStatus { .. }) {
                    self.ports_changed = true;
                }
            } else {
                core::hint::spin_loop();
            }
            if past(end) {
                return None;
            }
        }
    }

    /// **Place one TRB on `ring` if it has room.** A full ring means the controller has not
    /// consumed [`ProducerRing::capacity`] TRBs already placed, and placing another would overwrite
    /// one of them.
    fn place(
        ring: &mut ProducerRing,
        page: u64,
        trb: TransferRequestBlock,
    ) -> Option<TransferRequestBlockPlacement> {
        let p = ring.try_enqueue(trb)?;
        Host::put(page, p);
        Some(p)
    }

    /// **One command, to its completion.** The slot the completion names, on success.
    /// A full command ring is a [`BringUpStep::CommandTimeout`]: earlier commands were never
    /// completed.
    fn command(&mut self, trb: TransferRequestBlock) -> Result<u8, Fail> {
        let Some(p) = Host::place(&mut self.commands, direct_memory_access::COMMAND_RING, trb)
        else {
            return Err((BringUpStep::CommandTimeout, trb.kind() as u32));
        };
        let at = self.commands.entry_physical_address(p.index);
        self.ring_doorbell(0, 0);
        match self.wait_for(
            deadline(COMMAND_COMPLETION_TIMEOUT_MILLISECONDS),
            &|e| matches!(e, Event::Command { transfer_request_block, .. } if *transfer_request_block == at),
        ) {
            Some(Event::Command { code, slot, .. }) if code == completion::SUCCESS => Ok(slot),
            Some(Event::Command { code, .. }) => Err((BringUpStep::CommandFailed, u32::from(code))),
            _ => Err((BringUpStep::CommandTimeout, trb.kind() as u32)),
        }
    }

    /// **One control transfer on endpoint 0 of `slot`**, data into the control buffer. The number
    /// of bytes the data stage moved, on success. A full control ring is a
    /// [`BringUpStep::TransferTimeout`]: earlier transfers were never completed.
    fn transfer(&mut self, slot: u8, setup: SetupPacket) -> Result<usize, Fail> {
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
        let mut trial = self.control;
        let stages = 2 + usize::from(len > 0);
        if (0..stages).any(|_| {
            trial
                .try_enqueue(TransferRequestBlock::status(false))
                .is_none()
        }) {
            return Err(timeout);
        }
        let ring = direct_memory_access::CONTROL_RING;
        let Some(_) = Host::place(
            &mut self.control,
            ring,
            TransferRequestBlock::setup(setup.to_u64(), transfer_type),
        ) else {
            return Err(timeout);
        };
        let mut data_at = None;
        if len > 0 {
            let buffer = self.phys(direct_memory_access::CONTROL_BUFFER);
            let Some(p) = Host::place(
                &mut self.control,
                ring,
                TransferRequestBlock::data(buffer, len, inbound),
            ) else {
                return Err(timeout);
            };
            data_at = Some(self.control.entry_physical_address(p.index));
        }
        let Some(p) = Host::place(
            &mut self.control,
            ring,
            TransferRequestBlock::status(len > 0 && inbound),
        ) else {
            return Err(timeout);
        };
        let status_at = self.control.entry_physical_address(p.index);
        self.ring_doorbell(slot, 1);

        let mut moved = usize::from(len);
        // One deadline for the whole transfer, so events for its earlier stages cannot keep
        // renewing it.
        let end = deadline(CONTROL_TRANSFER_TIMEOUT_MILLISECONDS);
        loop {
            let e = self.wait_for(
                end,
                &|e| matches!(e, Event::Transfer { slot: s, endpoint: 1, .. } if *s == slot),
            );
            let Some(Event::Transfer {
                transfer_request_block: trb,
                residual,
                code,
                ..
            }) = e
            else {
                return Err(timeout);
            };
            // A stall consumed the TRB it names too; the reset and dequeue move in `recover`
            // abandon the rest, and the next transfer's completion frees them.
            self.control.complete(trb);
            match code {
                completion::SUCCESS | completion::SHORT_PACKET if trb == status_at => {
                    barrier();
                    return Ok(moved);
                }
                completion::SUCCESS | completion::SHORT_PACKET if Some(trb) == data_at => {
                    moved = usize::from(len).saturating_sub(residual as usize);
                }
                completion::SUCCESS | completion::SHORT_PACKET => {}
                code => {
                    #[cfg(feature = "xhci_port_probe")]
                    Host::probe_transfer_failed(setup, code);
                    // A stall halts the endpoint; until it is reset and its ring moved past what
                    // the failed transfer left, nothing else on endpoint 0 runs.
                    self.recover(slot, 1, true)?;
                    return Err((BringUpStep::TransferFailed, u32::from(code)));
                }
            }
        }
    }

    /// Reset a halted endpoint and point it at the ring's next free entry.
    fn recover(&mut self, slot: u8, dci: u8, control: bool) -> Result<(), Fail> {
        let reset = self.command(TransferRequestBlock::reset_endpoint(slot, dci));
        #[cfg(feature = "xhci_port_probe")]
        Host::probe_recovery(
            probe::ControlStallStep::ResetEndpoint,
            &reset,
            u64::from(slot) | u64::from(dci) << 8,
        );
        reset?;
        let pointer = if control {
            self.control.dequeue_pointer()
        } else {
            self.interrupt.dequeue_pointer()
        };
        let moved = self.command(TransferRequestBlock::set_dequeue(pointer, slot, dci));
        #[cfg(feature = "xhci_port_probe")]
        Host::probe_recovery(probe::ControlStallStep::SetDequeue, &moved, pointer);
        moved?;
        Ok(())
    }

    fn input_context(&self, index: u8, words: [u32; 8]) {
        let at = direct_memory_access::INPUT_CONTEXT * PAGE_BYTES
            + context::input_offset(index, self.capabilities.context_bytes);
        for (i, w) in words.iter().enumerate() {
            mapped(&DMA).write_volatile::<u32>(at + 4 * i as u64, *w);
        }
    }

    /// **Bring one connected root port's device up to a served keyboard**, or say why not.
    fn attach(&mut self, port_number: u8) -> Result<Attached, Fail> {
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
                    return Err((BringUpStep::PortResetTimeout, port_number.into()));
                }
                core::hint::spin_loop();
            }
            let sc = self.reg(portsc);
            self.set_reg(portsc, port::write_value(sc, port::RESET_CHANGE));
            if sc & port::ENABLED == 0 {
                return Err((BringUpStep::PortNotEnabled, sc));
            }
        }
        #[cfg(feature = "xhci_port_probe")]
        self.probe_connect(port_number, 2);
        let speed = port::speed_of(self.reg(portsc));
        let Some(packet0) = port::default_control_packet(speed) else {
            return Err((BringUpStep::UnknownSpeed, speed.into()));
        };
        let slot = self.command(TransferRequestBlock::enable_slot())?;
        match self.configure(slot, port_number, speed, packet0) {
            Ok(a) => Ok(a),
            Err(f) => {
                let _ = self.command(TransferRequestBlock::disable_slot(slot));
                Err(f)
            }
        }
    }

    /// **Give the device in `slot` fresh rings and contexts, then address it**: the slot context
    /// and endpoint 0, at the packet size its speed implies until its descriptor says otherwise.
    fn address(&mut self, slot: u8, port_number: u8, speed: u8, packet0: u16) -> Result<(), Fail> {
        // Fresh rings and contexts for this device: a stale TRB carrying the new lap's cycle bit
        // would be run by the controller as if it had just been written.
        for page in [
            direct_memory_access::DEVICE_CONTEXT,
            direct_memory_access::CONTROL_RING,
            direct_memory_access::INTERRUPT_RING,
            direct_memory_access::INPUT_CONTEXT,
        ] {
            zero_page(page);
        }
        self.control = ProducerRing::new(
            self.phys(direct_memory_access::CONTROL_RING),
            direct_memory_access::RING_ENTRIES,
        );
        self.interrupt = ProducerRing::new(
            self.phys(direct_memory_access::INTERRUPT_RING),
            direct_memory_access::RING_ENTRIES,
        );
        #[cfg(feature = "xhci_port_probe")]
        self.probe_new_device();
        mapped(&DMA).write_volatile::<u64>(
            direct_memory_access::DEVICE_CONTEXT_ARRAY * PAGE_BYTES + 8 * u64::from(slot),
            self.phys(direct_memory_access::DEVICE_CONTEXT),
        );

        // Address Device: the slot context and endpoint 0.
        self.input_context(0, context::input_control(0b11, 0));
        self.input_context(1, context::slot(speed, port_number, 1));
        self.input_context(
            2,
            context::control_endpoint(packet0, self.control.dequeue_pointer()),
        );
        self.command(TransferRequestBlock::address_device(
            self.phys(direct_memory_access::INPUT_CONTEXT),
            slot,
        ))?;
        Ok(())
    }

    fn configure(
        &mut self,
        slot: u8,
        port_number: u8,
        speed: u8,
        packet0: u16,
    ) -> Result<Attached, Fail> {
        self.address(slot, port_number, speed, packet0)?;

        // The first eight bytes say endpoint 0's real packet size.
        let n = self.transfer(slot, SetupPacket::get_descriptor(descriptor::DEVICE, 0, 8))?;
        if n < 8 {
            return Err((BringUpStep::BadDeviceDescriptor, n as u32));
        }
        let b0 = control_buffer().read_volatile::<u8>(7);
        let Some(packet) =
            bus_speed(speed).and_then(|bus| descriptor::control_maximum_packet_bytes(b0, bus))
        else {
            return Err((BringUpStep::BadControlPacket, b0.into()));
        };
        if packet != packet0 {
            zero_page(direct_memory_access::INPUT_CONTEXT);
            self.input_context(0, context::input_control(0b10, 0));
            self.input_context(
                2,
                context::control_endpoint(packet, self.control.dequeue_pointer()),
            );
            self.command(TransferRequestBlock::evaluate_context(
                self.phys(direct_memory_access::INPUT_CONTEXT),
                slot,
            ))?;
        }

        let n = self.transfer(
            slot,
            SetupPacket::get_descriptor(
                descriptor::DEVICE,
                0,
                descriptor::DEVICE_DESCRIPTOR_BYTES as u16,
            ),
        )?;
        // SAFETY: the controller finished writing the buffer before the status stage's completion,
        // which `transfer` waited for and fenced; nothing writes it until the next transfer.
        let device = DeviceDescriptor::parse(&unsafe { control_buffer().as_slice() }[..n])
            .map_err(|_| (BringUpStep::BadDeviceDescriptor, n as u32))?;
        #[cfg(feature = "xhci_port_probe")]
        self.probe_control_stall(slot);

        let n = self.transfer(
            slot,
            SetupPacket::get_descriptor(
                descriptor::CONFIGURATION,
                0,
                descriptor::CONFIGURATION_HEADER_BYTES as u16,
            ),
        )?;
        // SAFETY: as above.
        let header = ConfigurationHeader::parse(&unsafe { control_buffer().as_slice() }[..n])
            .map_err(|r| (BringUpStep::NotABootKeyboard, refusal_code(r)))?;
        let total = header.total_length.min(PAGE_BYTES as u16);
        let n = self.transfer(
            slot,
            SetupPacket::get_descriptor(descriptor::CONFIGURATION, 0, total),
        )?;
        // SAFETY: as above.
        let keyboard =
            usb::descriptor::find_boot_keyboard(&unsafe { control_buffer().as_slice() }[..n])
                .map_err(|r| (BringUpStep::NotABootKeyboard, refusal_code(r)))?;

        self.transfer(slot, SetupPacket::set_configuration(keyboard.configuration))?;
        // Both tolerated when stalled: some keyboards refuse SET_PROTOCOL and report boot anyway,
        // and SET_IDLE is optional for a boot device (HID 1.11 section 7.2.4).
        let _ = self.transfer(slot, SetupPacket::set_boot_protocol(keyboard.interface));
        let _ = self.transfer(slot, SetupPacket::set_idle_forever(keyboard.interface));

        // Configure Endpoint: the interrupt IN endpoint, its ring, its interval.
        let dci = context::endpoint_index(keyboard.endpoint);
        zero_page(direct_memory_access::INPUT_CONTEXT);
        self.input_context(0, context::input_control(1 | 1 << dci, 0));
        self.input_context(1, context::slot(speed, port_number, dci));
        self.input_context(
            dci + 1,
            context::endpoint(
                context::EndpointType::InterruptIn,
                keyboard.maximum_packet_bytes,
                extensible_host_controller_interface::interrupt_interval(speed, keyboard.interval),
                self.interrupt.dequeue_pointer(),
                REPORT_BYTES as u16,
            ),
        );
        self.command(TransferRequestBlock::configure_endpoint(
            self.phys(direct_memory_access::INPUT_CONTEXT),
            slot,
        ))?;

        let attached = Attached {
            slot,
            port: port_number,
            dci,
        };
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
        self.found = Some((device.vendor, device.product, speed));
        Ok(attached)
    }

    /// Queue one report read into `buffer`. Nothing is queued when the interrupt ring is full,
    /// which only a controller that completes TRBs it never consumed can bring about.
    fn queue_report(&mut self, k: Attached, buffer: u64) {
        if Host::place(
            &mut self.interrupt,
            direct_memory_access::INTERRUPT_RING,
            TransferRequestBlock::normal(buffer, REPORT_BYTES as u16),
        )
        .is_some()
        {
            #[cfg(feature = "xhci_port_probe")]
            self.probe_interrupt_ring(k);
            self.ring_doorbell(k.slot, u32::from(k.dci));
        }
    }
}

/// **The bus speed `usb` checks endpoint 0's packet size against**, from an xHCI port speed id
/// (xHCI 1.2 Table 7-13). The controller crate exports only the full-speed id, so the others are
/// told apart by the default packet size it gives each one. `None` for an id it does not know.
fn bus_speed(speed: u8) -> Option<descriptor::Speed> {
    if context::is_superspeed(speed) {
        return Some(descriptor::Speed::Super);
    }
    if speed == port::speed::FULL {
        return Some(descriptor::Speed::Full);
    }
    match port::default_control_packet(speed) {
        Some(8) => Some(descriptor::Speed::Low),
        Some(64) => Some(descriptor::Speed::High),
        _ => None,
    }
}

/// A `usb::Refusal` as one report word.
fn refusal_code(r: usb::Refusal) -> u32 {
    match r {
        usb::Refusal::Truncated => 1,
        usb::Refusal::NotThatDescriptor => 2,
        usb::Refusal::Malformed { .. } => 3,
        usb::Refusal::NoBootKeyboard => 4,
        usb::Refusal::NoInterruptIn { .. } => 5,
        usb::Refusal::PacketTooSmall { .. } => 6,
    }
}

impl Host {
    /// **Halt, reset, lay out, run.** The controller is the driver's from here; the kernel only
    /// found it, took it from the firmware and confined it.
    fn bring_up(h: Handoff) -> Result<Host, Fail> {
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
                phys(direct_memory_access::COMMAND_RING),
                direct_memory_access::RING_ENTRIES,
            ),
            events: EventRing::new(
                phys(direct_memory_access::EVENT_RING),
                direct_memory_access::RING_ENTRIES,
            ),
            control: ProducerRing::new(
                phys(direct_memory_access::CONTROL_RING),
                direct_memory_access::RING_ENTRIES,
            ),
            interrupt: ProducerRing::new(
                phys(direct_memory_access::INTERRUPT_RING),
                direct_memory_access::RING_ENTRIES,
            ),
            ports_changed: false,
            keyboard: None,
            found: None,
            last: BootReport::RELEASED,
            keys: Keyboard::new(),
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
    fn halt_and_reset(&self, dma_pages: u32) -> Result<(), Fail> {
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
                self.capabilities.scratchpads,
            )
        {
            return Err((
                BringUpStep::RegionTooSmall,
                self.capabilities.scratchpads.into(),
            ));
        }
        Ok(())
    }

    /// Lay out the slot array, the command ring and the event ring, and enable interrupter 0.
    fn lay_out(&self) {
        let phys = |page: u64| self.dma_phys + page * PAGE_BYTES;
        // One slot: this driver serves one device at a time, and gives a slot back before it
        // asks for another.
        let config = self.op(registers::CONFIGURATION_REGISTER);
        self.set_reg(config, (self.reg(config) & !0xff) | 1);

        // The slot array, its entry 0 the scratchpad array when the controller wants one.
        if self.capabilities.scratchpads > 0 {
            for i in 0..u64::from(self.capabilities.scratchpads) {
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
            self.events.dequeue_pointer(),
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
    fn run(&self) -> Result<(), Fail> {
        let usbcmd = self.op(registers::USB_COMMAND_REGISTER);
        let usbsts = self.op(registers::USB_STATUS_REGISTER);
        self.set_reg(
            usbcmd,
            registers::COMMAND_RUN | registers::COMMAND_INTERRUPTS,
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
    fn power_ports(&self) {
        let mut powered = false;
        for n in 1..=self.capabilities.maximum_ports {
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
            let end = deadline(port::POWER_ON_WAIT_MILLISECONDS);
            while !past(end) {
                core::hint::spin_loop();
            }
        }
    }

    /// **Wait until every root port's connection has held still** ([`port::PortDebounce`]), so the
    /// boot-time scan reads what is plugged in rather than what the controller has re-detected
    /// so far. `false` when the ports were still changing at the timeout. Nothing here is the
    /// answer: a device that arrives later is attached from its connect change, in
    /// [`Host::service_ports`].
    fn settle_ports(&self) -> bool {
        let settled = self.hold_still(&|h: &Host| h.connections());
        #[cfg(feature = "xhci_port_probe")]
        self.probe_debounced(0);
        settled
    }

    /// **Debounce one port** whose connect change just arrived, as Linux's hub driver does before
    /// it resets a new device: `true` when its connection held for [`port::DEBOUNCE_STABLE_MILLISECONDS`]
    /// and it is still connected. A bouncing plug is reset once it stops bouncing, not mid-bounce.
    fn debounce(&self, n: u8) -> bool {
        let only = |h: &Host| {
            let mut bits = [0u32; 8];
            if h.port_status(n) & port::CONNECTED != 0 {
                bits[usize::from(n / 32)] = 1 << (n % 32);
            }
            bits
        };
        let held = self.hold_still(&only);
        #[cfg(feature = "xhci_port_probe")]
        self.probe_debounced(n);
        held && self.port_status(n) & port::CONNECTED != 0
    }

    /// Read `read` every [`port::DEBOUNCE_STEP_MILLISECONDS`] until [`port::PortDebounce`] says it held still
    /// (`true`) or gave up (`false`).
    fn hold_still(&self, read: &dyn Fn(&Host) -> port::Connections) -> bool {
        let began = monotonic_nanoseconds() / NANOSECONDS_PER_MILLISECOND;
        let first = read(self);
        let mut settle = port::PortDebounce::new(began, first);
        #[cfg(feature = "xhci_port_probe")]
        let (mut previous, mut bounces, mut samples) = (first, 0u16, 0u16);
        loop {
            let end = deadline(port::DEBOUNCE_STEP_MILLISECONDS);
            while !past(end) {
                core::hint::spin_loop();
            }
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
            };
            #[cfg(feature = "xhci_port_probe")]
            self.probe_hold_still(held, bounces, samples, now - began);
            return held;
        }
    }

    /// Port `n`'s status and control register, or 0 for a port the controller does not have (so it
    /// reads as not connected and with no change pending).
    fn port_status(&self, n: u8) -> u32 {
        self.capabilities
            .port_status_and_control(n)
            .map_or(0, |at| self.reg(at))
    }

    /// Every root port's `CCS`, one bit per port.
    fn connections(&self) -> port::Connections {
        let mut bits = [0u32; 8];
        for n in 1..=self.capabilities.maximum_ports {
            if self.port_status(n) & port::CONNECTED != 0 {
                bits[usize::from(n / 32)] |= 1 << (n % 32);
            }
        }
        bits
    }

    /// **Try every connected port until one is a keyboard.** `(connected, last refusal)`.
    fn scan(&mut self) -> (u8, u64) {
        let mut connected = 0;
        let mut refused = 0;
        for n in 1..=self.capabilities.maximum_ports {
            if self.port_status(n) & port::CONNECTED == 0 {
                continue;
            }
            connected += 1;
            #[cfg(feature = "xhci_port_probe")]
            self.probe_connect(n, 0);
            if self.keyboard.is_some() {
                continue;
            }
            match self.attach(n) {
                Ok(k) => self.keyboard = Some(k),
                Err((step, detail)) => refused = report::failure_report(step, n, detail),
            }
        }
        (connected, refused)
    }

    /// **A port changed**: give back the slot of a keyboard that left, and look at a port that
    /// gained a device when nothing is being served.
    fn service_ports(&mut self) {
        for n in 1..=self.capabilities.maximum_ports {
            let Some(at) = self.capabilities.port_status_and_control(n) else {
                continue;
            };
            let sc = self.reg(at);
            let changed = sc & port::CHANGES;
            if changed != 0 {
                self.set_reg(at, port::write_value(sc, changed));
            }
            #[cfg(feature = "xhci_port_probe")]
            if sc & port::CONNECTED != 0 && changed & port::CONNECT_CHANGE != 0 {
                self.probe_connect(n, 1);
            }
            match self.keyboard {
                Some(k) if k.port == n && sc & port::CONNECTED == 0 => {
                    let _ = self.command(TransferRequestBlock::disable_slot(k.slot));
                    self.keyboard = None;
                    self.found = None;
                }
                None if sc & port::CONNECTED != 0 && changed & port::CONNECT_CHANGE != 0 => {
                    if !self.debounce(n) {
                        continue;
                    }
                    if let Ok(k) = self.attach(n) {
                        self.keyboard = Some(k);
                    }
                }
                _ => {}
            }
        }
    }

    /// **One interrupt-endpoint completion**: decode the report, type what changed, requeue.
    fn report_arrived(&mut self, out: u64, trb: u64, residual: u32, code: u8) {
        let Some(k) = self.keyboard else { return };
        if code != completion::SUCCESS && code != completion::SHORT_PACKET {
            // A halted endpoint: reset it and queue fresh reads. A device that left is noticed by
            // its port change instead, and this fails harmlessly. The failed TRB and those before
            // it are consumed; the reads after it are abandoned by the dequeue move, and the next
            // completion frees them.
            self.interrupt.complete(trb);
            if self.recover(k.slot, k.dci, false).is_ok() {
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
        if !self.interrupt.complete(trb) {
            return;
        }
        let sent = Host::read_trb(direct_memory_access::INTERRUPT_RING, index as u16);
        let buffer = u64::from(sent.0[0]) | u64::from(sent.0[1]) << 32;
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
            let mut typed = Typed::new(out);
            let keys = &mut self.keys;
            changes(&self.last, &now, &mut |usage, pressed| {
                // A usage with no evdev code has no key to press, so it is skipped here.
                let Some(code) = evdev_code(usage) else {
                    return;
                };
                if let Some(b) = keys.event(EV_KEY, code, u32::from(pressed)) {
                    for &c in b.as_slice() {
                        typed.push(c);
                    }
                }
            });
            typed.flush();
            self.last = now;
        }
        self.queue_report(k, buffer);
    }
}

/// **Bytes for the line discipline, eight to a `CALL`**: `OPERATION_BYTES` packs up to eight in
/// one word, the framing `input` and `keyboard_driver` already use on the same endpoint.
struct Typed {
    out: u64,
    buf: [u8; 8],
    n: usize,
}

impl Typed {
    fn new(out: u64) -> Typed {
        Typed {
            out,
            buf: [0; 8],
            n: 0,
        }
    }

    fn push(&mut self, b: u8) {
        self.buf[self.n] = b;
        self.n += 1;
        if self.n == self.buf.len() {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.n == 0 {
            return;
        }
        let mut word = 0u64;
        for (i, &b) in self.buf[..self.n].iter().enumerate() {
            word |= u64::from(b) << (8 * i);
        }
        call(
            self.out,
            proto::req(proto::OPERATION_BYTES, self.n as u64),
            word,
        );
        self.n = 0;
    }
}

user_mode_runtime::program_entry!(start);

fn start(arg0: u64, arg1: u64, arg2: u64) -> ! {
    let Some(h) = Handoff::unpack([arg0, arg1, arg2]) else {
        send(
            REPORT,
            report::BRING_UP_FAILED,
            report::failure_report(BringUpStep::BadHandoff, 0, 0),
            arg1,
        );
        exit();
    };
    let mut host = match Host::bring_up(h) {
        Ok(host) => host,
        Err((step, detail)) => {
            send(
                REPORT,
                report::BRING_UP_FAILED,
                report::failure_report(step, 0, detail),
                0,
            );
            exit();
        }
    };
    #[cfg(feature = "xhci_port_probe")]
    host.probe_bring_up();
    let settled = host.settle_ports();
    let (connected, refused) = host.scan();
    match (host.keyboard, host.found) {
        (Some(k), Some((vendor, product, speed))) => send(
            REPORT,
            report::KEYBOARD_FOUND,
            report::keyboard_report(k.port, speed, vendor, product),
            u64::from(k.dci),
        ),
        _ => send(
            REPORT,
            report::NO_KEYBOARD_FOUND,
            report::ports_report(host.capabilities.maximum_ports, connected, settled),
            refused,
        ),
    };

    // **The attach handshake, first and alone**: the progenitor's `SEND_CAPABILITY` waits for this
    // receive, so nothing that could fail goes before it. What arrives is `WRITE` on the line
    // discipline's endpoint, and it is the only destination this program ever names.
    let (_, out, _) = receive_capability(ATTACH);

    loop {
        interrupt_wait(INTERRUPT);
        // Clear the pending bits before draining, so an event that lands after the drain raises
        // the interrupt again rather than waiting for the next one.
        host.set_reg(
            host.capabilities
                .interrupter(registers::INTERRUPTER_MANAGEMENT_REGISTER),
            registers::INTERRUPTER_MANAGEMENT_ENABLE | registers::INTERRUPTER_MANAGEMENT_PENDING,
        );
        host.set_reg(
            host.op(registers::USB_STATUS_REGISTER),
            registers::STATUS_EVENT_INTERRUPT | registers::STATUS_PORT_CHANGE,
        );
        while let Some(e) = host.poll_event() {
            match e {
                Event::Transfer {
                    transfer_request_block: trb,
                    residual,
                    code,
                    slot,
                    endpoint,
                } if host
                    .keyboard
                    .is_some_and(|k| k.slot == slot && k.dci == endpoint) =>
                {
                    host.report_arrived(out, trb, residual, code);
                }
                Event::PortStatus { .. } => host.ports_changed = true,
                _ => {}
            }
        }
        interrupt_acknowledge(INTERRUPT);
        if host.ports_changed {
            host.ports_changed = false;
            host.service_ports();
        }
    }
}

user_mode_runtime::panic_handler!();

#[cfg(feature = "xhci_port_probe")]
mod probe {
    //! **The driver's half of the xHCI bench probe** (milestone 1060 (the outside review's
    //! findings land before its first release)), compiled only under `components/xhci_port_probe`: it sends what only the driver
    //! sees to the kernel as `driver_process_contract`'s probe records, and the kernel prints them.
    //! It also does two things the driver otherwise never does: a storm of No Op commands at
    //! bring-up, to lap the command ring twice, and a request on endpoint 0 that the device must
    //! stall, after each device is addressed.
    //!
    //! Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.

    use core::cell::Cell;

    use driver_process_contract::extensible_host_controller_interface::BringUpStep;
    pub(super) use driver_process_contract::extensible_host_controller_interface_probe::ControlStallStep;
    use driver_process_contract::extensible_host_controller_interface_probe::{
        self as probe, ProbeRecordKind,
    };
    use extensible_host_controller_interface::{
        TransferRequestBlock, completion, direct_memory_access, registers,
    };
    use usb::descriptor::{self, DeviceDescriptor};
    use usb::request::SetupPacket;

    use super::{Attached, DMA, Fail, Host, REPORT, control_buffer, mapped, send};

    /// `DEVICE_QUALIFIER` (USB 2.0 Table 9-5), which a full- or low-speed-only device, and a USB 3
    /// device at 5 Gb/s or faster, answers with a Request Error (a stall): USB 2.0 section 9.6.2, USB 3.2
    /// section 9.4.3.
    const DEVICE_QUALIFIER: u8 = 6;

    /// **The fallback request every device must refuse**: a standard device-to-host request with
    /// `bRequest` 0xff, which USB 2.0 Table 9-4 does not define, so section 9.2.7 makes it a Request
    /// Error. Sent only when the device answered `DEVICE_QUALIFIER`.
    const UNDEFINED_REQUEST: SetupPacket = SetupPacket {
        request_type: 0x80,
        request: 0xff,
        value: 0,
        index: 0,
        length: 2,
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
    fn code_of(result: &Result<u8, Fail>) -> u64 {
        match result {
            Ok(_) => u64::from(completion::SUCCESS),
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
            let array = direct_memory_access::SCRATCHPAD_ARRAY
                * extensible_host_controller_interface::PAGE_BYTES;
            let mut matching = 0u32;
            for i in 0..u64::from(self.capabilities.scratchpads) {
                let entry = mapped(&DMA).read_volatile::<u64>(array + 8 * i);
                let meant = self.phys(
                    driver_process_contract::extensible_host_controller_interface::WORK_PAGES + i,
                );
                matching += u32::from(entry == meant);
            }
            let slot_zero = mapped(&DMA).read_volatile::<u64>(
                direct_memory_access::DEVICE_CONTEXT_ARRAY
                    * extensible_host_controller_interface::PAGE_BYTES,
            );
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
            let base = self.commands.entry_physical_address(0);
            let (mut successes, mut laps, mut wrapped, mut failure) = (0u32, 0u16, 0u16, 0u64);
            for _ in 0..total {
                let at = self.commands.dequeue_pointer() & !0xf;
                let result = self.command(TransferRequestBlock(probe::no_operation_command()));
                laps += u16::from(self.commands.dequeue_pointer() & !0xf == base);
                if result.is_err() {
                    failure = code_of(&result);
                    break;
                }
                successes += 1;
                wrapped += u16::from(at == base && laps > 0);
            }
            let link = Host::read_trb(
                direct_memory_access::COMMAND_RING,
                direct_memory_access::RING_ENTRIES - 1,
            );
            record(
                ProbeRecordKind::NoOperationStorm,
                total,
                probe::storm_report(successes, laps, wrapped),
                u64::from(link.0[3]) | failure << 32,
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
            if pointer & !0xf != self.interrupt.entry_physical_address(0) {
                return;
            }
            self.probe.interrupt_laps += 1;
            record(
                ProbeRecordKind::InterruptRingLap,
                self.probe.interrupt_laps,
                u64::from(k.slot) | u64::from(k.dci) << 8,
                pointer,
            );
        }

        /// A new device's interrupt ring starts at lap 0.
        pub(super) fn probe_new_device(&mut self) {
            self.probe.interrupt_laps = 0;
        }

        /// Check 3: port `n` has a device, seen at `when` (0 the boot scan, 1 a connect change, 2
        /// after its port reset).
        pub(super) fn probe_connect(&self, n: u8, when: u64) {
            record(
                ProbeRecordKind::Connect,
                n.into(),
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
        pub(super) fn probe_transfer_failed(setup: SetupPacket, code: u8) {
            record(
                ProbeRecordKind::ControlStall,
                ControlStallStep::TransferFailed as u32,
                code.into(),
                setup.to_u64(),
            );
        }

        /// Check 7: each recovery command's completion code.
        pub(super) fn probe_recovery(
            step: ControlStallStep,
            result: &Result<u8, Fail>,
            detail: u64,
        ) {
            record(
                ProbeRecordKind::ControlStall,
                step as u32,
                code_of(result),
                detail,
            );
        }

        /// Check 7: with `slot` addressed, ask for what it must refuse, which `transfer` and
        /// `recover` record as it stalls and recovers, then read its device descriptor again.
        pub(super) fn probe_control_stall(&mut self, slot: u8) {
            for setup in [
                SetupPacket::get_descriptor(DEVICE_QUALIFIER, 0, 10),
                UNDEFINED_REQUEST,
            ] {
                match self.transfer(slot, setup) {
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
                slot,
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
                            completion::SUCCESS,
                            n as u64 | u64::from(d.vendor) << 16 | u64::from(d.product) << 32,
                        ),
                        Err(_) => (completion::SUCCESS, n as u64),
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
}
