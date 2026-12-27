//! The `e1000e` NIC's control plane: find the controller, confine its DMA to one region, reset
//! it, read its MAC address, and set up receive and transmit with both left disabled.
//!
//! The process (`net_stack`) is handed the region and BAR0's first page and two queue pages. Its
//! data plane (`partsfoundry/e1000e_ethernet`'s `DataPlane`) owns the region, programs both rings' bases from
//! it and enables receive and transmit when it starts. This file keeps the reset, the PHY, the
//! station address on page 5 and the statistics on page 4. The process sets the ring bases, so the
//! IOMMU domain is the whole DMA bound. Every offset and layout is `partsfoundry/e1000e_ethernet`'s. See
//! nifeos/record:notes/e1000e.md.

//! # BUGS
//! - Two bring-ups share this file (the 82574L's and the I219's), and QEMU proves only one.
//! - [`frame_counts`] reads counters that clear on read, so two callers would split one count
//!   between them; the bench boot and the DHCP gate are its only callers, one per boot.
//! - Waiting for link is a spin of up to [`LINK_WAIT_MILLISECONDS`], holding a core once per wiring,
//!   and on a PCH part in the bench boot up to [`crate::e1000e_link_watch::WATCH_MILLISECONDS`] more.
//! - On a PCH part the kernel calls the crate's link check only during that link wait. A link that
//!   comes up later (in the bench's link watch, or after boot) or changes speed is not set up for
//!   it, so it runs without the gap, K1, pointer gap and latency tolerance FreeBSD sets at link up.
//! - The DMA region is never returned: a wired boot keeps [`::e1000e_ethernet::layout::DIRECT_MEMORY_ACCESS_REGION_PAGES`] pages.

use core::sync::atomic::{AtomicU64, Ordering};

use e1000e_ethernet::{layout, registers};
use memory_address_kinds::{PhysicalMemoryAddress, VirtualDeviceAddress};

use crate::arch::mmu;

/// The longest bring-up waits for `CTRL.RST` to clear.
const RESET_WAIT_MILLISECONDS: u64 = 1000;
/// The longest bring-up waits for `STATUS.LU`.
///
/// A bench boot on xenon measured its I219 link rising 3.5 s after bring-up. FreeBSD em's optional
/// wait (`e1000_wait_autoneg`) gives up at 4.5 s, so this leaves room over both. A deadline is the
/// wrong shape for a link: the fix is reporting link asynchronously, as FreeBSD em does (milestone
/// 1062 (the device control planes leave the kernel), step 1). Until then, a boot with no cable
/// pays all of it.
pub(crate) const LINK_WAIT_MILLISECONDS: u64 = 10_000;
/// How often the link wait on a PCH part runs the crate's link check while `STATUS.LU` is clear.
/// Each check blocks for [`::e1000e_ethernet::platform_controller_hub::link::SUNRISE_POINT_SETTLE_MILLISECONDS`]
/// and notes a latency tolerance, so checking on every poll would flood the console.
///
/// Name: provisional.
const LINK_CHECK_INTERVAL_MILLISECONDS: u64 = 1000;
/// **The platform's latency limits** in the I219's configuration space (FreeBSD's
/// `E1000_PCI_LTR_CAP_LPT`): the maximum snoop latency at `0xA8` and the maximum no-snoop latency
/// at `0xAA`, one aligned dword ([`::e1000e_ethernet::platform_controller_hub::link::PlatformLatencyTolerance`]).
///
/// Name: provisional.
#[doc(alias = "E1000_PCI_LTR_CAP_LPT")]
const PLATFORM_LATENCY_LIMITS_CONFIGURATION_OFFSET: u32 = 0xa8;

/// **What an I219's copper link advertises**: every speed, except in a bench boot built with
/// `NIFE_NETWORK_BENCH_SPEED` set to `100` or `10`, which offers the link partner that speed alone
/// so the link comes up there with autonegotiation still on, and the link-up half's per-speed
/// settings run on silicon. Any other value fails the build. A build without the
/// `network_bench` feature ignores the variable, so no booted system advertises less.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/1182-i219-advertised-speed, as is the
/// variable's.
pub(crate) const ADVERTISED_SPEEDS:
    ::e1000e_ethernet::platform_controller_hub::sequence::AdvertisedSpeeds =
    advertised_speeds(if cfg!(feature = "network_bench") {
        option_env!("NIFE_NETWORK_BENCH_SPEED")
    } else {
        None
    });

const fn advertised_speeds(
    megabits_per_second: Option<&str>,
) -> ::e1000e_ethernet::platform_controller_hub::sequence::AdvertisedSpeeds {
    use ::e1000e_ethernet::platform_controller_hub::sequence::AdvertisedSpeeds;
    match megabits_per_second {
        None => AdvertisedSpeeds::All,
        Some(v) => match v.as_bytes() {
            b"100" => AdvertisedSpeeds::HundredMegabitsPerSecondOnly,
            b"10" => AdvertisedSpeeds::TenMegabitsPerSecondOnly,
            _ => panic!("NIFE_NETWORK_BENCH_SPEED is 100 or 10, or unset for every speed"),
        },
    }
}

/// Why a controller that is on the bus was not brought up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// `CTRL.RST` did not self-clear.
    ResetTimeout,
    /// Receive-address entry 0 was not marked valid after reset: the NVM load did not happen.
    NoStationAddress,
    /// An I219 bring-up pass stopped (`partsfoundry/e1000e_ethernet/src/platform_controller_hub/sequence.rs`).
    Pch(::e1000e_ethernet::platform_controller_hub::sequence::Error),
    /// The PHY identifier could not be read over MDIO.
    PhysicalLayerDeviceId(::e1000e_ethernet::platform_controller_hub::physical_layer_device::Error),
    /// The IOMMU refused to attach the controller, so its DMA stays blocked.
    ///
    /// Name: provisional.
    Unconfined(crate::iommu::AttachError),
    /// No IOMMU confines the controller, and the DMA gate (`unconfined_device`) refused to let a
    /// driver at it: the owner did not opt in, or no bench run proves this driver on this board.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    NotAdmitted(machine_discovery::unconfined_direct_memory_access::Refusal),
}

/// Why there is no NIC to hand out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Absent {
    /// No function on the bus is one `partsfoundry/e1000e_ethernet` claims.
    NoController,
    /// One is, and bring-up refused it. Never a skip.
    Refused {
        /// The controller's requester id.
        rid: u32,
        /// What went wrong.
        why: Error,
    },
}

/// A controller reset, set up with receive and transmit disabled, and ready for a data plane.
#[derive(Debug, Clone, Copy)]
pub struct Found {
    /// BAR0's physical base. The process is mapped `bar0 + RECEIVE_QUEUE_PAGE` and
    /// `+ TRANSMIT_QUEUE_PAGE`.
    pub bar0: u64,
    /// The requester id the IOMMU confines.
    pub rid: u32,
    /// The PCI device id.
    pub device: u16,
    /// What the process is told: the MAC address and the region's physical base.
    pub handoff: ::driver_process_contract::e1000e::Handoff,
    /// Whether `STATUS.LU` was set before [`LINK_WAIT_MILLISECONDS`] ran out.
    pub link_up: bool,
    /// The PHY's identifier, revision masked off, read over MDIO. On the 82574L this is the read
    /// that proves [`::e1000e_ethernet::platform_controller_hub::physical_layer_device::read_management_data_io`] under QEMU.
    pub physical_layer_device_id: u32,
    /// The interrupt number its receive interrupt arrives on, unmasked, where the kernel routed
    /// one (`pci::route_e1000e`); `None` leaves every cause masked.
    pub interrupt: Option<u32>,
    /// What the DMA gate (`unconfined_device`) decided: whether the IOMMU confines the controller,
    /// or its owner opted in to running it unconfined.
    pub admission: crate::unconfined_device::Admission,
}

/// The region's physical base, once allocated: zero until the first bring-up.
static REGION: AtomicU64 = AtomicU64::new(0);

/// BAR0's physical base of the last controller brought up: zero until the first bring-up.
static BRING_UP_BAR0: AtomicU64 = AtomicU64::new(0);

/// What the device's own statistics counters say crossed the wire since the last read, or since
/// [`bring_up`] for the first read after it. They count independently of the rings, so they are
/// the witness of whether frames passed in each direction.
///
/// Name: provisional, minted 2026-11-09 (UTC) by lane/i219-cabled-run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameCounts {
    /// Good frames received (`GPRC`).
    pub received: u32,
    /// Good frames transmitted (`GPTC`).
    pub transmitted: u32,
    /// Received frames with a bad cyclic redundancy check (`CRCERRS`).
    pub cyclic_redundancy_check_errors: u32,
    /// Received frames the device missed (`MPC`).
    pub missed: u32,
}

/// Two reads summed, each field saturating: the counters clear on read, so a total is a sum.
impl core::ops::Add for FrameCounts {
    type Output = FrameCounts;
    fn add(self, later: FrameCounts) -> FrameCounts {
        FrameCounts {
            received: self.received.saturating_add(later.received),
            transmitted: self.transmitted.saturating_add(later.transmitted),
            cyclic_redundancy_check_errors: self
                .cyclic_redundancy_check_errors
                .saturating_add(later.cyclic_redundancy_check_errors),
            missed: self.missed.saturating_add(later.missed),
        }
    }
}

/// Read, and so clear, the four counters of the controller [`bring_up`] last brought up; `None`
/// before any bring-up. The counters sit on BAR0's page `0x4000`, which the process is not mapped,
/// so reading them here races nothing it does.
///
/// Name: provisional, minted 2026-11-09 (UTC) by lane/i219-cabled-run.
pub fn frame_counts() -> Option<FrameCounts> {
    let bar0 = BRING_UP_BAR0.load(Ordering::Acquire);
    (bar0 != 0).then(|| {
        read_frame_counts(&Controller(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(bar0)).get(),
        ))
    })
}

/// The receive control, receive delay timer, receive absolute delay timer, receive descriptor
/// control, interrupt throttling and interrupt mask registers, in that order, of the controller
/// [`bring_up`] last brought up; `None` before any bring-up. The network bench prints them, since
/// each sets when a received frame reaches the ring or raises an interrupt. Reading none of them
/// has a side effect. The `e1000e` crate does not name the two delay timers; their offsets are
/// the ones Intel's 82574L and I219 datasheets give.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/e1000e-rx-latency.
#[cfg(feature = "network_bench")]
pub fn receive_timing_registers() -> Option<[u32; 6]> {
    const RECEIVE_DELAY_TIMER: u32 = 0x2820;
    const RECEIVE_ABSOLUTE_DELAY_TIMER: u32 = 0x282c;
    let bar0 = BRING_UP_BAR0.load(Ordering::Acquire);
    let c = Controller(
        mmu::phys_to_virt(PhysicalMemoryAddress::new((bar0 != 0).then_some(bar0)?)).get(),
    );
    Some([
        c.r(registers::RECEIVE_CONTROL_REGISTER),
        c.r(RECEIVE_DELAY_TIMER),
        c.r(RECEIVE_ABSOLUTE_DELAY_TIMER),
        c.r(::e1000e_ethernet::platform_controller_hub::registers::RECEIVE_DESCRIPTOR_CONTROL_REGISTER),
        c.r(registers::INTERRUPT_THROTTLING_REGISTER),
        c.r(registers::INTERRUPT_SET_MASK_REGISTER),
    ])
}

/// Read one interrupt register of the controller [`bring_up`] last brought up, for the interrupt
/// probe: `ICR`, which the read clears, or `IMS`. `None` before any bring-up; panics on any other
/// offset. See `kernel/src/e1000e_interrupt_probe.rs`.
#[cfg(feature = "e1000e_interrupt_probe")]
pub(crate) fn probe_read(offset: u32) -> Option<u32> {
    assert!(
        offset == registers::INTERRUPT_CAUSE_READ_REGISTER
            || offset == registers::INTERRUPT_SET_MASK_REGISTER
    );
    let bar0 = BRING_UP_BAR0.load(Ordering::Acquire);
    Some(
        Controller(
            mmu::phys_to_virt(PhysicalMemoryAddress::new((bar0 != 0).then_some(bar0)?)).get(),
        )
        .r(offset),
    )
}

/// Write one interrupt register of the controller [`bring_up`] last brought up, for the interrupt
/// probe: `ICS`, `IMS` or `IMC`. False before any bring-up. Panics on any other offset, so the probe
/// build has no write that reaches the NVM, the flash or a reset.
#[cfg(feature = "e1000e_interrupt_probe")]
pub(crate) fn probe_write(offset: u32, value: u32) -> bool {
    assert!(
        offset == crate::e1000e_interrupt_probe::INTERRUPT_CAUSE_SET_REGISTER
            || offset == registers::INTERRUPT_SET_MASK_REGISTER
            || offset == registers::INTERRUPT_CLEAR_MASK_REGISTER
    );
    let bar0 = BRING_UP_BAR0.load(Ordering::Acquire);
    if bar0 == 0 {
        return false;
    }
    Controller(mmu::phys_to_virt(PhysicalMemoryAddress::new(bar0)).get()).w(offset, value);
    true
}

fn read_frame_counts(c: &Controller) -> FrameCounts {
    FrameCounts {
        received: c.r(registers::GOOD_PACKETS_RECEIVED_COUNT_REGISTER),
        transmitted: c.r(registers::GOOD_PACKETS_TRANSMITTED_COUNT_REGISTER),
        cyclic_redundancy_check_errors: c
            .r(registers::CYCLIC_REDUNDANCY_CHECK_ERROR_COUNT_REGISTER),
        missed: c.r(registers::MISSED_PACKET_COUNT_REGISTER),
    }
}

/// Find, confine, reset and program the NIC, or return why not.
///
/// A second call resets the device under the process that held the first, so the service that
/// calls this refuses while that process lives (`e1000e_service`'s `BUGS`).
pub fn bring_up() -> Result<Found, Absent> {
    let (dev, admission) = admitted_device()?;
    let refused = |why| Absent::Refused { rid: dev.rid, why };
    let region = region_for(dev.rid).map_err(|e| refused(Error::Unconfined(e)))?;
    let c = Controller(mmu::phys_to_virt(PhysicalMemoryAddress::new(dev.bar0)).get());
    let pch =
        ::e1000e_ethernet::platform_controller_hub::is_platform_controller_hub_device(dev.device);
    let mut hw = Bar { c: &c, dev: &dev };
    let mut physical_layer_device_id = None;
    let mut initialized_at = 0;
    if pch {
        // An I219 behind a PCH: FreeBSD's passes, in FreeBSD's order; QEMU's 82574L never comes
        // here.
        use ::e1000e_ethernet::platform_controller_hub::sequence;
        pass_begins(1, "initialize_physical_layer_device_workarounds");
        let id = sequence::initialize_physical_layer_device_workarounds(&mut hw)
            .map_err(|e| refused(Error::Pch(e)))?;
        physical_layer_device_id = Some(id);
        flush_descriptor_rings(&mut hw, &dev, region);
        pass_begins(2, "global_reset");
        sequence::global_reset(&mut hw, RESET_WAIT_MILLISECONDS)
            .map_err(|e| refused(Error::Pch(e)))?;
    } else {
        reset_82574(&c).map_err(refused)?;
    }

    // Reset re-enabled nothing we want; mask again and clear anything pending.
    c.w(registers::INTERRUPT_CLEAR_MASK_REGISTER, u32::MAX);
    let _ = c.r(registers::INTERRUPT_CAUSE_READ_REGISTER);
    zero(region);

    // Tell management firmware a driver has the device, and bring the link up.
    c.w(
        registers::EXTENDED_DEVICE_CONTROL_REGISTER,
        c.r(registers::EXTENDED_DEVICE_CONTROL_REGISTER)
            | ::e1000e_ethernet::EXTENDED_DEVICE_CONTROL_DRIVER_LOAD,
    );
    if pch {
        // FreeBSD's `e1000_init_hw_ich8lan`, whose copper-link setup sets `CTRL.SLU` itself.
        pass_begins(3, "initialize_hardware");
        ::e1000e_ethernet::platform_controller_hub::sequence::initialize_hardware(
            &mut hw,
            ADVERTISED_SPEEDS,
        )
        .map_err(|e| refused(Error::Pch(e)))?;
        crate::println!("  e1000e: the three passes returned");
        initialized_at = crate::arch::timer::now();
    } else {
        c.w(
            registers::DEVICE_CONTROL_REGISTER,
            c.r(registers::DEVICE_CONTROL_REGISTER)
                | ::e1000e_ethernet::DEVICE_CONTROL_SET_LINK_UP
                | ::e1000e_ethernet::DEVICE_CONTROL_AUTO_SPEED_DETECTION_ENABLE,
        );
    }

    let station_address = ::e1000e_ethernet::station_mac_address_from_receive_words(
        c.r(registers::RECEIVE_MAC_ADDRESS_0_LOW_REGISTER),
        c.r(registers::RECEIVE_MAC_ADDRESS_0_HIGH_REGISTER),
    )
    .ok_or(refused(Error::NoStationAddress))?;

    // No multicast groups: the table is unspecified after reset.
    // The crate counts the entries in a `u64` and offsets in a `u32`; 128 fits.
    let entries = u32::try_from(registers::MULTICAST_TABLE_ARRAY_ENTRIES).unwrap_or(0);
    for k in 0..entries {
        c.w(registers::MULTICAST_TABLE_ARRAY_REGISTER + 4 * k, 0);
    }
    // Legacy receive descriptors, the only format `partsfoundry/e1000e_ethernet` reads.
    c.w(
        registers::RECEIVE_FILTER_CONTROL_REGISTER,
        c.r(registers::RECEIVE_FILTER_CONTROL_REGISTER)
            & !::e1000e_ethernet::RECEIVE_FILTER_CONTROL_EXTENDED_DESCRIPTORS_ENABLE,
    );

    c.w(
        registers::TRANSMIT_INTER_PACKET_GAP_REGISTER,
        ::e1000e_ethernet::transmit_inter_packet_gap_register_value(),
    );
    c.w(
        registers::TRANSMIT_CONTROL_REGISTER,
        ::e1000e_ethernet::transmit_control_register_value(),
    );
    if pch {
        ::e1000e_ethernet::platform_controller_hub::sequence::transmit_errata(&mut hw);
    }
    configure_receive(&c, dev.bar0);
    if dev.interrupt.is_some() {
        // Receive stays disabled until the process's data plane starts, so no cause can latch
        // before then; where nothing routed the interrupt the causes stay masked, and the stack
        // polls.
        ::e1000e_ethernet::enable_receive_interrupts(&mut hw);
    }

    // The 82574L's PHY answers at address 1 with no pages and no semaphore.
    let physical_layer_device_id = match physical_layer_device_id {
        Some(id) => id,
        None => {
            ::e1000e_ethernet::platform_controller_hub::physical_layer_device::read_id_at_device_number(
                &mut hw, 1,
            )
            .map_err(|e| refused(Error::PhysicalLayerDeviceId(e)))?
        }
    };

    let link_up = wait_for_link(&mut hw, pch, initialized_at);

    Ok(Found {
        bar0: dev.bar0,
        rid: dev.rid,
        device: dev.device,
        handoff: ::driver_process_contract::e1000e::Handoff {
            station_address,
            data_plane_physical_address: region,
        },
        link_up,
        physical_layer_device_id,
        interrupt: dev.interrupt,
        admission,
    })
}

/// **Find the controller and pass the DMA gate**, before anything touches it: [`bring_up`]'s first
/// step, and the one its tests run. Prints the gate's line when no IOMMU confines the controller.
fn admitted_device() -> Result<
    (
        crate::pci::PciE1000eDevice,
        crate::unconfined_device::Admission,
    ),
    Absent,
> {
    let dev = crate::pci::find_e1000e_device().ok_or(Absent::NoController)?;
    let admission = crate::unconfined_device::admit(
        machine_discovery::unconfined_direct_memory_access::Driver::E1000e,
        Some(dev.rid),
    )
    .map_err(|why| Absent::Refused {
        rid: dev.rid,
        why: Error::NotAdmitted(why),
    })?;
    Ok((dev, admission))
}

/// **Set up the receiver, disabled**: clear the statistics counters, publish `bar0` for
/// [`frame_counts`] and the bench's readers, then write `RCTL` without its enable bit, which the
/// process's data plane sets once it has programmed the rings. The interrupt probe build also
/// unmasks the receive causes, which starts its count of unread messages.
///
/// Name: provisional, minted 2026-11-30 (UTC) by lane/e1000e-pin-1145-d4.
fn configure_receive(c: &Controller, bar0: u64) {
    // Discard whatever the statistics counters hold from before, so the first read after this one
    // counts only what this bring-up's rings carry.
    let _ = read_frame_counts(c);
    BRING_UP_BAR0.store(bar0, Ordering::Release);
    c.w(
        registers::RECEIVE_CONTROL_REGISTER,
        ::e1000e_ethernet::receive_control_register_value(),
    );
    #[cfg(feature = "e1000e_interrupt_probe")]
    c.w(
        registers::INTERRUPT_SET_MASK_REGISTER,
        ::e1000e_ethernet::RECEIVE_INTERRUPT_CAUSES,
    );
}

/// Wait for `STATUS.LU`, the crate's link check running alongside on a PCH part. True when it was
/// set; `initialized_at` is when `initialize_hardware` returned, for the bench's link watch.
fn wait_for_link(hw: &mut Bar<'_>, pch: bool, initialized_at: u64) -> bool {
    let waited = if pch {
        wait_for_link_checking_it(hw)
    } else {
        wait_milliseconds(LINK_WAIT_MILLISECONDS, || {
            hw.c.r(registers::DEVICE_STATUS_REGISTER) & ::e1000e_ethernet::DEVICE_STATUS_LINK_UP
                != 0
        })
    };
    // Only the bench boot watches past the wait: a booted system without a cable would otherwise
    // hold the prompt for the whole watch.
    waited
        || (pch
            && cfg!(feature = "network_bench")
            && crate::e1000e_link_watch::watch(hw, initialized_at))
}

/// **The link wait on a PCH part**: poll `STATUS.LU` for up to [`LINK_WAIT_MILLISECONDS`], running
/// the crate's link check every [`LINK_CHECK_INTERVAL_MILLISECONDS`] and once more when `STATUS.LU`
/// is seen, so the I219's link-up configuration runs when the link comes up. Its notes reach the
/// console through [`Bar`]; the last report it gave is printed once at the end. True when
/// `STATUS.LU` was set. The check touches only PCH registers, so the 82574L never comes here.
///
/// Name: provisional.
fn wait_for_link_checking_it(hw: &mut Bar<'_>) -> bool {
    use ::e1000e_ethernet::platform_controller_hub::link::{self, LinkReport, LinkWatch};
    use ::ethernet_link_state::Link;
    let limits = hw
        .dev
        .config_read32(PLATFORM_LATENCY_LIMITS_CONFIGURATION_OFFSET);
    let mut watch = LinkWatch::new(link::PlatformLatencyTolerance {
        maximum_snoop: limits as u16,
        maximum_no_snoop: (limits >> 16) as u16,
    });
    let interval = LINK_CHECK_INTERVAL_MILLISECONDS * crate::arch::timer::frequency() / 1000;
    let mut last = LinkReport::NotChecked;
    let mut next_check = 0;
    // Only the boot's link wait checks the link. The periodic and link-change checks FreeBSD em
    // makes after boot belong to the userspace control process, which reports link asynchronously
    // (milestone 1062 (the device control planes leave the kernel), step 1).
    let up = wait_milliseconds(LINK_WAIT_MILLISECONDS, || {
        let up = hw.c.r(registers::DEVICE_STATUS_REGISTER)
            & ::e1000e_ethernet::DEVICE_STATUS_LINK_UP
            != 0;
        let now = crate::arch::timer::now();
        if up && !matches!(last, LinkReport::Checked(Link::Up(_))) {
            watch.note_link_status_change();
        }
        if up || now >= next_check {
            next_check = now + interval;
            match link::check_for_copper_link(hw, &mut watch) {
                Ok(LinkReport::NotChecked) => {}
                Ok(report) => last = report,
                Err(e) => crate::println!("  e1000e: link check: {e}"),
            }
        }
        up
    });
    crate::println!("  e1000e: link check: {last:?}");
    up
}

/// The console line before each I219 pass, so a refusal or a hang on the bench names its pass: the
/// last `pass N` line above it.
fn pass_begins(n: u32, name: &str) {
    crate::println!("  e1000e: pass {n} of 3: {name}");
}

/// **The 82574L's quiesce and global reset**, unchanged from before the I219 passes existed.
fn reset_82574(c: &Controller) -> Result<(), Error> {
    // Quiesce: no interrupts, receiver and transmitter off, then a posted-write flush.
    c.w(registers::INTERRUPT_CLEAR_MASK_REGISTER, u32::MAX);
    c.w(registers::RECEIVE_CONTROL_REGISTER, 0);
    c.w(registers::TRANSMIT_CONTROL_REGISTER, 0);
    let _ = c.r(registers::DEVICE_STATUS_REGISTER);
    spin_milliseconds(10);
    // Global reset. Self-clearing; the registers read garbage while it runs, so wait first.
    c.w(
        registers::DEVICE_CONTROL_REGISTER,
        c.r(registers::DEVICE_CONTROL_REGISTER) | ::e1000e_ethernet::DEVICE_CONTROL_GLOBAL_RESET,
    );
    spin_milliseconds(20);
    if !wait_milliseconds(RESET_WAIT_MILLISECONDS, || {
        c.r(registers::DEVICE_CONTROL_REGISTER) & ::e1000e_ethernet::DEVICE_CONTROL_GLOBAL_RESET
            == 0
    }) {
        return Err(Error::ResetTimeout);
    }
    Ok(())
}

/// The DMA region: allocated and confined on the first call, the same region on every later one.
/// A refused attach frees the region and returns the IOMMU's reason.
fn region_for(rid: u32) -> Result<u64, crate::iommu::AttachError> {
    let base = REGION.load(Ordering::Acquire);
    if base != 0 {
        return Ok(base);
    }
    let base =
        crate::memory::alloc_contiguous_zeroed(layout::DIRECT_MEMORY_ACCESS_REGION_PAGES as usize)
            .expect("no DMA region for the e1000e NIC")
            .physical_address();
    if crate::iommu::is_active() {
        let confined = crate::iommu::confine(
            rid,
            &[page_tables::domain::DirectMemoryAccessRegion {
                base,
                size: layout::DIRECT_MEMORY_ACCESS_REGION_PAGES * page_frames::FRAME_BYTES,
                writable: true,
            }],
        );
        if let Err(e) = confined {
            crate::memory::free_contiguous(
                page_frames::PageFrame::from_physical_address(base),
                layout::DIRECT_MEMORY_ACCESS_REGION_PAGES as usize,
            );
            return Err(e);
        }
    }
    REGION.store(base.get(), Ordering::Release);
    Ok(base.get())
}

/// Zero the region, after the reset and before the rings are programmed. A stale descriptor status
/// from a previous wiring would otherwise read as a received frame.
fn zero(region: u64) {
    // SAFETY: `region` is the run `region_for` allocated, `layout::DIRECT_MEMORY_ACCESS_REGION_BYTES` long, in the direct map.
    // The device was reset just before this, so it is not DMA-ing into it, and the service refuses
    // a new wiring while the previous process lives, so no process has it mapped.
    unsafe {
        core::ptr::write_bytes(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(region)).get() as *mut u8,
            0,
            layout::DIRECT_MEMORY_ACCESS_REGION_BYTES as usize,
        );
    }
}

/// Empty the descriptor rings before the reset if the hardware says it must. The sequence, its
/// source and its notice are `partsfoundry/e1000e_ethernet`'s (`platform_controller_hub::flush::empty_descriptor_rings`);
/// this supplies the configuration space and the ring memory it runs against.
fn flush_descriptor_rings(hw: &mut Bar<'_>, dev: &crate::pci::PciE1000eDevice, region: u64) {
    use ::e1000e_ethernet::platform_controller_hub::flush;
    let mut rings = Rings { dev };
    match flush::empty_descriptor_rings(hw, &mut rings, &mut Region(region)) {
        flush::EmptiedRings::ForeignTransmitRing { base } => crate::println!(
            "  e1000e: the rings need flushing and the transmit ring at {base:#x} is not this \
             driver's; skipped, so the reset may hang the device"
        ),
        flush::EmptiedRings::ForeignReceiveRing { base } => crate::println!(
            "  e1000e: the receive ring needs flushing and the one at {base:#x} is not this \
             driver's; skipped, so the reset may hang the device"
        ),
        _ => {}
    }
}

/// What the descriptor-ring flush reaches beyond BAR0 and the region: the function's configuration
/// space, and the barrier between the region and the device.
struct Rings<'a> {
    dev: &'a crate::pci::PciE1000eDevice,
}

impl ::e1000e_ethernet::platform_controller_hub::flush::FlushSupport for Rings<'_> {
    fn descriptor_ring_status(&mut self) -> u16 {
        use ::e1000e_ethernet::platform_controller_hub::flush::PCI_CONFIGURATION_DESCRIPTOR_RING_STATUS_REGISTER;
        self.dev
            .config_read32(PCI_CONFIGURATION_DESCRIPTOR_RING_STATUS_REGISTER) as u16
    }
    fn barrier(&mut self) {
        crate::arch::direct_memory_access_write_barrier();
    }
}

/// The DMA region [`region_for`] allocated, through the direct map, for the flush that runs before
/// the reset: the one time the kernel lends it to the crate.
struct Region(u64);

impl Region {
    /// `offset`'s byte in the direct map, `length` bytes of it inside the region.
    fn at(&self, offset: u64, length: usize) -> u64 {
        assert!(offset + length as u64 <= layout::DIRECT_MEMORY_ACCESS_REGION_BYTES);
        mmu::phys_to_virt(PhysicalMemoryAddress::new(self.0 + offset)).get()
    }
}

// SAFETY: the four promises `DirectMemoryAccessRegion` asks for:
// 1. The IOMMU domain `region_for` builds maps the region identically, and where no IOMMU is active
//    the device reaches physical memory directly, so the physical base is the bus address. It never
//    changes.
// 2. `region_for` allocates it physically contiguous and
//    `layout::DIRECT_MEMORY_ACCESS_REGION_BYTES` long, and `at` keeps every access inside it.
// 3. A `Region` lives only for the flush, during a bring-up, which the service refuses while a
//    previous process that mapped the region lives; nothing else in the kernel touches the region
//    until `zero` runs after the flush.
// 4. The region is never freed once allocated (this file's `BUGS`), and the direct map is permanent.
unsafe impl ::e1000e_ethernet::DirectMemoryAccessRegion for Region {
    fn direct_memory_access_bus_address(&self) -> VirtualDeviceAddress {
        VirtualDeviceAddress::new(self.0)
    }
    fn read_u64(&self, offset: u64) -> u64 {
        // SAFETY: `at` keeps the eight bytes inside the region, in the direct map; every offset
        // the crate passes is a descriptor's, so 8-byte aligned.
        unsafe { core::ptr::read_volatile(self.at(offset, 8) as *const u64) }
    }
    fn write_u64(&mut self, offset: u64, value: u64) {
        // SAFETY: as `read_u64`.
        unsafe { core::ptr::write_volatile(self.at(offset, 8) as *mut u64, value) }
    }
    fn read_bytes(&self, offset: u64, out: &mut [u8]) {
        let from = self.at(offset, out.len()) as *const u8;
        for (k, byte) in out.iter_mut().enumerate() {
            // SAFETY: `at` keeps the whole span inside the region, in the direct map.
            *byte = unsafe { core::ptr::read_volatile(from.add(k)) };
        }
    }
    fn write_bytes(&mut self, offset: u64, source: &[u8]) {
        let to = self.at(offset, source.len()) as *mut u8;
        for (k, &byte) in source.iter().enumerate() {
            // SAFETY: as `read_bytes`.
            unsafe { core::ptr::write_volatile(to.add(k), byte) };
        }
    }
}

/// BAR0, through the direct map.
struct Controller(u64);

/// The largest offset any `partsfoundry/e1000e_ethernet` constant reaches, plus the access: the flash data
/// register at `0xe010` on SPT is the highest. Both parts' BAR0 is 128 KiB.
const BAR0_BYTES: u32 = 128 * 1024;

impl Controller {
    fn r(&self, off: u32) -> u32 {
        assert!(off + 4 <= BAR0_BYTES);
        // SAFETY: BAR0 is device-mapped inside the PCI BAR window `mmu::map_everything` maps, and
        // the assertion keeps `off` inside the 128 KiB BAR both claimed families have.
        unsafe { core::ptr::read_volatile((self.0 + u64::from(off)) as *const u32) }
    }
    fn w(&self, off: u32, v: u32) {
        assert!(off + 4 <= BAR0_BYTES);
        // SAFETY: as `r`.
        unsafe { core::ptr::write_volatile((self.0 + u64::from(off)) as *mut u32, v) }
    }
    fn r16(&self, off: u32) -> u16 {
        assert!(off + 2 <= BAR0_BYTES);
        // SAFETY: as `r`. Only the SPT flash status word is read this way.
        unsafe { core::ptr::read_volatile((self.0 + u64::from(off)) as *const u16) }
    }
}

/// What `partsfoundry/e1000e_ethernet`'s I219 sequences and MDIO layer run against: BAR0, configuration space
/// (the vendor-id read the reset uses as a delay), the timer, and the console.
struct Bar<'a> {
    c: &'a Controller,
    dev: &'a crate::pci::PciE1000eDevice,
}

impl ::e1000e_ethernet::platform_controller_hub::Hardware for Bar<'_> {
    fn read(&mut self, off: u32) -> u32 {
        self.c.r(off)
    }
    fn write(&mut self, off: u32, v: u32) {
        self.c.w(off, v);
    }
    fn read_flash_status(&mut self, off: u32) -> u16 {
        self.c.r16(off)
    }
    fn delay_microseconds(&mut self, microseconds: u64) {
        spin_microseconds(microseconds);
    }
    fn pci_vendor_id(&mut self) -> u16 {
        self.dev.config_read32(0) as u16
    }
    fn note(
        &mut self,
        n: ::e1000e_ethernet::platform_controller_hub::sequence::BringUpObservation,
    ) {
        use ::e1000e_ethernet::platform_controller_hub::sequence::BringUpObservation;
        match n {
            // The identifier in hex, as the bench card compares it.
            BringUpObservation::PhysicalLayerDeviceReached { at, id } => {
                crate::println!(
                    "  e1000e: PhysicalLayerDeviceReached {{ at: {at:?}, id: {id:#010x} }}"
                );
            }
            // The encoding in hex, as the crate's scale and value fields read.
            BringUpObservation::LatencyToleranceReported {
                encoded,
                high_water_mark_kibibytes,
            } => {
                crate::println!(
                    "  e1000e: LatencyToleranceReported {{ encoded: {encoded:#06x}, \
                     high_water_mark_kibibytes: {high_water_mark_kibibytes} }}"
                );
            }
            n => crate::println!("  e1000e: {n:?}"),
        }
    }
}

fn spin_microseconds(microseconds: u64) {
    crate::arch::timer::spin_for(microseconds * crate::arch::timer::frequency() / 1_000_000);
}

fn spin_milliseconds(milliseconds: u64) {
    crate::arch::timer::spin_for(milliseconds * crate::arch::timer::frequency() / 1000);
}

/// Poll `done` until it holds or `ms` pass. True when it held.
fn wait_milliseconds(milliseconds: u64, mut done: impl FnMut() -> bool) -> bool {
    let deadline =
        crate::arch::timer::now() + milliseconds * crate::arch::timer::frequency() / 1000;
    loop {
        if done() {
            return true;
        }
        if crate::arch::timer::now() >= deadline {
            return done();
        }
        core::hint::spin_loop();
    }
}

#[cfg(test)]
mod admission_tests {
    use machine_discovery::unconfined_direct_memory_access::{Driver, Verdict};

    use super::*;

    /// **The e1000e's bring-up passes the DMA gate before it touches the controller**: refused
    /// without the owner's word, refused with it on a board with no proof, admitted unconfined
    /// with both. Runs only the gate step, which allocates and writes nothing, so the NIC a later
    /// test brings up is untouched. Observes the gate's forced facts, which no system call reaches.
    #[test_case]
    fn the_e1000e_is_refused_without_both_and_admitted_with_both() {
        if crate::pci::find_e1000e_device().is_none() {
            crate::testing::skip!("no e1000e on the bus, so there is no starter to gate");
        }
        for (forced, want) in crate::unconfined_device::three_cases(Driver::E1000e) {
            let _held = crate::unconfined_device::ForcedFacts::hold(forced);
            let got = admitted_device();
            assert_eq!(
                crate::unconfined_device::last_decision(),
                Some((Driver::E1000e, want))
            );
            match want {
                Verdict::Refused(why) => assert!(matches!(
                    got,
                    Err(Absent::Refused { why: Error::NotAdmitted(w), .. }) if w == why
                )),
                _ => assert!(got.is_ok_and(|(_, a)| !a.confined_by_iommu())),
            }
        }
    }
}
