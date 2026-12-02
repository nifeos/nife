//! The ITS on QEMU's `virt` with `gic-version=3`: a PCI function's message arrives as an LPI.

use crate::arch::interrupt_controller;

/// Whether `interrupt` is this core's highest pending interrupt within a bounded wait: the message
/// follows the request's completion, possibly on another host thread, so one read could miss it.
fn pends_within_wait(interrupt: u32) -> bool {
    (0..2_000_000).any(|_| {
        core::hint::spin_loop();
        interrupt_controller::highest_pending() == interrupt
    })
}

/// **A PCI function's MSI arrives as the LPI the ITS mapped for it** (nifeos/record:design/roadmap/1068,
/// step 4). The PCI disk at 00:10.0 is given an LPI through [`super::allocate`], its MSI-X entry 0
/// is pointed at the doorbell with the event the ITS handed back, and one request is completed. With
/// interrupts masked, the CPU interface's highest pending interrupt is the witness, and taking it
/// must answer the same INTID. The whole path is exercised: `MAPD`, `MAPTI`, `INV` and `SYNC`, the
/// configuration and pending tables, the doorbell mapped into the disk's SMMU domain, and LPI
/// acknowledge and end-of-interrupt.
///
/// Skipped without an ITS (a GICv2, or QEMU under HVF) and with no PCI disk. The LPI goes to the
/// boot core, so the test runs there or skips.
///
/// Falsification: replayable `kernel/falsifications/drivers.interrupt_translation_service.tests.a_pci_functions_message_arrives_as_its_lpi.patch`
#[test_case]
fn a_pci_functions_message_arrives_as_its_lpi() {
    if !super::is_active() {
        crate::testing::skip!("no GICv3 ITS on this machine (a GICv2, or QEMU under HVF)");
    }
    if crate::cpu::id() != 0 {
        crate::testing::skip!("every LPI goes to the boot core, and this test is not on it");
    }
    let Some(mut disk) = crate::pci::find_block_device_n(0) else {
        crate::testing::skip!("no PCI disk on the bus to raise a message");
    };
    let (interrupt, target) = super::allocate(disk.rid).expect("the ITS gave the disk no LPI");
    assert!(
        super::is_locality_specific_peripheral_interrupt(interrupt),
        "the ITS answered INTID {interrupt}, which is not an LPI"
    );
    // Above the timer's 0x80, so the timer pending alongside cannot hide this LPI from the
    // highest-pending register.
    super::configure(interrupt, 0x40, true);
    assert!(
        crate::pci::route_by_msix(disk.bus_device_function, Some(target)),
        "the PCI disk has no MSI-X"
    );
    // The virtio queue names MSI-X entry 0 once the transport carries it.
    disk.msix_vector = 0;

    let dma = crate::memory::alloc_zeroed()
        .expect("no DMA frame")
        .physical_address();
    let id = crate::virtual_io::register(
        crate::virtual_io::Transport::pci(&disk),
        dma,
        page_frames::FRAME_BYTES,
        Some(disk.rid),
    )
    .expect("the IOMMU refused the PCI disk");
    let was = crate::arch::interrupts::disable();
    assert_ne!(
        interrupt_controller::highest_pending(),
        interrupt,
        "the disk's LPI was pending before the disk was asked for anything"
    );
    assert!(
        crate::virtual_io::provoke_completion(id),
        "the PCI disk did not complete"
    );
    let landed = pends_within_wait(interrupt);
    let taken = landed.then(interrupt_controller::acknowledge);
    if let Some(taken) = taken {
        interrupt_controller::end_of_interrupt(taken);
    }
    crate::arch::interrupts::restore(was);

    super::configure(interrupt, crate::drivers::gicv3::ENABLED_PRIORITY, false);
    crate::pci::route_by_msix(disk.bus_device_function, None);
    crate::virtual_io::unregister(id);
    crate::memory::free(page_frames::PageFrame::from_physical_address(dma));

    assert!(
        landed,
        "the disk's message (doorbell {:#x}, event {}) never raised LPI {interrupt}",
        target.message_address, target.data,
    );
    assert_eq!(
        taken,
        Some(interrupt),
        "the CPU interface showed LPI {interrupt} pending and acknowledged another"
    );
}
