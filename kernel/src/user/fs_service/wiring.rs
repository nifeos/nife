//! Wiring the service: the block server and the FS server, spawned once per boot and
//! remembered, and the readiness sentinels a caller drains before either is running.
//!
//! See nifeos/record:notes/fs-server/kernel-wiring.md.
//!
//! Name: provisional (lane `maintainer/last-three-over-2000`, 2026-10-12 UTC), for the module and
//! the file.

use driver_process_contract::block::{DATA_PARTITION_BADGE, file_server_badge};
use driver_process_contract::device_hand_off::BlockDriverRole;
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::user::virtual_io_grant;

/// The block server's role in the driver binary, the same number on either grant.
const ROLE_BLK_SERVER: u64 = BlockDriverRole::Serve as u64;

/// Extra stack pages the block server maps below [`USER_STACK_VA`], beyond the one base page
/// `run` gives it: `find_data_partition` took 4,776 bytes of stack in a debug build and 1,112 in
/// release when #5452 measured it on the x86_64 host, so 1 base page plus these 3 makes 4, the
/// same total as `BLOCK_DRIVER_STACK_PAGES` in the supervision tree.
const BLOCK_SERVER_EXTRA_STACK_PAGES: usize = 3;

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

/// **The untyped budget an `ext4_server_program` heap draws from, in frames**: 1032, 4 MiB of heap
/// and 8 frames of page tables. The program's `HEAP_MAXIMUM` is the same 4 MiB. Every ext4 server
/// takes it: the main file service (every boot disk is ext4), the ext4 leg's own disk, and the ext4
/// crash test's two.
///
/// Sized by measurement. Across the whole riscv64 suite, with the server's held checkpoint images
/// bounded at 512 KiB, its heap peaked at 0.84 MiB live, the geometric growth had committed 2 MiB,
/// and the server's region held 513 frames: the heap and one page table. The heap's next doubling,
/// to 4 MiB, still fits, so the budget keeps twice the measured region.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub(super) const EXT4_SERVER_BUDGET_PAGES: u64 = 1032;

// The margin the measurement asks for: twice the 513 frames the riscv64 suite reached.
const _: () = assert!(EXT4_SERVER_BUDGET_PAGES >= 2 * 513);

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
/// server `non_volatile_memory_express_service` runs, whose sentinel may already be taken, and the
/// virtio arm drains its own readiness word to choose the file server's badge. `None` there means
/// "no sentinel left to drain", a different fact from the outer `None`'s "somebody else wired it".
type Service = (RendezvousId, PhysicalMemoryAddress, Readiness);

/// The two sentinels a caller has to drain before the service is running, and `None` when an
/// earlier caller in this boot already drained them.
///
/// The block server's half is itself an `Option` for the reason [`Service`] gives above: a boot
/// that borrows an already-running block service has no sentinel of its own left to wait for, and
/// the virtio arm has drained its own readiness word.
pub type Readiness = Option<(Option<RendezvousId>, RendezvousId)>;

/// Wire the block server and the FS server if this boot has not already, else hand back what is
/// already running. `None` means no file disk is attached.
pub(super) fn ensure(blk_image: &'static [u8], fs_server_image: &'static [u8]) -> Option<Service> {
    use core::sync::atomic::Ordering;

    if WIRED.load(Ordering::Acquire) {
        return Some((
            FILE_EP.load(Ordering::Relaxed),
            PhysicalMemoryAddress::new(FILE_SHARED.load(Ordering::Relaxed)),
            None,
        ));
    }
    let (blk_ready, ready, file_ep, file_shared) = wire_servers(blk_image, fs_server_image)?;
    FILE_EP.store(file_ep, Ordering::Relaxed);
    FILE_SHARED.store(file_shared.get(), Ordering::Relaxed);
    WIRED.store(true, Ordering::Release);
    Some((file_ep, file_shared, Some((blk_ready, ready))))
}

/// Wire and spawn the block server and the FS server. `blk_image` is the driver binary carrying
/// the block-server role (hello on aarch64, `block_driver` on riscv); `fs_server_image` is the same on
/// both ISAs. Returns `(blk_ready, ready, file_ep, file_shared)`, where `blk_ready` is `None` when
/// the block service was already running (see [`nvme_disk`]) or when the virtio arm drained its
/// own readiness word to choose the file server's badge.
fn wire_servers(
    blk_image: &'static [u8],
    fs_server_image: &'static [u8],
) -> Option<(
    Option<RendezvousId>,
    RendezvousId,
    RendezvousId,
    PhysicalMemoryAddress,
)> {
    // The NVMe arm is for a machine with no virtio block device at all (an installed system), so
    // it tests device 0, not device 1: a boot with one virtio disk and an NVMe controller must not
    // hand the FS server a disk with no filesystem on it.
    let (blk_ep, blk_ready, blk_shared, blk_badge) = match crate::virtual_io::find_block_device_n(1)
    {
        Some(dev) => {
            let (ep, ready, shared) = spawn_block_server(blk_image, dev)?;
            let [word, has_table, ..] = crate::sched::ipc_receive(ready);
            assert_eq!(
                word,
                caretaker_start_conventions::READY,
                "the virtio block server did not bring the file disk up",
            );
            // `None` refuses the file service on a readiness word that is not a table answer.
            let badge = file_server_badge(has_table)?;
            (ep, None, shared, badge)
        }
        // Only when the boot came from that disk: the ext4 server writes on mount, so a stick
        // booted on an installed machine must not mount it (`boot_slot::medium`, calef, PR #1652, 2026-10-04).
        None if crate::virtual_io::find_block_device_n(0).is_none()
            && crate::memory::booted_from_nvme() =>
        {
            let (ep, ready, shared) = nvme_disk()?;
            (ep, ready, shared, DATA_PARTITION_BADGE)
        }
        None => return None,
    };
    // One contiguous run of every window (calef, 2026-09-27), so one `PageFrame` capability names
    // the pool and the progenitor slices a window per client (`moho_abi::page_frame::SLICE`).
    let file_shared = file_pool();
    for (w, window) in WINDOWS.iter().enumerate() {
        window.store(
            file_shared.get() + (w * FILE_PAGES) as u64 * FRAME_BYTES,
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
            blk_badge,
            blk_shared,
            file_ep,
            file_shared,
            ready,
            budget_pages: EXT4_SERVER_BUDGET_PAGES,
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
/// region. `None` when there is no NVMe controller. The FS server calls the endpoint with
/// [`DATA_PARTITION_BADGE`], so it sees the Moho data partition as the whole device, not the
/// whole disk.
fn nvme_disk() -> Option<(RendezvousId, Option<RendezvousId>, PhysicalMemoryAddress)> {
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
) -> Option<(RendezvousId, RendezvousId, PhysicalMemoryAddress)> {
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
) -> Option<(RendezvousId, RendezvousId, PhysicalMemoryAddress)> {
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
    let blk_shared = PhysicalMemoryAddress::new(direct.region.get() + FRAME_BYTES); // the data pages start right after the rings page
    let mut stack = [PhysicalMemoryAddress::new(0); BLOCK_SERVER_EXTRA_STACK_PAGES];
    for page in stack.iter_mut() {
        *page = crate::memory::alloc_zeroed()
            .expect("no stack page for the block server")
            .physical_address();
    }
    crate::arch::interrupt_controller::enable(intid);
    let driver = crate::sched::spawn(move || {
        let mut maps = [Mapping {
            va: 0,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_data(),
        };
            driver_process_contract::virtual_io::MAXIMUM_REGISTER_PAGES
                + virtual_io_grant::MAXIMUM_DATA_PLANE_PAGES
                + 1
                + BLOCK_SERVER_EXTRA_STACK_PAGES];
        maps[..direct.maps().len()].copy_from_slice(direct.maps());
        for (k, &phys) in stack.iter().enumerate() {
            maps[direct.maps().len() + k] = Mapping {
                va: super::USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES,
                phys,
                flags: Flags::user_data(),
            };
        }
        let maps_len = direct.maps().len() + BLOCK_SERVER_EXTRA_STACK_PAGES;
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
                maps: &maps[..maps_len],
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
) -> Option<(RendezvousId, RendezvousId, PhysicalMemoryAddress)> {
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
            let start = PhysicalMemoryAddress::new(dma.get() + page * FRAME_BYTES);
            crate::memory::free(page_frames::PageFrame::from_physical_address(start));
        }
        return None;
    };
    let blk_shared = PhysicalMemoryAddress::new(dma.get() + FRAME_BYTES); // the data pages start right after the rings page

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
            let start = PhysicalMemoryAddress::new(dma.get() + page * FRAME_BYTES);
            crate::memory::free(page_frames::PageFrame::from_physical_address(start));
        }
        return None;
    }
    let mut stack = [PhysicalMemoryAddress::new(0); BLOCK_SERVER_EXTRA_STACK_PAGES];
    for page in stack.iter_mut() {
        *page = crate::memory::alloc_zeroed()
            .expect("no stack page for the block server")
            .physical_address();
    }
    crate::arch::interrupt_controller::enable(intid);
    let driver = crate::sched::spawn(move || {
        // The driver's death gives the slot back (§16 (object revocation), amendment of
        // 2026-10-27).
        crate::virtual_io::bind_to_current_thread(vid);
        // The rings page, then the BLK_PAGES data pages, contiguous at DMA_VA, then the stack.
        let mut maps = [Mapping {
            va: 0,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_data(),
        }; 1 + BLK_PAGES + BLOCK_SERVER_EXTRA_STACK_PAGES];
        maps[0] = Mapping {
            va: DMA_VA,
            phys: dma,
            flags: Flags::user_data(),
        };
        map_channel(
            &mut maps[1..1 + BLK_PAGES],
            DMA_VA + FRAME_BYTES,
            blk_shared,
            BLK_PAGES,
        );
        for (k, &phys) in stack.iter().enumerate() {
            maps[1 + BLK_PAGES + k] = Mapping {
                va: super::USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES,
                phys,
                flags: Flags::user_data(),
            };
        }
        run(
            blk_image,
            Spawn {
                arg0: ROLE_BLK_SERVER,
                arg1: dma.get(), // the DMA region's physical address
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
    /// The badge slot 1's block endpoint capability carries. The NVMe arm passes
    /// [`DATA_PARTITION_BADGE`]; the virtio arm passes it when the block server's ready word says
    /// the disk has a partition table, and a raw disk with none keeps the unbadged endpoint; every
    /// crash-test server is unbadged.
    pub(super) blk_badge: u64,
    pub(super) blk_shared: PhysicalMemoryAddress,
    pub(super) file_ep: RendezvousId,
    pub(super) file_shared: PhysicalMemoryAddress,
    pub(super) ready: RendezvousId,
    /// The untyped budget this server's heap draws from, in frames: [`EXT4_SERVER_BUDGET_PAGES`]
    /// for every ext4 server, the crash test's two included, since an untyped is a reservation.
    pub(super) budget_pages: u64,
    /// The crash injection, straight into the process's START arguments:
    /// `(which WRITE request to die in, block writes to allow first, bytes of the last one that
    /// reach the platter)`. All zero disables it, which is every FS server but the crash test's
    /// first one. See `ext4_server_program`'s `main.rs` in nifeos/ext4.
    pub(super) crash: (u64, u64, u64),
    /// How many pool windows beyond window 0 this server maps. The main service
    /// maps all of [`CLIENT_WINDOWS`] (so `CLIENT_WINDOWS - 1` extra), so a badged client's request
    /// lands in its own frame; the crash-test servers serve one client and map 0 extra, keeping
    /// their footprint and their disks separate from the pool.
    pub(super) extra_windows: usize,
    /// The clock page, mapped read-only and granted at slot 4 so the server stamps modification
    /// times from the wall clock; `None` for a server whose boot made no clock page (the crash
    /// test's), which then counts.
    pub(super) clock_page: Option<PhysicalMemoryAddress>,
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
            phys: PhysicalMemoryAddress::new(0),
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
    // SAFETY: `slot` is below `FS_SERVERS` (every caller passes a literal 0, `ext4::EXT4_SLOT`, or
    // the crash test's 2 or 3, and indexing checks it), and the claim bit above
    // guarantees this is the only live reference to this slot's list for the life of the boot; the
    // other slots' lists are disjoint elements.
    unsafe { &mut (*lists)[slot] }
}

/// Spawn one FS server described by `cfg`: a heap budget, the block-service endpoint (client
/// side), the file-service endpoint (server side), and both shared pages. No device, no DMA.
///
/// It also gets [`FS_STACK_PAGES`] of poisoned stack below `USER_STACK_VA`, sized by measurement;
/// see `stack_watermark`. They are not freed on death: a one-time cost per FS server a boot
/// starts.
pub(super) fn spawn_fs_server(fs_server_image: &'static [u8], cfg: FsServer) {
    let budget =
        crate::memory_region::create(cfg.budget_pages).expect("no heap budget for the FS server");
    let mut stack = [PhysicalMemoryAddress::new(0); FS_STACK_PAGES as usize];
    for (i, f) in stack.iter_mut().enumerate() {
        *f = poisoned_stack_page_frame(cfg.slot, i);
    }
    crate::sched::spawn(move || {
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
            n += map_channel(
                &mut maps[n..],
                va,
                PhysicalMemoryAddress::new(phys),
                FILE_PAGES,
            );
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
            rendezvous_capability_badged(cfg.blk_ep, Rights::WRITE, cfg.blk_badge), // slot 1: CALL the block server
            rendezvous_capability(cfg.file_ep, Rights::READ), // slot 2: RECEIVE file requests
            rendezvous_capability(cfg.ready, Rights::WRITE),  // slot 3: signal readiness once
            // Slot 4, only when there is a clock page: the wall clock, read-only.
            memory_region_capability(0),
        ];
        let mut granted_count = 4;
        if let Some(phys) = cfg.clock_page {
            granted[4] = page_frame_capability(phys, Rights::READ);
            granted_count = 5;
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
}
