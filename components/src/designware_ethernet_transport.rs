//! **The JH7110 Ethernet port's data plane inside `net_stack`** (milestone 53 (the board's own
//! peripherals: network and storage on real silicon); nifeos/record:notes/designware-ethernet.md).
//!
//! `e1000e_transport.rs`'s shape for radon: the volatile shell around
//! the `designware_ethernet_quality_of_service` crate's [`DataPlane`], which is two windows and a barrier. The ring
//! logic, the descriptor formats and the judgment of every word the device writes are in the
//! crate, host-tested against a simulated controller. The kernel already brought the port up,
//! measured that its DMA is coherent, and started both channels with nothing available
//! (`kernel/src/designware_ethernet.rs`); what is mapped here, and what is not, is
//! `kernel/src/user/designware_ethernet_service.rs`'s header.

//! # BUGS
//!
//! - **Polled**, for `e1000e_transport`'s reason, with its costs: no interrupt is granted, so
//!   `net_stack`'s `poll_without_interrupt` (which serves both) keeps a core busy while frames
//!   flow and sleeps to the next scheduler tick once they stop.
//! - **A full transmit ring drops the frame** after a bounded wait; the stack above retransmits.
//!
//! Name: provisional (milestone 53's lane, 2026-10-06 UTC), `<device>_transport` after
//! `e1000e_transport`, with `designware_ethernet_quality_of_service` the crate's own provisional name.

use alloc::vec::Vec;

use designware_ethernet_quality_of_service::{
    DataPlane, DirectMemoryAccessRegion, Hardware, MAXIMUM_FRAME_BYTES, StartError, Tails, layout,
    registers,
};
use device_crates_memory_address_kinds::VirtualDeviceAddress;
use driver_process_contract::designware_ethernet::Handoff;
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES, doorbell_barrier};

// SAFETY: the spawner (`designware_ethernet_service`) lists both windows on the startup page and
// maps them before `_start` runs: `layout::DIRECT_MEMORY_ACCESS_REGION_PAGES` pages of the DMA
// region read/write, and the controller's DMA register page device-typed.
static PLANE: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::designware_ethernet::DATA_PLANE_KIND,
        layout::DIRECT_MEMORY_ACCESS_REGION_PAGES * PAGE_BYTES,
    )
};
// SAFETY: as above.
static DMA: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::designware_ethernet::DIRECT_MEMORY_ACCESS_REGISTER_PAGE_KIND,
        PAGE_BYTES,
    )
};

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

// SAFETY: the promises `DirectMemoryAccessRegion` asks for, each the kernel's
// (`kernel/src/user/designware_ethernet_service.rs`):
// 1. `bus_address` is the region's physical base, which the JH7110 (no IOMMU) gives the controller
//    unchanged, so the device reaches each byte at the address these methods reach through the
//    window. It never changes.
// 2. The kernel allocates the region physically contiguous and
//    `layout::DIRECT_MEMORY_ACCESS_REGION_BYTES` long, and maps all of it at `PLANE`.
// 3. This process maps it once, and only `bring_up` makes a `Plane`, once, which the data plane
//    takes; the control process that configured the controller exited before this one started.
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

/// The two tail pointers, on the one mapped page of the controller.
struct Channel;

impl Tails for Channel {
    fn set_receive_tail(&mut self, tail_pointer_low_bits: u32) {
        mapped(&DMA).write_volatile::<u32>(
            u64::from(
                registers::CHANNEL_RECEIVE_DESCRIPTOR_TAIL_POINTER_REGISTER
                    - registers::DIRECT_MEMORY_ACCESS_REGISTER_PAGE_OFFSET_BYTES,
            ),
            tail_pointer_low_bits,
        );
    }
    fn set_transmit_tail(&mut self, tail_pointer_low_bits: u32) {
        mapped(&DMA).write_volatile::<u32>(
            u64::from(
                registers::CHANNEL_TRANSMIT_DESCRIPTOR_TAIL_POINTER_REGISTER
                    - registers::DIRECT_MEMORY_ACCESS_REGISTER_PAGE_OFFSET_BYTES,
            ),
            tail_pointer_low_bits,
        );
    }
    fn barrier(&mut self) {
        doorbell_barrier();
    }
}

/// The controller's DMA register page, as far as the data plane reaches it: every offset the crate
/// names is the register's offset in the controller, and the page starts at
/// [`registers::DIRECT_MEMORY_ACCESS_REGISTER_PAGE_OFFSET_BYTES`].
impl Hardware for Channel {
    fn read(&mut self, offset: u32) -> u32 {
        mapped(&DMA).read_volatile::<u32>(page_offset(offset))
    }
    fn write(&mut self, offset: u32, value: u32) {
        mapped(&DMA).write_volatile::<u32>(page_offset(offset), value);
    }
    fn delay_microseconds(&mut self, microseconds: u64) {
        let until = user_mode_runtime::monotonic_nanoseconds() + microseconds * 1000;
        while user_mode_runtime::monotonic_nanoseconds() < until {
            core::hint::spin_loop();
        }
    }
}

/// `offset`'s place in the mapped DMA page. `MappedWindow` bounds the result, so a register on any
/// other page panics, and an offset below the page wraps past the window and panics the same way.
fn page_offset(offset: u32) -> u64 {
    u64::from(offset.wrapping_sub(registers::DIRECT_MEMORY_ACCESS_REGISTER_PAGE_OFFSET_BYTES))
}

/// The port as `net_stack` sees it.
pub(crate) struct DesignWareNic {
    plane: DataPlane<Plane, Channel>,
    mac: [u8; 6],
}

impl DesignWareNic {
    /// Hand the region to a data plane and start it: it checks that the controller is configured
    /// for this region, programs both rings, posts the receive buffers and starts both channels.
    ///
    /// # Errors
    ///
    /// [`StartError`] when the controller names other memory for its rings or a channel does not
    /// stop. The control process configured the controller for this region, so either is the
    /// kernel's bug.
    pub fn bring_up(handoff: Handoff) -> Result<DesignWareNic, StartError> {
        let region = Plane {
            bus_address: VirtualDeviceAddress::new(handoff.data_plane_physical_address),
        };
        let mut plane = DataPlane::new(region, Channel);
        plane.start()?;
        Ok(DesignWareNic {
            plane,
            mac: handoff.station_address,
        })
    }

    /// The station address the kernel programmed.
    pub fn mac(&self) -> [u8; 6] {
        self.mac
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
        self.plane.is_frame_waiting()
    }
}
