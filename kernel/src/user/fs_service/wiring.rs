//! Wiring the service: the block server and the FS server, spawned once per boot and
//! remembered, and the readiness sentinels a caller drains before either is running.
//!
//! See nifeos/record:notes/fs-server/kernel-wiring.md.
//!
//! Name: provisional (lane `maintainer/last-three-over-2000`, 2026-10-12 UTC), for the module and
//! the file.

use driver_process_contract::device_hand_off::BlockDriverRole;

use super::*;
use crate::user::virtual_io_grant;

/// The block server's role in the driver binary, the same number on either grant.
const ROLE_BLK_SERVER: u64 = BlockDriverRole::Serve as u64;

/// Which grant [`spawn_block_server`] last gave a PCI disk: 0 before any, 1 mediated, 2 direct.
static PCI_BLOCK_SERVER_GRANT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// **Whether the last block server started on a PCI disk was granted direct**, or `None` before
/// any started. A virtio-mmio disk, always granted mediated, changes nothing here. The system
/// tests hold a confining runner to the default with it.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-block-server-direct.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn pci_block_server_was_granted_direct() -> Option<bool> {
    match PCI_BLOCK_SERVER_GRANT.load(core::sync::atomic::Ordering::Relaxed) {
        0 => None,
        grant => Some(grant == 2),
    }
}

/// The heap budget the FS server draws RedoxFS's allocations from. RedoxFS keeps a 128 KiB
/// compress buffer, block buffers, and small tree structures for the images phase 2 serves; 8 MiB
/// is comfortable and is the process's hard ceiling (its `HEAP_MAXIMUM` matches).
pub(super) const FS_BUDGET_PAGES: u64 = 2048;

/// One boot, one FS service, remembered here: a second wiring would put a second driver on the
/// same virtio slot and re-bind its interrupt. The first caller receives the two readiness
/// endpoints, later callers `None`. Plain atomics: the only writer is the boot or test thread.
pub(super) static WIRED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static FILE_EP: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub(super) static FILE_SHARED: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// The wired service: the file-service endpoint clients `CALL`, the physical frame they share
/// with the FS server, and (only on the call that did the wiring) the block server's and FS
/// server's readiness endpoints.
///
/// The block server's half is itself an `Option`: a boot that mounts the NVMe disk borrows the
/// server `non_volatile_memory_express_service` runs, whose sentinel may already be taken. `None`
/// there means "already up", a different fact from the outer `None`'s "somebody else wired it".
type Service = (RendezvousId, u64, Readiness);

/// The two sentinels a caller has to drain before the service is running, and `None` when an
/// earlier caller in this boot already drained them.
///
/// The block server's half is itself an `Option` for the reason [`Service`] gives above: a boot
/// that borrows an already-running block service has no sentinel of its own left to wait for.
pub type Readiness = Option<(Option<RendezvousId>, RendezvousId)>;

/// Wire the block server and the FS server if this boot has not already, else hand back what is
/// already running. `None` means no RedoxFS disk is attached.
pub(super) fn ensure(blk_image: &'static [u8], fs_server_image: &'static [u8]) -> Option<Service> {
    use core::sync::atomic::Ordering;

    if WIRED.load(Ordering::Acquire) {
        return Some((
            FILE_EP.load(Ordering::Relaxed),
            FILE_SHARED.load(Ordering::Relaxed),
            None,
        ));
    }
    let (blk_ready, ready, file_ep, file_shared) = wire_servers(blk_image, fs_server_image)?;
    FILE_EP.store(file_ep, Ordering::Relaxed);
    FILE_SHARED.store(file_shared, Ordering::Relaxed);
    WIRED.store(true, Ordering::Release);
    Some((file_ep, file_shared, Some((blk_ready, ready))))
}

/// Wire and spawn the block server and the FS server. `blk_image` is the driver binary carrying
/// the block-server role (hello on aarch64, `block_driver` on riscv); `fs_server_image` is the same on
/// both ISAs. Returns `(blk_ready, ready, file_ep, file_shared)`, where `blk_ready` is `None` when
/// the block service was already running (see [`nvme_disk`]).
fn wire_servers(
    blk_image: &'static [u8],
    fs_server_image: &'static [u8],
) -> Option<(Option<RendezvousId>, RendezvousId, RendezvousId, u64)> {
    // The NVMe arm is for a machine with no virtio block device at all (an installed system), so
    // it tests device 0, not device 1: a boot with one virtio disk and an NVMe controller must not
    // hand the FS server a disk with no filesystem on it.
    let (blk_ep, blk_ready, blk_shared) = match crate::virtual_io::find_block_device_n(1) {
        Some(dev) => {
            let (ep, ready, shared) = spawn_block_server(blk_image, dev)?;
            (ep, Some(ready), shared)
        }
        // Only when the boot came from that disk: RedoxFS writes on mount, so a stick booted on an
        // installed machine must not mount it (`boot_slot::medium`, calef, PR #1652, 2026-10-04).
        None if crate::virtual_io::find_block_device_n(0).is_none()
            && crate::memory::booted_from_nvme() =>
        {
            nvme_disk()?
        }
        None => return None,
    };
    // One contiguous run of every window (calef, 2026-09-27), so one `PageFrame` capability names
    // the pool and the progenitor slices a window per client (`moho_abi::page_frame::SLICE`).
    let file_shared = file_pool();
    for (w, window) in WINDOWS.iter().enumerate() {
        window.store(
            file_shared + (w * FILE_PAGES) as u64 * FRAME_BYTES,
            core::sync::atomic::Ordering::Relaxed,
        );
    }
    // Window 0 is the default, not a claimable channel: mark it taken so `claim_window` skips it.
    WINDOW_TAKEN.store(1, core::sync::atomic::Ordering::Relaxed);
    let file_ep = crate::sched::create_rendezvous(); // client WRITE (CALL) -> FS server READ
    let ready = crate::sched::create_rendezvous(); // FS server WRITE -> the kernel test receives
    spawn_fs_server(
        fs_server_image,
        FsServer {
            slot: 0,
            blk_ep,
            blk_shared,
            file_ep,
            file_shared,
            ready,
            budget_pages: FS_BUDGET_PAGES,
            crash: (0, 0, 0),
            // The main service maps every pool window; a client's badge picks which one it reads.
            extra_windows: CLIENT_WINDOWS - 1,
            clock_page: crate::user::device_starters::booted_clock_page(),
        },
    );
    Some((blk_ready, ready, file_ep, file_shared))
}

/// The NVMe disk, when this machine has no virtio one: what an installed system boots through.
/// Returns its request endpoint, its readiness endpoint if still undrained, and its transfer
/// region. `None` when there is no NVMe controller.
///
/// BUGS: the FS server is given the whole disk, not the Moho data partition, so it can address the
/// EFI system partition and the table. See nifeos/record:notes/fs-server/kernel-wiring.md.
fn nvme_disk() -> Option<(RendezvousId, Option<RendezvousId>, u64)> {
    let image = crate::user::program("non_volatile_memory_express")?;
    let wiring = crate::user::non_volatile_memory_express_service::ensure(image)?;
    Some((wiring.request, wiring.ready, wiring.transfer_phys))
}

/// Bring one virtio block device `dev`, on any bus, up under a confined userspace block server.
/// Returns `(blk_ep, blk_ready, blk_shared)`: the request endpoint, the readiness endpoint, and the
/// physical base of the region transfers land in. `None` when the IOMMU refuses to attach `dev`.
///
/// The grant is the default's (`virtual_io_grant::choose`): direct for a PCI function the IOMMU
/// confines, mediated otherwise. On either, the DMA region is `1 + BLK_PAGES` contiguous pages:
/// page 0 for the rings, request header and status, then the data pages, which are also the region
/// shared with the client, so the device DMAs up to `BLK_PAGES` blocks straight into it. The crash
/// test and `disk_service` start their own. See nifeos/record:notes/fs-server/block-server.md.
pub(in crate::user) fn spawn_block_server(
    blk_image: &'static [u8],
    dev: crate::virtual_io::BlockDevice,
) -> Option<(RendezvousId, RendezvousId, u64)> {
    let Some(d) = dev.pci else {
        return spawn_block_server_mediated(blk_image, dev);
    };
    let (grant, server) = match virtual_io_grant::choose(&d) {
        Ok(window) => (2, spawn_block_server_direct(blk_image, &d, &window)?),
        Err(_) => (1, spawn_block_server_mediated(blk_image, dev)?),
    };
    PCI_BLOCK_SERVER_GRANT.store(grant, core::sync::atomic::Ordering::Relaxed);
    Some(server)
}

/// [`spawn_block_server`] on a direct grant of `d`: its structure pages, a DMA region the IOMMU
/// confines and the device handoff record, and no `VirtualIo` capability. `None` when no region is
/// free, the IOMMU refuses the function or its line already has a driver.
///
/// BUGS: the region stays the function's, so a start after the first server died reuses and zeroes
/// the pages its client may still map, and that client reads what the new server transfers. A
/// mediated start takes fresh pages. A start while the first server lives is refused at the line,
/// before the region is touched. A start whose region cannot be carved keeps its line routed, so a
/// later start of that disk is refused. No caller starts one disk twice.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-block-server-direct.
fn spawn_block_server_direct(
    blk_image: &'static [u8],
    d: &crate::pci::PciVirtualIoDevice,
    window: &driver_process_contract::virtual_io::RegisterWindow,
) -> Option<(RendezvousId, RendezvousId, u64)> {
    let intid = d.intid;
    let blk_ep = crate::sched::create_rendezvous(); // FS server WRITE (CALL) -> block server READ
    let blk_ready = crate::sched::create_rendezvous(); // block server WRITE -> the kernel test receives
    let interrupt_ep = crate::sched::create_rendezvous();
    // Before the carve, which resets a function carved before and zeroes its region: a line that
    // already has a driver is a running server's, and this start must not touch it.
    if !super::super::route_interrupt_or_report(intid, interrupt_ep, "block server", Some(d.rid)) {
        return None;
    }
    let direct = virtual_io_grant::carve(d, window, BlockDriverRole::Serve, 1 + BLK_PAGES)?;
    let blk_shared = direct.region + FRAME_BYTES; // the data pages start right after the rings page
    crate::arch::interrupt_controller::enable(intid);
    let driver = crate::sched::spawn(move || {
        run(
            blk_image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(blk_ep, Rights::READ), // slot 0: RECEIVE blk requests
                    interrupt_capability(intid),                 // slot 1: the device interrupt
                    // slot 2: what slot 3 holds, so the readiness endpoint keeps its slot and the
                    // server gains nothing it does not already hold.
                    rendezvous_capability(blk_ready, Rights::WRITE),
                    rendezvous_capability(blk_ready, Rights::WRITE), // slot 3: signal readiness once
                ],
                maps: direct.maps(),
                windows: &direct.windows,
            },
        )
    })
    .expect("could not spawn the direct block server");
    // The driver's death gives the line back (milestone 1065 (MSI replaces the interrupt lines on
    // aarch64 and riscv64) step 1).
    super::super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "block server");
    Some((blk_ep, blk_ready, blk_shared))
}

/// [`spawn_block_server`] on a mediated grant: a `VirtualIo` capability, and the kernel validates
/// every descriptor.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-block-server-direct.
fn spawn_block_server_mediated(
    blk_image: &'static [u8],
    dev: crate::virtual_io::BlockDevice,
) -> Option<(RendezvousId, RendezvousId, u64)> {
    // Zeroed so neither stale descriptors nor stale file bytes are ever visible to the device
    // or the FS server.
    let dma = crate::memory::alloc_contiguous_zeroed(1 + BLK_PAGES)
        .expect("no DMA region for the block server")
        .physical_address();
    // First, so a refused device leaves nothing else behind.
    let Some(vid) = crate::virtual_io::register(
        dev.transport,
        dma,
        (1 + BLK_PAGES) as u64 * FRAME_BYTES, // every page: the device may touch the rings AND the data buffer
        dev.rid, // `Some` behind an IOMMU (every PCI function), `None` on virtio-mmio
    ) else {
        for page in 0..(1 + BLK_PAGES) as u64 {
            crate::memory::free(page_frames::PageFrame::from_physical_address(
                dma + page * FRAME_BYTES,
            ));
        }
        return None;
    };
    let blk_shared = dma + FRAME_BYTES; // the data pages start right after the rings page

    let blk_ep = crate::sched::create_rendezvous(); // FS server WRITE (CALL) -> block server READ
    let blk_ready = crate::sched::create_rendezvous(); // block server WRITE -> the kernel test receives

    let interrupt_ep = crate::sched::create_rendezvous();
    let intid = dev.intid;
    // A line that already has a driver is refused (step 1 of milestone 1065 (MSI replaces the
    // interrupt lines on aarch64 and riscv64)), and the block server is not started: it would wait
    // on interrupts that go to the other one.
    if !super::super::route_interrupt_or_report(intid, interrupt_ep, "block server", dev.rid) {
        crate::virtual_io::unregister(vid);
        for page in 0..(1 + BLK_PAGES) as u64 {
            crate::memory::free(page_frames::PageFrame::from_physical_address(
                dma + page * FRAME_BYTES,
            ));
        }
        return None;
    }
    crate::arch::interrupt_controller::enable(intid);
    let driver = crate::sched::spawn(move || {
        // The driver's death gives the slot back (§16 (object revocation), amendment of
        // 2026-10-27).
        crate::virtual_io::bind_to_current_thread(vid);
        // The rings page, then the BLK_PAGES data pages, contiguous at DMA_VA.
        let mut maps = [Mapping {
            va: 0,
            phys: 0,
            flags: Flags::user_data(),
        }; 1 + BLK_PAGES];
        maps[0] = Mapping {
            va: DMA_VA,
            phys: dma,
            flags: Flags::user_data(),
        };
        map_channel(&mut maps[1..], DMA_VA + FRAME_BYTES, blk_shared, BLK_PAGES);
        run(
            blk_image,
            Spawn {
                arg0: ROLE_BLK_SERVER,
                arg1: dma, // the DMA region's physical address
                arg2: 0,
                grants: &[
                    rendezvous_capability(blk_ep, Rights::READ), // slot 0: RECEIVE blk requests
                    interrupt_capability(intid),                 // slot 1: the device interrupt
                    virtual_io_capability(vid),                  // slot 2: the confined transport
                    rendezvous_capability(blk_ready, Rights::WRITE), // slot 3: signal readiness once
                ],
                maps: &maps,
                windows: &[],
            },
        )
    })
    .expect("could not spawn the block server");
    // And the line, owned by the spawner (milestone 1065 step 1).
    super::super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "block server");

    Some((blk_ep, blk_ready, blk_shared))
}

/// Everything one FS-server process is, as a value, so a caller cannot swap its bare `u64`
/// endpoint ids.
pub(super) struct FsServer {
    /// Which bank of [`FS_STACK_PHYS`] this process's poisoned stack is recorded in. One per
    /// FS server a boot can start, so the high-water instrument covers all of them.
    pub(super) slot: usize,
    pub(super) blk_ep: RendezvousId,
    pub(super) blk_shared: u64,
    pub(super) file_ep: RendezvousId,
    pub(super) file_shared: u64,
    pub(super) ready: RendezvousId,
    /// The untyped budget this server's heap draws from, in frames: [`FS_BUDGET_PAGES`], or
    /// [`CRASH_BUDGET_PAGES`] for the crash test's two, since an untyped is a reservation.
    pub(super) budget_pages: u64,
    /// The crash injection, straight into the process's START arguments:
    /// `(which WRITE request to die in, block writes to allow first, bytes of the last one that
    /// reach the platter)`. All zero disables it, which is every FS server but the crash test's
    /// first one. See `redoxfs_server/src/bin/redoxfs_server.rs`.
    pub(super) crash: (u64, u64, u64),
    /// How many pool windows beyond window 0 this server maps. The main service
    /// maps all of [`CLIENT_WINDOWS`] (so `CLIENT_WINDOWS - 1` extra), so a badged client's request
    /// lands in its own frame; the crash-test servers serve one client and map 0 extra, keeping
    /// their footprint and their disks separate from the pool.
    pub(super) extra_windows: usize,
    /// The clock page, mapped read-only and granted at slot 6 so the server stamps modification
    /// times from the wall clock; `None` for a server whose boot made no clock page (the crash
    /// test's), which then counts.
    pub(super) clock_page: Option<u64>,
}

/// How many mapping entries one FS server's list can need: its block channel, every client
/// window, and its stack.
const SERVER_MAPS_LEN: usize =
    BLK_PAGES + CLIENT_WINDOWS * FILE_PAGES + FS_STACK_PAGES as usize + 1;

/// Each FS server slot's mapping list, in a static rather than on a stack: about 5.6 KiB, over the
/// 4 KiB guard page every kernel frame stays under (`script/stack-frame-check`), and the kernel has
/// no heap.
///
/// A `core::cell::SyncUnsafeCell`, not a lock, since a server keeps its list for the boot and a
/// guard would be held forever. [`SERVER_MAPS_TAKEN`] is the ownership: each slot goes once to one
/// server thread.
static SERVER_MAPS: core::cell::SyncUnsafeCell<[[Mapping; SERVER_MAPS_LEN]; FS_SERVERS]> =
    core::cell::SyncUnsafeCell::new(
        [[Mapping {
            va: 0,
            phys: 0,
            flags: Flags::user_data(),
        }; SERVER_MAPS_LEN]; FS_SERVERS],
    );

/// Which slots' lists have been handed out. A slot's server is spawned once per boot (the main
/// service once, behind [`WIRED`]; each crash-test server once), so a second claim is a bug.
static SERVER_MAPS_TAKEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Hand out slot `slot`'s mapping list, once. Panics on a second claim of one slot, which is
/// what makes the `&mut` below sound: the only thread that can reach a slot's list is the one
/// server thread that claimed it, and it claims it exactly once.
fn server_maps(slot: usize) -> &'static mut [Mapping; SERVER_MAPS_LEN] {
    let bit = 1u64 << slot;
    let prior = SERVER_MAPS_TAKEN.fetch_or(bit, core::sync::atomic::Ordering::AcqRel);
    assert!(
        prior & bit == 0,
        "FS server slot {slot}'s mapping list was claimed twice; one server per slot per boot",
    );
    let lists = SERVER_MAPS.get();
    // SAFETY: `slot` is below `FS_SERVERS` (every caller passes a literal 0, 1 or 2, or `ext4::EXT4_SLOT`, and indexing
    // checks it), and the claim bit above guarantees this is the only live reference to this
    // slot's list for the life of the boot; the other slots' lists are disjoint elements.
    unsafe { &mut (*lists)[slot] }
}

/// Spawn one FS server described by `cfg`: a heap budget, the block-service endpoint (client
/// side), the file-service endpoint (server side), and both shared pages. No device, no DMA.
///
/// It also gets [`FS_STACK_PAGES`] of poisoned stack below `USER_STACK_VA`, since RedoxFS
/// overflows one page on its first `open`. They are not freed on death: a one-time cost per FS
/// server a boot starts.
pub(super) fn spawn_fs_server(fs_server_image: &'static [u8], cfg: FsServer) {
    let budget =
        crate::memory_region::create(cfg.budget_pages).expect("no heap budget for the FS server");
    let (timer, wake) = commit_timer();
    let mut stack = [0u64; FS_STACK_PAGES as usize];
    for (i, f) in stack.iter_mut().enumerate() {
        *f = poisoned_stack_page_frame(cfg.slot, i);
    }
    let server = crate::sched::spawn(move || {
        // The FS server maps the whole of both channels, the one party that must: it drives every
        // block the blk channel carries and serves any length a client asks for on the file one.
        let maps = server_maps(cfg.slot);
        let n0 = map_channel(maps, BLK_PAGE_FS, cfg.blk_shared, BLK_PAGES);
        // Window 0 is `file_shared`; windows 1..=extra_windows come from the pool, each mapped
        // `FILE_PAGES` above the last, where the server's `window_base(badge)` expects them.
        let mut n = n0 + map_channel(&mut maps[n0..], FILE_PAGE_FS, cfg.file_shared, FILE_PAGES);
        for (w, window) in WINDOWS.iter().enumerate().skip(1).take(cfg.extra_windows) {
            let phys = window.load(core::sync::atomic::Ordering::Relaxed);
            let va = FILE_PAGE_FS + w as u64 * FILE_PAGES as u64 * FRAME_BYTES;
            n += map_channel(&mut maps[n..], va, phys, FILE_PAGES);
        }
        for (i, &phys) in stack.iter().enumerate() {
            maps[n + i] = Mapping {
                va: super::USER_STACK_VA - (i as u64 + 1) * FRAME_BYTES,
                phys,
                flags: Flags::user_data(),
            };
        }
        // Only the filled prefix: a single-client server leaves the pool's share of the list
        // unused, and an unused entry is a mapping at VA 0 that collides with the next one.
        let mut used = n + stack.len();
        if let Some(phys) = cfg.clock_page {
            maps[used] = Mapping {
                va: CLOCK_PAGE_FS,
                phys,
                flags: Flags::user_read_only_data(),
            };
            used += 1;
        }
        let mut granted = [
            memory_region_capability(budget), // slot 0: the heap's untyped budget
            rendezvous_capability(cfg.blk_ep, Rights::WRITE), // slot 1: CALL the block server
            rendezvous_capability(cfg.file_ep, Rights::READ), // slot 2: RECEIVE file requests
            rendezvous_capability(cfg.ready, Rights::WRITE), // slot 3: signal readiness once
            timer_capability(timer, Rights::WRITE), // slot 4: the commit deadline
            notification_capability(wake, INTERFACE_RIGHTS), // slot 5: bound; ends a receive
            // Slot 6, only when there is a clock page: the wall clock, read-only.
            memory_region_capability(0),
        ];
        let mut granted_count = 6;
        if let Some(phys) = cfg.clock_page {
            granted[6] = page_frame_capability(phys, Rights::READ);
            granted_count = 7;
        }
        run(
            fs_server_image,
            Spawn {
                arg0: cfg.crash.0,
                arg1: cfg.crash.1,
                arg2: cfg.crash.2,
                grants: &granted[..granted_count],
                maps: &maps[..used],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the FS server");
    // Bound by the spawner, because a running thread holds no capability to its own thread
    // (nifeos/record:notes/timer.md, "Binding a notification to yourself"). A signal that lands
    // before the bind is counted in the word, and the server's next receive delivers it.
    crate::sched::notification_bind(wake, server)
        .expect("bind the FS server's commit notification");
}

/// **The FS server's commit timer and the notification it signals**, from a region of their own:
/// the server arms the timer for its next commit, and the notification, bound to its thread, ends
/// the receive it waits in when the deadline passes. Not given back: like the budget and the stack,
/// a one-time cost per FS server a boot starts.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-server-shipped.
fn commit_timer() -> (crate::sched::TimerId, crate::sched::NotificationId) {
    let region = crate::memory_region::create(2).expect("no region for the FS server's timer");
    let timer = crate::sched::create_timer_from(region).expect("no FS server commit timer");
    let wake =
        crate::sched::create_notification_from(region).expect("no FS server commit notification");
    (timer, wake)
}
