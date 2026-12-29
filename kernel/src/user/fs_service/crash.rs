//! The crash test's own service, on its own disk (§34 (ext4 is the primary filesystem and the
//! launch store), condition 1): a filesystem killed mid-transaction, and the fresh server that
//! mounts what it left behind. See nifeos/record:notes/fs-server/crash-consistency.md.
//!
//! Name: provisional (lane `maintainer/last-three-over-2000`, 2026-10-12 UTC), for the module and
//! the file.

use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// What [`start_crash`] hands back: the two readiness endpoints, and the endpoint the driver
/// reports its acknowledged write on.
///
/// `fs_ready` carries two messages in sequence: the FS server's readiness sentinel, then
/// `fixture::crash::CUT` from inside the injector just before it traps. The second proves the kill
/// was the injector's, and gives the recovery mount a defined moment to start at.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub struct CrashRun {
    pub blk_ready: RendezvousId,
    pub fs_ready: RendezvousId,
    pub driver_report: RendezvousId,
}

/// The heap budget each of the crash test's two RedoxFS servers draws from: 2 MiB, five times a
/// real mount's 352 KiB high-water (§27 (the filesystem service)), and no more, because an untyped
/// is a reservation and a test boot has 128 MiB.
pub(super) const CRASH_BUDGET_PAGES: u64 = 512;

/// **Which filesystem a crash run kills**, and so which disk, which two server slots, and which
/// heap budget it takes: RedoxFS on its own fixture disk in every ordinary boot (milestone 37
/// (prove RedoxFS's crash consistency)), or `ext4_server_program` on the ext4 leg's disk in the
/// boot `cargo xtask ext4-crash` makes (the ext4 twin of milestone 37's crash test, a prerequisite
/// of milestone 1132 (RedoxFS leaves the tree)). The two share the driver and verifier clients, the
/// injector's arguments and every assertion; only the server and its disk differ.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1132-ext4-crash-twins.
#[derive(Clone, Copy)]
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub enum CrashDisk {
    /// RedoxFS, on virtio block device 2.
    RedoxFs,
    /// `ext4_server_program`, on the ext4 leg's block device 5, which only a boot that sets
    /// `NIFE_EXT4_DISK` attaches.
    Ext4,
}

impl CrashDisk {
    /// The block device this run owns.
    fn index(self) -> usize {
        match self {
            Self::RedoxFs => CRASH_DISK_INDEX,
            Self::Ext4 => super::ext4::EXT4_DISK_INDEX,
        }
    }

    /// The `FS_STACK_PHYS` banks of the killed server and the recovering one.
    fn slots(self) -> (usize, usize) {
        match self {
            Self::RedoxFs => (1, 2),
            Self::Ext4 => (4, 5),
        }
    }

    /// Each server's heap budget, in frames: the ext4 server needs its own, which is twice
    /// RedoxFS's.
    fn budget_pages(self) -> u64 {
        match self {
            Self::RedoxFs => CRASH_BUDGET_PAGES,
            Self::Ext4 => EXT4_SERVER_BUDGET_PAGES,
        }
    }

    /// Where this disk's block-service endpoint and shared block page are remembered between the
    /// two halves of the test: the recovery server is a different process on the same block
    /// server, which never learns its client was replaced.
    fn block(self) -> &'static [core::sync::atomic::AtomicU64; 2] {
        static REDOXFS: [core::sync::atomic::AtomicU64; 2] =
            [const { core::sync::atomic::AtomicU64::new(0) }; 2];
        static EXT4: [core::sync::atomic::AtomicU64; 2] =
            [const { core::sync::atomic::AtomicU64::new(0) }; 2];
        match self {
            Self::RedoxFs => &REDOXFS,
            Self::Ext4 => &EXT4,
        }
    }
}

/// The mmio slot the crash test's dedicated disk arrives on, named once so [`start_crash`] and
/// [`is_crash_disk_present`] cannot drift apart about which device this test owns.
const CRASH_DISK_INDEX: usize = 2;

/// Is the crash test's own disk attached to this boot?
///
/// A test asks this itself, before it runs, because `skip!()` returns only from the function it is
/// written in and a helper cannot skip on a test's behalf; [`NO_FS_SERVER`] has the same shape.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn is_crash_disk_present() -> bool {
    crate::virtual_io::find_block_device_n(CRASH_DISK_INDEX).is_some()
}

/// Phase one: wire a filesystem on `disk`'s block device, which nothing else in the boot touches,
/// and kill it mid-transaction. `None` when that disk is absent.
///
/// The FS server is spawned armed: die one block write into the second `WRITE` request, that block
/// torn in half. One is the count that cannot miss, since every write transaction issues at least
/// one block write.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn start_crash(
    disk: CrashDisk,
    blk_image: &'static [u8],
    fs_server_image: &'static [u8],
    client_image: &'static [u8],
) -> Option<CrashRun> {
    use core::sync::atomic::Ordering;
    let (blk_ep, blk_ready, blk_shared) = spawn_block_server(
        blk_image,
        crate::virtual_io::find_block_device_n(disk.index())?,
    )?;
    let [ep, shared] = disk.block();
    ep.store(blk_ep, Ordering::Relaxed);
    shared.store(blk_shared.get(), Ordering::Relaxed);

    let file_shared = file_channel();
    let file_ep = crate::sched::create_rendezvous();
    let fs_ready = crate::sched::create_rendezvous();
    spawn_fs_server(
        fs_server_image,
        FsServer {
            slot: disk.slots().0,
            blk_ep,
            blk_badge: 0,
            blk_shared,
            file_ep,
            file_shared,
            ready: fs_ready,
            budget_pages: disk.budget_pages(),
            // Die one block write into the SECOND write request, tearing that block at 2048
            // bytes. The first write is acknowledged and must survive; the second is the one the
            // property is about.
            crash: (2, 1, 2048),
            extra_windows: 0, // a single-client crash service maps only window 0
            clock_page: None,
        },
    );

    let driver_report = crate::sched::create_rendezvous();
    spawn_fs_client(
        client_image,
        file_ep,
        file_shared,
        3,
        0,
        0,
        0,
        driver_report,
        None,
    );
    Some(CrashRun {
        blk_ready,
        fs_ready,
        driver_report,
    })
}

/// Phase two: mount the disk the dead server left behind.
///
/// A fresh FS-server process, on the same block server and the same block page, with its own file
/// endpoint, its own file page and its own stack. It carries nothing over from the process that
/// died: what it recovers, it recovers from the platter, through the ordinary `Server::open` every
/// FS server in this system mounts with. Its readiness sentinel arriving at all is the first half
/// of the result, because that open fails outright on an image it cannot make sense of.
///
/// Returns `(ready, report)`.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn recover_crash(
    disk: CrashDisk,
    fs_server_image: &'static [u8],
    client_image: &'static [u8],
) -> (RendezvousId, RendezvousId) {
    use core::sync::atomic::Ordering;
    let [blk_ep, blk_shared] = disk.block();
    let file_shared = file_channel();
    let file_ep = crate::sched::create_rendezvous();
    let ready = crate::sched::create_rendezvous();
    spawn_fs_server(
        fs_server_image,
        FsServer {
            slot: disk.slots().1,
            blk_ep: blk_ep.load(Ordering::Relaxed),
            blk_badge: 0,
            blk_shared: PhysicalMemoryAddress::new(blk_shared.load(Ordering::Relaxed)),
            file_ep,
            file_shared,
            ready,
            budget_pages: disk.budget_pages(),
            crash: (0, 0, 0), // this one is not armed: it is the one that has to survive
            extra_windows: 0, // single-client crash service
            clock_page: None,
        },
    );
    let report = crate::sched::create_rendezvous();
    spawn_fs_client(client_image, file_ep, file_shared, 4, 0, 0, 0, report, None);
    (ready, report)
}
