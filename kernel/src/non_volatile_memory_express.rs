//! What the kernel does for an NVMe controller under §86 (whether an NVMe driver can leave the
//! kernel): find it, allocate its DMA run, and confine its requester id to that run before any
//! process can reach BAR0. Everything else about NVMe (reset, the admin rings, IDENTIFY, the I/O
//! queues, every command) runs in userspace, in the two roles of the `non_volatile_memory_express`
//! program (`components/src/non_volatile_memory_express.rs`). See
//! nifeos/record:notes/non-volatile-memory-express.md.
//!
//! Name: ratified 2026-09-17 (calef, DECISIONS §154), performed 2026-09-18. Introduced 2026-08-15
//! with milestone 53 (the board's own peripherals)'s NVMe block driver as `nvme.rs`, and it takes
//! its crate's name because that is what the pairing means: `pci` and `virtio` already sit this
//! way. The argument and the refusals are recorded once, beside the crate, in
//! `crates/non_volatile_memory_express`.

use driver_process_contract::non_volatile_memory_express::{
    BringUpError, DIRECT_MEMORY_ACCESS_PAGES,
};
use memory_address_kinds::PhysicalMemoryAddress;

/// One transfer unit: a filesystem block, the same unit the blk-IPC protocol moves, so the EL0
/// block server serves the FS server without a translation layer.
pub const BLOCK_SIZE: usize = moho_abi::block::BLOCK_BYTES;

/// The EL0 server's client windows (milestone 834 (ioping on nife and Linux)), named here for the
/// NVMe system tests.
#[cfg(feature = "system_tests")]
pub use ::driver_process_contract::non_volatile_memory_express::{
    CLIENT_WINDOWS, DATA_PARTITION_BADGE, DATA_PLANE_BADGE, DISK_TREE_WINDOW, FILESYSTEM_WINDOW,
    INSTALLER_WINDOW,
};

/// A frame outside the DMA run that [`find_and_confine`] adds to the controller's IOMMU domain;
/// zero in every shipped boot and passing test.
///
/// Only the replayable falsification
/// (`system_tests/falsifications/...a_confined_el0_server_cannot_dma_outside_its_region.patch`)
/// stores one, so an EL0 server's PRP at it lands instead of faulting, per milestone 202 (every
/// confinement test is a ritual until somebody breaks the confinement and watches it fail).
#[cfg(feature = "system_tests")]
pub(crate) static ESCAPE_TARGET: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// **A controller found and confined, not yet touched**: where its registers are, who it is to
/// the IOMMU, and the DMA run it may reach. Nothing here has reset or enabled it.
pub struct Found {
    /// BAR0's physical base: the register page, then from `0x1000` the doorbell page.
    pub bar0: u64,
    /// The controller's PCIe requester id, which is what an IOMMU unit owns or does not.
    pub rid: u32,
    /// The physical base of the zeroed [`DIRECT_MEMORY_ACCESS_PAGES`]-page run the controller is
    /// confined to.
    pub dma: PhysicalMemoryAddress,
    /// What the DMA gate (`unconfined_device`) decided: whether the IOMMU confines the controller,
    /// or its owner opted in to running it unconfined.
    pub admission: crate::unconfined_device::Admission,
}

/// Why there is no NVMe server: none on the bus, one the IOMMU refused, or one the admin process
/// refused, facts a test must not report alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Absent {
    /// No function on the bus carries the NVMe class code.
    NoController,
    /// A controller is there and failed bring-up at the named phase.
    Refused {
        /// The controller's PCIe requester id.
        rid: u32,
        /// The phase, as the admin process reported it.
        why: BringUpError,
    },
    /// A controller is there and the IOMMU refused to attach it, so its DMA stays blocked and no
    /// process is handed it.
    ///
    /// Name: provisional.
    Unconfined {
        /// The controller's PCIe requester id.
        rid: u32,
        /// Why the IOMMU refused.
        why: crate::iommu::AttachError,
    },
    /// A controller is there, no IOMMU confines it, and the DMA gate (`unconfined_device`) refused
    /// to let a driver at it: the owner did not opt in, or no bench run proves this driver on this
    /// board. Nothing was allocated.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    NotAdmitted {
        /// The controller's PCIe requester id.
        rid: u32,
        /// Why the gate refused.
        why: machine_discovery::unconfined_direct_memory_access::Refusal,
    },
}

/// Find the machine's NVMe controller, allocate its DMA run, and confine it.
///
/// Returns [`Absent::NoController`] with none on the bus, and [`Absent::Unconfined`], with the run
/// freed, when the IOMMU refuses the controller. The controller is confined to its run
/// before this returns, and so before any process holds BAR0. With no IOMMU confining it, the DMA
/// gate (`unconfined_device`) decides first and [`Absent::NotAdmitted`] says it refused; a
/// controller it admits runs trusted, on its owner's word and a bench proof (§86).
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub fn find_and_confine() -> Result<Found, Absent> {
    let (dev, admission) = admitted_device()?;
    // Zeroing is load-bearing for the completion rings: the phase discipline starts from
    // all-zero entries.
    let dma = crate::memory::alloc_contiguous_zeroed(DIRECT_MEMORY_ACCESS_PAGES as usize)
        .expect("no DMA region for the NVMe driver")
        .physical_address();
    if crate::iommu::is_active() {
        // The device's own DMA run, and in a shipped boot nothing else: the controller faults on
        // any address outside it.
        let own = page_tables::domain::DirectMemoryAccessRegion {
            base: dma,
            size: DIRECT_MEMORY_ACCESS_PAGES * page_frames::FRAME_BYTES,
            writable: true,
        };
        // The falsification's widening point; `None` unless the patch set [`ESCAPE_TARGET`].
        #[cfg(feature = "system_tests")]
        let extra = {
            let escape = ESCAPE_TARGET.load(core::sync::atomic::Ordering::Relaxed);
            (escape != 0).then_some(page_tables::domain::DirectMemoryAccessRegion {
                base: PhysicalMemoryAddress::new(escape),
                size: page_frames::FRAME_BYTES,
                writable: true,
            })
        };
        #[cfg(not(feature = "system_tests"))]
        let extra: Option<page_tables::domain::DirectMemoryAccessRegion> = None;
        let confined = match extra {
            Some(x) => crate::iommu::confine(dev.rid, &[own, x]),
            None => crate::iommu::confine(dev.rid, &[own]),
        };
        if let Err(why) = confined {
            // The controller was never enabled and its DMA stays blocked, so nothing reads the run.
            free_run(dma);
            return Err(Absent::Unconfined { rid: dev.rid, why });
        }
    }
    Ok(Found {
        bar0: dev.bar0,
        rid: dev.rid,
        dma,
        admission,
    })
}

/// **Find the controller and pass the DMA gate**, before anything is allocated for it:
/// [`find_and_confine`]'s first step, and the one its tests run. Prints the gate's line when no
/// IOMMU confines the controller.
fn admitted_device() -> Result<
    (
        crate::pci::PciNvmeDevice,
        crate::unconfined_device::Admission,
    ),
    Absent,
> {
    let dev = crate::pci::find_nvme_device().ok_or(Absent::NoController)?;
    let admission = crate::unconfined_device::admit(
        machine_discovery::unconfined_direct_memory_access::Driver::NonVolatileMemoryExpress,
        Some(dev.rid),
    )
    .map_err(|why| Absent::NotAdmitted { rid: dev.rid, why })?;
    Ok((dev, admission))
}

/// Hand a retired controller's DMA run back.
///
/// The caller has had the admin process take the controller down
/// ([`driver_process_contract::non_volatile_memory_express::RETIRE`]) and has outlived every
/// process that mapped the run, because freeing under an enabled controller is use-after-free by
/// hardware (nifeos/record:notes/dma.md). The IOMMU domain still names the run until the next
/// [`find_and_confine`], reachable only by a controller that is off.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
#[cfg(feature = "system_tests")]
pub fn free_retired_run(dma: PhysicalMemoryAddress) {
    free_run(dma);
}

/// Hand the [`DIRECT_MEMORY_ACCESS_PAGES`]-page run at `dma` back, page by page.
fn free_run(dma: PhysicalMemoryAddress) {
    for page in 0..DIRECT_MEMORY_ACCESS_PAGES {
        let start = PhysicalMemoryAddress::new(dma.get() + page * page_frames::FRAME_BYTES);
        crate::memory::free(page_frames::PageFrame::from_physical_address(start));
    }
}

#[cfg(test)]
mod admission_tests {
    use machine_discovery::unconfined_direct_memory_access::{Driver, Verdict};

    use super::*;

    /// **The NVMe starter passes the DMA gate before it allocates anything**: refused without the
    /// owner's word, refused with it on a board with no proof, admitted unconfined with both.
    /// Runs only the gate step, so the controller a later test wires is untouched. Observes the
    /// gate's forced facts, which no system call reaches.
    #[test_case]
    fn the_nvme_controller_is_refused_without_both_and_admitted_with_both() {
        if crate::pci::find_nvme_device().is_none() {
            crate::testing::skip!("no NVMe controller on the bus, so there is no starter to gate");
        }
        let driver = Driver::NonVolatileMemoryExpress;
        for (forced, want) in crate::unconfined_device::three_cases(driver) {
            let _held = crate::unconfined_device::ForcedFacts::hold(forced);
            let got = admitted_device();
            assert_eq!(
                crate::unconfined_device::last_decision(),
                Some((driver, want))
            );
            match want {
                Verdict::Refused(why) => assert!(matches!(
                    got,
                    Err(Absent::NotAdmitted { why: w, .. }) if w == why
                )),
                _ => assert!(got.is_ok_and(|(_, a)| !a.confined_by_iommu())),
            }
        }
    }
}
