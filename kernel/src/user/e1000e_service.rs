//! Wiring for `net_stack` over the `e1000e` NIC the kernel's `e1000e` module resets. The process
//! holds the DMA region, BAR0's first page and two queue pages, from which its data plane programs
//! both rings and enables receive and transmit, and `net_stack`'s usual slots, the virtio transport
//! left empty. Where the kernel routed the NIC's interrupt (by message), it also holds the
//! interrupt in slot 1 and the first page again, read-only, listed to say so; elsewhere the stack
//! polls (milestone 1065 (MSI replaces the interrupt lines on aarch64 and riscv64)). Tests start it
//! through [`start_net_server`], the booted system through [`start_for_boot`]. See
//! nifeos/record:notes/e1000e.md, "What the server holds".
//!
//! # BUGS
//!
//! - The process sets the ring base registers, so the IOMMU is the whole DMA confinement.
//! - **The process can write all of BAR0's first page**, not only its data plane's four control
//!   registers: a bug can reset the device (`CTRL`) or drive the PHY and NVM access registers.
//! - One wiring at a time ([`Absent::Busy`]): a test that keeps its holding blocks every later one.
//! - **The report word is read as a lease whatever it holds.** `net_stack` sends `BAD_HANDOFF`
//!   (`0xDEAD_0001`, `components/src/socket_server.rs`) in word 0 when its spawn words do not
//!   unpack, and `start_with_client` stores word 0 as [`Wiring::lease`] without naming the
//!   sentinel. The bench boot then prints `leased 222.173.0.1`. `designware_ethernet_service` reads
//!   it the same way.
use ::driver_process_contract::e1000e::{
    CONTROL_REGISTER_VIRTUAL_ADDRESS, DATA_PLANE_VIRTUAL_ADDRESS, INTERRUPT_CAUSE_VIRTUAL_ADDRESS,
    RECEIVE_QUEUE_VIRTUAL_ADDRESS, TRANSMIT_QUEUE_VIRTUAL_ADDRESS,
};
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{
    INTERFACE_RIGHTS, Rights, interrupt_capability, memory_region_capability,
    notification_capability, rendezvous_capability, rendezvous_capability_badged, timer_capability,
};
use crate::sched::RendezvousId;
use crate::user::holding::Holding;
use crate::user::virtual_io_service::{NET_SERVER_BUDGET_PAGES, NET_SERVER_STACK_PAGES};

/// Why no server was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Absent {
    /// No NIC this driver claims is on the bus.
    NoController,
    /// One is, and bring-up refused it. A failure, never a skip.
    Refused {
        /// The controller's requester id.
        rid: u32,
        /// What went wrong.
        why: crate::e1000e::Error,
    },
    /// The previous server is still alive, and a bring-up would reset the device under it.
    Busy,
    /// Bring-up finished and `STATUS.LU` never rose within `e1000e_ethernet::LINK_WAIT_MILLISECONDS`, so no server was
    /// started: `net_stack`'s DHCP loop has no bound and every caller blocks on its lease. Whether
    /// this is a skip or a failure is the caller's, which knows whether a link was promised.
    NoLink {
        /// The PCI device id.
        device: u16,
    },
}

/// What a wiring started, from the outside.
pub struct Wiring {
    /// Where the server reports its DHCP lease, once.
    pub report: RendezvousId,
    /// The `Stack` endpoint a client is given WRITE on.
    pub stack: RendezvousId,
    /// Everything to give back when the test is done.
    pub held: Holding,
    /// True when the IOMMU unit that owns the NIC's requester id translates it. False means the
    /// driver is as confined as its arithmetic.
    pub confined_by_iommu: bool,
    /// The station address the kernel read and handed over.
    pub station_address: [u8; 6],
    /// The PCI device id.
    pub device: u16,
    /// The PHY's identifier as the kernel read it over MDIO, revision masked off.
    pub physical_layer_device_id: u32,
    /// The interrupt number `net_stack` waits on, where the kernel routed one (by message); `None`
    /// where it polls.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
    pub interrupt: Option<u32>,
    /// The DHCP lease `net_stack` reported, once something has drained [`Wiring::report`]: zero
    /// from [`start_net_server`], the address from the functions that start a client.
    pub lease: u32,
}

/// The windows the server finds on its startup page: the data plane, BAR0's two queue pages, BAR0's
/// first page read/write, then, listed only with the interrupt, BAR0's first page read-only.
const SERVER_WINDOWS: [startup_page_contract::Window; 5] = [
    startup_page_contract::Window {
        kind: ::driver_process_contract::e1000e::DATA_PLANE_KIND,
        virtual_address: DATA_PLANE_VIRTUAL_ADDRESS,
        pages: ::e1000e_ethernet::layout::DIRECT_MEMORY_ACCESS_REGION_PAGES as u32,
    },
    startup_page_contract::Window {
        kind: ::driver_process_contract::e1000e::RECEIVE_QUEUE_KIND,
        virtual_address: RECEIVE_QUEUE_VIRTUAL_ADDRESS,
        pages: 1,
    },
    startup_page_contract::Window {
        kind: ::driver_process_contract::e1000e::TRANSMIT_QUEUE_KIND,
        virtual_address: TRANSMIT_QUEUE_VIRTUAL_ADDRESS,
        pages: 1,
    },
    startup_page_contract::Window {
        kind: ::driver_process_contract::e1000e::CONTROL_REGISTER_KIND,
        virtual_address: CONTROL_REGISTER_VIRTUAL_ADDRESS,
        pages: 1,
    },
    startup_page_contract::Window {
        kind: ::driver_process_contract::e1000e::INTERRUPT_CAUSE_KIND,
        virtual_address: INTERRUPT_CAUSE_VIRTUAL_ADDRESS,
        pages: 1,
    },
];

/// The last server's thread, so a second wiring can refuse while it lives. On a booted system with
/// the stack, that is the boot's own server, so a later bring-up there refuses rather than reset it.
static SERVER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);

/// Bring the NIC up and start `net_stack` over it. `listen_grant` is the virtio server's: the
/// inbound ports this stack may bind. Refuses with [`Absent`].
pub fn start_net_server(image: &'static [u8], listen_grant: u64) -> Result<Wiring, Absent> {
    refuse_if_busy()?;
    let found = bring_up()?;
    if !found.link_up {
        return Err(Absent::NoLink {
            device: found.device,
        });
    }
    Ok(spawn_server(image, listen_grant, found))
}

/// Why the booted system has no stack over this NIC, when one is on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotAtBoot {
    /// What [`start_net_server`] would have said.
    Absent(Absent),
    /// An I219 or another PCH part ([`::e1000e_ethernet::platform_controller_hub::is_platform_controller_hub_device`]),
    /// left untouched while [`PCH_PROVEN_ON_SILICON`] is `false`: its bring-up runs FreeBSD's I219
    /// passes (`partsfoundry/e1000e_ethernet/src/platform_controller_hub/sequence.rs`), and a hang there
    /// would take xenon's prompt.
    Unproven {
        /// The PCI device id.
        device: u16,
    },
}

/// The booted system's stack over this NIC: [`start_net_server`] with no listen grant, plus one
/// refusal a boot wants and a test does not ([`NotAtBoot::Unproven`]).
///
/// `kernel::user::boot_progenitor` calls it when there is no virtio-net NIC. The lease goes to the
/// progenitor's spawn loop whenever it comes (milestone 1180 (the boot takes its DHCP lease when it
/// comes)), so the prompt waits on neither the link nor DHCP; [`Absent::NoLink`] spares a port with
/// no link a stack that could never lease.
pub(crate) fn start_for_boot(image: &'static [u8]) -> Result<Wiring, NotAtBoot> {
    let dev = crate::pci::find_e1000e_device().ok_or(NotAtBoot::Absent(Absent::NoController))?;
    if ::e1000e_ethernet::platform_controller_hub::is_platform_controller_hub_device(dev.device)
        && !PCH_PROVEN_ON_SILICON
    {
        return Err(NotAtBoot::Unproven { device: dev.device });
    }
    start_net_server(image, moho_abi::socket::NO_PORT_GRANT).map_err(NotAtBoot::Absent)
}

/// Whether the booted system may bring up an I219 on its own, gated on silicon, not on review.
/// `true`: a xenon network-bench boot of this bring-up (nife `4c86f224b3`, which waits up to
/// 10 s for link) ran the three I219 passes, saw link inside the wait on its I219-LM (8086:15e3),
/// took a DHCP lease and ended `verdict LEASED-AND-MEASURED` on 2026-11-28 UTC, with 0 CRC errors
/// and 0 missed frames over a 100 MiB transfer. The image's SHA-256 was
/// `812730dbe71d3569e5dcc7a24f40caa4c24060ebb2adbacfa27744775da16619`.
///
/// Nothing a lane can run proves it: QEMU's 82574L never takes the PCH path, and the host
/// simulation is this tree's reading of FreeBSD, not the device. Only a xenon boot can show this
/// path broken again; set it back to `false` if one does.
pub(crate) const PCH_PROVEN_ON_SILICON: bool = true;

/// What the device's statistics counters say crossed the wire since the last call, or since the
/// last bring-up for the first call after it: [`crate::e1000e::frame_counts`], for the bench boot
/// and the DHCP gate. `None` before any bring-up.
///
/// Name: provisional, minted 2026-11-09 (UTC) by lane/i219-cabled-run.
pub fn frame_counts() -> Option<crate::e1000e::FrameCounts> {
    crate::e1000e::frame_counts()
}

/// The NIC's interrupt number, once a bring-up this boot has routed one: the boot takes a single
/// vector, so a test can read its count before a wiring exists (test support).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
#[cfg(feature = "system_tests")]
pub fn interrupt_this_boot() -> Option<u32> {
    crate::pci::e1000e_interrupt()
}

/// The lines the PCI disk's and this NIC's INTx pins swizzle onto, for the test of two functions on
/// one line; `None` unless both are on the bus.
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-two-functions-one-line.
#[cfg(all(feature = "system_tests", not(target_arch = "x86_64")))]
pub fn disk_and_e1000e_interrupt_lines() -> Option<(u32, u32)> {
    crate::pci::disk_and_e1000e_interrupt_lines()
}

fn refuse_if_busy() -> Result<(), Absent> {
    let previous = SERVER.load(core::sync::atomic::Ordering::Acquire);
    if previous != u64::MAX && crate::sched::is_thread_present(previous) {
        return Err(Absent::Busy);
    }
    Ok(())
}

fn bring_up() -> Result<crate::e1000e::Found, Absent> {
    crate::e1000e::bring_up().map_err(|e| match e {
        crate::e1000e::Absent::NoController => Absent::NoController,
        crate::e1000e::Absent::Refused { rid, why } => Absent::Refused { rid, why },
    })
}

const PLANE: usize = ::e1000e_ethernet::layout::DIRECT_MEMORY_ACCESS_REGION_PAGES as usize;
const SERVER_MAPS: usize = PLANE + 4 + NET_SERVER_STACK_PAGES as usize;
/// The server's mappings, and how many of them it holds: the data plane, the two queue pages,
/// BAR0's first page read/write, its stack, and last BAR0's first page read-only, held only where
/// an interrupt was routed. Built on the new
/// thread, because `spawn` refuses a closure over 1 KiB and these mappings are over it. The stack
/// frames are taken in `spawn_server`, so running out of them fails in the caller.
///
/// Name: provisional (the lane of milestone 1183 (a receive window that does not cap TCP below the
/// link rate), 2026-11-28 UTC).
fn server_maps(
    plane: PhysicalMemoryAddress,
    bar0: u64,
    stack: &[PhysicalMemoryAddress; NET_SERVER_STACK_PAGES as usize],
    interrupt_routed: bool,
) -> ([Mapping; SERVER_MAPS], usize) {
    let mut maps = [Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_data(),
    }; SERVER_MAPS];
    super::fs_service::map_channel(&mut maps[..PLANE], DATA_PLANE_VIRTUAL_ADDRESS, plane, PLANE);
    // Device-typed, because a cached or reordered tail write is a frame the device never hears of.
    maps[PLANE] = Mapping {
        va: RECEIVE_QUEUE_VIRTUAL_ADDRESS,
        phys: PhysicalMemoryAddress::new(bar0 + u64::from(::e1000e_ethernet::RECEIVE_QUEUE_PAGE)),
        flags: Flags::user_device(),
    };
    maps[PLANE + 1] = Mapping {
        va: TRANSMIT_QUEUE_VIRTUAL_ADDRESS,
        phys: PhysicalMemoryAddress::new(bar0 + u64::from(::e1000e_ethernet::TRANSMIT_QUEUE_PAGE)),
        flags: Flags::user_device(),
    };
    // The device control, status, receive control and transmit control registers, which the data
    // plane writes to start the rings and to stop the device.
    maps[PLANE + 2] = Mapping {
        va: CONTROL_REGISTER_VIRTUAL_ADDRESS,
        phys: PhysicalMemoryAddress::new(bar0),
        flags: Flags::user_device(),
    };
    for (k, &phys) in stack.iter().enumerate() {
        maps[PLANE + 3 + k] = Mapping {
            va: USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES,
            phys,
            flags: Flags::user_data(),
        };
    }
    // Read-only, since reading the cause register, which clears on a read, is all it is for; its
    // listing tells the server it holds the interrupt.
    maps[SERVER_MAPS - 1] = Mapping {
        va: INTERRUPT_CAUSE_VIRTUAL_ADDRESS,
        phys: PhysicalMemoryAddress::new(bar0),
        flags: Flags::user_device_read_only(),
    };
    let held = if interrupt_routed {
        SERVER_MAPS
    } else {
        SERVER_MAPS - 1
    };
    (maps, held)
}

fn spawn_server(image: &'static [u8], listen_grant: u64, found: crate::e1000e::Found) -> Wiring {
    use core::sync::atomic::Ordering;
    let confined_by_iommu = found.admission.confined_by_iommu();
    let [arg0, arg1] = found.handoff.pack();

    // The endpoints, the notification and the timer out of one region, so reclaiming it wakes a
    // server blocked on any of them, as in `virtual_io_service::wire_net_server`. A page more for
    // the interrupt's endpoint, which the last server's region took with it when it was reclaimed.
    let ep_region = crate::memory_region::create(6).expect("no endpoint region for net_stack");
    // A line that already has a driver is refused (milestone 1065 step 1); the server then runs
    // with no interrupt and polls, as it does where none was routed.
    let interrupt = found.interrupt.and_then(|intid| {
        let interrupt_ep =
            crate::sched::create_rendezvous_from(ep_region).expect("no interrupt endpoint");
        if !super::route_interrupt_or_report(
            intid,
            interrupt_ep,
            "e1000e net server",
            Some(found.rid),
        ) {
            return None;
        }
        crate::arch::interrupt_controller::enable(intid);
        Some((intid, interrupt_ep))
    });
    let report = crate::sched::create_rendezvous_from(ep_region).expect("no report endpoint");
    let stack = crate::sched::create_rendezvous_from(ep_region).expect("no stack endpoint");
    let wake = crate::sched::create_notification_from(ep_region).expect("no notification");
    let poll = crate::sched::create_timer_from(ep_region).expect("no poll timer");
    let budget =
        crate::memory_region::create(NET_SERVER_BUDGET_PAGES).expect("no untyped for net_stack");
    let stack_region = crate::memory_region::create(NET_SERVER_STACK_PAGES)
        .expect("no stack region for net_stack");

    let plane = PhysicalMemoryAddress::new(found.handoff.data_plane_physical_address);
    let bar0 = found.bar0;
    let mut stack_frames = [PhysicalMemoryAddress::new(0); NET_SERVER_STACK_PAGES as usize];
    for frame in &mut stack_frames {
        *frame =
            crate::memory_region::retype_page(stack_region).expect("no frame for the net stack");
    }
    let windows_held = match interrupt {
        Some(_) => SERVER_WINDOWS.len(),
        None => SERVER_WINDOWS.len() - 1,
    };

    let tid = crate::sched::spawn(move || {
        let (maps, maps_held) = server_maps(plane, bar0, &stack_frames, interrupt.is_some());
        // Slots 1 and 3 to 6 at their names before `run` grants in order, so the report lands in
        // 0 and slot 2, the virtio transport, stays empty. Slot 1 is empty too where no interrupt
        // was routed, and `net_stack` polls.
        let at = |slot, capability| {
            crate::sched::grant_at(slot, capability)
                .expect("a net_stack slot was already occupied");
        };
        if let Some((intid, _)) = interrupt {
            at(1, interrupt_capability(intid));
        }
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
                arg0, // `driver_process_contract::e1000e::Handoff`: the role tag and the MAC address
                arg1, // the DMA region's physical base
                arg2: listen_grant,
                // Slot 0, badged so the lease reaches the progenitor's spawn loop as one: the
                // progenitor takes slot 30 as its spawn endpoint (milestone 1180).
                grants: &[rendezvous_capability_badged(
                    report,
                    Rights::WRITE,
                    program_table::spawn_protocol::LEASE_BADGE,
                )],
                maps: &maps[..maps_held],
                windows: &SERVER_WINDOWS[..windows_held],
            },
            moho_abi::socket::stack_slots::OWN_ADDRESS_SPACE_SLOT,
        )
    })
    .expect("could not spawn net_stack over the e1000e NIC");
    if let Some((intid, interrupt_ep)) = interrupt {
        // The server's death gives the line back (milestone 1065 step 1).
        super::own_interrupt_line_or_report(intid, interrupt_ep, tid, "e1000e net server");
    }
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
        confined_by_iommu,
        station_address: found.handoff.station_address,
        device: found.device,
        physical_layer_device_id: found.physical_layer_device_id,
        interrupt: interrupt.map(|(intid, _)| intid),
        lease: 0,
    }
}

/// [`start_net_server`] plus one socket-contract client, `virtual_io_service::start_net_stack`'s shape:
/// the client's selector is `cli_arg`, and the server's lease is drained before this returns so the
/// client's first request is served. Returns the client's report endpoint with the wiring.
pub fn start_net_stack(
    image: &'static [u8],
    cli_arg: u64,
    listen_grant: u64,
) -> Result<(RendezvousId, Wiring), Absent> {
    start_with_client(image, cli_arg, 0, None, listen_grant)
}

/// `virtual_io_service::start_package_fetch`'s client, `catalog` mapped into it read-only, over the
/// `e1000e` server instead of the virtio one.
pub fn start_package_fetch(
    image: &'static [u8],
    cli_arg: u64,
    arg1: u64,
    catalog: &'static [u8],
) -> Result<(RendezvousId, Wiring), Absent> {
    start_with_client(
        image,
        cli_arg,
        arg1,
        Some(catalog),
        moho_abi::socket::NO_PORT_GRANT,
    )
}

/// The bench boot's client (`kernel/src/network_bench.rs`): `socket_test_client`'s
/// `TEST_TCP_DRAIN` against `peer`, packed `ipv4 << 16 | port`. The selector's number is the
/// client's, spelled again here as every kernel-side caller of that client spells it.
#[cfg_attr(not(feature = "network_bench"), allow(dead_code))]
pub(crate) fn start_drain(
    image: &'static [u8],
    peer: u64,
) -> Result<(RendezvousId, Wiring), Absent> {
    const TEST_TCP_DRAIN: u64 = 7;
    start_with_client(
        image,
        TEST_TCP_DRAIN,
        peer,
        None,
        moho_abi::socket::NO_PORT_GRANT,
    )
}

fn start_with_client(
    image: &'static [u8],
    cli_arg: u64,
    cli_arg1: u64,
    blob: Option<&'static [u8]>,
    listen_grant: u64,
) -> Result<(RendezvousId, Wiring), Absent> {
    let mut w = start_net_server(image, listen_grant)?;
    let cli = super::virtual_io_service::spawn_stack_client(
        image,
        cli_arg,
        cli_arg1,
        blob,
        w.stack,
        &mut w.held,
    );
    w.lease = crate::sched::ipc_receive(w.report)[0] as u32;
    Ok((cli, w))
}
