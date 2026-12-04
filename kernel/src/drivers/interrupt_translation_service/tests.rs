//! The ITS on QEMU's `virt` with `gic-version=3`: a PCI function's message arrives as an LPI.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::interrupt_controller;

/// Whether `interrupt` is this core's highest pending interrupt within a bounded wait: the message
/// follows the request's completion, possibly on another host thread, so one read could miss it.
fn pends_within_wait(interrupt: u32) -> bool {
    (0..2_000_000).any(|_| {
        core::hint::spin_loop();
        interrupt_controller::highest_pending() == interrupt
    })
}

/// Whether `interrupt` stays quiet for a tenth of [`pends_within_wait`]'s bound, hundreds of times
/// longer than the disk's message takes to land.
fn stays_quiet(interrupt: u32) -> bool {
    (0..200_000).all(|_| {
        core::hint::spin_loop();
        interrupt_controller::highest_pending() != interrupt
    })
}

/// The PCI disk, its request queue up behind its transport, and its LPI at a priority above the
/// timer's 0x80, so the timer pending alongside cannot hide it from the highest-pending register.
struct Disk {
    interrupt: u32,
    transport: u64,
    direct_memory_access: u64,
    /// Whether interrupts were enabled, which [`Disk::release`] restores.
    interrupts: bool,
}

impl Disk {
    /// `Err` is why the test must skip: no ITS (a GICv2, or QEMU under HVF), no PCI disk, or a core
    /// the disk's LPI does not go to. `Ok` leaves interrupts masked, so the test stays on that core
    /// until [`Disk::release`].
    fn find(enabled: bool) -> Result<Self, &'static str> {
        if !super::is_active() {
            return Err("no GICv3 ITS on this machine (a GICv2, or QEMU under HVF)");
        }
        let interrupts = crate::arch::interrupts::disable();
        let found = Self::find_masked(enabled, interrupts);
        if found.is_err() {
            crate::arch::interrupts::restore(interrupts);
        }
        found
    }

    /// [`Disk::find`], with interrupts masked.
    fn find_masked(enabled: bool, interrupts: bool) -> Result<Self, &'static str> {
        if crate::cpu::id() != 0 {
            return Err("every LPI goes to the boot core, and this test is not on it");
        }
        let found = crate::pci::find_block_device_n(0)
            .ok_or("no PCI disk on the bus to raise a message")?;
        let interrupt = found.intid;
        assert!(
            super::is_locality_specific_peripheral_interrupt(interrupt),
            "the PCI disk was brought up on INTID {interrupt}, which is not an LPI"
        );
        super::configure(interrupt, 0x40, enabled);
        let direct_memory_access = crate::memory::alloc_zeroed()
            .expect("no DMA frame")
            .physical_address();
        let transport = crate::virtual_io::register(
            crate::virtual_io::Transport::pci(&found),
            direct_memory_access,
            page_frames::FRAME_BYTES,
            Some(found.rid),
        )
        .expect("the IOMMU refused the PCI disk");
        Ok(Self {
            interrupt,
            transport,
            direct_memory_access,
            interrupts,
        })
    }

    /// Put the LPI back as [`super::allocate`] left it, release the transport, and restore the
    /// interrupt state.
    fn release(self) {
        super::configure(
            self.interrupt,
            crate::drivers::gicv3::ENABLED_PRIORITY,
            false,
        );
        crate::virtual_io::unregister(self.transport);
        crate::memory::free(page_frames::PageFrame::from_physical_address(
            self.direct_memory_access,
        ));
        crate::arch::interrupts::restore(self.interrupts);
    }
}

/// **A PCI function's MSI arrives as the LPI the ITS mapped for it**
/// (nifeos/record:design/roadmap/1068, step 4). The PCI disk at 00:10.0 is brought up as a driver
/// finds it, its MSI-X entry 0 at the doorbell with the event the ITS handed
/// back, and one request is completed. With interrupts masked, the CPU interface's highest pending
/// interrupt is the witness, and taking it must answer the same INTID. The whole path is
/// exercised: `MAPD`, `MAPTI`, `INV` and `SYNC`, the configuration and pending tables, the
/// doorbell mapped into the disk's SMMU domain, and LPI acknowledge and end-of-interrupt.
///
/// Falsification: replayable `kernel/falsifications/drivers.interrupt_translation_service.tests.a_pci_functions_message_arrives_as_its_lpi.patch`
#[test_case]
fn a_pci_functions_message_arrives_as_its_lpi() {
    let disk = match Disk::find(true) {
        Ok(disk) => disk,
        Err(why) => crate::testing::skip!(why),
    };
    let interrupt = disk.interrupt;
    assert_ne!(
        interrupt_controller::highest_pending(),
        interrupt,
        "the disk's LPI was pending before the disk was asked for anything"
    );
    assert!(
        crate::virtual_io::provoke_completion(disk.transport),
        "the PCI disk did not complete"
    );
    let landed = pends_within_wait(interrupt);
    let taken = landed.then(interrupt_controller::acknowledge);
    if let Some(taken) = taken {
        interrupt_controller::end_of_interrupt(taken);
    }
    disk.release();

    assert!(landed, "the disk's message never raised LPI {interrupt}");
    assert_eq!(
        taken,
        Some(interrupt),
        "the CPU interface showed LPI {interrupt} pending and acknowledged another"
    );
}

/// **A masked LPI is held, and its unmask delivers the message that arrived meanwhile**: what the
/// handler's `disable` and the driver's ACKNOWLEDGE rest on (nifeos/record:design/roadmap/1065,
/// step 2). The LPI is masked as the handler masks it, the disk completes a request, and nothing is
/// pending; unmasked, it is.
///
/// Falsification: replayable `kernel/falsifications/drivers.interrupt_translation_service.tests.a_masked_lpi_is_held_and_its_unmask_delivers_it.patch`
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
#[test_case]
fn a_masked_lpi_is_held_and_its_unmask_delivers_it() {
    let disk = match Disk::find(true) {
        Ok(disk) => disk,
        Err(why) => crate::testing::skip!(why),
    };
    let interrupt = disk.interrupt;
    interrupt_controller::disable(interrupt);
    assert!(
        crate::virtual_io::provoke_completion(disk.transport),
        "the PCI disk did not complete"
    );
    let quiet = stays_quiet(interrupt);
    interrupt_controller::enable(interrupt);
    let unmasked = pends_within_wait(interrupt);
    if unmasked {
        let taken = interrupt_controller::acknowledge();
        interrupt_controller::end_of_interrupt(taken);
    }
    disk.release();

    assert!(quiet, "masked LPI {interrupt} was signaled");
    assert!(
        unmasked,
        "the message that arrived while LPI {interrupt} was masked was lost"
    );
}

/// **A device asked for again is answered its own LPI and message**, so a driver restarted any
/// number of times takes no second LPI; another device is answered another LPI.
///
/// Falsification: replayable `kernel/falsifications/drivers.interrupt_translation_service.tests.a_device_keeps_its_one_lpi.patch`
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
#[test_case]
fn a_device_keeps_its_one_lpi() {
    if !super::is_active() {
        crate::testing::skip!("no GICv3 ITS on this machine (a GICv2, or QEMU under HVF)");
    }
    // Requester ids on bus 31, where no device is.
    let (one, other) = (31 << 8, 31 << 8 | 1);
    let first = super::allocate(one).expect("the ITS gave the first device no LPI");
    let second = super::allocate(other).expect("the ITS gave the second device no LPI");
    assert_eq!(super::allocate(one), Some(first));
    assert_eq!(super::allocate(other), Some(second));
    assert_ne!(first.0, second.0, "two devices were handed one LPI");
    assert!(crate::sched::is_routable(first.0) && crate::sched::is_routable(second.0));
}

/// **A driver routed to its device's LPI is woken by the device's message** (milestone 1065 (MSI
/// replaces the interrupt lines on aarch64 and riscv64) step 2): the disk's LPI binds in the route
/// table past the wired INTIDs, the handler sends its message to the bound rendezvous, a thread
/// receiving there wakes, and the LPI stays masked until the acknowledge.
///
/// Falsification: replayable `kernel/falsifications/drivers.interrupt_translation_service.tests.a_message_wakes_the_driver_its_lpi_is_routed_to.patch`
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
#[test_case]
fn a_message_wakes_the_driver_its_lpi_is_routed_to() {
    let disk = match Disk::find(true) {
        Ok(disk) => disk,
        Err(why) => crate::testing::skip!(why),
    };
    let interrupt = disk.interrupt;
    static WOKE: AtomicBool = AtomicBool::new(false);
    WOKE.store(false, Ordering::SeqCst);
    let region = crate::memory_region::create(1).expect("no region for a test rendezvous");
    let endpoint = crate::sched::create_rendezvous_from(region).expect("no rendezvous from region");
    crate::sched::bind_interrupt(interrupt, endpoint).expect("the disk's LPI was already routed");
    assert!(
        crate::virtual_io::provoke_completion(disk.transport),
        "the PCI disk did not complete"
    );
    let landed = pends_within_wait(interrupt);
    if landed {
        let taken = interrupt_controller::acknowledge();
        crate::arch::exceptions::deliver_or_mask_line(taken);
        interrupt_controller::end_of_interrupt(taken);
    }
    // A second completion before the acknowledge: pending behind the mask, not delivered.
    assert!(
        crate::virtual_io::provoke_completion(disk.transport),
        "the PCI disk did not complete again"
    );
    let masked = stays_quiet(interrupt);
    // Taken here, so that no later test finds it pending.
    interrupt_controller::enable(interrupt);
    let taken = pends_within_wait(interrupt);
    if taken {
        let interrupt = interrupt_controller::acknowledge();
        interrupt_controller::end_of_interrupt(interrupt);
    }
    disk.release();

    assert!(landed, "the disk's message never raised LPI {interrupt}");
    let receiver = crate::sched::spawn(move || {
        crate::sched::ipc_receive(endpoint); // the notification the handler left pending
        WOKE.store(true, Ordering::SeqCst);
    })
    .expect("spawn failed");
    let deadline = crate::arch::timer::now() + 2 * crate::arch::timer::frequency();
    while crate::sched::is_thread_present(receiver) {
        assert!(
            crate::arch::timer::now() < deadline,
            "LPI {interrupt} did not wake its driver"
        );
        crate::sched::yield_now();
    }
    assert!(WOKE.load(Ordering::SeqCst));
    crate::sched::reclaim_region(region).expect("test region would not reclaim");
    assert!(taken, "the second message was lost");
    assert!(
        masked,
        "LPI {interrupt} was not masked when it was delivered"
    );
}
