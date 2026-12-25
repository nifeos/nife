//! The controller: rings, commands, transfers and the bring-up, polled. The register and ring code
//! is the USB keyboard driver's, without its service of a keyboard and of hub changes.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

use components::usb_control_transfer::{PlacedControlTransfer, place_control_transfer};
use components::usb_host_probe::inquiry::CommandBytes;
use components::usb_host_probe::log::Path;
use components::usb_host_probe::permitted::Permitted;
use driver_process_contract::extensible_host_controller_interface::{
    self as contract, BringUpStep, Handoff, direct_memory_access,
};
use extensible_host_controller_interface::context::SlotContext;
use extensible_host_controller_interface::{
    COMMAND_COMPLETION_TIMEOUT_MILLISECONDS, CONTROLLER_RESET_TIMEOUT_MILLISECONDS, Capabilities,
    CompletionCode, DeviceContextIndex, Event, EventRing, HALT_TIMEOUT_MILLISECONDS, PortNumber,
    ProducerRing, SlotId, TransferByteCount, TransferRequestBlock, TransferRequestBlockPlacement,
    context, port, registers,
};
use memory_address_kinds::VirtualDeviceAddress;
use moho_abi::layout::PAGE_BYTES;
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::MappedWindow;
use user_mode_runtime::monotonic_nanoseconds;

// SAFETY: the kernel lists the register window on the startup page and maps the pages its register
// mask chose before `_start` runs; this program reads only the capability, operational, port,
// interrupter-0 and doorbell registers, which `register_window` refused to start it without.
static REGS: StartupWindow = unsafe {
    StartupWindow::new(
        contract::REGISTER_KIND,
        contract::MAXIMUM_REGISTER_PAGES * PAGE_BYTES,
    )
};
// SAFETY: the kernel lists the DMA window and maps its WORK_PAGES pages read/write before `_start`.
static DMA: StartupWindow =
    unsafe { StartupWindow::new(contract::WORK_KIND, contract::WORK_PAGES * PAGE_BYTES) };

/// A window from the startup page, as a bounds-checked [`MappedWindow`] of the length its static
/// declares.
fn mapped(window: &StartupWindow) -> MappedWindow {
    // SAFETY: each `StartupWindow` here was declared on the spawner's promise that it maps the
    // window read/write for the life of the process, which is what `MappedWindow::new` asks.
    unsafe { MappedWindow::new(window.virtual_address(), window.length_bytes()) }
}

/// The first `length` bytes of the control buffer: the last control transfer's reply.
pub(crate) fn reply(length: usize) -> &'static [u8] {
    buffer(direct_memory_access::CONTROL_BUFFER * PAGE_BYTES, length)
}

/// `length` bytes of the DMA region from `offset`, within one page.
pub(crate) fn buffer(offset: u64, length: usize) -> &'static [u8] {
    // SAFETY: the controller finished writing the buffer before the completion the transfer waited
    // for and fenced; nothing writes it until the next transfer, and no caller keeps a reply past
    // one.
    let page = unsafe { mapped(&DMA).window(offset, PAGE_BYTES).as_slice() };
    &page[..length.min(page.len())]
}

/// Copy `bytes` into the DMA region at `offset`.
fn fill(offset: u64, bytes: &[u8]) {
    for (i, &byte) in bytes.iter().enumerate() {
        mapped(&DMA).write_volatile::<u8>(offset + i as u64, byte);
    }
}

/// How long to wait for a control transfer: USB 2.0's bound for a standard request (section
/// 9.2.6.4).
const CONTROL_TRANSFER_TIMEOUT_MILLISECONDS: u64 = 5000;

/// The Stop Endpoint command's TRB type (xHCI 1.2 Table 6-91), which the controller crate has no
/// builder for.
const STOP_ENDPOINT: u32 = 15;

/// The bit of Address Device's fourth dword that assigns no address (xHCI 1.2 section 6.4.3.4).
const BLOCK_SET_ADDRESS_REQUEST: u32 = 1 << 9;

/// One millisecond, in the units [`monotonic_nanoseconds`] counts.
const NANOSECONDS_PER_MILLISECOND: u64 = 1_000_000;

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

/// A controller bring-up failure: where, and one word of detail.
pub(crate) type BringUpFail = (BringUpStep, u32);

/// Why a command or transfer did not finish.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fail {
    /// No completion in time. A device whose transfer this was has been given back.
    Timeout,
    /// The controller's completion code: 6 is a stall.
    Code(u8),
    /// The device was given back earlier.
    Gone,
    /// The ring is full, or the length is more than one TRB carries.
    NoRoom,
    /// The request is not one the probe may send.
    NotPermitted,
}

/// How many devices can hold a slot at once.
pub(crate) const DEVICES: usize = direct_memory_access::MAXIMUM_DEVICES as usize;

/// A device holding a slot, on device page `DEVICE_PAGES + index`.
#[derive(Clone, Copy)]
pub(crate) struct Device {
    pub(crate) slot: SlotId,
    /// Endpoint 0's ring, on the device's page.
    control: ProducerRing,
    /// The slot context last handed to the controller.
    pub(crate) context: SlotContext,
    /// The endpoints configured, a bit each.
    running: u32,
}

impl Device {
    /// Where the device is.
    pub(crate) fn path(&self) -> Path {
        path_of(&self.context)
    }
}

/// Where the device with slot context `at` is.
pub(crate) fn path_of(at: &SlotContext) -> Path {
    Path {
        root_port: at.root_hub_port.get(),
        route: at.route.get(),
    }
}

/// A bulk or interrupt endpoint of a device, and its ring.
pub(crate) struct Pipe {
    pub(crate) dci: DeviceContextIndex,
    ring: ProducerRing,
    base: u64,
}

/// What [`Host::open`] makes a [`Pipe`] for.
pub(crate) struct Endpoint {
    pub(crate) address: u8,
    pub(crate) kind: context::EndpointType,
    pub(crate) packet_size_bytes: u16,
    pub(crate) interval: u8,
}

/// How many TRBs a pipe's ring holds: two rings to the page.
const PIPE_RING_ENTRIES: u16 = direct_memory_access::RING_ENTRIES / 2;

/// The controller and every device holding a slot.
pub(crate) struct Host {
    pub(crate) capabilities: Capabilities,
    dma_phys: u64,
    commands: ProducerRing,
    events: EventRing,
    /// By device page. The walk puts a device at its depth below its root port.
    pub(crate) devices: [Option<Device>; DEVICES],
    /// The settle wait after `SET_CONFIGURATION` before a storage device's first class request,
    /// in microseconds (lane/ultra-settle-ladder).
    pub(crate) settle_microseconds: u32,
}

/// Every root port number of a controller with `maximum` ports, from 1.
pub(crate) fn ports(maximum: u8) -> impl Iterator<Item = PortNumber> {
    (1..=maximum).filter_map(PortNumber::new)
}

pub(crate) fn deadline(milliseconds: u64) -> u64 {
    monotonic_nanoseconds().saturating_add(milliseconds * NANOSECONDS_PER_MILLISECOND)
}

pub(crate) fn past(deadline: u64) -> bool {
    monotonic_nanoseconds() > deadline
}

/// Spin for `milliseconds`.
pub(crate) fn sleep_milliseconds(milliseconds: u64) {
    let end = deadline(milliseconds);
    while !past(end) {
        core::hint::spin_loop();
    }
}

/// Spin for `microseconds`.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
pub(crate) fn sleep_microseconds(microseconds: u64) {
    const NANOSECONDS_PER_MICROSECOND: u64 = 1_000;
    let end = monotonic_nanoseconds().saturating_add(microseconds * NANOSECONDS_PER_MICROSECOND);
    while monotonic_nanoseconds() < end {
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
            self.events.dequeue_pointer().get() | registers::EVENT_RING_DEQUEUE_POINTER_BUSY,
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

    /// Poll for an event `wanted` accepts until the [`deadline`] `end`, dropping the rest.
    fn wait_for(&mut self, end: u64, wanted: &dyn Fn(&Event) -> bool) -> Option<Event> {
        loop {
            match self.poll_event() {
                Some(e) if wanted(&e) => return Some(e),
                Some(_) => {}
                None => core::hint::spin_loop(),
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

    /// One command, to its completion: the slot the completion names.
    pub(crate) fn command(&mut self, trb: TransferRequestBlock) -> Result<Option<SlotId>, Fail> {
        let Some(p) = Host::place(
            &mut self.commands,
            direct_memory_access::COMMAND_RING * PAGE_BYTES,
            trb,
        ) else {
            return Err(Fail::NoRoom);
        };
        let at = self
            .commands
            .entry_direct_memory_access_bus_address(p.index);
        self.ring_doorbell(0, 0);
        match self.wait_for(
            deadline(COMMAND_COMPLETION_TIMEOUT_MILLISECONDS),
            &|e| matches!(e, Event::Command { transfer_request_block, .. } if *transfer_request_block == at),
        ) {
            Some(Event::Command { code, slot, .. }) if code == CompletionCode::SUCCESS => Ok(slot),
            Some(Event::Command { code, .. }) => Err(Fail::Code(code.get())),
            _ => Err(Fail::Timeout),
        }
    }

    /// **One control transfer on endpoint 0 of device `d`**: how many bytes the data stage moved,
    /// into the control buffer. A device that does not answer in time is given back, so the
    /// controller cannot run the transfer later into the buffer every device shares.
    pub(crate) fn transfer(&mut self, d: usize, request: Permitted) -> Result<usize, Fail> {
        let Some(device) = self.devices.get(d).copied().flatten() else {
            return Err(Fail::Gone);
        };
        let mut ring = device.control;
        let moved = self.transfer_on(d, &mut ring, device.slot, request);
        if let Some(device) = self.devices[d].as_mut() {
            device.control = ring;
        }
        if moved == Err(Fail::Timeout) {
            self.release(d);
        }
        moved
    }

    fn transfer_on(
        &mut self,
        d: usize,
        ring: &mut ProducerRing,
        slot: SlotId,
        request: Permitted,
    ) -> Result<usize, Fail> {
        let base = device_base(d) + direct_memory_access::CONTROL_RING_OFFSET_BYTES;
        let setup = request.setup();
        let length = setup.length_bytes.min(PAGE_BYTES as u16);
        if let Some(data) = request.data() {
            fill(direct_memory_access::CONTROL_BUFFER * PAGE_BYTES, data);
        }
        let PlacedControlTransfer { data_at, status_at } = place_control_transfer(
            ring,
            setup,
            self.phys(direct_memory_access::CONTROL_BUFFER),
            length,
            |placement| Host::put(base, placement),
        )
        .ok_or(Fail::NoRoom)?;
        self.ring_doorbell(slot.get(), 1);

        let mut moved = usize::from(length);
        let end = deadline(CONTROL_TRANSFER_TIMEOUT_MILLISECONDS);
        let control = context::endpoint_index(0);
        loop {
            let (trb, residual, code) = self.completion(slot, control, end).ok_or(Fail::Timeout)?;
            let _ = ring.complete(VirtualDeviceAddress::new(trb));
            match code {
                CompletionCode::SUCCESS | CompletionCode::SHORT_PACKET => {
                    if trb == status_at {
                        barrier();
                        return Ok(moved);
                    }
                    if Some(trb) == data_at {
                        moved = usize::from(length).saturating_sub(residual as usize);
                    }
                }
                code => {
                    // A stall halts the endpoint until it is reset and its ring moved past what
                    // the failed transfer left.
                    let pointer = ring.dequeue_pointer();
                    self.command(TransferRequestBlock::reset_endpoint(slot, control))?;
                    self.command(TransferRequestBlock::set_dequeue(pointer, slot, control))?;
                    return Err(Fail::Code(code.get()));
                }
            }
        }
    }

    /// The next transfer event of endpoint `dci` of `slot`: its TRB, the bytes not moved, and its
    /// code.
    fn completion(
        &mut self,
        slot: SlotId,
        dci: DeviceContextIndex,
        end: u64,
    ) -> Option<(u64, u32, CompletionCode)> {
        match self.wait_for(end, &|e| {
            matches!(e, Event::Transfer { slot: s, endpoint, .. }
                if *s == Some(slot) && *endpoint == Some(dci))
        }) {
            Some(Event::Transfer {
                transfer_request_block,
                residual_bytes,
                code,
                ..
            }) => Some((transfer_request_block.get(), residual_bytes, code)),
            _ => None,
        }
    }

    /// **Give device `d` a slot**, at `at`, and leave it at address 0 with endpoint 0 running.
    pub(crate) fn take_slot(
        &mut self,
        d: usize,
        at: SlotContext,
        packet: u16,
    ) -> Result<SlotId, Fail> {
        let slot = self
            .command(TransferRequestBlock::enable_slot())?
            .ok_or(Fail::Gone)?;
        // A fresh page: the controller would run a stale TRB carrying the new lap's cycle bit.
        zero_page(direct_memory_access::DEVICE_PAGES + d as u64);
        self.devices[d] = Some(Device {
            slot,
            control: ProducerRing::new(
                VirtualDeviceAddress::new(
                    self.dma_phys
                        + device_base(d)
                        + direct_memory_access::CONTROL_RING_OFFSET_BYTES,
                ),
                direct_memory_access::CONTROL_RING_ENTRIES,
            ),
            context: at,
            running: 0,
        });
        self.set_device_context(
            slot,
            self.dma_phys + device_base(d) + direct_memory_access::DEVICE_CONTEXT_OFFSET_BYTES,
        );
        self.address(d, packet, BLOCK_SET_ADDRESS_REQUEST)?;
        Ok(slot)
    }

    /// **Have the controller send device `d` its address**: the address it chose.
    pub(crate) fn assign_address(&mut self, d: usize, packet: u16) -> Result<u8, Fail> {
        self.address(d, packet, 0)?;
        let slot_context = device_base(d) + direct_memory_access::DEVICE_CONTEXT_OFFSET_BYTES;
        barrier();
        Ok(mapped(&DMA).read_volatile::<u32>(slot_context + 12) as u8)
    }

    fn address(&mut self, d: usize, packet: u16, flags: u32) -> Result<(), Fail> {
        let device = self.devices[d].ok_or(Fail::Gone)?;
        zero_page(direct_memory_access::INPUT_CONTEXT);
        self.input_context(0, context::input_control(0b11, 0));
        self.input_context(1, device.context.double_words());
        self.input_context(
            2,
            context::control_endpoint(packet, device.control.dequeue_pointer()),
        );
        let mut words = TransferRequestBlock::address_device(
            VirtualDeviceAddress::new(self.phys(direct_memory_access::INPUT_CONTEXT)),
            device.slot,
        )
        .double_words();
        words[3] |= flags;
        self.command(TransferRequestBlock::from_double_words(words))?;
        Ok(())
    }

    /// **Tell the controller device `d` is a hub**: its slot context's hub fields, and no
    /// endpoint changed.
    pub(crate) fn set_hub(&mut self, d: usize, hub: context::Hub) -> Result<(), Fail> {
        let device = self.devices[d].as_mut().ok_or(Fail::Gone)?;
        device.context.hub = Some(hub);
        let (slot, mut at) = (device.slot, device.context);
        // The slot context counts up to the last endpoint configured (xHCI 1.2 section 6.2.2), and
        // an exchange before this may have opened some.
        if let Some(last) = DeviceContextIndex::new((device.running | 0b10).ilog2() as u8) {
            at.context_entries = last;
        }
        zero_page(direct_memory_access::INPUT_CONTEXT);
        self.input_context(0, context::input_control(1, 0));
        self.input_context(1, at.double_words());
        self.configure(slot)
    }

    fn configure(&mut self, slot: SlotId) -> Result<(), Fail> {
        self.command(TransferRequestBlock::configure_endpoint(
            VirtualDeviceAddress::new(self.phys(direct_memory_access::INPUT_CONTEXT)),
            slot,
        ))?;
        Ok(())
    }

    /// Stop every device's configured endpoints. A hub keeps its slot while the devices behind it
    /// are visited, so its endpoint may still be running on the page [`Host::open`] clears.
    fn stop_pipes(&mut self) -> Result<(), Fail> {
        for at in 0..DEVICES {
            let Some(device) = self.devices[at] else {
                continue;
            };
            for dci in 2..32u32 {
                if device.running & 1 << dci == 0 {
                    continue;
                }
                let words = [
                    0,
                    0,
                    0,
                    STOP_ENDPOINT << 10 | dci << 16 | u32::from(device.slot.get()) << 24,
                ];
                // A halted or stopped endpoint refuses to stop and needs no stopping.
                match self.command(TransferRequestBlock::from_double_words(words)) {
                    Ok(_) | Err(Fail::Code(_)) => {}
                    Err(f) => return Err(f),
                }
            }
        }
        Ok(())
    }

    /// **Open one or two endpoints of device `d`**, in place of the ones it had open. They use the
    /// one page pipes have, so a pipe opened earlier, on any device, is dead.
    pub(crate) fn open<const N: usize>(
        &mut self,
        d: usize,
        endpoints: [Endpoint; N],
    ) -> Result<[Pipe; N], Fail> {
        const { assert!(N <= 2) };
        let device = self.devices[d].ok_or(Fail::Gone)?;
        self.stop_pipes()?;
        zero_page(direct_memory_access::INTERRUPT_RING);
        zero_page(direct_memory_access::INPUT_CONTEXT);
        let mut add = 0;
        let mut slot_context = device.context;
        let mut n = 0;
        let pipes = endpoints.map(|e| {
            let offset = n * u64::from(PIPE_RING_ENTRIES) * 16;
            n += 1;
            let pipe = Pipe {
                dci: context::endpoint_index(e.address),
                ring: ProducerRing::new(
                    VirtualDeviceAddress::new(
                        self.phys(direct_memory_access::INTERRUPT_RING) + offset,
                    ),
                    PIPE_RING_ENTRIES,
                ),
                base: direct_memory_access::INTERRUPT_RING * PAGE_BYTES + offset,
            };
            add |= 1 << pipe.dci.get();
            if pipe.dci.get() > slot_context.context_entries.get() {
                slot_context.context_entries = pipe.dci;
            }
            let interval = if matches!(e.kind, context::EndpointType::InterruptIn) {
                extensible_host_controller_interface::interrupt_interval(
                    device.context.speed,
                    e.interval,
                )
            } else {
                0
            };
            self.input_context(
                pipe.dci.get() + 1,
                context::endpoint(
                    e.kind,
                    e.packet_size_bytes,
                    interval,
                    pipe.ring.dequeue_pointer(),
                    e.packet_size_bytes,
                ),
            );
            pipe
        });
        self.input_context(0, context::input_control(1 | add, device.running));
        self.input_context(1, slot_context.double_words());
        self.configure(device.slot)?;
        if let Some(device) = self.devices[d].as_mut() {
            device.running = add;
        }
        Ok(pipes)
    }

    /// **Read up to `length` bytes from `pipe`** of device `d` into the DMA region at `offset`: how
    /// many came. [`Fail::Timeout`] leaves the read outstanding. A pipe to the device is refused,
    /// since what would go out on it is whatever the buffer holds.
    pub(crate) fn receive(
        &mut self,
        d: usize,
        pipe: &mut Pipe,
        offset: u64,
        length: usize,
        milliseconds: u64,
    ) -> Result<usize, Fail> {
        // An endpoint into the host has an odd index.
        if pipe.dci.get() & 1 == 0 {
            return Err(Fail::NotPermitted);
        }
        self.move_bytes(d, pipe, offset, length, milliseconds)
    }

    fn move_bytes(
        &mut self,
        d: usize,
        pipe: &mut Pipe,
        offset: u64,
        length: usize,
        milliseconds: u64,
    ) -> Result<usize, Fail> {
        let device = self.devices[d].ok_or(Fail::Gone)?;
        let count = TransferByteCount::new(length as u32).ok_or(Fail::NoRoom)?;
        let trb =
            TransferRequestBlock::normal(VirtualDeviceAddress::new(self.dma_phys + offset), count);
        let _ = Host::place(&mut pipe.ring, pipe.base, trb).ok_or(Fail::NoRoom)?;
        self.ring_doorbell(device.slot.get(), u32::from(pipe.dci.get()));
        let (trb, residual, code) = self
            .completion(device.slot, pipe.dci, deadline(milliseconds))
            .ok_or(Fail::Timeout)?;
        let _ = pipe.ring.complete(VirtualDeviceAddress::new(trb));
        barrier();
        match code {
            CompletionCode::SUCCESS | CompletionCode::SHORT_PACKET => {
                Ok(length.saturating_sub(residual as usize))
            }
            code => Err(Fail::Code(code.get())),
        }
    }

    /// **Send `command` to a storage device** on its bulk `OUT` pipe. Only [`CommandBytes`] goes
    /// out on a pipe.
    pub(crate) fn send_command(
        &mut self,
        d: usize,
        pipe: &mut Pipe,
        command: CommandBytes,
        milliseconds: u64,
    ) -> Result<usize, Fail> {
        let offset = direct_memory_access::REPORT_BUFFERS * PAGE_BYTES;
        fill(offset, command.as_bytes());
        self.move_bytes(d, pipe, offset, command.as_bytes().len(), milliseconds)
    }

    /// Give device `d`'s slot back.
    pub(crate) fn release(&mut self, d: usize) {
        if let Some(device) = self.devices[d].take() {
            let _ = self.command(TransferRequestBlock::disable_slot(device.slot));
            self.set_device_context(device.slot, 0);
        }
    }

    fn input_context(&self, index: u8, words: [u32; 8]) {
        let at = direct_memory_access::INPUT_CONTEXT * PAGE_BYTES
            + context::input_offset(index, self.capabilities.context_size_bytes());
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

    /// **Halt, reset, lay out, run.** The controller is the driver's from here; the kernel only
    /// found it, took it from the firmware and confined it.
    pub(crate) fn bring_up(h: Handoff, settle_microseconds: u32) -> Result<Host, BringUpFail> {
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

            devices: [None; DEVICES],
            settle_microseconds,
        };
        host.halt_and_reset(h.direct_memory_access_pages)?;
        host.lay_out();
        host.run()?;
        host.power_ports();
        Ok(host)
    }

    /// Halt the controller (the firmware may have left it running), reset it, and check it can
    /// use this driver's pages and that `dma_pages` holds everything it will lay out.
    fn halt_and_reset(&self, dma_pages: u32) -> Result<(), BringUpFail> {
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
        if u64::from(dma_pages) < contract::region_pages(self.capabilities.scratchpads()) {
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
                    phys(contract::WORK_PAGES + i),
                );
            }
            mapped(&DMA).write_volatile::<u64>(
                direct_memory_access::DEVICE_CONTEXT_ARRAY * PAGE_BYTES,
                phys(direct_memory_access::SCRATCHPAD_ARRAY),
            );
        }
        barrier();
        self.set_reg64(
            self.op(registers::DEVICE_CONTEXT_BASE_ADDRESS_ARRAY_POINTER_REGISTER),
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
                .interrupter(registers::EVENT_RING_SEGMENT_TABLE_BASE_ADDRESS_REGISTER),
            phys(direct_memory_access::EVENT_SEGMENT_TABLE),
        );
        self.set_reg(
            self.capabilities
                .interrupter(registers::INTERRUPTER_MANAGEMENT_REGISTER),
            registers::INTERRUPTER_MANAGEMENT_ENABLE | registers::INTERRUPTER_MANAGEMENT_PENDING,
        );
    }

    /// Set the controller running, its interrupts off, and wait for it to leave the halted state.
    fn run(&self) -> Result<(), BringUpFail> {
        let usbcmd = self.op(registers::USB_COMMAND_REGISTER);
        let usbsts = self.op(registers::USB_STATUS_REGISTER);
        self.set_reg(usbcmd, registers::COMMAND_RUN);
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

    /// **Wait until every root port's connection has held still**; `false` when they were still
    /// changing at the timeout.
    pub(crate) fn settle_ports(&self) -> bool {
        let now = || monotonic_nanoseconds() / NANOSECONDS_PER_MILLISECOND;
        let mut settle = port::PortDebounce::new(now(), self.connections());
        loop {
            sleep_milliseconds(port::DEBOUNCE_STEP_MILLISECONDS);
            match settle.sample(now(), self.connections()) {
                port::DebounceVerdict::Pending => {}
                port::DebounceVerdict::Settled => return true,
                _ => return false,
            }
        }
    }

    /// Port `n`'s status and control register; 0 for a port the controller does not have.
    pub(crate) fn port_status(&self, n: PortNumber) -> u32 {
        self.capabilities
            .port_status_and_control(n)
            .map_or(0, |at| self.reg(at))
    }

    /// Set `bits` of port `n`'s status and control register.
    pub(crate) fn set_port(&self, n: PortNumber, bits: u32) {
        if let Some(at) = self.capabilities.port_status_and_control(n) {
            self.set_reg(at, port::write_value(self.reg(at), bits));
        }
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

    /// Stop the controller, so nothing it was given is run after the program exits.
    pub(crate) fn halt(&self) {
        let usbcmd = self.op(registers::USB_COMMAND_REGISTER);
        self.set_reg(usbcmd, self.reg(usbcmd) & !registers::COMMAND_RUN);
        let end = deadline(HALT_TIMEOUT_MILLISECONDS);
        while self.reg(self.op(registers::USB_STATUS_REGISTER)) & registers::STATUS_HALTED == 0
            && !past(end)
        {
            core::hint::spin_loop();
        }
    }
}
