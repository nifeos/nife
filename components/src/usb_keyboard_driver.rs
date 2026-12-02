//! **The USB keyboard driver** (milestone 242 (USB host and HID, because on commodity hardware the
//! keyboard is not a UART); nifeos/record:notes/usb.md): a confined userspace xHCI driver that finds a boot
//! keyboard on a root port or behind hubs and turns its reports into the bytes a terminal
//! understands.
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
//! - mapped: the xHCI register file **less the MSI-X pages**, and the work pages of its DMA
//!   region, a device page for each hub and the keyboard among them. The IOMMU confines the controller to the region and any firmware-reserved region (an
//!   RMRR) VT-d requires mapped, so an address written into a ring reaches nothing else.
//! - denied: the matching list is in `kernel/src/user/usb_keyboard_service.rs`.

//! # BUGS
//!
//! - **At most eight hubs** at once, and five deep, the most a route names. A hub found with no
//!   device page to spare is refused, so the last page is always free for a keyboard.
//! - **USB 3 hubs are served through their USB 2 half.** A USB 3 hub descriptor is refused,
//!   so a USB 3 speed device behind one is not found; a USB 2 keyboard behind it is.
//! - **A hub with a translator per port runs with one** (alternate setting 0), which serves a
//!   keyboard and only shares the translator's time between ports.
//! - **One keyboard.** The first found is served; a second is ignored until the first is unplugged.
//!   A device that arrives on a hub port while a keyboard is served has its port disabled, and one
//!   already present when the keyboard leaves is not looked at until it is replugged.
//! - **A hub port the hub or the driver disabled, or that lost power,** is not tried again: its
//!   device is found when it, or the hub, is replugged. One failed port request is enough. A hub
//!   whose interrupt endpoint cannot be recovered is likewise ignored until it is replugged.
//! - **A hub that goes silent after resetting a port** can leave that port's device at address 0,
//!   since no hub is left to ask to disable it. A device enumerated next could share the address.
//! - **Hub power is not budgeted.** A bus-powered hub's ports are powered whatever they draw.
//! - **No key repeat, no lock keys, no LEDs** (`partsfoundry/universal_serial_bus_host`'s BUGS): holding a key types it once.
//! - **Bring-up polls the event ring**, with bounds from the specification (nifeos/record:notes/usb.md).
//!   A wait that reaches its bound fails the step it was in; it never hangs.
//! - **A key pressed while a hub's ports are brought up is typed when that ends.** The driver takes
//!   no other work meanwhile, and the keyboard holds what does not fit in the reads queued.
//! - **Every changed hub port is served in turn**, a tenth of a second if empty and about four at
//!   most, so a hub that claims 255 unstable ports can hold up boot or typing for 17 minutes.
//! - **A slot the controller refuses to disable** has its page used again all the same.
//! - **A hub whose port status replies are refused** names the port again at each interval, and
//!   the driver asks again each time.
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

use core::num::NonZeroU8;

use driver_process_contract::extensible_host_controller_interface::{
    self as report, BringUpStep, Handoff, direct_memory_access,
};
use extensible_host_controller_interface::context::{SlotContext, TransactionTranslatorThinkTime};
use extensible_host_controller_interface::{
    COMMAND_COMPLETION_TIMEOUT_MILLISECONDS, CONTROLLER_RESET_TIMEOUT_MILLISECONDS, Capabilities,
    CompletionCode, DeviceContextIndex, Direction, Event, EventRing, HALT_TIMEOUT_MILLISECONDS,
    PortNumber, PortSpeed, ProducerRing, SlotId, TransferByteCount, TransferRequestBlock,
    TransferRequestBlockPlacement, TransferType, context, port, registers,
};
use moho_abi::layout::PAGE_BYTES;
use startup_page_contract::StartupWindow;
use terminal_contract as proto;
use universal_serial_bus_host::boot_keyboard::{
    BootKeyboard, BootKeyboardError, BootReport, KeyAction, REPORT_BYTES, changes, evdev_code,
    find_boot_keyboard, set_boot_protocol, set_idle_forever,
};
use universal_serial_bus_host::descriptor::{
    self, ConfigurationHeader, DescriptorError, DeviceDescriptor,
};
use universal_serial_bus_host::hub::{
    self, HUB_DESCRIPTOR_MAXIMUM_BYTES, HubChange, HubDescriptor, HubError, HubStatus, PortAction,
    PortConnection, PortConnectionError, PortFeature, PortProgress, StatusChange, StatusReplyError,
    clear_hub_change, clear_port_feature, find_hub, get_hub_descriptor, get_hub_status,
    power_on_every_port,
};
use universal_serial_bus_host::request::{self, Recipient, RequestKind, RequestType, SetupPacket};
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

/// **How long one hub port may take** to settle, reset and recover. A hub that reports a new
/// connection at every reset would restart that work without end, and the port plan leaves giving
/// up to its host. Two of the plan's longest runs: a one second debounce, a half second reset and
/// a quarter second recovery each, rounded up.
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
const HUB_PORT_TIMEOUT_MILLISECONDS: u64 = 4000;

/// The report detail of a hub port that took longer than [`HUB_PORT_TIMEOUT_MILLISECONDS`], beside
/// [`port_code`]'s.
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
const HUB_PORT_TIMED_OUT: u32 = 21;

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

/// How many devices the driver holds a slot for at once, as an array length.
const DEVICES: usize = direct_memory_access::MAXIMUM_DEVICES as usize;

/// The keyboard being served: which device it is, and its interrupt endpoint.
#[derive(Clone, Copy)]
struct Attached {
    device: usize,
    slot: SlotId,
    dci: DeviceContextIndex,
}

/// **A device the driver holds a slot for**, on device page `DEVICE_PAGES + index`.
#[derive(Clone, Copy)]
struct Device {
    slot: SlotId,
    /// Endpoint 0's ring, on the device's page.
    control: ProducerRing,
    /// The slot context last handed to the controller.
    context: SlotContext,
    /// The hub the device is on, as an index into [`Host::devices`]; `None` on a root port.
    parent: Option<usize>,
    /// The port of that hub, or the root port, the device is on.
    port: u8,
    role: Role,
}

/// What a device turned out to be.
#[derive(Clone, Copy)]
enum Role {
    /// Its descriptors are still being read.
    Enumerating,
    /// The keyboard being served.
    Keyboard,
    /// A hub, configured and powered.
    Hub(HubState),
}

/// A configured hub: its descriptor, and the status change endpoint's ring.
#[derive(Clone, Copy)]
struct HubState {
    descriptor: HubDescriptor,
    endpoint: DeviceContextIndex,
    /// The status change endpoint's `bEndpointAddress`.
    address: u8,
    status: ProducerRing,
}

/// An interrupt endpoint read that completed: the TRB, the bytes not moved, and the code.
type ReadCompletion = (u64, u32, CompletionCode);

/// **The driver's whole state.**
struct Host {
    capabilities: Capabilities,
    dma_phys: u64,
    commands: ProducerRing,
    events: EventRing,
    interrupt: ProducerRing,
    /// A port change event arrived and has not been looked at.
    ports_changed: bool,
    /// Every device holding a slot, by device page.
    devices: [Option<Device>; DEVICES],
    /// A hub's status change read that completed and has not been looked at, by device page.
    statuses: [Option<ReadCompletion>; DEVICES],
    keyboard: Option<Attached>,
    /// The served keyboard's report reads that completed and have not been looked at, oldest
    /// first. There are never more reads outstanding than this holds.
    reports: [Option<ReadCompletion>; direct_memory_access::REPORTS_QUEUED as usize],
    /// The served keyboard's vendor, product and speed, for the report.
    found: Option<(u16, u16, u8)>,
    /// The last refusal met while looking for a keyboard, as [`report::failure_report`] packs it.
    refused: u64,
    last: BootReport,
    keys: Keyboard,
    #[cfg(feature = "xhci_port_probe")]
    probe: probe::Counts,
}

/// Every root port number of a controller with `maximum` ports, from 1.
fn ports(maximum: u8) -> impl Iterator<Item = PortNumber> {
    (1..=maximum).filter_map(PortNumber::new)
}

fn deadline(milliseconds: u64) -> u64 {
    monotonic_nanoseconds().saturating_add(milliseconds * NANOSECONDS_PER_MILLISECOND)
}

fn past(deadline: u64) -> bool {
    monotonic_nanoseconds() > deadline
}

/// Spin for `milliseconds`.
fn sleep_milliseconds(milliseconds: u64) {
    let end = deadline(milliseconds);
    while !past(end) {
        core::hint::spin_loop();
    }
}

fn zero_page(page: u64) {
    for off in (0..PAGE_BYTES).step_by(8) {
        mapped(&DMA).write_volatile::<u64>(page * PAGE_BYTES + off, 0);
    }
}

/// Where device `d`'s page starts, in bytes from the DMA region's base.
fn device_base(d: usize) -> u64 {
    (direct_memory_access::DEVICE_PAGES + d as u64) * PAGE_BYTES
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
        self.capabilities.operational() + off
    }

    fn phys(&self, page: u64) -> u64 {
        self.dma_phys + page * PAGE_BYTES
    }

    /// Ring doorbell `doorbell` (0 is the command ring's, a slot's number is that slot's). A
    /// doorbell the controller does not have is not rung.
    fn ring_doorbell(&self, doorbell: u8, target: u32) {
        barrier();
        if let Some(at) = self.capabilities.doorbell(doorbell) {
            self.set_reg(at, target);
        }
    }

    /// Write one TRB of the ring that starts `base` bytes into the DMA region, the cycle dword
    /// last.
    fn write_trb(base: u64, index: u16, t: TransferRequestBlock) {
        let at = base + u64::from(index) * 16;
        let words = t.double_words();
        mapped(&DMA).write_volatile::<u32>(at, words[0]);
        mapped(&DMA).write_volatile::<u32>(at + 4, words[1]);
        mapped(&DMA).write_volatile::<u32>(at + 8, words[2]);
        barrier();
        mapped(&DMA).write_volatile::<u32>(at + 12, words[3]);
    }

    fn read_trb(base: u64, index: u16) -> TransferRequestBlock {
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

    fn put(base: u64, p: TransferRequestBlockPlacement) {
        Host::write_trb(base, p.index, p.transfer_request_block);
        if let Some((at, link)) = p.link {
            Host::write_trb(base, at, link);
        }
    }

    /// Take the next event off the ring, if the controller has written one, and tell it so.
    fn poll_event(&mut self) -> Option<Event> {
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
    fn hub_status_of(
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
    fn remember(&mut self, e: &Event) {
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
    fn wait_for(&mut self, end: u64, wanted: &dyn Fn(&Event) -> bool) -> Option<Event> {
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
    fn place(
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
    fn command(&mut self, trb: TransferRequestBlock) -> Result<Option<SlotId>, Fail> {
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
    fn transfer(&mut self, d: usize, setup: SetupPacket) -> Result<usize, Fail> {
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
    fn transfer_on(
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
                .try_enqueue(TransferRequestBlock::status(Direction::Out))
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
            TransferRequestBlock::status(if len > 0 && inbound {
                Direction::In
            } else {
                Direction::Out
            }),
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
    fn recover(&mut self, slot: SlotId, dci: DeviceContextIndex, pointer: u64) -> Result<(), Fail> {
        let reset = self.command(TransferRequestBlock::reset_endpoint(slot, dci));
        #[cfg(feature = "xhci_port_probe")]
        Host::probe_recovery(
            probe::ControlStallStep::ResetEndpoint,
            &reset,
            u64::from(slot.get()) | u64::from(dci.get()) << 8,
        );
        reset?;
        let moved = self.command(TransferRequestBlock::set_dequeue(pointer, slot, dci));
        #[cfg(feature = "xhci_port_probe")]
        Host::probe_recovery(probe::ControlStallStep::SetDequeue, &moved, pointer);
        moved?;
        Ok(())
    }

    fn input_context(&self, index: u8, words: [u32; 8]) {
        let at = direct_memory_access::INPUT_CONTEXT * PAGE_BYTES
            + context::input_offset(index, self.capabilities.context_bytes());
        for (i, w) in words.iter().enumerate() {
            mapped(&DMA).write_volatile::<u32>(at + 4 * i as u64, *w);
        }
    }

    /// Point slot `slot`'s entry in the device context base address array at `address`, or at
    /// nothing with 0.
    fn set_device_context(&self, slot: SlotId, address: u64) {
        mapped(&DMA).write_volatile::<u64>(
            direct_memory_access::DEVICE_CONTEXT_ARRAY * PAGE_BYTES + 8 * u64::from(slot.get()),
            address,
        );
    }

    /// **Bring one connected root port's device up**, and the hubs and devices below it if it is
    /// a hub, or say why not.
    fn attach(&mut self, port_number: PortNumber) -> Result<usize, Fail> {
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
        }
        #[cfg(feature = "xhci_port_probe")]
        self.probe_connect(port_number, 2);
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
    fn enumerate(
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
    fn configure(&mut self, d: usize, packet0: u16) -> Result<(), Fail> {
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
        let Some(packet) =
            bus_speed(speed).and_then(|bus| descriptor::control_maximum_packet_bytes(b0, bus))
        else {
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
        let total = header.total_length.min(PAGE_BYTES as u16);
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
            (_, Ok(hub)) => self.configure_hub(d, hub),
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
    fn configure_keyboard(
        &mut self,
        d: usize,
        keyboard: BootKeyboard,
        device_descriptor: DeviceDescriptor,
    ) -> Result<(), Fail> {
        let Some(device) = self.devices[d] else {
            return Err((BringUpStep::NoRoomForDevice, 0));
        };
        let speed = device.context.speed;
        self.transfer(d, SetupPacket::set_configuration(keyboard.configuration))?;
        // Both tolerated when stalled: some keyboards refuse SET_PROTOCOL and report boot anyway,
        // and SET_IDLE is optional for a boot device (HID 1.11 section 7.2.4).
        let _ = self.transfer(d, set_boot_protocol(keyboard.interface));
        let _ = self.transfer(d, set_idle_forever(keyboard.interface));

        // Configure Endpoint: the interrupt IN endpoint, its ring, its interval.
        zero_page(direct_memory_access::INTERRUPT_RING);
        self.interrupt = ProducerRing::new(
            self.phys(direct_memory_access::INTERRUPT_RING),
            direct_memory_access::RING_ENTRIES,
        );
        #[cfg(feature = "xhci_port_probe")]
        self.probe_new_device();
        let dci = context::endpoint_index(keyboard.endpoint);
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
                keyboard.maximum_packet_bytes,
                extensible_host_controller_interface::interrupt_interval(speed, keyboard.interval),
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
        self.found = Some((
            device_descriptor.vendor,
            device_descriptor.product,
            speed.get(),
        ));
        Ok(())
    }

    /// **Configure device `d` as a hub** (USB 2.0 section 11.12): its configuration and hub
    /// descriptor, then Configure Endpoint with the slot context's hub fields and the status
    /// change endpoint, one status read queued, and every port powered.
    fn configure_hub(
        &mut self,
        d: usize,
        hub: universal_serial_bus_host::hub::Hub,
    ) -> Result<(), Fail> {
        let Some(device) = self.devices[d] else {
            return Err((BringUpStep::NoRoomForDevice, 0));
        };
        // A hub may not take the last free device page: that one is the keyboard's.
        if self.devices.iter().all(Option::is_some) {
            return Err((BringUpStep::NoRoomForDevice, 0));
        }
        let speed = device.context.speed;
        self.transfer(d, SetupPacket::set_configuration(hub.configuration))?;
        let n = self.transfer(d, get_hub_descriptor(HUB_DESCRIPTOR_MAXIMUM_BYTES))?;
        // SAFETY: as in `configure`.
        let hub_descriptor = HubDescriptor::parse(&unsafe { control_buffer().as_slice() }[..n])
            .map_err(|r| (BringUpStep::HubFailed, hub_code(r)))?;

        let endpoint = context::endpoint_index(hub.endpoint);
        // Alternate setting 0 runs a hub with a translator per port as one with a single
        // translator, so the slot never says it has several.
        let slot_context = SlotContext {
            entries: endpoint,
            hub: Some(context::Hub {
                ports: hub_descriptor.ports,
                multiple_transaction_translators: false,
                think_time: TransactionTranslatorThinkTime::from_bit_times(
                    hub_descriptor.transaction_translator_think_time_bit_times(),
                )
                .unwrap_or(TransactionTranslatorThinkTime::ThirtyTwoBitTimes),
            }),
            ..device.context
        };
        let status = ProducerRing::new(
            self.dma_phys + device_base(d) + direct_memory_access::STATUS_RING_OFFSET_BYTES,
            direct_memory_access::STATUS_RING_ENTRIES,
        );
        zero_page(direct_memory_access::INPUT_CONTEXT);
        self.input_context(0, context::input_control(1 | 1 << endpoint.get(), 0));
        self.input_context(1, slot_context.double_words());
        self.input_context(
            endpoint.get() + 1,
            context::endpoint(
                context::EndpointType::InterruptIn,
                hub.maximum_packet_bytes,
                extensible_host_controller_interface::interrupt_interval(speed, hub.interval),
                status.dequeue_pointer(),
                hub_descriptor.status_change_bytes() as u16,
            ),
        );
        self.command(TransferRequestBlock::configure_endpoint(
            self.phys(direct_memory_access::INPUT_CONTEXT),
            device.slot,
        ))?;
        if let Some(device) = self.devices[d].as_mut() {
            device.context = slot_context;
            device.role = Role::Hub(HubState {
                descriptor: hub_descriptor,
                endpoint,
                address: hub.endpoint,
                status,
            });
        }
        self.queue_status(d);

        for setup in power_on_every_port(&hub_descriptor) {
            // A port whose power request is refused reads as unpowered and is refused in its turn.
            // A hub that does not answer has been given back.
            match self.transfer(d, setup) {
                Err((BringUpStep::TransferFailed, _)) => {}
                answered => {
                    answered?;
                }
            }
        }
        sleep_milliseconds(u64::from(
            hub_descriptor.power_on_to_power_good_milliseconds(),
        ));
        Ok(())
    }

    /// Queue one status change read on hub `d`. Nothing is queued when its ring is full.
    fn queue_status(&mut self, d: usize) {
        let Some(Device {
            slot,
            role: Role::Hub(mut hub),
            ..
        }) = self.devices[d]
        else {
            return;
        };
        let Some(count) = TransferByteCount::new(hub.descriptor.status_change_bytes() as u32)
        else {
            return;
        };
        let buffer =
            self.dma_phys + device_base(d) + direct_memory_access::STATUS_BUFFER_OFFSET_BYTES;
        let placed = Host::place(
            &mut hub.status,
            device_base(d) + direct_memory_access::STATUS_RING_OFFSET_BYTES,
            TransferRequestBlock::normal(buffer, count),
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
    fn walk(&mut self, first: usize) {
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
            let ports = match self.devices[hub] {
                Some(Device {
                    role: Role::Hub(state),
                    ..
                }) => state.descriptor.ports,
                _ => 0,
            };
            let Some(port) = NonZeroU8::new(next as u8).filter(|_| next <= u16::from(ports)) else {
                depth -= 1;
                continue;
            };
            stack[depth - 1].1 = next + 1;
            match self.bring_up_port(hub, PortConnection::new(port)) {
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
    fn bring_up_port(&mut self, d: usize, plan: PortConnection) -> Result<Option<usize>, Fail> {
        let port = plan.port();
        match self.drive_port(d, plan)? {
            PortProgress::Enabled { speed } => self.enumerate_on_hub(d, port, speed).map(Some),
            _ => Ok(None),
        }
    }

    /// Enumerate the device on hub `d`'s enabled `port`, and disable the port if it is refused, so
    /// it never answers at address 0 beside the next device brought up.
    fn enumerate_on_hub(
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
            self.disable_port(d, port);
        }
        found
    }

    /// Disable hub `d`'s `port`. A hub that refuses is left as it is: nothing more can be done.
    fn disable_port(&mut self, d: usize, port: NonZeroU8) {
        let _ = self.transfer(d, clear_port_feature(port, PortFeature::Enable));
    }

    /// Carry out `plan` on hub `d`'s port to its end. However it fails, the hub may have enabled
    /// the port with a device at address 0, and what was on it before may be gone, so the devices
    /// on the port are given back and the port is disabled.
    fn drive_port(&mut self, d: usize, plan: PortConnection) -> Result<PortProgress, Fail> {
        let port = plan.port();
        let end = self.run_plan(d, plan);
        if end.is_err() {
            self.tear_down_below(Some(d), port.get());
            self.disable_port(d, port);
        }
        end
    }

    /// Carry out `plan`'s requests on hub `d` and its waits, until it ends or
    /// [`HUB_PORT_TIMEOUT_MILLISECONDS`] pass.
    fn run_plan(&mut self, d: usize, mut plan: PortConnection) -> Result<PortProgress, Fail> {
        let end = deadline(HUB_PORT_TIMEOUT_MILLISECONDS);
        while !past(end) {
            let n = match plan.next_action() {
                PortAction::Request(setup) => self.transfer(d, setup)?,
                PortAction::Wait { milliseconds } => {
                    sleep_milliseconds(u64::from(milliseconds));
                    0
                }
            };
            // SAFETY: as in `configure`; after a wait or a request with no data stage, `n` is 0.
            let reply = &unsafe { control_buffer().as_slice() }[..n];
            match plan.consume(reply) {
                Ok(PortProgress::Continue(next)) => plan = next,
                Ok(end) => return Ok(end),
                Err(refusal) => return Err((BringUpStep::HubFailed, port_code(refusal))),
            }
        }
        Err((BringUpStep::HubFailed, HUB_PORT_TIMED_OUT))
    }

    /// Remember why a device below hub `d` was refused, for the report.
    fn refuse(&mut self, d: usize, (step, detail): Fail) {
        let root = self.devices[d].map_or(0, |x| x.context.root_hub_port.get());
        self.refused = report::failure_report(step, root, detail);
    }

    /// **Give back device `d`'s slot and page.** Its children keep theirs; see
    /// [`Host::tear_down_below`].
    fn release(&mut self, d: usize) {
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
            self.reports = [None; direct_memory_access::REPORTS_QUEUED as usize];
        }
    }

    /// Whether device `d` is on port `port` of `parent` (a hub's index, or `None` for a root
    /// port), or below a hub that is.
    fn is_below(&self, d: usize, parent: Option<usize>, port: u8) -> bool {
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
    fn tear_down_below(&mut self, parent: Option<usize>, port: u8) {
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

    /// Queue one report read into `buffer`. Nothing is queued when the interrupt ring is full,
    /// which only a controller that completes TRBs it never consumed can bring about.
    fn queue_report(&mut self, k: Attached, buffer: u64) {
        let Some(count) = TransferByteCount::new(REPORT_BYTES as u32) else {
            return;
        };
        if Host::place(
            &mut self.interrupt,
            direct_memory_access::INTERRUPT_RING * PAGE_BYTES,
            TransferRequestBlock::normal(buffer, count),
        )
        .is_some()
        {
            #[cfg(feature = "xhci_port_probe")]
            self.probe_interrupt_ring(k);
            self.ring_doorbell(k.slot.get(), u32::from(k.dci.get()));
        }
    }
}

/// **The bus speed `universal_serial_bus_host` checks endpoint 0's packet size against**, from an
/// xHCI port speed (xHCI 1.2 Table 7-13). Low and high speed are told apart by the default packet
/// size the controller crate gives each one. `None` for a speed it does not know.
fn bus_speed(speed: PortSpeed) -> Option<descriptor::Speed> {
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

/// A refused configuration as one report word: 1 to 3, 7 for a configuration read short of its total length, and 15 for a refusal this driver does not
/// know.
fn descriptor_code(r: DescriptorError) -> u32 {
    match r {
        DescriptorError::Truncated => 1,
        DescriptorError::NotThatDescriptor => 2,
        DescriptorError::Malformed { .. } => 3,
        DescriptorError::Incomplete { .. } => 7,
        _ => 15,
    }
}

/// Why a configuration had no boot keyboard, as one report word: a refused configuration as
/// [`descriptor_code`] says, then 4 to 6.
fn boot_keyboard_code(r: BootKeyboardError) -> u32 {
    match r {
        BootKeyboardError::Descriptor(d) => descriptor_code(d),
        BootKeyboardError::NoBootKeyboard => 4,
        BootKeyboardError::NoInterruptIn { .. } => 5,
        BootKeyboardError::PacketTooSmall { .. } => 6,
        _ => 15,
    }
}

/// Why a hub was refused, as one report word: a refused configuration as [`descriptor_code`]
/// says, then 8, 9, 14 and 16. [`status_code`] holds 10 and 11.
fn hub_code(r: HubError) -> u32 {
    match r {
        HubError::Descriptor(d) => descriptor_code(d),
        HubError::SuperSpeedHub => 8,
        HubError::NoPorts => 9,
        HubError::NoHub => 14,
        HubError::NoInterruptIn { .. } => 16,
        _ => 15,
    }
}

/// Why a hub's status reply was refused, as one report word: 10 or 11, beside [`hub_code`]'s.
fn status_code(r: StatusReplyError) -> u32 {
    match r {
        StatusReplyError::Truncated { .. } => 10,
        StatusReplyError::ReservedBits { .. } => 11,
        _ => 15,
    }
}

/// Why a hub port could not be brought up, as one report word: a refused status as
/// [`status_code`] says, then 17 to 20.
fn port_code(r: PortConnectionError) -> u32 {
    match r {
        PortConnectionError::Status(r) => status_code(r),
        PortConnectionError::NotPowered => 17,
        PortConnectionError::ConnectionUnstable => 18,
        PortConnectionError::ResetTimedOut => 19,
        PortConnectionError::NotEnabled => 20,
        _ => 15,
    }
}

/// `CLEAR_FEATURE(ENDPOINT_HALT)` on the endpoint at `address` (USB 2.0 section 9.4.1; the
/// feature selector is 0, Table 9-6).
fn clear_endpoint_halt(address: u8) -> SetupPacket {
    SetupPacket {
        request_type: RequestType::new(
            request::Direction::HostToDevice,
            RequestKind::Standard,
            Recipient::Endpoint,
        ),
        request: hub::CLEAR_FEATURE,
        value: 0,
        index: u16::from(address),
        length: 0,
    }
}

/// **The xHCI speed id of a device a hub port reports** (xHCI 1.2 Table 7-13's defaults). `None`
/// for USB 3 speeds, which a USB 2 hub never reports.
fn port_speed(speed: descriptor::Speed) -> Option<PortSpeed> {
    match speed {
        descriptor::Speed::Full => Some(PortSpeed::FULL),
        descriptor::Speed::Low => Some(PortSpeed::LOW),
        descriptor::Speed::High => Some(PortSpeed::HIGH),
        _ => None,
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
            interrupt: ProducerRing::new(
                phys(direct_memory_access::INTERRUPT_RING),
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
    fn lay_out(&self) {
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
    fn settle_ports(&self) -> bool {
        let settled = self.hold_still(&|h: &Host| h.connections());
        #[cfg(feature = "xhci_port_probe")]
        self.probe_debounced(0);
        settled
    }

    /// **Debounce one port** whose connect change just arrived, as Linux's hub driver does before
    /// it resets a new device: `true` when its connection held for [`port::DEBOUNCE_STABLE_MILLISECONDS`]
    /// and it is still connected. A bouncing plug is reset once it stops bouncing, not mid-bounce.
    fn debounce(&self, n: PortNumber) -> bool {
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
    fn hold_still(&self, read: &dyn Fn(&Host) -> port::Connections) -> bool {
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
    fn port_status(&self, n: PortNumber) -> u32 {
        self.capabilities
            .port_status_and_control(n)
            .map_or(0, |at| self.reg(at))
    }

    /// Every root port's `CCS`, one bit per port.
    fn connections(&self) -> port::Connections {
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
    fn scan(&mut self) -> u8 {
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
    fn service_ports(&mut self) {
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

    /// **One status change read of hub `d` completed** (USB 2.0 section 11.12.4): serve each port
    /// and hub change its bitmap names, then queue the next read.
    fn status_arrived(&mut self, d: usize, trb: u64, residual: u32, code: CompletionCode) {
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
        if hub.status.complete(trb).is_err() {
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
            .status_change_bytes()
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
    fn service_hub(&mut self, d: usize) {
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
    fn service_hub_port(&mut self, d: usize, port: NonZeroU8) {
        match self.drive_port(d, PortConnection::changed(port)) {
            Ok(PortProgress::Enabled { speed }) => {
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
            Ok(PortProgress::Empty) => self.tear_down_below(Some(d), port.get()),
            // Not a connection change. A port the hub disabled or stopped powering has lost its
            // device all the same (USB 2.0 section 11.24.2.7.2.2).
            Ok(PortProgress::OtherChange(status))
                if !(status.is_connected() && status.is_enabled() && status.is_powered()) =>
            {
                self.tear_down_below(Some(d), port.get());
            }
            _ => {}
        }
    }

    /// **Type every keyboard report that arrived**, oldest first.
    fn service_reports(&mut self, out: u64) {
        while let Some((trb, residual, code)) = self.reports[0].take() {
            self.reports.rotate_left(1);
            self.report_arrived(out, trb, residual, code);
        }
    }

    /// **Do everything the events taken so far ask for**, and everything that arrives meanwhile,
    /// until nothing remembered is left. Keyboard reports go first each time round, so a hub that
    /// never stops changing delays them by one round of its ports, and never for good.
    fn service(&mut self, out: u64) {
        loop {
            while let Some(e) = self.poll_event() {
                self.remember(&e);
                self.service_reports(out);
            }
            self.service_reports(out);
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
    fn report_arrived(&mut self, out: u64, trb: u64, residual: u32, code: CompletionCode) {
        let Some(k) = self.keyboard else { return };
        if code != CompletionCode::SUCCESS && code != CompletionCode::SHORT_PACKET {
            // A halted endpoint: reset it and queue fresh reads. A device that left is noticed by
            // its port change instead, and this fails harmlessly. The failed TRB and those before
            // it are consumed; the reads after it are abandoned by the dequeue move, and the next
            // completion frees them.
            let _ = self.interrupt.complete(trb);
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
        if self.interrupt.complete(trb).is_err() {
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
            let mut typed = Typed::new(out);
            let keys = &mut self.keys;
            for change in changes(&self.last, &now) {
                // A usage with no evdev code has no key to press, so it is skipped here.
                let Some(code) = evdev_code(change.usage) else {
                    continue;
                };
                let pressed = change.action == KeyAction::Press;
                if let Some(b) = keys.event(EV_KEY, code, u32::from(pressed)) {
                    for &c in b.as_slice() {
                        typed.push(c);
                    }
                }
            }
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
    let connected = host.scan();
    let keyboard = host
        .keyboard
        .and_then(|k| Some((k, host.devices[k.device]?.context)));
    match (keyboard, host.found) {
        (Some((k, at)), Some((vendor, product, speed))) => send(
            REPORT,
            report::KEYBOARD_FOUND,
            report::keyboard_report(at.root_hub_port.get(), speed, vendor, product),
            report::keyboard_route(k.dci.get(), at.route.get()),
        ),
        _ => send(
            REPORT,
            report::NO_KEYBOARD_FOUND,
            report::ports_report(host.capabilities.maximum_ports(), connected, settled),
            host.refused,
        ),
    };

    // **The attach handshake, first and alone**: the progenitor's `SEND_CAPABILITY` waits for this
    // receive, so nothing that could fail goes before it. What arrives is `WRITE` on the line
    // discipline's endpoint, and it is the only destination this program ever names.
    let (_, out, _) = receive_capability(ATTACH);
    // Status reads that completed during the walk: until each is looked at, its hub has no read
    // queued, and no change it makes raises the interrupt this loop waits for.
    host.service(out);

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
        // The service takes its events off the ring whether the line is acknowledged yet or not,
        // and one that lands after it raises the interrupt again.
        interrupt_acknowledge(INTERRUPT);
        host.service(out);
    }
}

user_mode_runtime::panic_handler!();

/// **The driver's half of the xHCI bench probe** (milestone 1060 (the outside review's findings
/// land before its first release)), compiled only under `components/xhci_port_probe`: it sends what
/// only the driver sees to the kernel as `driver_process_contract`'s probe records, and the kernel
/// prints them. It also does two things the driver otherwise never does: a storm of No Op commands
/// at bring-up, to lap the command ring twice, and a request on endpoint 0 that the device must
/// stall, after each device is addressed.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
#[cfg(feature = "xhci_port_probe")]
mod probe {
    use core::cell::Cell;

    use driver_process_contract::extensible_host_controller_interface::{
        BringUpStep, WORK_PAGES, direct_memory_access,
    };
    pub(super) use driver_process_contract::extensible_host_controller_interface_probe::ControlStallStep;
    use driver_process_contract::extensible_host_controller_interface_probe::{
        self as probe, ProbeRecordKind,
    };
    use extensible_host_controller_interface::{
        CompletionCode, PortNumber, SlotId, TransferRequestBlock, registers,
    };
    use moho_abi::layout::PAGE_BYTES;
    use universal_serial_bus_host::descriptor::{self, DeviceDescriptor};
    use universal_serial_bus_host::request::{
        Direction, Recipient, RequestKind, RequestType, SetupPacket,
    };

    use super::{Attached, DMA, Fail, Host, REPORT, control_buffer, mapped, send};

    /// `DEVICE_QUALIFIER` (USB 2.0 Table 9-5), which a full- or low-speed-only device, and a USB 3
    /// device at 5 Gb/s or faster, answers with a Request Error (a stall): USB 2.0 section 9.6.2, USB 3.2
    /// section 9.4.3.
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
            let base = self.commands.entry_physical_address(0);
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
            if pointer & !0xf != self.interrupt.entry_physical_address(0) {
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

        /// Check 7: each recovery command's completion code.
        pub(super) fn probe_recovery(
            step: ControlStallStep,
            result: &Result<Option<SlotId>, Fail>,
            detail: u64,
        ) {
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
                            n as u64 | u64::from(d.vendor) << 16 | u64::from(d.product) << 32,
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
}
