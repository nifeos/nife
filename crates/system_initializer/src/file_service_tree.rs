//! **The file service, started in the supervision tree** (milestone 811 (the boot services leave
//! the kernel), step 2): on a boot whose kernel granted the filesystem disk unmounted
//! ([`Devices::file_system_disk`]), the progenitor makes the two endpoints between the block
//! driver, the filesystem server and its clients, and hands the disk to the tree, whose spawners
//! build both programs and rebuild either after a fault. Fork 5, ruled 2026-11-29 UTC: each
//! program's spawner holds its device capabilities and the filesystem server's file endpoint, and
//! the progenitor keeps none of them but the endpoint its clients call.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.

use process_builder::supervision_tree::Program as Supervised;
use supervision_contract::tree_plan::{Grant, Map, Source, WindowKind};

use super::*;

/// Where this process briefly maps the filesystem disk's rings page to read
/// [`DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`] back out, as
/// [`RNG_DMA_PEEK_VA`] does for entropy's.
const DISK_DIRECT_MEMORY_ACCESS_PEEK_VIRTUAL_ADDRESS: u64 =
    moho_abi::layout::PAIR_PAGES.page(0x0fa0_0000).start();

/// `block_driver`'s block-server role. Must match `components/src/block_driver.rs`'s
/// `VIRTUAL_IO_BLK_SERVER`.
const BLOCK_SERVER_ROLE: u64 = 32;

/// Where `block_driver` maps its DMA run. Must match `components/src/block_driver_roles.rs`'s
/// `DIRECT_MEMORY_ACCESS_BASE_VIRTUAL_ADDRESS`.
const BLOCK_DRIVER_DIRECT_MEMORY_ACCESS_VIRTUAL_ADDRESS: u64 =
    moho_abi::layout::PAIR_PAGES.page(0x0090_0000).start();

/// Where `redoxfs_server` maps the block channel, the client-window pool above it, and the clock
/// page. Must match `redoxfs_server/src/bin/redoxfs_server.rs`'s `BLK_PAGE`, `FILE_PAGE` and
/// `CLOCK_VA`.
pub(super) const BLOCK_CHANNEL_VIRTUAL_ADDRESS: u64 =
    moho_abi::layout::SERVICE_WINDOWS.page(0x5000_0000).start();
pub(super) const FILE_CHANNEL_VIRTUAL_ADDRESS: u64 =
    BLOCK_CHANNEL_VIRTUAL_ADDRESS + file_system_contract::block::MAXIMUM_TRANSFER_BYTES as u64;
const FILE_SYSTEM_CLOCK_VIRTUAL_ADDRESS: u64 =
    moho_abi::layout::PAIR_PAGES.page(0x00c0_0000).start();

/// `redoxfs_server`'s heap, which it retypes from its own region. Must match its `HEAP_MAXIMUM`.
const FILE_SYSTEM_HEAP_PAGES: u64 = 8 * 1024 * 1024 / process_builder::PAGE;

/// `redoxfs_server`'s stack: RedoxFS overflows one page on its first `open`, and 96 more is what
/// the kernel gave it while it started the server.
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
const BLOCK_DRIVER_MAPS: [Map; 1] = [Map {
    virtual_address: BLOCK_DRIVER_DIRECT_MEMORY_ACCESS_VIRTUAL_ADDRESS,
    passed: 3,
    mode: READ_WRITE,
    ..UNLISTED
}];

/// What each `redoxfs_server` is lent, in its slot order (its heap, the block channel, file
/// requests, readiness, the clock), and what it maps.
const FILE_SYSTEM_GRANTS: [Grant; 5] = [
    Grant {
        source: Source::OwnRegion,
        rights: moho_abi::rights::SPEND_ONLY,
        badge: 0,
    },
    passed(0, moho_abi::rights::WRITE),
    passed(1, moho_abi::rights::READ),
    report(),
    passed(4, moho_abi::rights::READ),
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
/// die at its second write after one block, tearing half of it (`redoxfs_server`'s crash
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
    /// Messages that came on the spawn endpoint while this process waited, `(badge, w0, w1)`,
    /// for the spawn loop to take as if they had come later.
    pub(super) early: [Option<(u64, u64, u64)>; EARLY_MAXIMUM],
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
    /// A second virtio disk, [`Devices::file_system_disk`]'s trio.
    VirtualIo([u64; 3]),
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
    let [transport, interrupt, run] = match disk {
        GrantedDisk::Absent => {
            let out = (spawn_endpoint, &mut started.refusals);
            start_tree_with_clock(memory, (fs, table), out, &[], clock.as_ref());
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
    let images = (
        vouched_image((fs, table), "block_driver"),
        vouched_image((fs, table), "redoxfs_server"),
    );
    let (Some(driver), Some(server)) = images else {
        started.refusals.file_service =
            Some(b"progenitor: no file service (block_driver or redoxfs_server not vouched)\n");
        drop_capabilities(&[transport, interrupt, run]);
        let out = (spawn_endpoint, &mut started.refusals);
        start_tree_with_clock(memory, (fs, table), out, &[], clock.as_ref());
        return started;
    };
    let rendezvous = || {
        must(retype_into_kernel_object_from(
            memory,
            moho_abi::object_type::RENDEZVOUS,
        ))
    };
    let block_endpoint = rendezvous();
    let file_endpoint = rendezvous();
    let physical_address = disk_direct_memory_access_physical_address(run, 0, memory);
    let data = must(page_slice(
        run,
        1,
        file_system_contract::block::TRANSFER_BLOCKS as u64,
    ));

    let rights = |r: u64| r | moho_abi::rights::GRANT;
    let driver_passed = [
        (block_endpoint, rights(moho_abi::rights::READ)),
        (interrupt, rights(moho_abi::rights::READ)),
        (transport, rights(moho_abi::rights::WRITE)),
        (
            run,
            rights(moho_abi::rights::READ | moho_abi::rights::WRITE),
        ),
    ];
    let server_passed = [
        (block_endpoint, rights(moho_abi::rights::WRITE)),
        (file_endpoint, rights(moho_abi::rights::READ)),
        (
            data,
            rights(moho_abi::rights::READ | moho_abi::rights::WRITE),
        ),
        (g.fs_page, rights(moho_abi::rights::WRITE)),
        (g.clock_page, rights(moho_abi::rights::READ)),
    ];
    let programs = file_service_programs(
        (driver, server),
        &driver_passed,
        &server_passed,
        physical_address,
    );
    let out = (spawn_endpoint, &mut started.refusals);
    let built = start_tree_with_clock(memory, (fs, table), out, &programs, clock.as_ref());
    // The tree holds its own copies now; the pool stays, since window slices come from it.
    drop_capabilities(&[block_endpoint, data, transport, interrupt, run]);
    let Some(supervised) = built else {
        capability_delete(file_endpoint);
        return started;
    };
    if await_ready(spawn_endpoint, console, supervised, &mut started.early) {
        started.file_endpoint = Some(file_endpoint);
        started.refused = false;
    } else {
        capability_delete(file_endpoint);
    }
    started
}

/// The two programs' plan entries: `block_driver` serving the disk at `physical_address`, and
/// `redoxfs_server` on it, each lent the capabilities `start_tree` passes it.
fn file_service_programs<'a>(
    (driver, server): (&'a [u8], &'a [u8]),
    driver_passed: &'a [(u64, u64)],
    server_passed: &'a [(u64, u64)],
    physical_address: u64,
) -> [Supervised<'a>; 2] {
    let driver_pages = must(segment_pages(driver).ok_or(())) + 1 + INSTANCE_OVERHEAD_PAGES;
    [
        Supervised {
            label: BLOCK_DRIVER_LABEL,
            instance_pages: driver_pages,
            budget_pages: driver_pages + SUB_SERVER_SCRATCH_PAGES,
            stack_pages: 1,
            first_arguments: [BLOCK_SERVER_ROLE, physical_address, 0],
            restart_arguments: [BLOCK_SERVER_ROLE, physical_address, 0],
            passed: driver_passed,
            grants: &BLOCK_DRIVER_GRANTS,
            maps: &BLOCK_DRIVER_MAPS,
            image: driver,
        },
        file_system_program(server, server_passed),
    ]
}

/// `redoxfs_server`'s plan entry, on the block channel and file endpoint in `passed`, in
/// [`FILE_SYSTEM_GRANTS`]'s order.
pub(super) fn file_system_program<'a>(
    server: &'a [u8],
    passed: &'a [(u64, u64)],
) -> Supervised<'a> {
    let pages = must(segment_pages(server).ok_or(()))
        + FILE_SYSTEM_STACK_PAGES
        + FILE_SYSTEM_HEAP_PAGES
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
    early: &mut [Option<(u64, u64, u64)>; EARLY_MAXIMUM],
) -> bool {
    await_reports(spawn_endpoint, console, ready, early, |w0, _| match w0 {
        file_system_contract::start_conventions::READY | driver_process_contract::clock::READY => {
            Some(true)
        }
        supervision_contract::REPORT_FAILED | supervision_contract::REPORT_SUP_GAVE_UP => {
            Some(false)
        }
        _ => None,
    })
}

/// [`await_ready`], with `verdict` saying what each report `(w0, [w1, w2])` means: `Some(true)`
/// for a program ready, `Some(false)` for the service refused, `None` for neither.
pub(super) fn await_reports(
    spawn_endpoint: u64,
    console: u64,
    ready: usize,
    early: &mut [Option<(u64, u64, u64)>; EARLY_MAXIMUM],
    verdict: impl Fn(u64, [u64; 2]) -> Option<bool>,
) -> bool {
    let mut heard = 0;
    let mut kept = 0;
    while heard < ready {
        let Message {
            w0, w1, w2, badge, ..
        } = receive_message(spawn_endpoint).into_message();
        if badge != spawn_protocol::SUPERVISION_BADGE {
            if let Some(slot) = early.get_mut(kept) {
                *slot = Some((badge, w0, w1));
                kept += 1;
            }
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
