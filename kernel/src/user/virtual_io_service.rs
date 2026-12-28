use driver_process_contract::device_hand_off::{
    BlockDriverRole, DirectRole, NetworkServerBlock, NetworkServerRole, PortGrant,
};
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{
    INTERFACE_RIGHTS, Rights, interrupt_capability, notification_capability, rendezvous_capability,
    timer_capability, virtual_io_capability,
};
use crate::sched::RendezvousId;
use crate::user::holding::Holding;

/// Where the driver expects its DMA page. Must match `DIRECT_MEMORY_ACCESS_BASE_VIRTUAL_ADDRESS` in `components/src/block_driver_roles.rs`. The
/// driver holds no device registers: it drives the device through a `VirtualIo` capability, so it
/// cannot point the device outside this DMA region.
const DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0090_0000,
    ))
    .start()
    .get();

const ROLE_VIRTUAL_IO_BLK: u64 = BlockDriverRole::Read as u64;
/// The write-path roles (milestone 32 (a real filesystem) phase 1); must match `block_driver.rs`.
const ROLE_VIRTUAL_IO_BLK_WRITE: u64 = BlockDriverRole::Write as u64;
const ROLE_VIRTUAL_IO_BLK_WRITE_ABANDON: u64 = 31;
/// The virtio-net driver role (milestone 30 (the network stack as a confined component)); must
/// match `block_driver.rs`.
const ROLE_VIRTUAL_IO_NET: u64 = BlockDriverRole::NetworkRoundTrip as u64;

/// Start a driver role against a discovered transport, and return its report endpoint and the
/// driver thread, which owns the interrupt line until it leaves the thread table.
///
/// The shared body of [`start`] (mmio), [`start_pci`] (PCIe) and the writer starters; every bus and
/// every role gets the same world. `rid` is the PCIe requester id the IOMMU keys its tables on;
/// mmio devices have no IOMMU in front of them and pass `None`. `None` when the IOMMU refuses to
/// attach the device. See nifeos/record:notes/virtual-io.md.
fn wire(
    image: &'static [u8],
    transport: crate::virtual_io::Transport,
    intid: u32,
    role: u64,
    rid: Option<u32>,
) -> Option<(RendezvousId, crate::thread::ThreadId)> {
    // The driver builds requests from the DMA page's physical address, so it gets it in `arg1`.
    // Zeroed so stale RAM cannot look like a valid descriptor to the device.
    let dma = crate::memory::alloc_zeroed()
        .expect("no DMA frame for the virtio driver")
        .physical_address()
        .get();
    // First, so a refused device leaves nothing else behind.
    let Some(vid) =
        crate::virtual_io::register(transport, PhysicalMemoryAddress::new(dma), FRAME_BYTES, rid)
    else {
        let dma = PhysicalMemoryAddress::new(dma);
        crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
        return None;
    };

    let interrupt_ep = crate::sched::create_rendezvous();
    // A line that already has a driver is refused (step 1 of milestone 1065 (MSI replaces the
    // interrupt lines on aarch64 and riscv64)), and this driver is not started: it would wait on an
    // interrupt that goes to the other one.
    if !super::route_interrupt_or_report(intid, interrupt_ep, "virtio driver", rid) {
        crate::virtual_io::unregister(vid);
        let dma = PhysicalMemoryAddress::new(dma);
        crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
        return None;
    }
    crate::arch::interrupt_controller::enable(intid);

    let report = crate::sched::create_rendezvous();

    let driver = crate::sched::spawn(move || {
        // The driver's death gives the slot back (§16, amendment of 2026-10-27).
        crate::virtual_io::bind_to_current_thread(vid);
        run(
            image,
            Spawn {
                arg0: role,
                arg1: dma, // the DMA region's PHYSICAL address (still needed to build requests)
                arg2: 0,
                grants: &[
                    rendezvous_capability(report, Rights::WRITE), // slot 0: SEND the result
                    interrupt_capability(intid), // slot 1: WAIT / ACKNOWLEDGE the interrupt
                    virtual_io_capability(vid),  // slot 2: drive the device, confined
                ],
                maps: &[Mapping {
                    va: DMA_VA,
                    phys: dma,
                    flags: Flags::user_data(),
                }],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the virtio driver");
    // And the line, owned by the spawner (milestone 1065 step 1).
    super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "virtio driver");

    Some((report, driver))
}

/// Start the driver against the virtio-mmio disk. Returns the endpoint it will report its
/// result on, or `None` if there is no disk attached to enumerate.
pub fn start(image: &'static [u8]) -> Option<RendezvousId> {
    start_role(image, ROLE_VIRTUAL_IO_BLK).map(|(report, _)| report)
}

/// Start the same driver binary against the PCIe disk (§18 (the PCIe transport: one driver, two
/// buses)): enumeration by kernel/src/pci.rs, a message or INTx, as the machine routes it, and the
/// same confinement, backed by the IOMMU when the machine has one (§20 (IOMMU-backed DMA isolation)).
/// The driver cannot tell which bus it is on.
pub fn start_pci(image: &'static [u8]) -> Option<RendezvousId> {
    start_role_pci(image, BlockDriverRole::Read)
}

/// Start the write-path driver against the mmio disk: it writes a
/// pattern to the scratch block, reads it back, re-checks the filesystem around it, and
/// reports the read-back bytes.
pub fn start_writer(image: &'static [u8]) -> Option<RendezvousId> {
    start_role(image, ROLE_VIRTUAL_IO_BLK_WRITE).map(|(report, _)| report)
}

/// The same writer over the PCIe transport.
pub fn start_writer_pci(image: &'static [u8]) -> Option<RendezvousId> {
    start_role_pci(image, BlockDriverRole::Write)
}

/// Start the abandoning writer (the kill-mid-write case): it submits a validated write and
/// dies on purpose before collecting the completion. Reports 1 after the submit, so the test
/// knows the request genuinely left before the death. Returns the driver thread too: its line is
/// free again once that thread has left the thread table (milestone 1065 step 1), which is later
/// than the fault is counted, so a caller that starts the next driver waits for that.
pub fn start_write_abandoner(
    image: &'static [u8],
) -> Option<(RendezvousId, crate::thread::ThreadId)> {
    start_role(image, ROLE_VIRTUAL_IO_BLK_WRITE_ABANDON)
}

/// Start the virtio-net driver against the mmio NIC. It does a DHCP round trip over QEMU
/// user-mode networking and reports the offered address. `None` if no NIC is attached. The DMA
/// confinement polices both queues through the one `VirtualIo` capability.
#[cfg(not(target_arch = "aarch64"))]
pub fn start_net(image: &'static [u8]) -> Option<RendezvousId> {
    let dev = crate::virtual_io::find_net_device()?;
    wire(
        image,
        crate::virtual_io::Transport::Mmio {
            mmio_phys: dev.mmio_phys,
        },
        dev.intid,
        ROLE_VIRTUAL_IO_NET,
        None, // virtio-mmio has no IOMMU in front of it on either board
    )
    .map(|(report, _)| report)
}

/// The same net driver over the PCIe transport, behind the IOMMU (§20): the NIC is confined in
/// hardware to its DMA region and shadow page, `iommu_platform=on`, as the disk is.
///
/// It takes the grant the default gives it (`virtual_io_grant::choose`, milestone 1202 (direct
/// transports for the other four virtio drivers)): direct where the IOMMU confines the function,
/// mediated otherwise.
pub fn start_net_pci(image: &'static [u8]) -> Option<RendezvousId> {
    let d = crate::pci::find_net_device()?;
    if let Ok(window) = super::virtual_io_grant::choose(&d) {
        PCI_NETWORK_GRANT.store(2, core::sync::atomic::Ordering::Relaxed);
        return wire_direct(image, &d, &window, BlockDriverRole::NetworkRoundTrip);
    }
    PCI_NETWORK_GRANT.store(1, core::sync::atomic::Ordering::Relaxed);
    wire(
        image,
        crate::virtual_io::Transport::pci(&d),
        d.intid,
        ROLE_VIRTUAL_IO_NET,
        Some(d.rid),
    )
    .map(|(report, _)| report)
}

/// The heap budget the net server (smoltcp) draws from, in pages: the socket set, per-frame
/// transmit buffers and caches, plus the page tables for the heap and for clients' shared frames.
///
/// `net_stack::HEAP_MAXIMUM` caps the heap at 352 pages, sixteen full 65,535-byte TCP windows with a
/// quarter to spare, which leaves 32 for page tables and clients' frame mappings; if one number
/// moves, the other must. See nifeos/record:notes/net/memory-and-reclamation.md.
pub(super) const NET_SERVER_BUDGET_PAGES: u64 = 384;
/// smoltcp builds packets on the stack; one mapped stack page is not enough. Eight extra keeps
/// the poll loop clear (`allocator_exerciser` needed three for `alloc` collections; smoltcp asks more).
pub(super) const NET_SERVER_STACK_PAGES: u64 = 8;

/// Start the net server, the `net_stack` binary, which runs smoltcp over the confined NIC and does
/// DHCP; see [`wire_net_server`]. Returns the endpoint it reports its acquired address on and what
/// ends it, or `None` if no NIC is attached.
#[cfg(not(target_arch = "aarch64"))]
pub fn start_net_server(image: &'static [u8]) -> Option<(RendezvousId, Holding)> {
    let (report, _stack, holding) = wire_net_server_mmio(image, NO_PORTS)?;
    Some((report, holding))
}

/// The net server over the PCIe transport, behind the IOMMU (§20).
pub fn start_net_server_pci(image: &'static [u8]) -> Option<(RendezvousId, Holding)> {
    let (report, _stack, holding) = wire_net_server_pci(image, NO_PORTS)?;
    Some((report, holding))
}

/// The block of a net server that may open no port.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub const NO_PORTS: NetworkServerBlock = network_server_block(moho_abi::socket::NO_PORT_GRANT);

/// The block of a net server that may open the ports `grant` packs (`moho_abi::socket::listen_grant`,
/// `moho_abi::socket::udp_bind_grant`).
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub const fn network_server_block(grant: u64) -> NetworkServerBlock {
    NetworkServerBlock {
        ports: PortGrant::from_word(grant),
    }
}

/// [`wire_net_server`] for the mmio NIC. `None` when there is none.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-device-hand-off.
#[cfg(target_arch = "aarch64")]
fn wire_net_server_mmio(
    image: &'static [u8],
    block: NetworkServerBlock,
) -> Option<(RendezvousId, RendezvousId, Holding)> {
    // The runner has no virtio-mmio NIC (milestone 1203): the NIC the tests that were written
    // against it use is the PCIe one the host forwards a port into, the second on the bus.
    let d = crate::pci::find_net_device_n(1)?;
    let transport = crate::virtual_io::Transport::pci(&d);
    wire_net_server(image, transport, d.intid, Some(&d), block)
}

/// [`wire_net_server`] for the mmio NIC. `None` when there is none.
#[cfg(not(target_arch = "aarch64"))]
fn wire_net_server_mmio(
    image: &'static [u8],
    block: NetworkServerBlock,
) -> Option<(RendezvousId, RendezvousId, Holding)> {
    let dev = crate::virtual_io::find_net_device()?;
    let transport = crate::virtual_io::Transport::Mmio {
        mmio_phys: dev.mmio_phys,
    };
    wire_net_server(image, transport, dev.intid, None, block)
}

/// [`wire_net_server`] for the PCIe NIC. `None` when there is none. A function of its own so the
/// discovered device never shares a frame with a client's locals (script/stack-frame-check).
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-device-hand-off.
fn wire_net_server_pci(
    image: &'static [u8],
    block: NetworkServerBlock,
) -> Option<(RendezvousId, RendezvousId, Holding)> {
    let d = crate::pci::find_net_device()?;
    let transport = crate::virtual_io::Transport::pci(&d);
    wire_net_server(image, transport, d.intid, Some(&d), block)
}

/// [`wire`] for the net server: the same confined transport, interrupt, DMA page and report
/// endpoint, plus a heap budget, extra stack pages, a retransmit timer and a `Stack` endpoint (slot
/// 4) where clients' socket-contract requests arrive. A PCIe function (`pci`) the IOMMU confines is
/// granted direct ([`NetworkGrant`]), and `block` is its device handoff record's; on a
/// mediated grant its ports go in `arg2`.
///
/// Returns `(report endpoint, stack endpoint, what ends the service)`, or `None` when the IOMMU
/// refuses to attach the NIC. A caller with no client ignores the stack. See
/// nifeos/record:notes/net/memory-and-reclamation.md.
fn wire_net_server(
    image: &'static [u8],
    transport: crate::virtual_io::Transport,
    intid: u32,
    pci: Option<&crate::pci::PciVirtualIoDevice>,
    block: NetworkServerBlock,
) -> Option<(RendezvousId, RendezvousId, Holding)> {
    // First, so a refused NIC leaves nothing else behind.
    // Borrowed, because moving the grant out of its `Option` puts three copies in the frame.
    let grant = NetworkGrant::new(transport, pci, block);
    let grant = grant.as_ref()?;

    // The endpoints come out of a region of their own, or the service cannot be ended: `net_stack`
    // blocks in `receive_capability(STACK)` forever, a `Blocked` thread never reaches the `schedule()` that
    // spends an armed kill (§16 (object revocation)), and only reclaiming this region aborts the
    // waiter. Six pages: three endpoints, the timer and its notification, and one spare.
    let ep_region = crate::memory_region::create(6).expect("no endpoint region for net_stack");
    let interrupt_ep =
        crate::sched::create_rendezvous_from(ep_region).expect("no interrupt endpoint");
    // A line that already has a driver is refused (milestone 1065 step 1): no server is started,
    // and everything made so far goes back.
    if !super::route_interrupt_or_report(intid, interrupt_ep, "net server", pci.map(|d| d.rid)) {
        crate::memory_region::destroy(ep_region);
        grant.give_back();
        return None;
    }
    crate::arch::interrupt_controller::enable(intid);

    let report = crate::sched::create_rendezvous_from(ep_region).expect("no report endpoint");
    let stack = crate::sched::create_rendezvous_from(ep_region).expect("no stack endpoint");
    // The retransmit timer's notification is bound by the spawner, because a running thread holds
    // no capability to its own TCB (`nifeos/record:notes/timer.md`, "Binding a notification to yourself").
    let wake = crate::sched::create_notification_from(ep_region).expect("no notification");
    let retransmit = crate::sched::create_timer_from(ep_region).expect("no retransmit timer");
    let budget =
        crate::memory_region::create(NET_SERVER_BUDGET_PAGES).expect("no untyped for net_stack");
    // The extra stack pages get a region of their own, freed only after the server is dead: a
    // `Spawn::maps` page is not a recorded mapping, so revocation cannot pull it, and freeing a
    // running thread's stack is a use-after-free. See `Holding::region_after_death`.
    let stack_region = crate::memory_region::create(NET_SERVER_STACK_PAGES)
        .expect("no stack region for net_stack");

    let endpoints = NetworkServerEndpoints {
        report,
        stack,
        wake,
        retransmit,
        budget,
        stack_region,
    };
    let tid = spawn_net_server(image, grant, intid, endpoints);
    // And the line, owned by the spawner (milestone 1065 step 1).
    super::own_interrupt_line_or_report(intid, interrupt_ep, tid, "net server");
    // Bound after the spawn: a signal that lands before the bind is counted in the word, and the
    // bind (or the server's next receive) delivers it.
    crate::sched::notification_bind(wake, tid).expect("bind the retransmit notification");

    let mut held = Holding::new();
    held.add_thread(tid);
    held.add_region(ep_region);
    held.add_region_after_death(budget);
    held.add_region_after_death(stack_region);
    Some((report, stack, held))
}

/// What [`wire_net_server`] made for the server's slots.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-device-hand-off.
#[derive(Clone, Copy)]
struct NetworkServerEndpoints {
    report: RendezvousId,
    stack: RendezvousId,
    wake: crate::sched::NotificationId,
    retransmit: crate::sched::TimerId,
    budget: u64,
    stack_region: u64,
}

/// Spawn the net server on `grant`. A function of its own so the maps it lays out never share a
/// frame with the grant they are copied from (script/stack-frame-check).
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-device-hand-off.
fn spawn_net_server(
    image: &'static [u8],
    grant: &NetworkGrant,
    intid: u32,
    endpoints: NetworkServerEndpoints,
) -> crate::thread::ThreadId {
    use crate::capability_object::memory_region_capability;

    let NetworkServerEndpoints {
        report,
        stack,
        wake,
        retransmit,
        budget,
        stack_region,
    } = endpoints;
    let mut maps = [Mapping {
        va: 0,
        phys: 0,
        flags: Flags::user_data(),
    }; NETWORK_SERVER_MAPS];
    let granted = grant.maps();
    maps[..granted.len()].copy_from_slice(granted);
    for k in 0..NET_SERVER_STACK_PAGES as usize {
        let phys =
            crate::memory_region::retype_page(stack_region).expect("no frame for the net stack");
        maps[granted.len() + k] = Mapping {
            va: USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES,
            phys: phys.get(),
            flags: Flags::user_data(),
        };
    }
    let map_count = granted.len() + NET_SERVER_STACK_PAGES as usize;
    // The closure carries copies, not the grant, whose direct form outgrows a spawn closure.
    let (words, vid) = (grant.words(), grant.mediated());
    let mut windows = [startup_page_contract::Window {
        kind: startup_page_contract::WindowKind(0),
        virtual_address: 0,
        pages: 1,
    }; 3];
    let window_count = grant.windows().len();
    windows[..window_count].copy_from_slice(grant.windows());

    crate::sched::spawn(move || {
        // The driver's death gives a mediated slot back (§16, amendment of 2026-10-27).
        if let Some(vid) = vid {
            crate::virtual_io::bind_to_current_thread(vid);
        }
        // Slot 2 on a direct grant is a stand-in that keeps the server's slots where its contract
        // puts them.
        let transport = vid.map_or(rendezvous_capability(report, Rights::WRITE), |vid| {
            virtual_io_capability(vid)
        });
        run_with_own_space(
            image,
            Spawn {
                arg0: words[0],
                arg1: words[1],
                arg2: words[2],
                grants: &[
                    rendezvous_capability(report, Rights::WRITE), // slot 0: report the acquired address
                    interrupt_capability(intid), // slot 1: WAIT / ACKNOWLEDGE the interrupt
                    transport,                   // slot 2: the confined transport
                    memory_region_capability(budget), // slot 3: the heap's budget
                    rendezvous_capability(stack, Rights::READ), // slot 4: serve clients' requests
                    notification_capability(wake, INTERFACE_RIGHTS), // slot 5: bound; arm it, poll it
                    timer_capability(retransmit, Rights::WRITE), // slot 6: smoltcp's next deadline
                    // slot 7: what each socket is minted from (§255 (each socket is its own
                    // capability)); slot 8, its own address space, `run_with_own_space` adds.
                    rendezvous_capability(stack, Rights::WRITE.union(Rights::GRANT)),
                ],
                maps: &maps[..map_count],
                windows: &windows[..window_count],
            },
            moho_abi::socket::stack_slots::OWN_ADDRESS_SPACE_SLOT,
        )
    })
    .expect("could not spawn the net server")
}

/// Which grant the PCIe NIC's last driver or server was given: 0 before any, 1 mediated, 2 direct.
static PCI_NETWORK_GRANT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// **Whether the PCIe NIC's last driver or server was granted direct**, or `None` before any
/// started. The network tests ask it to hold a confining runner to the default (milestone 1202).
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
pub fn pci_network_was_granted_direct() -> Option<bool> {
    match PCI_NETWORK_GRANT.load(core::sync::atomic::Ordering::Relaxed) {
        0 => None,
        grant => Some(grant == 2),
    }
}

/// The most pages a net server is mapped beyond its image: a direct grant's, then its stack's.
const NETWORK_SERVER_MAPS: usize = driver_process_contract::virtual_io::MAXIMUM_REGISTER_PAGES
    + 1 // its one DMA page
    + 1 // the device handoff record
    + NET_SERVER_STACK_PAGES as usize;

/// **How the net server reaches its NIC**: through a `VirtualIo` capability the kernel mediates,
/// or, on a PCIe function the IOMMU confines, a direct grant (milestone 1202) whose device handoff
/// record carries the port grant.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
// `Direct` is several hundred bytes (its register and region mappings) and `Mediated` is 48. Boxing
// it would buy nothing: one lives on the starter's stack for the length of one spawn, and the
// spawn closure copies out only the words, windows and maps it needs.
#[allow(clippy::large_enum_variant)]
enum NetworkGrant {
    /// The registered transport and its one DMA page.
    Mediated {
        vid: u64,
        dma: u64,
        maps: [Mapping; 1],
        listen_grant: u64,
    },
    /// The carved grant.
    Direct(super::virtual_io_grant::Direct),
}

impl NetworkGrant {
    /// Grant `transport` direct when `pci` names a function [`super::virtual_io_grant::choose`]
    /// grants direct, mediated otherwise. `None` when the IOMMU refuses the function or no frame is
    /// free.
    fn new(
        transport: crate::virtual_io::Transport,
        pci: Option<&crate::pci::PciVirtualIoDevice>,
        block: NetworkServerBlock,
    ) -> Option<NetworkGrant> {
        if pci.is_some() {
            PCI_NETWORK_GRANT.store(1, core::sync::atomic::Ordering::Relaxed);
        }
        if let Some(d) = pci
            && let Ok(window) = super::virtual_io_grant::choose(d)
        {
            PCI_NETWORK_GRANT.store(2, core::sync::atomic::Ordering::Relaxed);
            let role = NetworkServerRole::Serve(block);
            return super::virtual_io_grant::carve(d, &window, role, 1).map(NetworkGrant::Direct);
        }
        // Zeroed so stale RAM cannot look like a valid descriptor to the device before the driver
        // writes the real ones.
        let dma = crate::memory::alloc_zeroed()
            .expect("no DMA frame for the net server")
            .physical_address()
            .get();
        let Some(vid) = crate::virtual_io::register(
            transport,
            PhysicalMemoryAddress::new(dma),
            FRAME_BYTES,
            pci.map(|d| d.rid),
        ) else {
            let dma = PhysicalMemoryAddress::new(dma);
            crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
            return None;
        };
        let maps = [Mapping {
            va: DMA_VA,
            phys: dma,
            flags: Flags::user_data(),
        }];
        Some(NetworkGrant::Mediated {
            vid,
            dma,
            maps,
            listen_grant: block.ports.word(),
        })
    }

    /// Undo [`Self::new`] for a server that never starts. A carved region stays the function's, as
    /// it does across grants.
    fn give_back(&self) {
        if let NetworkGrant::Mediated { vid, dma, .. } = self {
            crate::virtual_io::unregister(*vid);
            let page = PhysicalMemoryAddress::new(*dma);
            crate::memory::free(page_frames::PageFrame::from_physical_address(page));
        }
    }

    /// The registered transport's id on a mediated grant.
    fn mediated(&self) -> Option<u64> {
        match self {
            NetworkGrant::Mediated { vid, .. } => Some(*vid),
            NetworkGrant::Direct(_) => None,
        }
    }

    /// The three spawn words: no role selector (`net_stack` is its own binary), the DMA page and
    /// the port grant on a mediated grant; zeros on a direct one, whose device
    /// handoff record says the rest.
    fn words(&self) -> [u64; 3] {
        match self {
            NetworkGrant::Mediated {
                dma, listen_grant, ..
            } => [0, *dma, *listen_grant],
            NetworkGrant::Direct(_) => [0; 3],
        }
    }

    /// The grant's pages: the DMA page, or the direct grant's register, DMA and record pages.
    fn maps(&self) -> &[Mapping] {
        match self {
            NetworkGrant::Mediated { maps, .. } => maps,
            NetworkGrant::Direct(direct) => direct.maps(),
        }
    }

    /// The startup page's windows: none on a mediated grant.
    fn windows(&self) -> &[startup_page_contract::Window] {
        match self {
            NetworkGrant::Mediated { .. } => &[],
            NetworkGrant::Direct(direct) => &direct.windows,
        }
    }
}

/// The client's budget, in pages: it mints one shared frame and pays for that frame's own page
/// table plus its mapping; small and fixed.
const NET_CLIENT_BUDGET_PAGES: u64 = 16;

/// A stack client's stack, in pages. Six is margin, not a measurement of `socket_test_client`;
/// lowering it wants a stack-depth reading of that client.
const NET_CLIENT_STACK_PAGES: u64 = 6;

/// The most pages of read-only blob a stack client can be handed (see
/// `NET_CLIENT_CATALOG_VA`). One catalog line is about 93 bytes with its `sha256:` label, so one
/// page is some forty packages.
const NET_CLIENT_BLOB_PAGES: u64 = 1;

/// Spawn the net server and a client of its socket contract, both from the `net_stack` binary
/// `image`: the server at entry role 0, the client at role `cli_arg` (UDP DNS or TCP echo). One
/// binary keeps the initial ramdisk under its 15-file directory limit.
///
/// They share a `Stack` endpoint, the server holding `READ` and the client `WRITE`. `pci` picks the
/// transport. `block` holds the port range a `LISTEN` may bind
/// ([`network_server_block`]), or is [`NO_PORTS`]; the spawner decides
/// it, not the client. Returns the client's report endpoint and what ends the service, or `None` if
/// no NIC is attached. See nifeos/record:notes/net.md.
pub fn start_net_stack(
    image: &'static [u8],
    cli_arg: u64,
    pci: bool,
    block: NetworkServerBlock,
) -> Option<(RendezvousId, Holding)> {
    start_net_stack_with(image, cli_arg, 0, None, pci, block)
}

/// Where a stack client finds a read-only blob its spawner handed it, when there is one. Must match
/// `components/src/socket_test_client.rs`'s `CATALOG_VA`. The one blob is the image's package
/// catalog (`package_archive::CATALOG`), handed over as the progenitor's `ChildEndowment::blobs`
/// does for `login`.
const NET_CLIENT_CATALOG_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00C0_0000,
    ))
    .start()
    .get();

/// Spawn the net server and a client that fetches a package over plain HTTP from the runners'
/// package peer, checks it against `catalog` (mapped into the client read-only), then fetches the
/// peer's tampered copy and must refuse it. `cli_arg` is the client's selector and `arg1` the
/// catalog's length; the two verdicts come back as the report's first two words.
pub fn start_package_fetch(
    image: &'static [u8],
    cli_arg: u64,
    arg1: u64,
    catalog: &'static [u8],
) -> Option<(RendezvousId, Holding)> {
    start_net_stack_with(image, cli_arg, arg1, Some(catalog), false, NO_PORTS)
}

fn start_net_stack_with(
    image: &'static [u8],
    cli_arg: u64,
    cli_arg1: u64,
    blob: Option<&'static [u8]>,
    pci: bool,
    block: NetworkServerBlock,
) -> Option<(RendezvousId, Holding)> {
    let wired = if pci {
        wire_net_server_pci(image, block)
    } else {
        wire_net_server_mmio(image, block)
    };
    let (net_stack_report, stack, mut held) = wired?;
    let cli_report = spawn_stack_client(image, cli_arg, cli_arg1, blob, stack, &mut held);

    // net_stack reports its DHCP lease with a blocking `send`; until it is received, net_stack
    // cannot reach its serve loop and the client's first request waits.
    crate::sched::ipc_receive(net_stack_report);

    Some((cli_report, held))
}

/// Spawn one client of a `Stack` endpoint and return its report endpoint.
///
/// The client holds WRITE on `stack`, its own untyped, a report endpoint and
/// [`NET_CLIENT_STACK_PAGES`] extra stack pages, and no heap; `blob`, if any, is mapped read-only at
/// [`NET_CLIENT_CATALOG_VA`]. `arg0` and `arg1` mean whatever the client's `_start` says. Its
/// thread and regions are added to `held`, so one `release` ends the whole service.
pub(super) fn spawn_stack_client(
    image: &'static [u8],
    arg0: u64,
    arg1: u64,
    blob: Option<&'static [u8]>,
    stack: RendezvousId,
    held: &mut Holding,
) -> RendezvousId {
    use crate::capability_object::memory_region_lending_capability;

    // The report endpoint's region may go while the client exists (that is the wake); the stack
    // region may not.
    let cli_eps = crate::memory_region::create(2).expect("no endpoint region for the net client");
    let cli_report =
        crate::sched::create_rendezvous_from(cli_eps).expect("no client report endpoint");
    let cli_budget = crate::memory_region::create(NET_CLIENT_BUDGET_PAGES)
        .expect("no untyped for the net client");
    // The blob's pages ride in the stack region: the same lifetime (they may not go while the
    // client exists) and one fewer region to account for.
    let blob_pages = blob.map_or(0, |b| (b.len() as u64).div_ceil(FRAME_BYTES));
    assert!(
        blob_pages <= NET_CLIENT_BLOB_PAGES,
        "a {}-byte blob is more than a stack client's {NET_CLIENT_BLOB_PAGES} blob pages",
        blob.map_or(0, <[u8]>::len)
    );
    let cli_stack_region = crate::memory_region::create(NET_CLIENT_STACK_PAGES + blob_pages)
        .expect("no stack region for the net client");
    let mut maps = [Mapping {
        va: 0,
        phys: 0,
        flags: Flags::user_data(),
    }; (NET_CLIENT_STACK_PAGES + NET_CLIENT_BLOB_PAGES) as usize];
    for (k, m) in maps
        .iter_mut()
        .take(NET_CLIENT_STACK_PAGES as usize)
        .enumerate()
    {
        let phys = crate::memory_region::retype_page(cli_stack_region)
            .expect("no frame for the net client");
        m.va = USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES;
        m.phys = phys.get();
    }
    let mut n_maps = NET_CLIENT_STACK_PAGES as usize;
    if let Some(bytes) = blob {
        for (k, chunk) in bytes.chunks(FRAME_BYTES as usize).enumerate() {
            let phys = crate::memory_region::retype_page(cli_stack_region)
                .expect("no frame for the net client's blob");
            // SAFETY: the page was just retyped (exclusively ours, zeroed, direct-mapped), and
            // `chunk` is at most one page.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    chunk.as_ptr(),
                    crate::arch::mmu::phys_to_virt(phys).get() as *mut u8,
                    chunk.len(),
                );
            }
            maps[n_maps] = Mapping {
                va: NET_CLIENT_CATALOG_VA + k as u64 * FRAME_BYTES,
                phys: phys.get(),
                flags: Flags::user_read_only_data(),
            };
            n_maps += 1;
        }
    }

    let tid = crate::sched::spawn(move || {
        let grants = [
            rendezvous_capability(cli_report, Rights::WRITE), // slot 0: report the verdict
            // slot 1: the stack endpoint, WRITE to send requests and to delegate the
            // shared frame onto it (the frame it mints already carries GRANT).
            rendezvous_capability(stack, Rights::WRITE),
            memory_region_lending_capability(cli_budget), // slot 2: mint and map the shared frame
        ];
        run(
            image,
            Spawn {
                arg0,
                arg1,
                arg2: 0,
                grants: &grants,
                maps: &maps[..n_maps],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the net client");
    held.add_thread(tid);
    held.add_region(cli_eps);
    held.add_region_after_death(cli_budget);
    held.add_region_after_death(cli_stack_region);
    cli_report
}

/// The networked std client's heap budget and extra stack, both larger than the hand-written
/// client's: it is a full std program (formatting, `Vec`, `String`), so it needs the same
/// generous heap and stack the `std_exerciser` demo does.
const STD_NET_HEAP_PAGES: u64 = 256;
const STD_NET_STACK_PAGES: u64 = 32;

/// Spawn the net server (`net_stack_image`) and a `std::net` client (`std_image`), over mmio.
///
/// The client gets the std slots (heap untyped at 0, stdout at 1) plus the `Stack` endpoint's
/// `WRITE` at 2 and a budget for per-socket shared frames at 3; without 2 and 3 the same binary runs
/// its offline transcript. `block` decides whether `std::net::TcpListener::bind` may succeed:
/// `moho_abi::socket::NO_PORT_GRANT` answers `PermissionDenied` for every port.
///
/// Returns the program's stdout endpoint, its thread (so a test can tell a dead program from a busy
/// one) and what ends the service, or `None` if no NIC is attached or the IOMMU refuses it. See
/// nifeos/record:notes/net.md.
pub fn start_net_std(
    net_stack_image: &'static [u8],
    std_image: &'static [u8],
    block: NetworkServerBlock,
) -> Option<(RendezvousId, crate::thread::ThreadId, Holding)> {
    let (net_stack_report, stack, mut held) = wire_net_server_mmio(net_stack_image, block)?;
    let (report, tid) = spawn_std_net_client(std_image, stack, &mut held);

    // net_stack's DHCP report is a blocking `send`; until it is received, it cannot serve.
    crate::sched::ipc_receive(net_stack_report);
    Some((report, tid, held))
}

/// Spawn [`start_net_std`]'s `std::net` client against `stack`, and return its stdout endpoint and
/// thread. Its thread and regions are added to `held`.
///
/// A function of its own, as [`spawn_stack_client`] is, so the client's locals and the server's
/// [`Holding`] never share one frame (script/stack-frame-check).
///
/// Name: provisional.
fn spawn_std_net_client(
    std_image: &'static [u8],
    stack: RendezvousId,
    held: &mut Holding,
) -> (RendezvousId, crate::thread::ThreadId) {
    use crate::capability_object::{memory_region_capability, memory_region_lending_capability};

    let std_eps =
        crate::memory_region::create(2).expect("no endpoint region for the std net client");
    let report = crate::sched::create_rendezvous_from(std_eps).expect("no std net report endpoint");
    let heap =
        crate::memory_region::create(STD_NET_HEAP_PAGES).expect("no untyped for the std net heap");
    let frames = crate::memory_region::create(NET_CLIENT_BUDGET_PAGES)
        .expect("no untyped for the std net frames");
    let std_stack_region = crate::memory_region::create(STD_NET_STACK_PAGES)
        .expect("no stack region for the std net client");

    let mut stackmaps = [Mapping {
        va: 0,
        phys: 0,
        flags: Flags::user_data(),
    }; STD_NET_STACK_PAGES as usize];
    for (k, m) in stackmaps.iter_mut().enumerate() {
        let phys = crate::memory_region::retype_page(std_stack_region)
            .expect("no frame for the std net stack");
        m.va = USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES;
        m.phys = phys.get();
    }

    let tid = crate::sched::spawn(move || {
        run(
            std_image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    memory_region_capability(heap), // slot 0: the heap's budget
                    rendezvous_capability(report, Rights::WRITE), // slot 1: stdout/stderr
                    rendezvous_capability(stack, Rights::WRITE), // slot 2: the Stack endpoint
                    memory_region_lending_capability(frames), // slot 3: mint per-socket shared frames
                ],
                maps: &stackmaps,
                windows: &[],
            },
        )
    })
    .expect("could not spawn the networked std program");

    held.add_thread(tid);
    held.add_region(std_eps);
    held.add_region_after_death(heap);
    held.add_region_after_death(frames);
    held.add_region_after_death(std_stack_region);
    (report, tid)
}

/// [`wire`] against the enumerated PCIe disk, at `role`, on the mediated transport: the `VirtualIo`
/// capability the driver holds is the shadow-ring validator in front of a function the SMMU confines
/// as well. Where the runner has no virtio-mmio disk (milestone 1203 (the aarch64 and riscv64
/// runners move virtio to PCI behind their IOMMU)) the mediated transport's tests drive it here.
#[cfg(target_arch = "aarch64")]
fn start_role(image: &'static [u8], role: u64) -> Option<(RendezvousId, crate::thread::ThreadId)> {
    let d = crate::pci::find_block_device()?;
    wire(
        image,
        crate::virtual_io::Transport::pci(&d),
        d.intid,
        role,
        Some(d.rid),
    )
}

/// [`wire`] against the enumerated mmio disk, at `role`.
#[cfg(not(target_arch = "aarch64"))]
fn start_role(image: &'static [u8], role: u64) -> Option<(RendezvousId, crate::thread::ThreadId)> {
    let dev = crate::virtual_io::find_block_device()?;
    wire(
        image,
        crate::virtual_io::Transport::Mmio {
            mmio_phys: dev.mmio_phys,
        },
        dev.intid,
        role,
        None, // virtio-mmio has no IOMMU in front of it on either board
    )
}

/// Which grant [`start_role_pci`] last gave the PCIe disk: 0 before any, 1 mediated, 2 direct.
static PCI_DISK_GRANT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// Start a driver role against the enumerated PCIe disk, with the grant the default gives it
/// (`virtual_io_grant::choose`): direct where the IOMMU confines the function, mediated otherwise.
fn start_role_pci(image: &'static [u8], role: BlockDriverRole) -> Option<RendezvousId> {
    let d = crate::pci::find_block_device()?;
    let (grant, report) = match super::virtual_io_grant::choose(&d) {
        Ok(window) => (2, wire_direct(image, &d, &window, role)?),
        Err(_) => (1, wire_mediated_pci(image, &d, role)?),
    };
    PCI_DISK_GRANT.store(grant, core::sync::atomic::Ordering::Relaxed);
    PCI_DISK_INTERRUPT.store(d.intid, core::sync::atomic::Ordering::Relaxed);
    Some(report)
}

/// The interrupt number of the PCIe disk's last driver; 0 before any.
static PCI_DISK_INTERRUPT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// **The interrupt number the PCIe disk's last driver was routed**, or `None` before any started.
/// For system tests, as [`pci_disk_was_granted_direct`] is.
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
pub fn pci_disk_interrupt() -> Option<u32> {
    match PCI_DISK_INTERRUPT.load(core::sync::atomic::Ordering::Relaxed) {
        0 => None,
        intid => Some(intid),
    }
}

/// **Whether the PCIe disk's last driver was granted direct**, or `None` before any started. The
/// system tests ask it, after a read, to hold a confining runner to the default without bringing
/// the function up again (each bring-up arms an interrupt the suite never hands back).
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-transport.
pub fn pci_disk_was_granted_direct() -> Option<bool> {
    match PCI_DISK_GRANT.load(core::sync::atomic::Ordering::Relaxed) {
        0 => None,
        grant => Some(grant == 2),
    }
}

/// [`wire`] against a PCIe function, mediated. `None` when the IOMMU refuses the function.
fn wire_mediated_pci(
    image: &'static [u8],
    d: &crate::pci::PciVirtualIoDevice,
    role: BlockDriverRole,
) -> Option<RendezvousId> {
    wire(
        image,
        crate::virtual_io::Transport::pci(d),
        d.intid,
        u64::from(role.number()),
        Some(d.rid), // the PCIe requester id, the IOMMU keys its tables on it
    )
    .map(|(report, _)| report)
}

/// **Start a driver role on a direct grant** of `d`: its structure pages and a one-page DMA region
/// the IOMMU confines, an interrupt and a report endpoint, and no `VirtualIo` capability. The same
/// role numbers and slots 0 and 1 as [`wire`], so the driver binary runs either grant. `None` when
/// [`super::virtual_io_grant::carve`] finds no frame or the IOMMU refuses the function.
fn wire_direct(
    image: &'static [u8],
    d: &crate::pci::PciVirtualIoDevice,
    window: &driver_process_contract::virtual_io::RegisterWindow,
    role: BlockDriverRole,
) -> Option<RendezvousId> {
    let direct = super::virtual_io_grant::carve(d, window, role, 1)?;
    let interrupt_ep = crate::sched::create_rendezvous();
    // A line that already has a driver is refused (milestone 1065 step 1). The carved region stays
    // the function's, as it does across grants.
    if !super::route_interrupt_or_report(d.intid, interrupt_ep, "direct virtio driver", Some(d.rid))
    {
        return None;
    }
    crate::arch::interrupt_controller::enable(d.intid);
    let report = crate::sched::create_rendezvous();
    let intid = d.intid;
    let driver = crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(report, Rights::WRITE), // slot 0: SEND the result
                    interrupt_capability(intid), // slot 1: WAIT / ACK the interrupt
                ],
                maps: direct.maps(),
                windows: &direct.windows,
            },
        )
    })
    .expect("could not spawn the direct virtio driver");
    // The driver's death gives the line back (milestone 1065 step 1).
    super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "direct virtio driver");
    Some(report)
}

const ROLE_VIRTUAL_IO_ATTACK: u64 = 8;

/// Spawn a MALICIOUS driver that tries to DMA over kernel memory, for the security test. It
/// holds a real `VirtualIo` capability and its own DMA region, and points a descriptor at the
/// kernel image. Returns the endpoint on which it reports whether the kernel refused it.
pub fn start_attacker(image: &'static [u8]) -> Option<RendezvousId> {
    // On the PCIe disk, on the mediated transport, where the runner has no mmio one (milestone 1203
    // (the aarch64 and riscv64 runners move virtio to PCI behind their IOMMU)).
    #[cfg(target_arch = "aarch64")]
    {
        let d = crate::pci::find_block_device()?;
        spawn_attacker_on(
            image,
            ROLE_VIRTUAL_IO_ATTACK,
            crate::virtual_io::Transport::pci(&d),
            d.intid,
            Some(d.rid),
        )
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let dev = crate::virtual_io::find_block_device()?;
        let dma = crate::memory::alloc_zeroed()
            .expect("no DMA frame")
            .physical_address()
            .get();
        let vid = crate::virtual_io::register(
            crate::virtual_io::Transport::Mmio {
                mmio_phys: dev.mmio_phys,
            },
            PhysicalMemoryAddress::new(dma),
            FRAME_BYTES,
            None,
        )?;
        let report = crate::sched::create_rendezvous();

        crate::sched::spawn(move || {
            // The driver's death gives the slot back (§16, amendment of 2026-10-27).
            crate::virtual_io::bind_to_current_thread(vid);
            run(
                image,
                Spawn {
                    arg0: ROLE_VIRTUAL_IO_ATTACK,
                    arg1: dma,
                    arg2: 0,
                    grants: &[
                        rendezvous_capability(report, Rights::WRITE),
                        interrupt_capability(dev.intid), // slot 1 (unused by the attacker)
                        virtual_io_capability(vid),      // slot 2
                    ],
                    maps: &[Mapping {
                        va: DMA_VA,
                        phys: dma,
                        flags: Flags::user_data(),
                    }],
                    windows: &[],
                },
            )
        })
        .expect("could not spawn the virtio attacker");

        Some(report)
    }
}

/// **Spawn a driver that tries to escape a direct grant** of the PCIe disk: it rings a descriptor
/// aimed just below its DMA region, which no kernel walks first, so the IOMMU is all that stands
/// in the way. With `declining`, it first declines `VIRTIO_F_ACCESS_PLATFORM`. Returns the report
/// endpoint, the disk's requester id, which the IOMMU's fault names, and its interrupt line, which
/// stays held until the driver has left; or `None` when there is no PCIe disk, the line already
/// has a driver, or the default would grant the disk mediated ([`super::virtual_io_grant::choose`]).
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1062-direct-notify-measurement.
pub fn start_attacker_direct(
    image: &'static [u8],
    declining: bool,
) -> Option<(RendezvousId, u32, u32)> {
    let d = crate::pci::find_block_device()?;
    let window = super::virtual_io_grant::choose(&d).ok()?;
    // On VT-d a disk nothing registered refaults default-deny on every retry, and with one fault
    // recording register its records can crowd out the attacker's one fault: reset the others,
    // then drain what they left, before the attacker exists.
    #[cfg(target_arch = "x86_64")]
    crate::virtual_io::quiesce_block_devices_except(d.rid);
    while crate::iommu::take_fault().is_some() {}
    let role = if declining {
        BlockDriverRole::AttackDeclining
    } else {
        BlockDriverRole::Attack
    };
    Some((wire_direct(image, &d, &window, role)?, d.rid, d.intid))
}

/// **Spawn a direct driver that aims the PCIe disk's DMA at the interrupt message window**, one
/// remappable-format message for every remapping handle (milestone 1068 (the kernel turns
/// interrupt remapping on where an IOMMU offers it) step 5, on x86_64). The other disks are
/// quiesced first, as for [`start_attacker_direct`], so no other disk raises a message while it
/// runs. With `aimed_at_window` false it spawns the role's control, which writes no message.
/// Returns the report endpoint, the disk's requester id and its interrupt line, which stays held
/// until the driver has left; or `None` when there is no PCIe disk, the line already has a
/// driver, or the default would grant the disk mediated.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/1068-x86-64-message-window-by-dma.
#[cfg(target_arch = "x86_64")]
pub fn start_message_window_attacker_direct(
    image: &'static [u8],
    aimed_at_window: bool,
) -> Option<(RendezvousId, u32, u32)> {
    let d = crate::pci::find_block_device()?;
    let window = super::virtual_io_grant::choose(&d).ok()?;
    crate::virtual_io::quiesce_block_devices_except(d.rid);
    while crate::iommu::take_fault().is_some() {}
    Some((
        wire_direct(
            image,
            &d,
            &window,
            if aimed_at_window {
                BlockDriverRole::AimMessageWindow
            } else {
                BlockDriverRole::AimMessageWindowControl
            },
        )?,
        d.rid,
        d.intid,
    ))
}

/// **Start the doorbell bench on the PCIe disk**, granted direct when `direct` is set and mediated
/// otherwise, whatever the default would choose. `None` when there is no PCIe disk, when a direct
/// grant is asked of a function the default would not grant direct, when the IOMMU refuses the
/// function, or when the disk's interrupt line already has a driver. Returns the report endpoint
/// and that line, which the driver holds until it has left.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1062-direct-notify-measurement.
#[cfg(feature = "virtual_io_doorbell")]
pub fn start_doorbell_bench(image: &'static [u8], direct: bool) -> Option<(RendezvousId, u32)> {
    let d = crate::pci::find_block_device()?;
    let report = if direct {
        let window = super::virtual_io_grant::choose(&d).ok()?;
        wire_direct(image, &d, &window, BlockDriverRole::DoorbellBench)
    } else {
        wire_mediated_pci(image, &d, BlockDriverRole::DoorbellBench)
    }?;
    Some((report, d.intid))
}

const ROLE_VIRTUAL_IO_ATTACK_INDIRECT: u64 = 13;

/// Spawn a malicious driver that tries the indirect-descriptor escape: it negotiates
/// `INDIRECT_DESC` and submits one descriptor flagged indirect whose inner table aims the
/// device at the kernel image. Same wiring as [`start_attacker`], different role. The kernel
/// strips the feature and refuses the flag, so the attacker reports `1` (refused). Returns the
/// report endpoint.
pub fn start_attacker_indirect(image: &'static [u8]) -> Option<RendezvousId> {
    // On the PCIe disk, on the mediated transport, where the runner has no mmio one (milestone 1203
    // (the aarch64 and riscv64 runners move virtio to PCI behind their IOMMU)).
    #[cfg(target_arch = "aarch64")]
    {
        let d = crate::pci::find_block_device()?;
        spawn_attacker_on(
            image,
            ROLE_VIRTUAL_IO_ATTACK_INDIRECT,
            crate::virtual_io::Transport::pci(&d),
            d.intid,
            Some(d.rid),
        )
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let dev = crate::virtual_io::find_block_device()?;
        let dma = crate::memory::alloc_zeroed()
            .expect("no DMA frame")
            .physical_address()
            .get();
        let vid = crate::virtual_io::register(
            crate::virtual_io::Transport::Mmio {
                mmio_phys: dev.mmio_phys,
            },
            PhysicalMemoryAddress::new(dma),
            FRAME_BYTES,
            None,
        )?;
        let report = crate::sched::create_rendezvous();

        crate::sched::spawn(move || {
            // The driver's death gives the slot back (§16, amendment of 2026-10-27).
            crate::virtual_io::bind_to_current_thread(vid);
            run(
                image,
                Spawn {
                    arg0: ROLE_VIRTUAL_IO_ATTACK_INDIRECT,
                    arg1: dma,
                    arg2: 0,
                    grants: &[
                        rendezvous_capability(report, Rights::WRITE),
                        interrupt_capability(dev.intid), // slot 1 (unused; keeps virtio at slot 2)
                        virtual_io_capability(vid),      // slot 2
                    ],
                    maps: &[Mapping {
                        va: DMA_VA,
                        phys: dma,
                        flags: Flags::user_data(),
                    }],
                    windows: &[],
                },
            )
        })
        .expect("could not spawn the indirect virtio attacker");

        Some(report)
    }
}

/// A driver that attacks the transport it holds, on `transport`: [`start_attacker`]'s body for a
/// function whose requester id the IOMMU keys on.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[cfg(target_arch = "aarch64")]
fn spawn_attacker_on(
    image: &'static [u8],
    role: u64,
    transport: crate::virtual_io::Transport,
    intid: u32,
    rid: Option<u32>,
) -> Option<RendezvousId> {
    let dma = crate::memory::alloc_zeroed()
        .expect("no DMA frame")
        .physical_address()
        .get();
    let Some(vid) =
        crate::virtual_io::register(transport, PhysicalMemoryAddress::new(dma), FRAME_BYTES, rid)
    else {
        let dma = PhysicalMemoryAddress::new(dma);
        crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
        return None;
    };
    let report = crate::sched::create_rendezvous();
    crate::sched::spawn(move || {
        // The driver's death gives the slot back (§16, amendment of 2026-10-27).
        crate::virtual_io::bind_to_current_thread(vid);
        run(
            image,
            Spawn {
                arg0: role,
                arg1: dma,
                arg2: 0,
                grants: &[
                    rendezvous_capability(report, Rights::WRITE),
                    interrupt_capability(intid), // slot 1 (unused by the attacker)
                    virtual_io_capability(vid),  // slot 2
                ],
                maps: &[Mapping {
                    va: DMA_VA,
                    phys: dma,
                    flags: Flags::user_data(),
                }],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the virtio attacker");
    Some(report)
}
