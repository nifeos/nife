//! **The NVMe disk, served in the supervision tree** (milestone 811 (the boot services leave the
//! kernel), step 3): on a boot whose kernel granted the controller unmounted
//! ([`Devices::non_volatile_memory_express_disk`]), the progenitor makes the endpoints
//! between the driver's two processes, the filesystem server, the disk tree and their clients,
//! and hands the controller to the tree, whose spawners build all four and rebuild any after a
//! fault. As in [`file_service_tree`](super::file_service_tree), each program's spawner holds its
//! capabilities and the progenitor keeps only the endpoints its clients call (fork 5, ruled
//! 2026-11-29 UTC).
//!
//! The admin process maps BAR0's register page and doorbell page as one window, and the data
//! plane maps the doorbell page alone: the kernel grants them as two frames because a frame maps
//! whole. The data plane asks the admin process for its queue pair (fork 7, ruled A).
//!
//! On a boot a chooser started from this disk, the progenitor then confirms that slot, as the
//! kernel does on the disk it mounts itself: once every program in the tree has reported ready, it
//! runs `system_installer` in its confirm role on the installer's own window of the run. The slot
//! is the word the kernel wrote beside the run's physical base (fork 8, ruled A).
//!
//! # BUGS
//!
//! - A rebuilt admin process resets the controller under a data plane that does not know, which
//!   then waits for a completion nothing will make.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-nvme-arm.

use driver_process_contract::non_volatile_memory_express::{
    self as contract, ADMINISTRATION_PAGES, ADMINISTRATION_WINDOW_PAGES, AdministrationReport,
    DATA_PLANE_PAGES, FIRST_TRANSFER_PAGE, REGISTER_PAGES, TRANSFER_PAGES, administration_slots,
    data_plane_slots,
};
use moho_abi::file_system::{CLIENT_WINDOWS, TRANSFER_PAGES as CLIENT_WINDOW_PAGES};
use process_builder::supervision_tree::Program as Supervised;
use supervision_contract::tree_plan::{Grant, Map, Source};

use super::*;

/// Where the admin process maps BAR0's two pages, and then its window of the run. Any addresses
/// would do, since both are listed on its startup page; these are the kernel's.
const REGISTERS_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0098_0000))
    .start()
    .get();
const ADMINISTRATION_QUEUES_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x009c_0000))
    .start()
    .get();
const _: () = assert!(
    REGISTERS_VIRTUAL_ADDRESS + REGISTER_PAGES * process_builder::PAGE
        <= ADMINISTRATION_QUEUES_VIRTUAL_ADDRESS
);
// The register window is the kernel's register frame, then its doorbell frame.
const _: () = assert!(REGISTER_PAGES == 2);

/// Where the data plane maps its pages of the run, and then the doorbell page; listed on its
/// startup page too.
const DATA_PLANE_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0098_0000))
    .start()
    .get();
const DOORBELL_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x009c_0000))
    .start()
    .get();
const _: () = assert!(
    DATA_PLANE_VIRTUAL_ADDRESS + DATA_PLANE_PAGES * process_builder::PAGE
        <= DOORBELL_VIRTUAL_ADDRESS
);

/// The admin process's stack: its bring-up carries 64-byte commands and the IDENTIFY bytes by
/// value, and in a debug build one page overflowed.
const ADMINISTRATION_STACK_PAGES: u64 = 4;

/// The data plane's stack: `PartitionTable::parse` and the walk took 4,776 bytes in a debug build
/// on x86_64, and the tests run debug components, so it gets four pages as the admin process has.
const DATA_PLANE_STACK_PAGES: u64 = 4;

/// Labels the spawners stamp on each program's supervision capability, past the file service's.
const ADMINISTRATION_LABEL: u64 = 3;
const DATA_PLANE_LABEL: u64 = 4;
const DISK_TREE_LABEL: u64 = 5;

/// What the admin process is lent, in `administration_slots` order, and what it maps: the
/// register and doorbell frames as one window, then the run's first pages.
const ADMINISTRATION_GRANTS: [Grant; 2] = [report(), passed(0, moho_abi::rights::READ)];
const _: () = assert!(administration_slots::REPORT == 0 && administration_slots::CONTROL == 1);
const ADMINISTRATION_MAPS: [Map; 3] = [
    Map {
        virtual_address: REGISTERS_VIRTUAL_ADDRESS,
        passed: 1,
        mode: READ_WRITE,
        kind: contract::REGISTER_KIND,
        pages: REGISTER_PAGES as u32,
    },
    Map {
        virtual_address: REGISTERS_VIRTUAL_ADDRESS + process_builder::PAGE,
        passed: 2,
        mode: READ_WRITE,
        ..UNLISTED
    },
    Map {
        virtual_address: ADMINISTRATION_QUEUES_VIRTUAL_ADDRESS,
        passed: 3,
        mode: READ_WRITE,
        kind: contract::ADMINISTRATION_QUEUE_KIND,
        pages: ADMINISTRATION_WINDOW_PAGES as u32,
    },
];

/// What each data plane is lent, in `data_plane_slots` order, and what it maps.
const DATA_PLANE_GRANTS: [Grant; 3] = [
    passed(0, moho_abi::rights::READ),
    report(),
    Grant {
        source: Source::Passed(1),
        rights: moho_abi::rights::WRITE,
        badge: contract::DATA_PLANE_BADGE,
    },
];
const _: () = assert!(
    data_plane_slots::REQUEST == 0
        && data_plane_slots::READY == 1
        && data_plane_slots::CONTROL == 2
);
const DATA_PLANE_MAPS: [Map; 2] = [
    Map {
        virtual_address: DATA_PLANE_VIRTUAL_ADDRESS,
        passed: 2,
        mode: READ_WRITE,
        kind: contract::DATA_PLANE_KIND,
        pages: DATA_PLANE_PAGES as u32,
    },
    Map {
        virtual_address: DOORBELL_VIRTUAL_ADDRESS,
        passed: 3,
        mode: READ_WRITE,
        kind: contract::DOORBELL_KIND,
        pages: 1,
    },
];

/// What each disk tree is lent, in `components/src/disk_tree.rs`'s slot order (the disk, badged
/// with its own window; its requests; readiness), and what it maps: its window of the run
/// read-only, since the controller fills it and the server only copies out, then the client
/// windows, the first of which is the file service's window 0, so the shell's one page serves
/// both trees.
const DISK_TREE_GRANTS: [Grant; 3] = [
    Grant {
        source: Source::Passed(0),
        rights: moho_abi::rights::WRITE,
        badge: contract::DISK_TREE_WINDOW,
    },
    passed(1, moho_abi::rights::READ),
    report(),
];
const DISK_TREE_MAPS: [Map; 3] = [
    Map {
        virtual_address: BLOCK_CHANNEL_VIRTUAL_ADDRESS,
        passed: 2,
        mode: moho_abi::address_space::MAP_READ_ONLY as u8,
        ..UNLISTED
    },
    Map {
        virtual_address: FILE_CHANNEL_VIRTUAL_ADDRESS,
        passed: 3,
        mode: READ_WRITE,
        ..UNLISTED
    },
    Map {
        virtual_address: FILE_CHANNEL_VIRTUAL_ADDRESS
            + CLIENT_WINDOW_PAGES as u64 * process_builder::PAGE,
        passed: 4,
        mode: READ_WRITE,
        ..UNLISTED
    },
];

/// **Start the supervision tree with the NVMe driver, the file service and the disk tree in it**,
/// and the clock service when `clock` is planned, and wait until every one is ready;
/// [`start_tree`](super::start_tree)'s arm for [`GrantedDisk::NonVolatileMemoryExpress`], whose
/// controller is `disk` and whose disk tree pool is at `tree_pool`.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-nvme-arm.
#[inline(never)]
pub(super) fn start_tree(
    g: &Endowed,
    memory: u64,
    (fs, table): (&nifefs::Fs<'static>, &str),
    (spawn_endpoint, tree_pool, clock): (u64, u64, Option<&ClockService>),
    disk: [u64; 3],
    (console, mut started): (u64, TreeStarted),
) -> TreeStarted {
    started.refused = true;
    let images = (
        vouched_image((fs, table), "non_volatile_memory_express"),
        vouched_image((fs, table), super::file_service_tree::FILE_SERVER),
        vouched_image((fs, table), "disk_tree"),
    );
    let (Some(driver), Some(server), Some(disk_tree)) = images else {
        started.refusals.file_service = Some(
            b"progenitor: no file service (non_volatile_memory_express, ext4_server_program or disk_tree not vouched)\n",
        );
        drop_capabilities(&disk);
        capability_delete(tree_pool);
        let out = (spawn_endpoint, &mut started.refusals);
        start_tree_with_clock(memory, (fs, table), out, &[], clock);
        return started;
    };
    let endpoints = Endpoints::new(memory);
    let pages = Pages::slice(g, disk[2], memory, tree_pool);
    // Taken before the run and the request endpoint are dropped below; spent only once the tree
    // is ready, so a slot is never confirmed on a boot whose disk did not come up.
    let confirmation = pages.boot_slot.map(|(slot, window)| Confirmation {
        slot,
        request: must(badged(endpoints.request, contract::INSTALLER_WINDOW)),
        window,
    });
    let passed = endpoints.passed(g, disk, &pages);
    let programs = programs((driver, server, disk_tree), &passed, pages.physical_address);
    let out = (spawn_endpoint, &mut started.refusals);
    let built = start_tree_with_clock(memory, (fs, table), out, &programs, clock);
    // The tree holds its own copies now. The pools stay, since window slices come from them.
    drop_capabilities(&disk);
    pages.drop();
    capability_delete(endpoints.control);
    capability_delete(endpoints.request);
    capability_delete(endpoints.data_partition);
    let ready = built.is_some_and(|supervised| {
        await_reports(
            spawn_endpoint,
            console,
            supervised,
            &mut started.early,
            verdict,
        )
    });
    if let Some(confirmation) = confirmation {
        if ready {
            confirm_boot_slot(confirmation, memory, (fs, table), console);
        } else {
            drop_capabilities(&[confirmation.request, confirmation.window]);
        }
    }
    if ready {
        started.file_endpoint = Some(endpoints.file);
        started.disk_tree = Some(MountedTreeGrant {
            ep: endpoints.disk_tree,
            pool: tree_pool,
        });
        started.refused = false;
    } else {
        drop_capabilities(&[endpoints.file, endpoints.disk_tree, tree_pool]);
    }
    started
}

/// What one report from the tree means while it brings the disk up: a program ready, or the
/// service refused. The admin process says ready in its own words, and the clock service in its
/// own word; the others say [`caretaker_start_conventions::READY`]. Anything this boot cannot read
/// refuses the service, since the data plane and the disk tree each say a refusal in words of
/// their own and may not exit after.
fn verdict(w0: u64, [w1, w2]: [u64; 2]) -> Option<bool> {
    match w0 {
        caretaker_start_conventions::READY | driver_process_contract::clock::READY => Some(true),
        supervision_contract::REPORT_CONSTRUCTION_AUTHORITY_DROPPED
        | supervision_contract::REPORT_SERVER_RAN
        | supervision_contract::REPORT_SUP_SAW_DEATH => None,
        _ => Some(matches!(
            AdministrationReport::unpack([w0, w1, w2]),
            Some(AdministrationReport::Ready { .. })
        )),
    }
}

/// The endpoints between the four programs and the clients, made from `memory`.
struct Endpoints {
    /// The disk's requests: the data plane receives, every client calls.
    request: u64,
    /// The disk's requests badged [`contract::DATA_PARTITION_BADGE`]: the file server calls this,
    /// so it sees the Moho data partition as the whole device and nothing else.
    data_partition: u64,
    /// The admin process's control: it receives, the data plane asks for its queue pair.
    control: u64,
    /// The file service's, which its clients call.
    file: u64,
    /// The disk tree's, which its clients call.
    disk_tree: u64,
}

impl Endpoints {
    fn new(memory: u64) -> Self {
        let rendezvous = || {
            must(retype_into_kernel_object_from(
                memory,
                moho_abi::object_type::RENDEZVOUS,
            ))
        };
        let request = rendezvous();
        Self {
            request,
            data_partition: must(badged(request, contract::DATA_PARTITION_BADGE)),
            control: rendezvous(),
            file: rendezvous(),
            disk_tree: rendezvous(),
        }
    }

    /// Each program's passed capabilities, `(slot, rights)`, every one with `GRANT` so its spawner
    /// can hand it on.
    fn passed(&self, g: &Endowed, [registers, doorbells, _]: [u64; 3], pages: &Pages) -> Passed {
        use moho_abi::rights::{GRANT, READ, WRITE};
        let device = READ | WRITE | GRANT;
        Passed {
            administration: [
                (self.control, READ | GRANT),
                (registers, device),
                (doorbells, device),
                (pages.administration, device),
            ],
            data_plane: [
                (self.request, READ | GRANT),
                (self.control, WRITE | GRANT),
                (pages.data_plane, device),
                (doorbells, device),
            ],
            file_system: [
                (self.data_partition, WRITE | GRANT),
                (self.file, READ | GRANT),
                (pages.file_system_window, device),
                (g.fs_page, WRITE | GRANT),
                (g.clock_page, READ | GRANT),
            ],
            disk_tree: [
                (self.request, WRITE | GRANT),
                (self.disk_tree, READ | GRANT),
                (pages.disk_tree_window, READ | GRANT),
                (pages.shared_window, WRITE | GRANT),
                (pages.disk_tree_windows, WRITE | GRANT),
            ],
        }
    }
}

/// [`Endpoints::passed`]: each program's, in its grants' `Source::Passed` order.
struct Passed {
    administration: [(u64, u64); 4],
    data_plane: [(u64, u64); 4],
    file_system: [(u64, u64); 5],
    disk_tree: [(u64, u64); 5],
}

/// The slices of the run and the pools the programs map, each in a new slot, and the run's
/// physical base.
struct Pages {
    physical_address: u64,
    /// The run's first [`ADMINISTRATION_WINDOW_PAGES`].
    administration: u64,
    /// The run from [`ADMINISTRATION_PAGES`] on.
    data_plane: u64,
    /// The transfer windows of the file service and of the disk tree.
    file_system_window: u64,
    disk_tree_window: u64,
    /// The file service's window 0, the disk tree's too.
    shared_window: u64,
    /// The disk tree's pool past its window 0.
    disk_tree_windows: u64,
    /// The slot a chooser started this boot from, and the installer's window to confirm it on;
    /// `None` on a boot no chooser started. Not dropped with the rest.
    boot_slot: Option<(u64, u64)>,
}

impl Pages {
    fn slice(g: &Endowed, run: u64, memory: u64, tree_pool: u64) -> Self {
        let window = |w: u64| {
            must(page_slice(
                run,
                ADMINISTRATION_PAGES + FIRST_TRANSFER_PAGE + w * TRANSFER_PAGES,
                TRANSFER_PAGES,
            ))
        };
        let client_window_pages = CLIENT_WINDOW_PAGES as u64;
        let [physical_address, boot_slot] = run_page_words(
            run,
            contract::PHYSICAL_BASE_PAGE,
            [
                moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET,
                contract::BOOT_SLOT_WORD_OFFSET,
            ],
            memory,
        );
        Self {
            physical_address,
            administration: must(page_slice(run, 0, ADMINISTRATION_WINDOW_PAGES)),
            data_plane: must(page_slice(run, ADMINISTRATION_PAGES, DATA_PLANE_PAGES)),
            file_system_window: window(contract::FILESYSTEM_WINDOW),
            disk_tree_window: window(contract::DISK_TREE_WINDOW),
            shared_window: must(page_slice(g.fs_page, 0, client_window_pages)),
            disk_tree_windows: must(page_slice(
                tree_pool,
                client_window_pages,
                (CLIENT_WINDOWS as u64 - 1) * client_window_pages,
            )),
            boot_slot: boot_slot
                .checked_sub(1)
                .map(|slot| (slot, window(contract::INSTALLER_WINDOW))),
        }
    }

    fn drop(&self) {
        drop_capabilities(&[
            self.administration,
            self.data_plane,
            self.file_system_window,
            self.disk_tree_window,
            self.shared_window,
            self.disk_tree_windows,
        ]);
    }
}

/// The four programs' plan entries: the admin process and the data plane from the one driver
/// image, both told the run is at `physical_address`, then the file server and the disk tree.
fn programs<'a>(
    (driver, server, disk_tree): (&'a [u8], &'a [u8], &'a [u8]),
    passed: &'a Passed,
    physical_address: u64,
) -> [Supervised<'a>; 4] {
    let driver_pages = must(segment_pages(driver).ok_or(())) + INSTANCE_OVERHEAD_PAGES;
    let administration_pages = driver_pages + ADMINISTRATION_STACK_PAGES;
    let administration_arguments = [contract::ADMINISTRATION_ROLE, physical_address, 0];
    // PHYSICAL, both: queue creation and PRP fields name physical pages.
    let data_plane_arguments = [
        contract::DATA_PLANE_ROLE,
        physical_address + ADMINISTRATION_PAGES * process_builder::PAGE,
        0,
    ];
    let disk_tree_pages = must(segment_pages(disk_tree).ok_or(())) + 1 + INSTANCE_OVERHEAD_PAGES;
    [
        Supervised {
            label: ADMINISTRATION_LABEL,
            instance_pages: administration_pages,
            budget_pages: administration_pages + SUB_SERVER_SCRATCH_PAGES,
            stack_pages: ADMINISTRATION_STACK_PAGES,
            first_arguments: administration_arguments,
            restart_arguments: administration_arguments,
            passed: &passed.administration,
            grants: &ADMINISTRATION_GRANTS,
            maps: &ADMINISTRATION_MAPS,
            reset: None,
            image: driver,
        },
        Supervised {
            label: DATA_PLANE_LABEL,
            instance_pages: driver_pages + DATA_PLANE_STACK_PAGES,
            budget_pages: driver_pages + DATA_PLANE_STACK_PAGES + SUB_SERVER_SCRATCH_PAGES,
            stack_pages: DATA_PLANE_STACK_PAGES,
            first_arguments: data_plane_arguments,
            restart_arguments: data_plane_arguments,
            passed: &passed.data_plane,
            grants: &DATA_PLANE_GRANTS,
            maps: &DATA_PLANE_MAPS,
            reset: None,
            image: driver,
        },
        file_system_program(server, &passed.file_system),
        Supervised {
            label: DISK_TREE_LABEL,
            instance_pages: disk_tree_pages,
            budget_pages: disk_tree_pages + SUB_SERVER_SCRATCH_PAGES,
            stack_pages: 1,
            first_arguments: [0, 0, 0],
            restart_arguments: [0, 0, 0],
            passed: &passed.disk_tree,
            grants: &DISK_TREE_GRANTS,
            maps: &DISK_TREE_MAPS,
            reset: None,
            image: disk_tree,
        },
    ]
}

/// What confirming the boot slot takes from the tree's wiring: the slot, a copy of the disk's
/// request endpoint badged with the installer's window, and that window of the run.
struct Confirmation {
    slot: u64,
    request: u64,
    window: u64,
}

/// `system_installer`'s stack, below the one page every child has: its 16 KiB entry array is in
/// `.bss`, and this is what the kernel gives it.
const CONFIRM_STACK_PAGES: u64 = 1 + 8;

/// The untyped `system_installer` spends on the page tables of the one page it maps, the
/// kernel's figure.
const CONFIRM_BUDGET_PAGES: u64 = 64;

/// **Say that this boot worked**, so an upgrade that came up is not rolled back once its tries run
/// out: run `system_installer` in [`ROLE_CONFIRM`](boot_slot::install::ROLE_CONFIRM) on
/// `confirmation`, wait for its verdict, and say it on `console` in the kernel's words, which the
/// install, confirm and rollback gates read. Every capability in `confirmation` is gone after.
///
/// The installer writes only the partition table, which the filesystem server never reads after
/// mounting, and stages its blocks in a window no other program maps.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-nvme-arm.
#[inline(never)]
fn confirm_boot_slot(
    confirmation: Confirmation,
    memory: u64,
    (fs, table): (&nifefs::Fs<'static>, &str),
    console: u64,
) {
    use boot_slot::install::{self, R_CONFIRMED, R_DISK_FAILED, R_NO_SLOT};
    let Confirmation {
        slot,
        request,
        window,
    } = confirmation;
    let image = vouched_image((fs, table), "system_installer")
        .and_then(|bytes| Some((static_elf::Elf::parse(bytes).ok()?, segment_pages(bytes)?)));
    let Some((elf, image_pages)) = image else {
        drop_capabilities(&[request, window]);
        say_boot_slot(
            console,
            slot,
            b" cannot be confirmed: the archive has no system_installer.",
            None,
        );
        return;
    };
    let report = must(retype_into_kernel_object_from(
        memory,
        moho_abi::object_type::RENDEZVOUS,
    ));
    let region = must(memory_region_split(
        memory,
        image_pages + CONFIRM_STACK_PAGES + INSTANCE_OVERHEAD_PAGES,
    ));
    let budget = must(memory_region_split(memory, CONFIRM_BUDGET_PAGES));
    use moho_abi::rights::{READ, SPEND_ONLY, WRITE};
    let child = must(build_child(
        memory,
        region,
        &elf,
        &ChildEndowment {
            capabilities: &[(report, WRITE), (request, WRITE)],
            placed: &[
                (install::BUDGET_SLOT, budget, SPEND_ONLY),
                (install::WINDOW_SLOT, window, READ | WRITE),
            ],
            // A fault arrives here as a report that is no verdict, and is said as a refusal.
            fault: Some(report),
            stack_pages: CONFIRM_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    ));
    const _: () = assert!(install::REPORT_SLOT == 0 && install::BLOCK_SLOT == 1);
    drop_capabilities(&[request, window, budget]);
    must_ok(start_child(child, install::ROLE_CONFIRM, slot, 0));
    let (verdict, w1, w2) = receive(report);
    reclaim(region);
    capability_delete(report);
    match verdict {
        R_CONFIRMED if w2 == 0 => {
            say_boot_slot(
                console,
                slot,
                b" was already confirmed; nothing written.",
                None,
            );
        }
        R_CONFIRMED => {
            say_boot_slot(
                console,
                slot,
                b" confirmed. This upgrade will not roll back.",
                None,
            );
        }
        R_NO_SLOT => say_boot_slot(
            console,
            slot,
            b" is not on this disk; NOT confirmed. Boot slots found: ",
            Some(w1),
        ),
        R_DISK_FAILED => say_boot_slot(
            console,
            slot,
            b" NOT confirmed. This boot will roll back. The disk failed at step ",
            Some(w1),
        ),
        _ => say_boot_slot(
            console,
            slot,
            b" NOT confirmed. This boot will roll back. system_installer answered ",
            Some(verdict),
        ),
    }
}

/// One `  boot slot   : slot N...` line on the console, as the kernel says it, with `number` in
/// decimal at its end.
fn say_boot_slot(console: u64, slot: u64, tail: &[u8], number: Option<u64>) {
    let mut line = [0u8; 128];
    let head = b"  boot slot   : slot ";
    line[..head.len()].copy_from_slice(head);
    let mut n = head.len();
    n += render_decimal(slot, &mut line[n..]);
    line[n..n + tail.len()].copy_from_slice(tail);
    n += tail.len();
    if let Some(number) = number {
        n += render_decimal(number, &mut line[n..]);
    }
    line[n] = b'\n';
    kernel_line(console, &line[..n + 1]);
    user_mode_runtime::send(
        console,
        system_log_contract::console::OPERATION_FLUSH << 56,
        0,
        0,
    );
}
