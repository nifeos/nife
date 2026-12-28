//! The xHCI controller's bring-up policy. The whole controller goes to a confined EL0 process;
//! the kernel only finds it (`pci::find_xhci_device`), takes it from the firmware
//! ([`take_from_firmware`]), draws the register window that withholds the MSI-X pages, and
//! allocates and confines its DMA, refusing to start the driver without IOMMU confinement. It never
//! resets the controller, writes a ring or reads a descriptor. See nifeos/record:notes/usb.md, "Who does what"
//! and "The confinement, in one sentence".
//!

//! # BUGS
//!
//! - The first xHCI on the bus is the only one a keyboard is found on.
//! - No confinement, no keyboard: where the IOMMU does not own the requester id (radon, or a VT-d
//!   catch-all unit this kernel did not bring up), keystrokes come over the UART only.
//!

//! Name: provisional (milestone 242 (USB host and HID)). The crate's name, as
//! `kernel/src/pci.rs` takes its crate's: the volatile half of one pair.

use driver_process_contract::extensible_host_controller_interface::{
    Handoff, WindowRefusal, direct_memory_access,
};
use extensible_host_controller_interface::{Capabilities, extended_capabilities, registers};
use memory_address_kinds::PhysicalMemoryAddress;

use crate::arch::mmu;

/// **Why there is no xHCI driver this boot.** [`Absent::NoController`] is a fact about the machine
/// and prints nothing; every other variant is a fact about this driver and is a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Absent {
    /// No function on the bus carries the xHCI class code.
    NoController,
    /// The register window could not be drawn without mapping the interrupt message's page.
    Window(WindowRefusal),
    /// The controller wants more scratchpad pages than one page of pointers can name.
    TooManyScratchpads(u16),
    /// No contiguous run of memory this size.
    NoMemory(u64),
    /// The IOMMU refused to attach this controller, so its DMA stays blocked.
    Unconfined,
    /// No IOMMU confines this controller, and the DMA gate (`unconfined_device`) refused to let a
    /// driver at it, having printed why: a process holding its register file could aim it at any
    /// physical address.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    NotAdmitted(machine_discovery::unconfined_direct_memory_access::Refusal),
    /// The controller's interrupt line already has a driver, and a second is refused (milestone
    /// 1065 step 1). The controller stays confined and quiet, and its DMA region stays with it.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by milestone/1065-interrupt-bind-refusal.
    InterruptLineHeld(crate::sched::InterruptLineHeld),
    /// Its interrupt may not be armed
    /// (`crate::user::confirm_route`, which printed why). Otherwise as
    /// [`Absent::InterruptLineHeld`].
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
    InterruptRefused,
}

/// **A controller ready to be handed to a driver**: where its registers are, which pages of them
/// the driver gets, its DMA region, its interrupt.
pub(crate) struct Found {
    /// BAR0's physical base.
    pub bar0: u64,
    /// The spawn words.
    pub handoff: Handoff,
    /// The interrupt the driver waits on.
    pub intid: u32,
    /// The controller's requester id.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
    pub requester_id: u32,
    /// What the DMA gate (`unconfined_device`) decided: whether the IOMMU confines the controller,
    /// or its owner opted in to running it unconfined.
    #[allow(dead_code)] // carried so no `Found` exists without passing the gate
    pub admission: crate::unconfined_device::Admission,
}

/// How many polls of the legacy semaphore before the firmware is declared to have kept the
/// controller. About a second where each MMIO read takes a microsecond, and shorter or longer as the
/// read does: xHCI 1.2 section 4.22.1 says the wait should not exceed one second. OpenBSD's
/// `xhci_pci_takecontroller` (`sys/dev/pci/xhci_pci.c`) waits five.
const FIRMWARE_SPIN_BOUND: u32 = 1_000_000;

/// **Find, take, window and confine the machine's xHCI controller.**
pub fn bring_up() -> Result<Found, Absent> {
    let (dev, admission) = admitted_device()?;
    let regs_va = mmu::phys_to_virt(PhysicalMemoryAddress::new(dev.bar0)).get();
    let read = |off: u64| -> u32 {
        // SAFETY: BAR0 is inside the PCI window `mmu::map_everything` maps as device memory, and
        // every offset read here is a capability register or an extended capability the walk
        // bounded by `bar_size_bytes`.
        unsafe { core::ptr::read_volatile((regs_va + off) as *const u32) }
    };
    let capabilities = Capabilities::decode(
        read(registers::CAPABILITY_REGISTERS_LENGTH_BYTES_REGISTER),
        read(registers::STRUCTURAL_PARAMETERS_1_REGISTER),
        read(registers::STRUCTURAL_PARAMETERS_2_REGISTER),
        read(registers::CAPABILITY_PARAMETERS_1_REGISTER),
        read(registers::DOORBELL_OFFSET_REGISTER),
        read(registers::RUNTIME_REGISTER_SPACE_OFFSET_REGISTER),
    );
    #[cfg(feature = "xhci_port_probe")]
    crate::xhci_port_probe::before_handoff(regs_va, dev.bar_size_bytes);
    take_from_firmware(regs_va, &capabilities, dev.bar_size_bytes);

    let registers = driver_process_contract::extensible_host_controller_interface::register_window(
        &capabilities,
        dev.bar_size_bytes,
        &dev.withheld,
    )
    .map_err(Absent::Window)?;
    if capabilities.scratchpads() > direct_memory_access::MAXIMUM_SCRATCHPADS {
        return Err(Absent::TooManyScratchpads(capabilities.scratchpads()));
    }
    let pages = driver_process_contract::extensible_host_controller_interface::region_pages(
        capabilities.scratchpads(),
    );

    // Zeroed, and that is load-bearing: every ring's cycle discipline starts from zeroed TRBs,
    // and the scratchpads are the controller's own memory, which must hold nothing of anyone's.
    let dma = crate::memory::alloc_contiguous_zeroed(pages as usize)
        .ok_or(Absent::NoMemory(pages))?
        .physical_address();
    // The VL805 addresses 36 bits (`pci::direct_memory_access_address_bits`), so a region past its
    // reach is refused whether or not an IOMMU confines it.
    let reach_bits = crate::pci::direct_memory_access_address_bits(dev.vendor_and_device);
    let region_end = dma.get() + pages * page_frames::FRAME_BYTES;
    let out_of_reach = reach_bits < 64 && region_end > 1u64 << reach_bits;
    // An admission the IOMMU does not confine is the owner's opt-in on a proven board, and there
    // is no unit to attach to.
    if out_of_reach
        || (admission.confined_by_iommu()
            && crate::iommu::confine(
                dev.rid,
                &[page_tables::domain::DirectMemoryAccessRegion {
                    base: dma,
                    size: pages * page_frames::FRAME_BYTES,
                    writable: true,
                }],
            )
            .is_err())
    {
        for page in 0..pages {
            let start = PhysicalMemoryAddress::new(dma.get() + page * page_frames::FRAME_BYTES);
            crate::memory::free(page_frames::PageFrame::from_physical_address(start));
        }
        return Err(Absent::Unconfined);
    }
    Ok(Found {
        bar0: dev.bar0,
        handoff: Handoff {
            data_plane_physical_address: dma.get(),
            direct_memory_access_pages: pages as u32,
            // `register_window` never sets a bit at or above `MAXIMUM_REGISTER_PAGES` (16).
            registers: registers as u16,
        },
        intid: dev.intid,
        requester_id: dev.rid,
        admission,
    })
}

/// **Find the controller and pass the DMA gate**, before the kernel touches it: [`bring_up`]'s
/// first step, and the one its tests run. The gate decides confinement before anything is
/// allocated, because the answer does not depend on the region: whether the IOMMU unit this
/// kernel runs owns this requester id. Prints the gate's line when no IOMMU confines it.
fn admitted_device() -> Result<
    (
        crate::pci::PciXhciDevice,
        crate::unconfined_device::Admission,
    ),
    Absent,
> {
    let dev = crate::pci::find_xhci_device().ok_or(Absent::NoController)?;
    let admission = crate::unconfined_device::admit(
        machine_discovery::unconfined_direct_memory_access::Driver::UsbHost,
        Some(dev.rid),
    )
    .map_err(Absent::NotAdmitted)?;
    Ok((dev, admission))
}

/// **The USB Legacy Support handshake** (xHCI 1.2 section 4.22.1): set the OS-owned semaphore,
/// wait for the BIOS to drop its own, then turn off every SMI the firmware asked the controller to
/// raise. A PC's firmware drives the keyboard itself until this happens, through SMIs that stop the
/// whole machine; QEMU's controller has no such capability and this does nothing there.
///
/// A firmware that never lets go is reported and the boot goes on, as OpenBSD's
/// `xhci_pci_takecontroller` does: the controller is reset by the driver next, and the firmware's
/// SMI handler then fights a controller it no longer understands, which is a degraded machine rather
/// than a dead one.
fn take_from_firmware(regs_va: u64, capabilities: &Capabilities, bar_size_bytes: u64) {
    let mut read = |off: u64| -> u32 {
        // SAFETY: `find_extended` bounds `off + 4` by `bar_size_bytes`, inside the mapped BAR.
        unsafe { core::ptr::read_volatile((regs_va + off) as *const u32) }
    };
    let at = match registers::find_extended(
        capabilities.extended(),
        bar_size_bytes,
        extended_capabilities::LEGACY_SUPPORT_EXTENDED_CAPABILITY_ID,
        &mut read,
    ) {
        Ok(Some(at)) => at,
        Ok(None) => return,
        // A capability list that loops or leaves the BAR is a broken controller, which the walk
        // now tells apart from an absent capability; the boot goes on as it does for any
        // controller whose firmware hand-off cannot be done.
        Err(error) => {
            crate::println!(
                "  usb       : the capability list of the USB controller is broken ({error}); skipping the firmware hand-off"
            );
            return;
        }
    };
    if read(at) & registers::LEGACY_BIOS_OWNED != 0 {
        // The OS-owned semaphore is the capability's fourth byte, written alone so the BIOS's own
        // byte is never written back by this side.
        // SAFETY: `at + 3` is inside the capability `find_extended` found inside the BAR.
        unsafe { core::ptr::write_volatile((regs_va + at + 3) as *mut u8, 1) };
        let mut released = false;
        for _ in 0..FIRMWARE_SPIN_BOUND {
            if read(at) & registers::LEGACY_BIOS_OWNED == 0 {
                released = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !released {
            crate::println!(
                "  usb       : the firmware did not release the USB controller; taking it anyway"
            );
        }
    }
    let ctl = read(at + 4);
    // SAFETY: `USBLEGCTLSTS` is the dword after `USBLEGSUP`, inside the same capability.
    unsafe {
        core::ptr::write_volatile(
            (regs_va + at + 4) as *mut u32,
            (ctl & !registers::LEGACY_SYSTEM_MANAGEMENT_INTERRUPT_ENABLES)
                | registers::LEGACY_SYSTEM_MANAGEMENT_INTERRUPT_EVENTS,
        );
    }
}

#[cfg(test)]
mod admission_tests {
    use machine_discovery::unconfined_direct_memory_access::{Driver, Verdict};

    use super::*;

    /// **The USB host's starter passes the DMA gate before it touches the controller**: refused
    /// without the owner's word, refused with it on a board with no proof, admitted unconfined
    /// with both. Runs only the gate step, so the controller a later test brings up is untouched.
    /// Observes the gate's forced facts, which no system call reaches.
    #[test_case]
    fn the_usb_host_controller_is_refused_without_both_and_admitted_with_both() {
        if crate::pci::find_xhci_device().is_none() {
            crate::testing::skip!("no xHCI controller on the bus, so there is no starter to gate");
        }
        for (forced, want) in crate::unconfined_device::three_cases(Driver::UsbHost) {
            let _held = crate::unconfined_device::ForcedFacts::hold(forced);
            let got = admitted_device();
            assert_eq!(
                crate::unconfined_device::last_decision(),
                Some((Driver::UsbHost, want))
            );
            match want {
                Verdict::Refused(why) => {
                    assert!(matches!(got, Err(Absent::NotAdmitted(w)) if w == why));
                }
                _ => assert!(got.is_ok_and(|(_, a)| !a.confined_by_iommu())),
            }
        }
    }
}
