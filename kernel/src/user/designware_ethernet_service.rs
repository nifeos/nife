//! The JH7110 Ethernet port's two processes. The kernel finds the port in the tree, has the clock
//! and reset server bring its clocks and resets up, and allocates the DMA region. The control
//! process (`designware_ethernet_control`) then does the rest of the bring-up and reports; on a
//! link, `net_stack` starts over the DMA region and the controller's DMA page (`0x1000` to
//! `0x1fff`), without the MAC page or an interrupt. See nifeos/record:notes/designware-ethernet.md, "The
//! confinement, stated plainly".

//! # Scope note (rule 5, architectural parity)
//!
//! riscv64-only on purpose: no aarch64 or x86_64 machine nife runs on has this controller. The
//! network stack above it is shared, through a `Handoff` of the same shape as `e1000e`'s (both in
//! `driver_process_contract`). A second board with Synopsys's Ethernet `QoS` controller (the RK3568
//! and RK3588 are aarch64) would reuse the control process and the crate, and add its own glue
//! beside `machine_discovery::jh7110::designware_ethernet`.

//! # BUGS
//!
//! - The JH7110 has no IOMMU here, so both processes can aim the device's DMA anywhere, and the
//!   DMA page holds the controller's reset bit: both run trusted, and only when the owner opts in
//!   on a board with a bench proof (`unconfined_device`, §86 (whether an NVMe driver can leave the kernel)).
//! - One wiring at a time, across both ports: a second bring-up resets a device under the first,
//!   and the DMA region and the control process's stack are shared.
//! - The boot tries `gmac0`, then `gmac1`, and takes the first port with a link. A port with a link
//!   and no DHCP lease is not given up on: the stack waits for the lease with no bound, so a cable
//!   in `gmac0` to a network that does not answer hides a working `gmac1`.
//! - The kernel maps `net_stack`'s pages at its spawn, as `e1000e_service` does, rather than the
//!   control process granting them as the NVMe admin process does.
//! - A control process that dies before its last record leaves the starter waiting for it.
//! - The DMA region and the control process's stack are allocated once per boot and kept.
//! - A boot with no cable in the port waits out the five-second link wait before it says `NONE`.

use core::sync::atomic::{AtomicU64, Ordering};

use ::driver_process_contract::designware_ethernet::{
    self as contract, ACCOUNT_RECORDS, ALWAYS_ON_SYSTEM_CONTROLLER_VIRTUAL_ADDRESS, BringUpRefusal,
    CONTROL_REGISTER_PAGES, CONTROL_REGISTER_VIRTUAL_ADDRESS, ControlRecord, ControlReport,
    DATA_PLANE_VIRTUAL_ADDRESS, DIRECT_MEMORY_ACCESS_REGISTER_PAGE_VIRTUAL_ADDRESS, Handoff,
};
use contract::device::bring_up::Inputs;
use contract::device::network_interface_controller::StationMacAddress;
use contract::device::{layout, registers};
use ethernet_link_state::Up;
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{
    INTERFACE_RIGHTS, Rights, memory_region_capability, notification_capability,
    rendezvous_capability, rendezvous_capability_badged, timer_capability,
};
use crate::sched::RendezvousId;
use crate::user::holding::Holding;
use crate::user::jh7110_clock_and_reset_service::BroughtUp;
use crate::user::virtual_io_service::{NET_SERVER_BUDGET_PAGES, NET_SERVER_STACK_PAGES};

/// Why a port the tree describes was not brought up.
///
/// Name: provisional. The kernel's own module's `Error`, which moved here with the starter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// `phy-mode` names no RGMII variant, so there is no interface select to make.
    NotRgmii,
    /// No clock and reset server runs to bring the port's clocks and resets up.
    NoClockServer,
    /// A clock's enable bit did not read back: the window is not the controller it was named as.
    ClocksNotRunning,
    /// A reset did not read as released before the clock driver's poll gave up.
    ResetsHeld,
    /// The DMA region could not be allocated.
    NoRegion,
    /// The tree's PHY settings do not fit the control process's spawn word.
    SettingsUnrepresentable,
    /// The tree's `local-mac-address` is all zeros, all ones or multicast, so no station can own
    /// it. Refused rather than replaced by the registers' address, since the tree named one.
    ///
    /// Name: provisional (the lane of milestone 1183 (a receive window that does not cap TCP below
    /// the link rate), 2026-11-28 UTC).
    TreeStationAddressUnusable,
    /// The image carries no `designware_ethernet_control`.
    NoControlProgram,
    /// The control process sent a record no control process sends, or sent one out of order.
    ControlReportUnreadable,
    /// The control process refused the port.
    Port(BringUpRefusal),
}

/// **Everything the bring-up saw**, for the bench boot's lines. Filled as far as the bring-up got,
/// so a refusal still says where it stopped.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(feature = "network_bench"), allow(dead_code))]
// read by the bench boot's lines; the booted system prints only `Debug`
pub(crate) struct Report {
    /// Which port: 0 for `gmac0`, 1 for `gmac1`.
    pub port: u8,
    /// The controller's physical base.
    pub base: u64,
    /// Which `compatible` the tree used.
    pub compatible: &'static [u8],
    /// Whether the clock-and-reset windows came from the tree or from the constants.
    pub windows_from_tree: bool,
    /// What the clock and reset server answered for the port's SYS and AON clocks and resets.
    pub clocks: Option<BroughtUp>,
    /// What the control process reported, once it has.
    pub control: Option<ControlReport>,
}

/// Why there is no port to hand out. Small on purpose: how far a refused bring-up got is in
/// [`last_report`], not carried through every `Result` on the way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Absent {
    /// The tree names no JH7110 Ethernet port: every machine but a JH7110.
    NoController,
    /// It does, and bring-up refused it. A failure, never a skip.
    Refused(Error),
    /// It does, and the DMA gate (`unconfined_device`) refused to let a driver at it, having
    /// printed why: no IOMMU confines the GMAC, and the owner did not opt in or no bench run
    /// proves this driver on this board. Nothing was touched.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    NotAdmitted(machine_discovery::unconfined_direct_memory_access::Refusal),
}

/// A port brought up, programmed, and ready for a data plane.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Found {
    /// What `net_stack` is told: the station address and the region's physical base.
    pub handoff: Handoff,
    /// The controller's DMA page, physical: the one page of the window `net_stack` is mapped.
    pub dma_page: u64,
    /// The link, if one resolved. The controller is started only when one did.
    pub link: Option<Up>,
    /// What the DMA gate (`unconfined_device`) decided: on this chip, always the owner's opt-in on
    /// a proven board, since no IOMMU fronts the GMAC.
    #[allow(dead_code)] // carried so no `Found` exists without passing the gate
    pub admission: crate::unconfined_device::Admission,
}

/// The region's physical base, once allocated: zero until the first bring-up.
static REGION: AtomicU64 = AtomicU64::new(0);

/// Stack pages the control process gets beyond the one every loaded program gets, as the NVMe
/// admin process has: its bring-up carries the probe frame and the account by value.
const CONTROL_EXTRA_STACK_PAGES: usize = 3;

/// The control process's extra stack frames, once allocated: zero until the first bring-up.
static CONTROL_STACK: [AtomicU64; CONTROL_EXTRA_STACK_PAGES] =
    [const { AtomicU64::new(0) }; CONTROL_EXTRA_STACK_PAGES];

/// The last control process's thread, so a bring-up refuses while it lives.
static CONTROL: AtomicU64 = AtomicU64::new(u64::MAX);

/// Each port's last bring-up account, refused or not: one boot artifact, read by the bench boot's
/// lines.
static LAST_REPORTS: crate::sync::InterruptSafeMutualExclusionLock<[Option<Report>; 2]> =
    crate::sync::InterruptSafeMutualExclusionLock::new(crate::sync::rank::RAM, [None; 2]);

/// **What each port's last bring-up saw**, as far as it got, in `PORTS` order. `None` for a port
/// not tried.
#[cfg_attr(not(feature = "network_bench"), allow(dead_code))] // the bench boot is its reader
pub(crate) fn reports() -> [Option<Report>; 2] {
    *LAST_REPORTS.lock()
}

/// **What the last bring-up saw**: the highest-numbered port tried, since the boot tries them in
/// order. `None` before any.
#[cfg_attr(not(feature = "network_bench"), allow(dead_code))] // the bench boot is its reader
pub(crate) fn last_report() -> Option<Report> {
    let [first, second] = reports();
    second.or(first)
}

/// **Bring port `index` up**: the clocks and resets through their server, then the control
/// process. A second call resets a controller under whatever process held the first, so
/// [`start_net_server`] refuses while that process lives. `Absent::NoController` when the tree
/// names no such port.
fn bring_up(index: usize) -> Result<Found, Absent> {
    let (e, port, admission) = admitted_port(index)?;
    let mut report = Report {
        port: index as u8,
        base: port.registers_physical_address,
        compatible: port.compatible,
        windows_from_tree: e.aon.is_from_tree() && e.sys.is_from_tree() && e.syscon.from_tree,
        clocks: None,
        control: None,
    };
    let outcome = bring_up_port(&e, index, &port, &mut report);
    LAST_REPORTS.lock()[index] = Some(report);
    let (handoff, link) = outcome.map_err(Absent::Refused)?;
    Ok(Found {
        handoff,
        dma_page: port.registers_physical_address
            + u64::from(registers::DIRECT_MEMORY_ACCESS_REGISTER_PAGE_OFFSET_BYTES),
        link,
        admission,
    })
}

/// **Find port `index` and pass the DMA gate**, before the clocks, the resets or the region:
/// [`bring_up`]'s first step, and the one its tests run. Both ports are the same driver, so they
/// pass the same gate. A platform device has no requester id, and no IOMMU on this chip fronts it.
/// Prints the gate's line.
fn admitted_port(
    index: usize,
) -> Result<
    (
        crate::memory::Jh7110Ethernet,
        machine_discovery::jh7110::designware_ethernet::Discovered,
        crate::unconfined_device::Admission,
    ),
    Absent,
> {
    let e = crate::memory::jh7110_ethernet().ok_or(Absent::NoController)?;
    let port = e
        .ports
        .get(index)
        .copied()
        .flatten()
        .ok_or(Absent::NoController)?;
    let admission = crate::unconfined_device::admit(
        machine_discovery::unconfined_direct_memory_access::Driver::DesignwareEthernet,
        None,
    )
    .map_err(Absent::NotAdmitted)?;
    Ok((e, port, admission))
}

/// The kernel's part of the bring-up, then the control process's; see this module's header.
fn bring_up_port(
    e: &crate::memory::Jh7110Ethernet,
    index: usize,
    port: &machine_discovery::jh7110::designware_ethernet::Discovered,
    r: &mut Report,
) -> Result<(Handoff, Option<Up>), Error> {
    if !port.reduced_gigabit_media_independent_interface {
        return Err(Error::NotRgmii);
    }
    // Clocks, then resets, across both domains: the clock and reset server takes the order from
    // the port's plan, for this port's badge alone (§320 (the JH7110 clock and reset wire)).
    let brought =
        crate::user::jh7110_clock_and_reset_service::bring_up(port.registers_physical_address)
            .ok_or(Error::NoClockServer)?;
    r.clocks = Some(brought);
    match brought.status {
        moho_abi::jh7110_clock_and_reset::Status::DONE => {}
        moho_abi::jh7110_clock_and_reset::Status::RESET_HELD => return Err(Error::ResetsHeld),
        _ => return Err(Error::ClocksNotRunning),
    }
    let region = region()?;
    let mut inputs = Inputs::new(
        machine_discovery::jh7110::designware_ethernet::BUS_CONFIGURATION,
        port.physical_layer_device_bus_address,
        port.physical_layer_device,
    );
    inputs.station_mac_address = match port.station_mac_address {
        None => None,
        Some(octets) => {
            Some(StationMacAddress::new(octets).map_err(|_| Error::TreeStationAddressUnusable)?)
        }
    };
    let control = start_control(e, index, port.registers_physical_address, region, inputs)?;
    r.control = Some(control.0);
    let linked = control.1.map_err(Error::Port)?;
    let account = control.0.account;
    let station_address = account
        .station_mac_address
        .ok_or(Error::ControlReportUnreadable)?
        .0
        .octets();
    // A report that says it linked and carries no link, or the reverse, is not this program's.
    if linked != account.link.is_some() {
        return Err(Error::ControlReportUnreadable);
    }
    Ok((
        Handoff {
            station_address,
            data_plane_physical_address: region.get(),
        },
        account.link,
    ))
}

/// The DMA region: allocated on the first call, the same region on every later one.
fn region() -> Result<PhysicalMemoryAddress, Error> {
    let base = REGION.load(Ordering::Acquire);
    if base != 0 {
        return Ok(PhysicalMemoryAddress::new(base));
    }
    let base =
        crate::memory::alloc_contiguous_zeroed(layout::DIRECT_MEMORY_ACCESS_REGION_PAGES as usize)
            .ok_or(Error::NoRegion)?
            .physical_address();
    REGION.store(base.get(), Ordering::Release);
    Ok(base)
}

/// The control process's extra stack: allocated on the first call, the same frames on every
/// later one, which is sound because [`start_net_server`] refuses while the last one lives.
fn control_stack() -> Result<[PhysicalMemoryAddress; CONTROL_EXTRA_STACK_PAGES], Error> {
    let mut frames = [PhysicalMemoryAddress::new(0); CONTROL_EXTRA_STACK_PAGES];
    for (frame, kept) in frames.iter_mut().zip(&CONTROL_STACK) {
        *frame = match kept.load(Ordering::Acquire) {
            0 => {
                let fresh = crate::memory::alloc_zeroed()
                    .ok_or(Error::NoRegion)?
                    .physical_address();
                kept.store(fresh.get(), Ordering::Release);
                fresh
            }
            known => PhysicalMemoryAddress::new(known),
        };
    }
    Ok(frames)
}

const PLANE: usize = layout::DIRECT_MEMORY_ACCESS_REGION_PAGES as usize;
const CONTROL_MAPS: usize = CONTROL_REGISTER_PAGES as usize + 1 + PLANE + CONTROL_EXTRA_STACK_PAGES;

/// The control process's mappings: the controller's register pages and the syscon page
/// device-typed, the region and the extra stack frames as normal memory.
fn control_maps(
    base: u64,
    syscon_page: u64,
    region: PhysicalMemoryAddress,
    stack: &[PhysicalMemoryAddress; CONTROL_EXTRA_STACK_PAGES],
) -> [Mapping; CONTROL_MAPS] {
    let mut maps = [Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_data(),
    }; CONTROL_MAPS];
    // Device-typed, because a cached or reordered register write is one the controller never sees.
    for (page, m) in maps
        .iter_mut()
        .take(CONTROL_REGISTER_PAGES as usize)
        .enumerate()
    {
        *m = Mapping {
            va: CONTROL_REGISTER_VIRTUAL_ADDRESS + page as u64 * FRAME_BYTES,
            phys: PhysicalMemoryAddress::new(base + page as u64 * FRAME_BYTES),
            flags: Flags::user_device(),
        };
    }
    let syscon_at = CONTROL_REGISTER_PAGES as usize;
    maps[syscon_at] = Mapping {
        va: ALWAYS_ON_SYSTEM_CONTROLLER_VIRTUAL_ADDRESS,
        phys: PhysicalMemoryAddress::new(syscon_page),
        flags: Flags::user_device(),
    };
    super::fs_service::map_channel(
        &mut maps[syscon_at + 1..syscon_at + 1 + PLANE],
        DATA_PLANE_VIRTUAL_ADDRESS,
        region,
        PLANE,
    );
    for (k, &frame) in stack.iter().enumerate() {
        maps[syscon_at + 1 + PLANE + k] = Mapping {
            va: USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES,
            phys: frame,
            flags: Flags::user_data(),
        };
    }
    maps
}

/// **Start the control process and read its report**: the controller's first two pages and the
/// port's syscon page device-typed, the region as normal memory, and one endpoint to report
/// on. It holds no capability to any of the pages, so it cannot pass them on.
fn start_control(
    e: &crate::memory::Jh7110Ethernet,
    index: usize,
    base: u64,
    region: PhysicalMemoryAddress,
    inputs: Inputs,
) -> Result<(ControlReport, Result<bool, BringUpRefusal>), Error> {
    let [arg0, arg1, arg2] = contract::control_spawn_words(region.get(), &inputs, index as u8)
        .ok_or(Error::SettingsUnrepresentable)?;
    let image =
        crate::user::program("designware_ethernet_control").ok_or(Error::NoControlProgram)?;
    let stack = control_stack()?;
    let syscon_page = e
        .interface_select_page(&machine_discovery::jh7110::designware_ethernet::PORTS[index])
        & !(FRAME_BYTES - 1);
    let report = crate::sched::create_rendezvous();

    const _: () = assert!(contract::CONTROL_REPORT_SLOT == 0);
    // The mappings are built on the new thread: `spawn` refuses a closure over 1 KiB, and they
    // are over it.
    let tid = crate::sched::spawn(move || {
        let maps = control_maps(base, syscon_page, region, &stack);
        run(
            image,
            Spawn {
                arg0, // the PHY's settings word
                arg1, // the region's physical base and the PHY's MDIO address
                arg2, // the tree's station address, if any
                grants: &[rendezvous_capability(report, Rights::WRITE)],
                maps: &maps,
                windows: &[
                    startup_page_contract::Window {
                        kind: contract::CONTROL_REGISTER_KIND,
                        virtual_address: CONTROL_REGISTER_VIRTUAL_ADDRESS,
                        pages: CONTROL_REGISTER_PAGES as u32,
                    },
                    startup_page_contract::Window {
                        kind: contract::ALWAYS_ON_SYSTEM_CONTROLLER_KIND,
                        virtual_address: ALWAYS_ON_SYSTEM_CONTROLLER_VIRTUAL_ADDRESS,
                        pages: 1,
                    },
                    startup_page_contract::Window {
                        kind: contract::DATA_PLANE_KIND,
                        virtual_address: DATA_PLANE_VIRTUAL_ADDRESS,
                        pages: PLANE as u32,
                    },
                ],
            },
        )
    })
    .expect("could not spawn the JH7110 Ethernet control process");
    CONTROL.store(tid, Ordering::Release);

    let mut words = [0u64; 2 * ACCOUNT_RECORDS];
    for expected in 0..ACCOUNT_RECORDS {
        let [w0, w1, w2, ..] = crate::sched::ipc_receive(report);
        match ControlRecord::unpack([w0, w1, w2]) {
            Some(ControlRecord::Part { index, words: pair }) if usize::from(index) == expected => {
                words[2 * expected..2 * expected + 2].copy_from_slice(&pair);
            }
            _ => return Err(Error::ControlReportUnreadable),
        }
    }
    let control = ControlReport::from_words(&words).ok_or(Error::ControlReportUnreadable)?;
    let [w0, w1, w2, ..] = crate::sched::ipc_receive(report);
    match ControlRecord::unpack([w0, w1, w2]) {
        Some(ControlRecord::Done(outcome)) => Ok((control, outcome)),
        _ => Err(Error::ControlReportUnreadable),
    }
}

/// Why no server was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotStarted {
    /// What the bring-up said.
    Absent(Absent),
    /// The previous server is still alive, and a bring-up would reset the controller under it.
    Busy,
    /// The port came up and no link resolved, so the controller was not started.
    NoLink,
}

/// What a wiring started, from the outside.
pub(crate) struct Wiring {
    /// Where the server reports its DHCP lease, once.
    pub report: RendezvousId,
    /// The `Stack` endpoint a client is given WRITE on.
    pub stack: RendezvousId,
    /// Everything to give back when the caller is done.
    pub held: Holding,
    /// The DHCP lease, once something has drained [`Wiring::report`].
    pub lease: u32,
}

/// Whether the booted system may bring this port up on its own. `true`: a radon bench boot of this
/// path (the control process and the clock and reset server, as merged at main `cfe18db337`) ended
/// `verdict LEASED-AND-MEASURED` with `coherence : Coherent` on 2026-11-17 UTC (`bench/radon-2026-11-17/network-bench-main-3699.log`). An earlier boot
/// (`dd47a83e88`) ran the code as it merged at #3498. No emulator has this controller, so only a
/// radon boot can show this path broken again; set it back to `false` if one does.
pub(crate) const PROVEN_ON_SILICON: bool = true;

/// Whether the booted system may bring `gmac1` up on its own when `gmac0` has no link. `false`
/// until a radon boot with the cable in `gmac1`'s jack ends `verdict LEASED-AND-MEASURED`; the
/// bench boot (`network_bench`) tries it regardless, which is how that boot is made. Nothing
/// proves the SYS syscon select (`0x90`, bits 2 to 4) or the PHY's MDIO address yet, and a wrong
/// guess writes a word other blocks share.
pub(crate) const SECOND_PORT_PROVEN_ON_SILICON: bool = false;

/// The last `net_stack`'s thread, so a second wiring can refuse while it lives.
static SERVER: AtomicU64 = AtomicU64::new(u64::MAX);

/// Bring the port up and start `net_stack` over it, with `listen_grant` as the inbound ports.
pub(crate) fn start_net_server(
    image: &'static [u8],
    listen_grant: u64,
) -> Result<Wiring, NotStarted> {
    for holder in [&SERVER, &CONTROL] {
        let previous = holder.load(Ordering::Acquire);
        if previous != u64::MAX && crate::sched::is_thread_present(previous) {
            return Err(NotStarted::Busy);
        }
    }
    // `gmac0`, then `gmac1`; the first port with a link is the one. A port that came up with no
    // link was left unstarted, so the next one's bring-up resets nothing that runs.
    let mut outcome = Err(NotStarted::Absent(Absent::NoController));
    let tried = if SECOND_PORT_PROVEN_ON_SILICON || cfg!(feature = "network_bench") {
        machine_discovery::jh7110::designware_ethernet::PORTS.len()
    } else {
        1
    };
    for index in 0..tried {
        match bring_up(index) {
            Ok(found) if found.link.is_some() => {
                return Ok(spawn_server(image, listen_grant, found));
            }
            Ok(_) => outcome = Err(NotStarted::NoLink),
            Err(Absent::NoController) => {}
            // A refusal is kept unless a port already came up without a link.
            Err(refused) if !matches!(outcome, Err(NotStarted::NoLink)) => {
                outcome = Err(NotStarted::Absent(refused));
            }
            Err(_) => {}
        }
    }
    outcome
}

/// The bench boot's client (`kernel/src/network_bench.rs`): `socket_test_client`'s
/// `TEST_TCP_DRAIN` against `peer`, packed `ipv4 << 16 | port`, as `e1000e_service::start_drain`.
#[cfg_attr(not(feature = "network_bench"), allow(dead_code))]
pub(crate) fn start_drain(
    image: &'static [u8],
    peer: u64,
) -> Result<(RendezvousId, Wiring), NotStarted> {
    const TEST_TCP_DRAIN: u64 = 7;
    let mut w = start_net_server(image, moho_abi::socket::NO_PORT_GRANT)?;
    let cli = super::virtual_io_service::spawn_stack_client(
        image,
        TEST_TCP_DRAIN,
        peer,
        None,
        w.stack,
        &mut w.held,
    );
    w.lease = crate::sched::ipc_receive(w.report)[0] as u32;
    Ok((cli, w))
}

const SERVER_MAPS: usize = PLANE + 1 + NET_SERVER_STACK_PAGES as usize;
/// The server's mappings: the data plane, the DMA register page and its stack. Built on the new
/// thread, for the reason `e1000e_service::server_maps` gives: they are over `spawn`'s 1 KiB
/// closure limit. The stack frames are taken in `spawn_server`, so running out fails there.
///
/// Name: provisional (the lane of milestone 1183 (a receive window that does not cap TCP below the
/// link rate), 2026-11-28 UTC).
fn server_maps(
    plane: PhysicalMemoryAddress,
    dma_page: u64,
    stack: &[PhysicalMemoryAddress; NET_SERVER_STACK_PAGES as usize],
) -> [Mapping; SERVER_MAPS] {
    let mut maps = [Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_data(),
    }; SERVER_MAPS];
    super::fs_service::map_channel(&mut maps[..PLANE], DATA_PLANE_VIRTUAL_ADDRESS, plane, PLANE);
    // Device-typed, because a cached or reordered tail write is a frame the device never hears of.
    maps[PLANE] = Mapping {
        va: DIRECT_MEMORY_ACCESS_REGISTER_PAGE_VIRTUAL_ADDRESS,
        phys: PhysicalMemoryAddress::new(dma_page),
        flags: Flags::user_device(),
    };
    for (k, &phys) in stack.iter().enumerate() {
        maps[PLANE + 1 + k] = Mapping {
            va: USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES,
            phys,
            flags: Flags::user_data(),
        };
    }
    maps
}

fn spawn_server(image: &'static [u8], listen_grant: u64, found: Found) -> Wiring {
    let [arg0, arg1] = found.handoff.pack();

    // The endpoints, the notification and the timer out of one region, so reclaiming it wakes a
    // server blocked on any of them, as in `virtual_io_service::wire_net_server`.
    let ep_region = crate::memory_region::create(5).expect("no endpoint region for net_stack");
    let report = crate::sched::create_rendezvous_from(ep_region).expect("no report endpoint");
    let stack = crate::sched::create_rendezvous_from(ep_region).expect("no stack endpoint");
    let wake = crate::sched::create_notification_from(ep_region).expect("no notification");
    let poll = crate::sched::create_timer_from(ep_region).expect("no poll timer");
    let budget =
        crate::memory_region::create(NET_SERVER_BUDGET_PAGES).expect("no untyped for net_stack");
    let stack_region = crate::memory_region::create(NET_SERVER_STACK_PAGES)
        .expect("no stack region for net_stack");

    let plane = PhysicalMemoryAddress::new(found.handoff.data_plane_physical_address);
    let dma_page = found.dma_page;
    let mut stack_frames = [PhysicalMemoryAddress::new(0); NET_SERVER_STACK_PAGES as usize];
    for frame in &mut stack_frames {
        *frame =
            crate::memory_region::retype_page(stack_region).expect("no frame for the net stack");
    }

    let tid = crate::sched::spawn(move || {
        let maps = server_maps(plane, dma_page, &stack_frames);
        // Slots 3 to 6 at their names before `run` grants in order, so the report lands in 0 and
        // slots 1 and 2 stay empty, `e1000e_service`'s arrangement.
        let at = |slot, capability| {
            crate::sched::grant_at(slot, capability)
                .expect("a net_stack slot was already occupied");
        };
        at(3, memory_region_capability(budget));
        at(4, rendezvous_capability(stack, Rights::READ));
        at(5, notification_capability(wake, INTERFACE_RIGHTS));
        at(6, timer_capability(poll, Rights::WRITE));
        // What each socket is minted from (§255 (each socket is its own capability)); slot 8, the
        // server's own address space, `run_with_own_space` adds once the space exists.
        at(
            moho_abi::socket::stack_slots::MINTING_ENDPOINT_SLOT,
            rendezvous_capability(stack, Rights::WRITE.union(Rights::GRANT)),
        );
        run_with_own_space(
            image,
            Spawn {
                arg0, // `driver_process_contract::designware_ethernet::Handoff`: the role tag and the MAC address
                arg1, // the DMA region's physical base
                arg2: listen_grant,
                // Slot 0, badged so the lease reaches the progenitor's spawn loop as one: the
                // progenitor takes slot 30 as its spawn endpoint (milestone 1180 (the boot takes
                // its DHCP lease when it comes)).
                grants: &[rendezvous_capability_badged(
                    report,
                    Rights::WRITE,
                    program_table::spawn_protocol::LEASE_BADGE,
                )],
                maps: &maps,
                windows: &[
                    startup_page_contract::Window {
                        kind: contract::DATA_PLANE_KIND,
                        virtual_address: DATA_PLANE_VIRTUAL_ADDRESS,
                        pages: PLANE as u32,
                    },
                    startup_page_contract::Window {
                        kind: contract::DIRECT_MEMORY_ACCESS_REGISTER_PAGE_KIND,
                        virtual_address: DIRECT_MEMORY_ACCESS_REGISTER_PAGE_VIRTUAL_ADDRESS,
                        pages: 1,
                    },
                ],
            },
            moho_abi::socket::stack_slots::OWN_ADDRESS_SPACE_SLOT,
        )
    })
    .expect("could not spawn net_stack over the JH7110 Ethernet port");
    crate::sched::notification_bind(wake, tid).expect("bind the poll notification");
    SERVER.store(tid, Ordering::Release);

    let mut held = Holding::new();
    held.add_thread(tid);
    held.add_region(ep_region);
    held.add_region_after_death(budget);
    held.add_region_after_death(stack_region);
    Wiring {
        report,
        stack,
        held,
        lease: 0,
    }
}

#[cfg(test)]
mod tests {
    //! The starter's absence path, the one an emulator can reach: no controller in the tree.

    use super::*;

    /// With no port in the tree the starter answers `NoController`, keeps no report, and spawns
    /// neither process. The image is never read on this path, so an empty one stands in.
    #[test_case]
    fn with_no_port_the_starter_refuses_before_spawning_anything() {
        assert!(crate::memory::jh7110_ethernet().is_none());
        assert!(matches!(
            start_net_server(&[], moho_abi::socket::NO_PORT_GRANT),
            Err(NotStarted::Absent(Absent::NoController))
        ));
        assert!(last_report().is_none());
        assert!(reports().iter().all(Option::is_none));
        assert_eq!(CONTROL.load(Ordering::Acquire), u64::MAX);
        assert_eq!(SERVER.load(Ordering::Acquire), u64::MAX);
    }

    /// **The GMAC's starter passes the DMA gate before it touches the port**: refused without the
    /// owner's word, refused with it on a board with no proof, admitted unconfined with both.
    /// Only a JH7110 has the port, so under QEMU this skips and the gate's own test
    /// (`unconfined_device`) carries the three cases for this driver; a radon boot shows the
    /// first and third (see `nifeos/record:notes/designware-ethernet.md`). Observes the gate's forced
    /// facts, which no system call reaches.
    #[test_case]
    fn the_gmac_is_refused_without_both_and_admitted_with_both() {
        use machine_discovery::unconfined_direct_memory_access::{Driver, Verdict};
        if crate::memory::jh7110_ethernet().is_none() {
            crate::testing::skip!(
                "no JH7110 Ethernet port in the tree, so there is no starter to gate"
            );
        }
        let driver = Driver::DesignwareEthernet;
        for (forced, want) in crate::unconfined_device::three_cases(driver) {
            let _held = crate::unconfined_device::ForcedFacts::hold(forced);
            let got = admitted_port(0);
            assert_eq!(
                crate::unconfined_device::last_decision(),
                Some((driver, want))
            );
            match want {
                Verdict::Refused(why) => {
                    assert!(matches!(got, Err(Absent::NotAdmitted(w)) if w == why));
                }
                _ => assert!(got.is_ok_and(|(_, _, a)| !a.confined_by_iommu())),
            }
        }
    }
}
