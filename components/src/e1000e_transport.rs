//! **The `e1000e` data plane inside `net_stack`** (milestone 494 (a driver for the network card a PC
//! actually has); nifeos/record:notes/e1000e.md).
//!
//! The volatile shell around `partsfoundry/e1000e_ethernet`'s [`DataPlane`]: the DMA region, three pages of
//! BAR0 and a barrier. The ring logic, descriptor formats and judgement of every device-written word
//! are the crate's, host-tested against a simulated device. The kernel already reset the device and
//! read its MAC (`kernel/src/e1000e.rs`); the data plane owns the region, programs both rings from
//! it and enables receive and transmit when it starts, and stops the device if it is dropped.
//! `kernel/src/user/e1000e_service.rs`'s header says what is mapped here. It is a `#[path]` module of `net_stack`, as virtio-net is: a separate
//! driver process would be preferred at equal cost, and is not built because it needs a frame
//! protocol two programs agree on.

//! # BUGS
//!
//! - **Polled on a GIC with no ITS and on the PLIC**, where the kernel routes no interrupt for the NIC (milestone
//!   1065 (MSI replaces the interrupt lines on aarch64 and riscv64)); x86_64, the AIA and the ITS grant one, and the stack waits on it
//!   (milestone 1181 (the `e1000e` driver waits on a receive interrupt instead of polling)). Where
//!   polled, while frames flow the stack looks at the ring continuously, yielding between looks, which keeps a core busy; once a
//!   scheduler tick passes with none it sleeps between looks, and a sleep lasts until the next tick
//!   (up to 10 ms), so the first frame after an idle spell waits that long. Nothing polls while no
//!   request is being served. `network_stack::polled_wait` has the argument.
//! - **A full transmit ring drops the frame** after a bounded wait, and the stack above retransmits.
//!   The virtio transport makes the same trade.
//!
//! Name: ratified 2026-10-06 (calef, "Yes", in conversation). A network card transport is
//! `<device family>_transport`, as `virtual_io_net_transport` beside it in the same binary; the family
//! is qualified only when its name covers more than one kind of device, as Synopsys's does. Refused
//! `intel_e1000e_transport` and `e1000e_ethernet_transport` (nothing else is called e1000e; Linux
//! names the driver `e1000e` and puts the vendor in the directory; vendors rebrand while family
//! names stay). The vendor, Intel, is recorded here and in `partsfoundry/e1000e_ethernet`'s header instead.

use alloc::vec::Vec;

use device_crates_memory_address_kinds::VirtualDeviceAddress;
use driver_process_contract::e1000e::Handoff;
use e1000e_ethernet::platform_controller_hub::sequence::BringUpObservation;
use e1000e_ethernet::{
    DataPlane, DirectMemoryAccessRegion, Hardware, MAXIMUM_FRAME_BYTES, RECEIVE_QUEUE_PAGE,
    StartError, TAIL_IN_PAGE, TRANSMIT_QUEUE_PAGE, Tails, layout,
};
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES, doorbell_barrier};

/// How long the poll loop asks to sleep between looks at an idle receive ring when smoltcp has
/// nothing sooner. The kernel rounds every timed wait up to the next scheduler tick
/// (`user_mode_runtime::tick_hertz`), so the sleep lasts up to 10 ms whatever this says.
pub(crate) const POLL_MILLISECONDS: u64 = 1;

// SAFETY: the spawner (`e1000e_service`) lists these four windows on the startup page and maps
// them before `_start` runs: `layout::DIRECT_MEMORY_ACCESS_REGION_PAGES` pages of the DMA region
// read/write, one device-typed page for each queue, and BAR0's first page device-typed.
static PLANE: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::e1000e::DATA_PLANE_KIND,
        layout::DIRECT_MEMORY_ACCESS_REGION_PAGES * PAGE_BYTES,
    )
};
// SAFETY: as above.
static RECEIVE_QUEUE: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::e1000e::RECEIVE_QUEUE_KIND,
        PAGE_BYTES,
    )
};
// SAFETY: as above.
static TRANSMIT_QUEUE: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::e1000e::TRANSMIT_QUEUE_KIND,
        PAGE_BYTES,
    )
};

// SAFETY: as above.
static CONTROL_REGISTERS: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::e1000e::CONTROL_REGISTER_KIND,
        PAGE_BYTES,
    )
};

// SAFETY: as above, except that the spawner maps this one page read-only and lists it only where it
// grants the interrupt; nothing here reads it before `has_interrupt` finds it listed, and nothing
// writes it.
static INTERRUPT_CAUSE: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::e1000e::INTERRUPT_CAUSE_KIND,
        PAGE_BYTES,
    )
};

/// Whether the spawner granted the NIC's interrupt, which it says by listing [`INTERRUPT_CAUSE`].
fn has_interrupt() -> bool {
    // SAFETY: as `INTERRUPT_CAUSE`'s: the spawner maps a startup page for the life of the process.
    unsafe { startup_page_contract::StartupPage::mapped() }
        .and_then(|page| page.window(::driver_process_contract::e1000e::INTERRUPT_CAUSE_KIND))
        .is_some()
}

/// A window from the startup page, as a bounds-checked [`MappedWindow`] of the length its static
/// declares.
fn mapped(window: &StartupWindow) -> MappedWindow {
    // SAFETY: each `StartupWindow` here was declared on the spawner's promise that it maps the
    // window read/write for the life of the process, which is what `MappedWindow::new` asks.
    unsafe { MappedWindow::new(window.virtual_address(), window.length_bytes()) }
}

/// The region, through its window: every offset bounds-checked by `MappedWindow`. Its bus address
/// is the physical base the kernel handed over.
struct Plane {
    bus_address: VirtualDeviceAddress,
}

// SAFETY: the four promises `DirectMemoryAccessRegion` asks for, each the kernel's
// (`kernel/src/e1000e.rs` and `kernel/src/user/e1000e_service.rs`):
// 1. `bus_address` is the region's physical base, and the IOMMU domain the kernel confines the
//    device to maps it identically, so the device reaches each byte at the address these methods
//    reach through the window. It never changes.
// 2. The kernel allocates the region physically contiguous and
//    `layout::DIRECT_MEMORY_ACCESS_REGION_BYTES` long, and maps all of it at `PLANE`.
// 3. This process maps it once, and only `bring_up` makes a `Plane`, once, which the data plane
//    takes; the kernel touches the region only to zero it before a later wiring, which it refuses
//    while this process lives.
// 4. The mapping lasts for the life of the process, and the region for the life of the boot.
unsafe impl DirectMemoryAccessRegion for Plane {
    fn direct_memory_access_bus_address(&self) -> VirtualDeviceAddress {
        self.bus_address
    }
    fn read_u64(&self, off: u64) -> u64 {
        mapped(&PLANE).read_volatile::<u64>(off)
    }
    fn write_u64(&mut self, off: u64, v: u64) {
        mapped(&PLANE).write_volatile::<u64>(off, v);
    }
    fn read_bytes(&self, off: u64, out: &mut [u8]) {
        mapped(&PLANE).copy_to_slice(off, out);
    }
    fn write_bytes(&mut self, off: u64, src: &[u8]) {
        mapped(&PLANE).copy_from_slice(off, src);
    }
}

/// BAR0, as far as the data plane reaches it: the control registers on the first page, and each
/// queue's base, length, head and tail registers on its own page.
struct Device;

/// The window that maps `offset`'s page of BAR0, and the offset inside it. Panics on a page the
/// spawner does not map here, as `MappedWindow` does on an offset past its window.
fn register(offset: u32) -> (&'static StartupWindow, u64) {
    let page = offset & !(PAGE_BYTES as u32 - 1);
    let window = match page {
        0 => &CONTROL_REGISTERS,
        RECEIVE_QUEUE_PAGE => &RECEIVE_QUEUE,
        TRANSMIT_QUEUE_PAGE => &TRANSMIT_QUEUE,
        _ => panic!("BAR0 offset {offset:#x} is on a page this process does not map"),
    };
    (window, u64::from(offset - page))
}

/// What the data plane calls when it starts and stops: register reads and writes and a delay. The
/// flash, configuration space and bring-up notes are the kernel's, so nothing here reaches them.
impl Hardware for Device {
    fn read(&mut self, offset: u32) -> u32 {
        let (window, offset) = register(offset);
        mapped(window).read_volatile::<u32>(offset)
    }
    fn write(&mut self, offset: u32, value: u32) {
        let (window, offset) = register(offset);
        mapped(window).write_volatile::<u32>(offset, value);
    }
    fn read_flash_status(&mut self, _offset: u32) -> u16 {
        unreachable!("the data plane never reads the flash; the kernel's bring-up does")
    }
    fn delay_microseconds(&mut self, microseconds: u64) {
        let until = user_mode_runtime::monotonic_nanoseconds() + microseconds * 1000;
        while user_mode_runtime::monotonic_nanoseconds() < until {
            core::hint::spin_loop();
        }
    }
    fn pci_vendor_id(&mut self) -> u16 {
        unreachable!("the data plane never reads configuration space; the kernel's bring-up does")
    }
    fn note(&mut self, _note: BringUpObservation) {}
}

impl Tails for Device {
    fn set_receive_tail(&mut self, v: u32) {
        mapped(&RECEIVE_QUEUE).write_volatile::<u32>(u64::from(TAIL_IN_PAGE), v);
    }
    fn set_transmit_tail(&mut self, v: u32) {
        mapped(&TRANSMIT_QUEUE).write_volatile::<u32>(u64::from(TAIL_IN_PAGE), v);
    }
    fn barrier(&mut self) {
        doorbell_barrier();
    }
}

/// The NIC as `net_stack` sees it.
pub(crate) struct GigabitNic {
    plane: DataPlane<Plane, Device>,
    station_address: [u8; 6],
    interrupt: bool,
}

impl GigabitNic {
    /// Hand the region to a data plane and start it: it posts the receive buffers, clears the
    /// transmit ring, programs both rings and enables receive and transmit. The kernel reset the
    /// device and left both disabled, so a refusal here is the kernel's bug.
    ///
    /// # Errors
    ///
    /// [`StartError`] when the device is already running or its bus mastering is disabled.
    pub fn bring_up(handoff: Handoff) -> Result<GigabitNic, StartError> {
        let region = Plane {
            bus_address: VirtualDeviceAddress::new(handoff.data_plane_physical_address),
        };
        // The kernel's handoff refuses a zero or unaligned base, and allocated the region, so it
        // never runs past the top of the address space, which is all `new` panics on.
        let mut plane = DataPlane::new(region, Device);
        plane.start()?;
        let nic = GigabitNic {
            plane,
            station_address: handoff.station_address,
            interrupt: has_interrupt(),
        };
        // A cause latched before the kernel bound the interrupt raised a message nobody heard;
        // until the register is read the device sends no other.
        nic.acknowledge_interrupt();
        Ok(nic)
    }

    /// Whether the stack may wait on the NIC's interrupt rather than poll its ring.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
    pub(crate) fn has_interrupt(&self) -> bool {
        self.interrupt
    }

    /// **Read the cause register, then acknowledge the kernel's interrupt**, in that order: the read
    /// is what lets the device raise its next message, so a frame that lands after it raises one.
    /// Nothing where no interrupt was granted.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
    pub(crate) fn acknowledge_interrupt(&self) {
        if !self.interrupt {
            return;
        }
        let cause = INTERRUPT_CAUSE.virtual_address()
            + u64::from(e1000e_ethernet::registers::INTERRUPT_CAUSE_READ_REGISTER);
        // SAFETY: `interrupt` is set only when the spawner listed the page, which it maps
        // device-typed and readable for the life of the process; the register is inside it and
        // 4-byte aligned. The read clears the causes, which is its purpose.
        let _ = unsafe { core::ptr::read_volatile(cause as *const u32) };
        user_mode_runtime::interrupt_acknowledge(super::INTERRUPT);
    }

    /// The station address the kernel read from the device.
    ///
    /// Name: ratified 2026-10-26 (#2761). Ruled in Decision 49 (2026-10-26 UTC): `mac` holding the
    /// six-byte hardware address is spelled `station_address`, tree-wide. Refused `mac` (`mac`
    /// names the controller, not the address).
    pub fn station_address(&self) -> [u8; 6] {
        self.station_address
    }

    /// The next received frame, if the device has written one.
    pub(crate) fn receive_frame(&mut self) -> Option<Vec<u8>> {
        let mut buf = [0u8; MAXIMUM_FRAME_BYTES];
        let n = self.plane.receive(&mut buf)?;
        Some(buf[..n].to_vec())
    }

    /// Queue `frame`, waiting a bounded while for a descriptor if the ring is full.
    pub(crate) fn transmit_frame(&mut self, frame: &[u8]) {
        for _ in 0..100_000 {
            if self.plane.can_transmit() {
                break;
            }
            core::hint::spin_loop();
        }
        // Full after the wait, or a frame smoltcp should never have built: dropped, and the stack
        // above retransmits what mattered (this module's BUGS).
        let _ = self.plane.transmit(frame);
    }

    /// Whether a frame is waiting, without taking it, so the poll loop can skip a sleep.
    pub(crate) fn frame_waiting(&self) -> bool {
        let word = self
            .plane
            .region()
            .read_u64(layout::receive_descriptor(self.plane.receive_cursor()) + 8);
        e1000e_ethernet::receive_verdict(word, MAXIMUM_FRAME_BYTES)
            != e1000e_ethernet::ReceiveVerdict::NotYet
    }
}
