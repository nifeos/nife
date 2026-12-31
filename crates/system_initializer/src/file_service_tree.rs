//! **The file service, started in the supervision tree** (milestone 811 (the boot services leave
//! the kernel), step 2): on a boot whose kernel granted the filesystem disk unmounted
//! ([`Devices::file_system_disk`]), the progenitor makes the two endpoints between the block
//! driver, the filesystem server and its clients, and hands the disk to the tree, whose spawners
//! build both programs and rebuild either after a fault. Fork 5, ruled 2026-11-29 UTC: each
//! program's spawner holds its device capabilities and the filesystem server's file endpoint, and
//! the progenitor keeps none of them but the endpoint its clients call.
//!
//! On a virtio disk the driver starts in a tree of its own so the progenitor can read word 1 of
//! its readiness message, which says whether the disk has a partition table; the file server and
//! the clock then start in a second tree, and the file server gets the endpoint badged
//! `DATA_PARTITION_BADGE` only when the disk has a partition table. A raw disk whose first sectors
//! carry no signature keeps the unbadged endpoint.
//!
//! # BUGS
//!
//! - No gate boots a partitioned virtio file disk: every boot that wires the file service uses a
//!   raw ext4 volume, so the arm that hands the file server the badged endpoint is exercised only
//!   by the block server's system tests, not through the progenitor.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.

use driver_process_contract::block::{DATA_PARTITION_BADGE, file_server_badge};
use process_builder::supervision_tree::Program as Supervised;
use supervision_contract::tree_plan::{Grant, Map, Reset, Source, WindowKind};

use super::devices::{DeviceGrant, DirectGrant};
use super::*;

/// Where this process briefly maps the filesystem disk's rings page to read
/// [`DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`] back out, as
/// [`RNG_DMA_PEEK_VA`] does for entropy's.
const DISK_DIRECT_MEMORY_ACCESS_PEEK_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0fa0_0000))
    .start()
    .get();

/// `block_driver`'s block-server role. Must match `components/src/block_driver.rs`'s
/// `VIRTUAL_IO_BLK_SERVER`.
const BLOCK_SERVER_ROLE: u64 = 32;

/// Pages of stack the block driver gets: 1 base page plus 3 extra, because `find_data_partition`
/// took 4,776 bytes of stack in a debug build when #5452 measured it on the x86_64 host.
const BLOCK_DRIVER_STACK_PAGES: u64 = 4;

/// Where `block_driver` maps its DMA run. Must match `components/src/block_driver_roles.rs`'s
/// `DIRECT_MEMORY_ACCESS_BASE_VIRTUAL_ADDRESS`.
const BLOCK_DRIVER_DIRECT_MEMORY_ACCESS_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0090_0000))
    .start()
    .get();

/// **The program that serves the boot disk**, an ext4 volume (milestone 1131 (ext4 becomes the
/// launch store, and Linux reads the image)), as the archive names it. The kernel's
/// `fs_service::FILE_SERVER` names the same program.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub(super) const FILE_SERVER: &str = "ext4_server_program";

/// Where the file server maps the block channel, the client-window pool above it, and the clock
/// page. Must match `tools/ext4_server_program/src/main.rs`'s `BLK_PAGE`, `FILE_PAGE` and
/// `CLOCK_VIRTUAL_ADDRESS`.
pub(super) const BLOCK_CHANNEL_VIRTUAL_ADDRESS: u64 = moho_abi::layout::SERVICE_WINDOWS
    .page(memory_address_kinds::VirtualCpuAddress::new(0x5000_0000))
    .start()
    .get();
pub(super) const FILE_CHANNEL_VIRTUAL_ADDRESS: u64 =
    BLOCK_CHANNEL_VIRTUAL_ADDRESS + moho_abi::block::MAXIMUM_TRANSFER_BYTES as u64;
const FILE_SYSTEM_CLOCK_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x00c0_0000))
    .start()
    .get();

/// The file server's heap, which it retypes from its own region. Must match its `HEAP_MAXIMUM`.
const FILE_SYSTEM_HEAP_PAGES: u64 = 4 * 1024 * 1024 / process_builder::PAGE;

/// The file server's commit wake-up: the notification its spawner binds to its thread and the
/// timer it retypes from its own region, a page each.
const FILE_SYSTEM_WAKE_UP_PAGES: u64 = 2;

/// The file server's stack: 97 pages, what the kernel gives the server it starts itself.
const FILE_SYSTEM_STACK_PAGES: u64 = 97;

/// Pages an instance's region holds beyond its segments, stack and heap: its address space,
/// tables and thread.
pub(super) const INSTANCE_OVERHEAD_PAGES: u64 = 64;

/// Pages a spawner's budget holds beyond the one instance it keeps alive, for the scratch tables
/// a build maps.
pub(super) const SUB_SERVER_SCRATCH_PAGES: u64 = 32;

/// Labels the spawners stamp on each program's supervision capability.
const BLOCK_DRIVER_LABEL: u64 = 1;
pub(super) const FILE_SYSTEM_LABEL: u64 = 2;

pub(super) const READ_WRITE: u8 = moho_abi::address_space::MAP_READ_WRITE as u8;

/// The rest of a [`Map`] its instance's startup page does not list.
pub(super) const UNLISTED: Map = Map {
    virtual_address: 0,
    passed: 0,
    mode: 0,
    kind: WindowKind(0),
    pages: 0,
};

/// What each `block_driver` is lent, in `block_driver_roles`'s slot order (requests, the interrupt,
/// the transport, readiness), from the capabilities `start_tree` passes it, and where it maps its
/// run.
const BLOCK_DRIVER_GRANTS: [Grant; 4] = [
    passed(0, moho_abi::rights::READ),
    passed(1, moho_abi::rights::READ),
    passed(2, moho_abi::rights::WRITE),
    report(),
];

/// What each `block_driver` on a direct disk is lent, in the same slot order. It holds no
/// transport, so the report stands in its slot: the registers are a mapping, never a name.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
const DIRECT_BLOCK_DRIVER_GRANTS: [Grant; 4] = [
    passed(0, moho_abi::rights::READ),
    passed(1, moho_abi::rights::READ),
    report(),
    report(),
];

/// Where a driver granted direct maps its device's registers, which it reads off its startup page.
pub(super) const DIRECT_REGISTERS_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0100_0000))
    .start()
    .get();

/// Where it maps the device's DMA run.
pub(super) const DIRECT_DATA_PLANE_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0200_0000))
    .start()
    .get();

/// Where it maps the device handoff record.
pub(super) const DIRECT_HAND_OFF_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0300_0000))
    .start()
    .get();

/// What each file server is lent, in its slot order (its heap, the block channel, file
/// requests, readiness, the clock, the notification bound to its thread that its commit timer
/// signals), and what it maps.
const FILE_SYSTEM_GRANTS: [Grant; 6] = [
    Grant {
        source: Source::OwnRegion,
        rights: moho_abi::rights::SPEND_ONLY,
        badge: 0,
    },
    passed(0, moho_abi::rights::WRITE),
    passed(1, moho_abi::rights::READ),
    report(),
    passed(4, moho_abi::rights::READ),
    // `Timer::ARM` takes `WRITE` on the notification it signals.
    Grant {
        source: Source::BoundNotification,
        rights: moho_abi::rights::WRITE,
        badge: 0,
    },
];
const FILE_SYSTEM_MAPS: [Map; 3] = [
    Map {
        virtual_address: BLOCK_CHANNEL_VIRTUAL_ADDRESS,
        passed: 2,
        mode: READ_WRITE,
        ..UNLISTED
    },
    Map {
        virtual_address: FILE_CHANNEL_VIRTUAL_ADDRESS,
        passed: 3,
        mode: READ_WRITE,
        ..UNLISTED
    },
    Map {
        virtual_address: FILE_SYSTEM_CLOCK_VIRTUAL_ADDRESS,
        passed: 4,
        mode: moho_abi::address_space::MAP_READ_ONLY as u8,
        ..UNLISTED
    },
];

/// How the first filesystem server starts: inert, or, under `file_service_restart_probe`, armed to
/// die at its second write after one block, tearing half of it (the file server's crash
/// injector). Every rebuilt instance starts inert.
const FILE_SYSTEM_FIRST_ARGUMENTS: [u64; 3] = if cfg!(feature = "file_service_restart_probe") {
    [2, 1, 2048]
} else {
    [0, 0, 0]
};

/// The most messages that are not the tree's this process keeps while it waits for the file
/// service: the lease is the only one a boot sends this early.
pub(super) const EARLY_MAXIMUM: usize = 2;

/// **What starting the tree did to the file service.**
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
pub(super) struct TreeStarted {
    /// The endpoint the file service's clients call, when this process made it: in place of
    /// [`BootEndowment::fs_ep`] for the rest of the boot.
    pub(super) file_endpoint: Option<u64>,
    /// The disk was granted and its service did not come up, so this boot has none.
    pub(super) refused: bool,
    /// The disk tree, when the tree serves it: in place of the [`MountedTreeGrant`] the kernel
    /// grants on a boot it mounts.
    pub(super) disk_tree: Option<MountedTreeGrant>,
    /// Messages that came on the spawn endpoint while this process waited, `(badge, w0, w1, w2)`,
    /// for the spawn loop to take as if they had come later.
    pub(super) early: [Option<(u64, u64, u64, u64)>; EARLY_MAXIMUM],
    /// What was not started because the table does not vouch for it.
    pub(super) refusals: Refusals,
}

impl TreeStarted {
    /// A tree that started nothing of the file service's, and so refused nothing.
    pub(super) fn nothing() -> Self {
        Self {
            file_endpoint: None,
            refused: false,
            disk_tree: None,
            early: [None; EARLY_MAXIMUM],
            refusals: Refusals::default(),
        }
    }
}

/// **Which disk the kernel granted unmounted**, probed before this process allocates anything,
/// since a slot the kernel left empty is one a later retype may land in.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-nvme-arm.
#[derive(Clone, Copy)]
pub(super) enum GrantedDisk {
    /// None: the kernel mounted the filesystem, or there is none.
    Absent,
    /// A second virtio disk, [`Devices::file_system_disk`].
    VirtualIo(DeviceGrant),
    /// The NVMe controller, [`Devices::non_volatile_memory_express_disk`], with the disk tree's
    /// client-window pool at `tree_pool`.
    NonVolatileMemoryExpress {
        /// The slot of the disk tree's pool.
        tree_pool: u64,
        /// The controller's registers, doorbells and DMA run.
        disk: [u64; 3],
    },
}

impl GrantedDisk {
    /// What `g` holds, given `mounted_tree`, whose pool slot the kernel grants the disk tree's
    /// pool at on the NVMe arm, its endpoint's slot left empty.
    pub(super) fn probe(g: &Endowed, mounted_tree: Option<MountedTreeGrant>) -> Self {
        let tree_pool = mounted_tree.map(|t| t.pool).filter(|&pool| g.granted(pool));
        if let Some(tree_pool) = tree_pool
            && let Some(disk) = g.devices.non_volatile_memory_express_disk
        {
            Self::NonVolatileMemoryExpress { tree_pool, disk }
        } else if let Some(disk) = g.devices.file_system_disk {
            Self::VirtualIo(disk)
        } else {
            Self::Absent
        }
    }
}

/// **Start the supervision tree, with the file service in it when the disk was granted**, and
/// wait until both of its programs are ready. They report on the spawn endpoint and a report is a
/// `SEND`, so nothing here may call the file service before this has heard them.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
#[inline(never)]
pub(super) fn start_tree(
    g: &Endowed,
    memory: u64,
    (fs, table): (&nifefs::Fs<'static>, &str),
    (spawn_endpoint, disk, clock): (u64, GrantedDisk, GrantedClock),
    console: u64,
) -> TreeStarted {
    let mut started = TreeStarted::nothing();
    let clock = ClockService::plan(g, memory, (fs, table), (clock, &mut started.refusals));
    let disk = match disk {
        GrantedDisk::Absent => {
            start_clock_only(
                memory,
                (fs, table),
                spawn_endpoint,
                clock.as_ref(),
                &mut started,
            );
            return started;
        }
        GrantedDisk::NonVolatileMemoryExpress { tree_pool, disk } => {
            return super::non_volatile_memory_express_tree::start_tree(
                g,
                memory,
                (fs, table),
                (spawn_endpoint, tree_pool, clock.as_ref()),
                disk,
                (console, started),
            );
        }
        GrantedDisk::VirtualIo(disk) => disk,
    };
    started.refused = true;
    let driver_image = vouched_image((fs, table), "block_driver");
    let server = vouched_image((fs, table), FILE_SERVER);
    let (Some(driver_image), Some(server)) = (driver_image, server) else {
        started.refusals.file_service = Some(
            b"progenitor: no file service (block_driver or ext4_server_program not vouched)\n",
        );
        disk.drop();
        start_clock_only(
            memory,
            (fs, table),
            spawn_endpoint,
            clock.as_ref(),
            &mut started,
        );
        return started;
    };
    let block_endpoint = rendezvous(memory);
    let file_endpoint = rendezvous(memory);
    let run = disk.run();
    let data = must(page_slice(run, 1, moho_abi::block::TRANSFER_BLOCKS as u64));

    // Tree 1: the block driver alone, so the progenitor can read word 1 of its readiness message
    // before choosing the file server's badge.
    let driver = BlockDriver::new(disk, block_endpoint, memory);
    let out = (spawn_endpoint, &mut started.refusals);
    let built = start_tree_with_clock(
        memory,
        (fs, table),
        out,
        &[driver.program(driver_image)],
        None,
    );
    let has_table = if built.is_some() {
        await_driver_ready(spawn_endpoint, console, &mut started.early)
    } else {
        None
    };
    let Some(badge) = has_table.and_then(file_server_badge) else {
        drop_capabilities(&[block_endpoint, data, file_endpoint]);
        disk.drop();
        start_clock_only(
            memory,
            (fs, table),
            spawn_endpoint,
            clock.as_ref(),
            &mut started,
        );
        return started;
    };
    let file_block = if badge == DATA_PARTITION_BADGE {
        must(badged(block_endpoint, badge))
    } else {
        block_endpoint
    };
    let server_passed = file_server_passed(g, (file_block, file_endpoint, data));
    let out = (spawn_endpoint, &mut started.refusals);
    let built = start_tree_with_clock(
        memory,
        (fs, table),
        out,
        &[file_system_program(server, &server_passed)],
        clock.as_ref(),
    );
    // The tree holds its own copies now; the pool stays, since window slices come from it.
    drop_capabilities(&[block_endpoint, data]);
    if file_block != block_endpoint {
        capability_delete(file_block);
    }
    disk.drop();
    finish_file_service(
        (spawn_endpoint, console),
        built,
        file_endpoint,
        &mut started,
    );
    started
}

/// Make a rendezvous endpoint for one of the file service's programs.
fn rendezvous(memory: u64) -> u64 {
    must(retype_into_kernel_object_from(
        memory,
        moho_abi::object_type::RENDEZVOUS,
    ))
}

/// What each file server is lent, in `FILE_SYSTEM_GRANTS` order, from the endpoint its block
/// channel is badged on, its file endpoint and the shared transfer pages.
fn file_server_passed(
    g: &Endowed,
    (file_block, file_endpoint, data): (u64, u64, u64),
) -> [(u64, u64); 5] {
    [
        (file_block, passing(moho_abi::rights::WRITE)),
        (file_endpoint, passing(moho_abi::rights::READ)),
        (
            data,
            passing(moho_abi::rights::READ | moho_abi::rights::WRITE),
        ),
        (g.fs_page, passing(moho_abi::rights::WRITE)),
        (g.clock_page, passing(moho_abi::rights::READ)),
    ]
}

/// Hand the file service its endpoint when the tree built and both programs said ready, and
/// delete it otherwise.
fn finish_file_service(
    (spawn_endpoint, console): (u64, u64),
    built: Option<usize>,
    file_endpoint: u64,
    started: &mut TreeStarted,
) {
    let Some(supervised) = built else {
        capability_delete(file_endpoint);
        return;
    };
    if await_ready(spawn_endpoint, console, supervised, &mut started.early) {
        started.file_endpoint = Some(file_endpoint);
        started.refused = false;
    } else {
        capability_delete(file_endpoint);
    }
}

/// Start the clock-only tree, after the file service was refused or absent.
fn start_clock_only(
    memory: u64,
    (fs, table): (&nifefs::Fs<'static>, &str),
    spawn_endpoint: u64,
    clock: Option<&ClockService>,
    started: &mut TreeStarted,
) {
    let out = (spawn_endpoint, &mut started.refusals);
    start_tree_with_clock(memory, (fs, table), out, &[], clock);
}

/// The most capabilities passed for `block_driver`: a direct disk's.
const BLOCK_DRIVER_PASSED: usize = 5;

/// **`block_driver`'s plan entry in the making**: what `start_tree` passes it, what each instance
/// maps and starts with, all decided by how the kernel granted the disk.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
struct BlockDriver {
    passed: [(u64, u64); BLOCK_DRIVER_PASSED],
    passed_count: usize,
    grants: [Grant; 4],
    maps: [Map; 3],
    map_count: usize,
    first_arguments: [u64; 3],
    restart_arguments: [u64; 3],
    reset: Option<Reset>,
}

impl BlockDriver {
    fn new(disk: DeviceGrant, block_endpoint: u64, memory: u64) -> Self {
        match disk {
            DeviceGrant::Mediated(trio) => Self::mediated(trio, block_endpoint, memory),
            DeviceGrant::Direct(disk) => Self::direct(disk, block_endpoint),
        }
    }

    fn mediated([transport, interrupt, run]: [u64; 3], block_endpoint: u64, memory: u64) -> Self {
        let physical_address = disk_direct_memory_access_physical_address(run, 0, memory);
        Self {
            passed: [
                (block_endpoint, passing(moho_abi::rights::READ)),
                (interrupt, passing(moho_abi::rights::READ)),
                (transport, passing(moho_abi::rights::WRITE)),
                (
                    run,
                    passing(moho_abi::rights::READ | moho_abi::rights::WRITE),
                ),
                (0, 0),
            ],
            passed_count: 4,
            grants: BLOCK_DRIVER_GRANTS,
            maps: [
                Map {
                    virtual_address: BLOCK_DRIVER_DIRECT_MEMORY_ACCESS_VIRTUAL_ADDRESS,
                    passed: 3,
                    mode: READ_WRITE,
                    ..UNLISTED
                },
                UNLISTED,
                UNLISTED,
            ],
            map_count: 1,
            first_arguments: [BLOCK_SERVER_ROLE, physical_address, 0],
            restart_arguments: [BLOCK_SERVER_ROLE, physical_address, 0],
            reset: None,
        }
    }

    /// The driver reads its role and its handoff from the record, so it starts with no arguments,
    /// and finds its three windows on its startup page. Under `block_driver_restart_probe` the
    /// first one's first word arms it to die in its first marked write.
    fn direct(disk: DirectGrant, block_endpoint: u64) -> Self {
        let read_write = moho_abi::rights::READ | moho_abi::rights::WRITE;
        Self {
            passed: [
                (block_endpoint, passing(moho_abi::rights::READ)),
                (disk.interrupt, passing(moho_abi::rights::READ)),
                (disk.registers, passing(read_write)),
                (disk.run, passing(read_write)),
                (disk.record, passing(moho_abi::rights::READ)),
            ],
            passed_count: BLOCK_DRIVER_PASSED,
            grants: DIRECT_BLOCK_DRIVER_GRANTS,
            maps: [
                Map {
                    virtual_address: DIRECT_REGISTERS_VIRTUAL_ADDRESS,
                    passed: 2,
                    mode: READ_WRITE,
                    kind: driver_process_contract::virtual_io::REGISTER_KIND,
                    pages: disk.register_pages,
                },
                Map {
                    virtual_address: DIRECT_DATA_PLANE_VIRTUAL_ADDRESS,
                    passed: 3,
                    mode: READ_WRITE,
                    kind: driver_process_contract::virtual_io::DATA_PLANE_KIND,
                    pages: disk.run_pages,
                },
                Map {
                    virtual_address: DIRECT_HAND_OFF_VIRTUAL_ADDRESS,
                    passed: 4,
                    mode: moho_abi::address_space::MAP_READ_ONLY as u8,
                    kind: driver_process_contract::virtual_io::DEVICE_HAND_OFF_KIND,
                    pages: 1,
                },
            ],
            map_count: 3,
            first_arguments: [
                u64::from(cfg!(feature = "block_driver_restart_probe")),
                0,
                0,
            ],
            restart_arguments: [0; 3],
            reset: Some(Reset {
                interrupt: 1,
                registers: 2,
                direct_memory_access: 3,
                record: 4,
            }),
        }
    }

    /// The plan entry, for the checked `image`.
    fn program<'a>(&'a self, image: &'a [u8]) -> Supervised<'a> {
        let pages = must(segment_pages(image).ok_or(()))
            + BLOCK_DRIVER_STACK_PAGES
            + INSTANCE_OVERHEAD_PAGES;
        Supervised {
            label: BLOCK_DRIVER_LABEL,
            instance_pages: pages,
            budget_pages: pages + SUB_SERVER_SCRATCH_PAGES,
            stack_pages: BLOCK_DRIVER_STACK_PAGES,
            first_arguments: self.first_arguments,
            restart_arguments: self.restart_arguments,
            passed: &self.passed[..self.passed_count],
            grants: &self.grants,
            maps: &self.maps[..self.map_count],
            reset: self.reset,
            image,
        }
    }
}

/// `rights` with the `GRANT` every hand onward takes.
const fn passing(rights: u64) -> u64 {
    rights | moho_abi::rights::GRANT
}

/// The file server's plan entry, on the block channel and file endpoint in `passed`, in
/// [`FILE_SYSTEM_GRANTS`]'s order.
pub(super) fn file_system_program<'a>(
    server: &'a [u8],
    passed: &'a [(u64, u64)],
) -> Supervised<'a> {
    let pages = must(segment_pages(server).ok_or(()))
        + FILE_SYSTEM_STACK_PAGES
        + FILE_SYSTEM_HEAP_PAGES
        + FILE_SYSTEM_WAKE_UP_PAGES
        + INSTANCE_OVERHEAD_PAGES;
    Supervised {
        label: FILE_SYSTEM_LABEL,
        instance_pages: pages,
        budget_pages: pages + SUB_SERVER_SCRATCH_PAGES,
        stack_pages: FILE_SYSTEM_STACK_PAGES,
        first_arguments: FILE_SYSTEM_FIRST_ARGUMENTS,
        restart_arguments: [0, 0, 0],
        passed,
        grants: &FILE_SYSTEM_GRANTS,
        maps: &FILE_SYSTEM_MAPS,
        reset: None,
        image: server,
    }
}

/// The run's physical base, which the kernel wrote into its page `page`.
pub(super) fn disk_direct_memory_access_physical_address(run: u64, page: u64, memory: u64) -> u64 {
    let [physical_address] = run_page_words(
        run,
        page,
        [DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET],
        memory,
    );
    physical_address
}

/// The words the kernel wrote at byte `offsets` of page `page` of `run`, read through one
/// read-only mapping.
pub(super) fn run_page_words<const N: usize>(
    run: u64,
    page: u64,
    offsets: [u64; N],
    memory: u64,
) -> [u64; N] {
    let rings = must(page_slice(run, page, 1));
    must_ok(map_page_frame(
        rings,
        DISK_DIRECT_MEMORY_ACCESS_PEEK_VIRTUAL_ADDRESS,
        false,
        memory,
    ));
    let words = offsets.map(|offset| {
        assert!(offset + 8 <= process_builder::PAGE);
        // SAFETY: just mapped read-only, one page, and the word is inside it (the assertion).
        unsafe {
            core::ptr::read_unaligned(
                (DISK_DIRECT_MEMORY_ACCESS_PEEK_VIRTUAL_ADDRESS as *const u8)
                    .add(offset as usize)
                    .cast::<u64>(),
            )
        }
    });
    process_builder::give_up_own_page(DISK_DIRECT_MEMORY_ACCESS_PEEK_VIRTUAL_ADDRESS);
    capability_delete(rings);
    words
}

/// `count` pages of `run` from page `first`, in a new slot.
pub(super) fn page_slice(run: u64, first: u64, count: u64) -> Result<u64, ()> {
    let slot = slice_page_frame(run, first, count);
    if slot >= 0 { Ok(slot as u64) } else { Err(()) }
}

/// An instance's grant of passed capability `n` with `rights`.
pub(super) const fn passed(n: u8, rights: u64) -> Grant {
    Grant {
        source: Source::Passed(n),
        rights,
        badge: 0,
    }
}

/// An instance's grant of the tree's report endpoint, which is where both programs say `READY`.
pub(super) const fn report() -> Grant {
    Grant {
        source: Source::Report,
        rights: moho_abi::rights::WRITE,
        badge: 0,
    }
}

/// Take the tree's reports, saying each, until `ready` programs have said `READY` (the clock
/// service in its own word); `false` if the
/// tree said it could not build one or gave one up first. Anything else that comes is kept in
/// `early`, in order, while there is room.
fn await_ready(
    spawn_endpoint: u64,
    console: u64,
    ready: usize,
    early: &mut [Option<(u64, u64, u64, u64)>; EARLY_MAXIMUM],
) -> bool {
    await_reports(spawn_endpoint, console, ready, early, |w0, _| match w0 {
        caretaker_start_conventions::READY | driver_process_contract::clock::READY => Some(true),
        supervision_contract::REPORT_FAILED | supervision_contract::REPORT_SUP_GAVE_UP => {
            Some(false)
        }
        _ => None,
    })
}

/// Keep `message` in the first `None` slot of `early`, dropping it when the array is full.
fn keep_early(
    early: &mut [Option<(u64, u64, u64, u64)>; EARLY_MAXIMUM],
    message: (u64, u64, u64, u64),
) {
    if let Some(slot) = early.iter_mut().find(|slot| slot.is_none()) {
        *slot = Some(message);
    }
}

/// [`await_ready`], with `verdict` saying what each report `(w0, [w1, w2])` means: `Some(true)`
/// for a program ready, `Some(false)` for the service refused, `None` for neither.
pub(super) fn await_reports(
    spawn_endpoint: u64,
    console: u64,
    ready: usize,
    early: &mut [Option<(u64, u64, u64, u64)>; EARLY_MAXIMUM],
    mut verdict: impl FnMut(u64, [u64; 2]) -> Option<bool>,
) -> bool {
    let mut heard = 0;
    while heard < ready {
        let Message {
            w0, w1, w2, badge, ..
        } = receive_message(spawn_endpoint).into_message();
        if badge != spawn_protocol::SUPERVISION_BADGE {
            keep_early(early, (badge, w0, w1, w2));
            continue;
        }
        announce_tree_report(console, w0, w1);
        match verdict(w0, [w1, w2]) {
            Some(true) => heard += 1,
            Some(false) => return false,
            None => {}
        }
    }
    true
}

/// **Word 1 of the block driver's readiness message**, or `None` when the tree failed or gave up
/// first. Announces tree reports through [`await_reports`] and keeps other senders' messages in
/// `early`.
fn await_driver_ready(
    spawn_endpoint: u64,
    console: u64,
    early: &mut [Option<(u64, u64, u64, u64)>; EARLY_MAXIMUM],
) -> Option<u64> {
    let mut word = None;
    let ready = await_reports(spawn_endpoint, console, 1, early, |w0, [w1, _]| match w0 {
        caretaker_start_conventions::READY => {
            word = Some(w1);
            Some(true)
        }
        supervision_contract::REPORT_FAILED | supervision_contract::REPORT_SUP_GAVE_UP => {
            Some(false)
        }
        _ => None,
    });
    ready.then_some(word).flatten()
}
