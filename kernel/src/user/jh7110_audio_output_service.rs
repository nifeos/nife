//! radon's audio output driver's wiring (milestone 1172 (audio on radon: a tone out of the 3.5 mm
//! jack, then I2S)). The clock and reset server ungates the PWMDAC's clocks and the DMA engine's
//! and releases their resets, each for its own device's badge, and the kernel then hands a process
//! the converter's register page, the engine's first page, a DMA region of descriptors and ring,
//! the transfer region, two endpoints, a notification and a timer.
//! `components/src/jh7110_audio_output.rs` has what it holds and is refused.
//!
//! Its one caller is the `audio_bench` boot. No booted system starts it yet: nothing in the
//! progenitor asks for interface 28.
//!
//! # BUGS
//!
//! - A start refused after the clocks came up leaves them up: [`start`] returns the memory it took,
//!   but the clock and reset server has no step that gates a clock or asserts a reset again.
//!
//! Name: provisional. After the program it starts, as every `_service` file is.

use driver_process_contract::jh7110_audio_output::{
    self as contract, CONVERTER_VIRTUAL_ADDRESS, DIRECT_MEMORY_ACCESS_REGION_PAGES,
    DIRECT_MEMORY_ACCESS_REGION_VIRTUAL_ADDRESS, DIRECT_MEMORY_ACCESS_REGISTER_VIRTUAL_ADDRESS,
    Handoff, NOTIFICATION_SLOT, TIMER_SLOT, TRANSFER_PAGES, TRANSFER_VIRTUAL_ADDRESS,
};
use jh7110_audio_output::{converter, direct_memory_access};
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{
    INTERFACE_RIGHTS, Rights, notification_capability, rendezvous_capability, timer_capability,
};
use crate::sched::RendezvousId;

/// A running driver: where a client calls, where readiness arrives, and the physical base of the
/// transfer region a client writes samples to.
///
/// Name: provisional.
pub(crate) struct Wiring {
    /// Requests, `moho_abi::audio_output`.
    pub request: RendezvousId,
    /// One message when the driver is up, or which step stopped it.
    pub ready: RendezvousId,
    /// The DMA region, `DIRECT_MEMORY_ACCESS_REGION_PAGES` pages: the descriptors, then the ring.
    pub region_phys: PhysicalMemoryAddress,
    /// The transfer region, [`TRANSFER_PAGES`] pages.
    pub transfer_phys: PhysicalMemoryAddress,
    /// The converter's core clock, as the kernel read it and handed it over.
    pub core_clock_hertz: u64,
    /// What the DMA gate (`unconfined_device`) decided: on this chip, always the owner's opt-in on
    /// a proven board, since no IOMMU fronts the DMA engine.
    #[allow(dead_code)] // carried so no `Wiring` exists without passing the gate
    pub admission: crate::unconfined_device::Admission,
}

/// Why nothing was started.
///
/// Name: provisional.
#[derive(Debug)]
pub(crate) enum NotStarted {
    /// The device tree names no PWMDAC or no JH7110 DMA engine.
    NoDevice,
    /// The clock words the core rate is read from are not mapped, or a divider reads 0.
    NoClockRate,
    /// No clock and reset server runs: this is not a JH7110, or the archive has no server.
    NoClockServer,
    /// A clock did not read back enabled, or a reset did not release.
    Clocks,
    /// No contiguous pages for the DMA region or the transfer region.
    NoMemory,
    /// The region or the rate cannot be packed into the spawn words.
    BadHandoff,
    /// No kernel thread for the driver.
    NoThread,
    /// No IOMMU confines the engine's DMA and the owner did not opt in, or no bench run proves the
    /// driver on this board (§86 (whether an NVMe driver can leave the kernel)).
    NotAdmitted(machine_discovery::unconfined_direct_memory_access::Refusal),
}

/// The gate step of [`start`]: the DMA engine has no IOMMU in front of it, so the driver runs only
/// on the owner's word and a bench proof for this board.
fn admitted() -> Result<crate::unconfined_device::Admission, NotStarted> {
    crate::unconfined_device::admit(
        machine_discovery::unconfined_direct_memory_access::Driver::PulseWidthModulationAudio,
        None,
    )
    .map_err(NotStarted::NotAdmitted)
}

/// Does the device tree name both devices? The register windows the spawn maps are the crate's
/// constants, which the tree's `reg` would only repeat on this chip.
pub(crate) fn devices_named() -> bool {
    crate::device_tree().is_ok_and(|tree| {
        tree.find_compatible(converter::COMPATIBLE).is_some()
            && tree
                .find_compatible(direct_memory_access::COMPATIBLE)
                .is_some()
    })
}

/// **The converter's core clock**, from phase-locked loop (PLL) 2's words in the SYS syscon and
/// the two dividers in the SYS clock window (`converter::core_clock_hertz`'s doc names them).
/// `None` when either window is not in the direct map or a divider reads 0.
///
/// The syscon is mapped only on a machine with a PMIC bus (`mmu::map_everything`'s step 6c'),
/// which radon is.
#[cfg(target_arch = "riscv64")]
pub(crate) fn core_clock_hertz() -> Option<u64> {
    use jh7110_clock_and_reset::{
        InterIntegratedCircuitClockWords, SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS,
        advanced_extensible_interface_configuration_0_hertz,
    };
    crate::memory::jh7110_pmic_bus()?;
    let sys = crate::memory::jh7110_sys_window()?;
    // SAFETY: `mmu::map_everything` maps the SYS clock window (step 6c) and, with a PMIC bus, the
    // syscon (step 6c') device-typed in the direct map; each offset read is an aligned word inside
    // one of them, and these words are read-only rate settings, so the read has no side effect.
    let word = |physical: u64| unsafe {
        core::ptr::read_volatile(
            crate::arch::mmu::phys_to_virt(memory_address_kinds::PhysicalMemoryAddress::new(
                physical,
            ))
            .get() as *const u32,
        )
    };
    let divider = |offset: u64| word(sys.base_physical_address() + offset) & 0x00ff_ffff;
    let syscon = |offset: u64| word(SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS + offset);
    // PLL2's rate is the crate's `axi_cfg0` arithmetic with the mux on PLL2 and a divider of 1:
    // the one place the crate decodes PLL2's words.
    let phase_locked_loop_2 =
        advanced_extensible_interface_configuration_0_hertz(&InterIntegratedCircuitClockWords {
            bus_root: 1 << 24,
            advanced_extensible_interface_configuration_0: 1,
            system_top_group_advanced_extensible_interface_advanced_high_performance_bus: 0,
            advanced_peripheral_bus_function: 0,
            phase_locked_loop_2_dacpd_dsmpd_and_feedback_divider_word: syscon(0x2c),
            phase_locked_loop_2_post_divider_1_word: syscon(0x30),
            phase_locked_loop_2_pre_divider_word: syscon(0x34),
        });
    converter::core_clock_hertz(phase_locked_loop_2, divider(0x40), divider(0x278)).ok()
}

/// No JH7110 outside riscv64, so no rate to read.
#[cfg(not(target_arch = "riscv64"))]
pub(crate) fn core_clock_hertz() -> Option<u64> {
    None
}

/// The driver's mappings: one page per window of registers, then the DMA region's pages and the
/// transfer region's, each run physically contiguous.
const MAPS: usize = 2 + DIRECT_MEMORY_ACCESS_REGION_PAGES + TRANSFER_PAGES;

/// The driver's four windows, in the order its startup page lists them.
const WINDOWS: [startup_page_contract::Window; 4] = [
    startup_page_contract::Window {
        kind: contract::CONVERTER_KIND,
        virtual_address: CONVERTER_VIRTUAL_ADDRESS,
        pages: 1,
    },
    startup_page_contract::Window {
        kind: contract::DIRECT_MEMORY_ACCESS_REGISTER_KIND,
        virtual_address: DIRECT_MEMORY_ACCESS_REGISTER_VIRTUAL_ADDRESS,
        pages: 1,
    },
    startup_page_contract::Window {
        kind: contract::DIRECT_MEMORY_ACCESS_REGION_KIND,
        virtual_address: DIRECT_MEMORY_ACCESS_REGION_VIRTUAL_ADDRESS,
        pages: DIRECT_MEMORY_ACCESS_REGION_PAGES as u32,
    },
    startup_page_contract::Window {
        kind: contract::TRANSFER_KIND,
        virtual_address: TRANSFER_VIRTUAL_ADDRESS,
        pages: TRANSFER_PAGES as u32,
    },
];

/// Every page the driver maps, given where the two regions were allocated.
fn mappings(
    region_phys: PhysicalMemoryAddress,
    transfer_phys: PhysicalMemoryAddress,
) -> [Mapping; MAPS] {
    let mut maps = [Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_data(),
    }; MAPS];
    maps[0] = Mapping {
        va: CONVERTER_VIRTUAL_ADDRESS,
        phys: PhysicalMemoryAddress::new(converter::BASE_PHYSICAL_ADDRESS),
        flags: Flags::user_device(),
    };
    // The engine's common registers and its first channel's, every register the driver
    // touches.
    maps[1] = Mapping {
        va: DIRECT_MEMORY_ACCESS_REGISTER_VIRTUAL_ADDRESS,
        phys: PhysicalMemoryAddress::new(direct_memory_access::BASE_PHYSICAL_ADDRESS),
        flags: Flags::user_device(),
    };
    let (region, transfer) = maps[2..].split_at_mut(DIRECT_MEMORY_ACCESS_REGION_PAGES);
    super::fs_service::map_channel(
        region,
        DIRECT_MEMORY_ACCESS_REGION_VIRTUAL_ADDRESS,
        region_phys,
        DIRECT_MEMORY_ACCESS_REGION_PAGES,
    );
    super::fs_service::map_channel(
        transfer,
        TRANSFER_VIRTUAL_ADDRESS,
        transfer_phys,
        TRANSFER_PAGES,
    );
    maps
}

/// Start the driver.
///
/// # Errors
///
/// [`NotStarted`] says which step refused; nothing is spawned then.
///
/// Name: provisional.
pub(crate) fn start(image: &'static [u8]) -> Result<Wiring, NotStarted> {
    if !devices_named() {
        return Err(NotStarted::NoDevice);
    }
    let core_clock_hertz = core_clock_hertz().ok_or(NotStarted::NoClockRate)?;
    let admission = admitted()?;
    for device in [
        converter::BASE_PHYSICAL_ADDRESS,
        direct_memory_access::BASE_PHYSICAL_ADDRESS,
    ] {
        let brought = super::jh7110_clock_and_reset_service::bring_up(device)
            .ok_or(NotStarted::NoClockServer)?;
        if !brought.is_up() {
            return Err(NotStarted::Clocks);
        }
    }
    let region = crate::memory::alloc_contiguous_zeroed(DIRECT_MEMORY_ACCESS_REGION_PAGES)
        .ok_or(NotStarted::NoMemory)?;
    let Some(transfer) = crate::memory::alloc_contiguous_zeroed(TRANSFER_PAGES) else {
        crate::memory::free_contiguous(region, DIRECT_MEMORY_ACCESS_REGION_PAGES);
        return Err(NotStarted::NoMemory);
    };
    // From here every refusal returns both runs, and the endpoint region once it exists. The
    // clocks stay up: the clock and reset server has no step that stops them.
    let release = |ep_region: Option<u64>, why| {
        if let Some(ep_region) = ep_region {
            crate::memory_region::destroy(ep_region);
        }
        crate::memory::free_contiguous(transfer, TRANSFER_PAGES);
        crate::memory::free_contiguous(region, DIRECT_MEMORY_ACCESS_REGION_PAGES);
        why
    };
    let region_phys = region.physical_address();
    let transfer_phys = transfer.physical_address();
    let handoff = Handoff {
        region_physical_address: region_phys.get(),
        core_clock_hertz,
    };
    let words = handoff.pack();
    if Handoff::unpack(words) != Some(handoff) {
        return Err(release(None, NotStarted::BadHandoff));
    }

    // The endpoints, the notification and the timer out of one region, so reclaiming it wakes a
    // driver blocked on any of them, as in `designware_ethernet_service::spawn_server`.
    let ep_region =
        crate::memory_region::create(5).ok_or_else(|| release(None, NotStarted::NoMemory))?;
    let refused = || release(Some(ep_region), NotStarted::NoMemory);
    let request = crate::sched::create_rendezvous_from(ep_region).map_err(|_| refused())?;
    let ready = crate::sched::create_rendezvous_from(ep_region).map_err(|_| refused())?;
    let wake = crate::sched::create_notification_from(ep_region).map_err(|_| refused())?;
    let poll = crate::sched::create_timer_from(ep_region).map_err(|_| refused())?;

    let tid = crate::sched::spawn(move || {
        let maps = mappings(region_phys, transfer_phys);
        // Slots 2 and 3 at their names before `run` grants in order, so the request and readiness
        // endpoints land in 0 and 1.
        let at = |slot, capability| {
            crate::sched::grant_at(slot, capability)
                .expect("an audio output driver slot was already occupied");
        };
        at(
            NOTIFICATION_SLOT,
            notification_capability(wake, INTERFACE_RIGHTS),
        );
        at(TIMER_SLOT, timer_capability(poll, Rights::WRITE));
        run(
            image,
            Spawn {
                arg0: words[0], // see `driver_process_contract::jh7110_audio_output::Handoff`
                arg1: words[1],
                arg2: 0,
                grants: &[
                    rendezvous_capability(request, Rights::READ), // slot 0: RECEIVE requests
                    rendezvous_capability(ready, Rights::WRITE),  // slot 1: signal readiness once
                ],
                maps: &maps,
                windows: &WINDOWS,
            },
        )
    })
    .ok_or_else(|| release(Some(ep_region), NotStarted::NoThread))?;
    crate::sched::notification_bind(wake, tid).expect("bind the poll notification");

    Ok(Wiring {
        request,
        ready,
        region_phys,
        transfer_phys,
        core_clock_hertz,
        admission,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The driver's gate step refuses without the owner's word and a proof, and admits with
    /// both**, before any clock is touched.
    #[test_case]
    fn the_driver_starts_only_past_the_dma_gate() {
        use machine_discovery::unconfined_direct_memory_access::{Driver, Verdict};
        let driver = Driver::PulseWidthModulationAudio;
        for (forced, want) in crate::unconfined_device::three_cases(driver) {
            let _held = crate::unconfined_device::ForcedFacts::hold(forced);
            let got = admitted();
            match want {
                Verdict::Refused(why) => {
                    assert!(matches!(got, Err(NotStarted::NotAdmitted(w)) if w == why));
                }
                _ => assert!(got.is_ok_and(|a| !a.confined_by_iommu())),
            }
        }
    }

    /// With no PWMDAC in the tree, which is every machine CI boots, the starter refuses before it
    /// reads a clock or spawns anything. The image is never read on this path.
    #[test_case]
    fn with_no_converter_the_starter_refuses_before_anything() {
        assert!(matches!(start(&[]), Err(NotStarted::NoDevice)));
    }
}
