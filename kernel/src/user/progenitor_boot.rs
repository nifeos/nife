//! **Booting the progenitor**: loading it, measuring it and endowing it with the boot capability
//! set. See nifeos/record:notes/progenitor-boot.md.
//!
//! Name: provisional (milestone 872's lane, 2026-10-11 UTC; §281 (the kernel's user-mode file
//! splits into child modules of `user`)).

use boot_information_contract::Kind;
use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::boot_information::{BootInformation, FixedSlot, grant_fixed};
use super::*;
use crate::capability_object::{
    INTERFACE_RIGHTS, Rights, page_frame_capability, page_frame_run_capability, page_frame_run_len,
    rendezvous_capability,
};

/// **The archive entry the kernel enters as the first process**, on every architecture: one name,
/// one binary, one program (milestone 266 (one progenitor, on all three architectures)).
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub const PROGENITOR_ENTRY: &str = measured_boot::PROGENITOR;

/// The progenitor's stack, in pages (19d.2c): it loads whole ELFs with deep call chains, so its
/// stack is larger than an ordinary process's one page. The ELF child builders and the riscv64
/// serial driver share this constant and are far shallower.
///
/// Fifteen pages (60 KiB), from `crate::progenitor_stack`'s measured peaks on
/// `script/swish-check`. Debug is the deep build, at 42 to 44 KB after `jig rollback` on all three
/// architectures, and the gauge's floor (`progenitor_stack::HEADROOM_FLOOR`, 8 KiB) is what fails
/// `swish-check`. nifeos/record:notes/stack/progenitor-stack.md has the frames and the tables.
///
/// **Fifteen since nifeos/nife#4884**: the spawn endpoint keeps each held job's region capability
/// (a third word per held label) and a `retired` table of the slots a release, a reap or an
/// eviction gives up, and those two tables live in the endpoint, which lives in this stack's
/// frame. The measured aarch64 peak went from 47992 to 50040 bytes of a 57344-byte stack after
/// `jig install ./seeker.nifepkg`, 7304 spare, under the 8192-byte floor the gauge keeps; the
/// first fourteen pages were sized for the 42-44 KB peaks above. Fifteen pages leave that peak
/// 11400 bytes, so the floor is a floor again rather than the ceiling.
///
/// Name: ratified 2026-10-18, replacing `INIT_STACK_PAGES`.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub const PROGENITOR_STACK_PAGES: u64 = 15;

/// The page tables the progenitor's own address space spends on the windows it resets a direct
/// device through: `process_builder::device_reset::TABLE_PAGES`, which the kernel does not link.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
const DEVICE_RESET_TABLE_PAGES: u64 = 3;
const _: () = assert!(PROGENITOR_STACK_PAGES <= moho_abi::layout::MAXIMUM_STACK_PAGES);

/// **Boot the system: load the progenitor and start it as the first process, on every
/// architecture.**
///
/// `archive` is the initial ramdisk, which must hold [`PROGENITOR_ENTRY`]. This measures the
/// progenitor, builds its address space (its segments, a deep stack and the whole archive
/// read-only), endows it with the boot capability set and starts it, without blocking. The slot
/// layout is one on all three architectures (nifeos/record:notes/progenitor-boot.md has it).
///
/// Returns the progenitor's thread, or the [`LoadError`] that refused its image.
///
/// Name: ratified 2026-09-15 (calef, this header): `boot` the verb, `progenitor` the noun it acts
/// on, greppable with [`PROGENITOR_ENTRY`]. Refused `boot_via_progenitor`
/// (its `via` disambiguated a separate aarch64 boot path that no longer exists).
// One caller, `boot.rs`'s `hand_over`, which all three architectures reach. The `allow` is kept for
// the configurations that do not: a `soak` or `job_mix` build replaces the hand-off with its own
// workload, and `test`/`bench` park before it.
#[cfg_attr(
    any(
        test,
        feature = "bench",
        feature = "soak_test",
        feature = "job_mix",
        feature = "disk_throughput",
        feature = "network_bench"
    ),
    allow(dead_code)
)]
pub fn boot_progenitor(archive: &'static [u8]) -> Result<crate::thread::ThreadId, LoadError> {
    // From the machine's description when it gave one, else QEMU virt's constant. The source is
    // printed so a bench transcript names it (a wrong PLIC source cost a boot on the JH7110).
    let (uart_interrupt_number, uart_interrupt_source) = uart_interrupt_number_and_source();
    crate::println!("  uart interrupt   : {uart_interrupt_number} ({uart_interrupt_source})");
    // The stride is the one fact about this UART the userspace drivers cannot see for themselves,
    // and a wrong one is a console that prints nothing at all, so the transcript states it.
    let uart_shape = crate::console::uart_register_shape();
    #[cfg(target_arch = "riscv64")]
    crate::println!(
        "  uart shape: registers {} byte(s) apart, {}-bit access (device tree), passed to the console and input drivers",
        uart_shape.offset(1),
        if uart_shape.is_word_access() { 32 } else { 8 },
    );

    let (ramdisk_start, ramdisk_len) = memory::initial_ramdisk_region().expect("no archive");
    // Before anything maps it: a larger archive would run over the next runtime window.
    require_initial_ramdisk_fits(ramdisk_len);
    let ramdisk_pages = ramdisk_len.div_ceil(FRAME_BYTES);
    let elf = measured_progenitor(archive)?;

    let aspace_name = progenitor_address_space(&elf, ramdisk_start, ramdisk_pages)?;

    // Route the UART receive interrupt to an endpoint; the input driver's Interrupt cap will WAIT
    // on it.
    let interrupt_ep = crate::sched::create_rendezvous();
    // The boot's first bind, so the line is free. A refusal means the machine's own description
    // wires the console to a line this kernel cannot arm, and the reason is printed first.
    if !super::route_interrupt_or_report(uart_interrupt_number, interrupt_ep, "UART input", None) {
        panic!(
            "the UART receive interrupt {uart_interrupt_number} is refused before the progenitor's \
             input driver exists",
        );
    }
    // aarch64's GIC has no boot-hart lottery, so its line is armed here; riscv64's waits until the
    // driver runs. On `x86_64` the IO APIC entry goes live now, and nothing raises the line until
    // the input driver sets the 16550's receive enable.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    crate::arch::interrupt_controller::enable(uart_interrupt_number);
    let thread_control_block_region = crate::memory_region::create(2).expect("no tcb region");
    let tid =
        crate::sched::create_thread_control_block(thread_control_block_region).expect("no tcb");
    // The devices are staged here and placed first-free at the end, once every fixed slot is in
    // (milestone 1190 (the progenitor reads its devices from a boot information page)).
    let mut information = BootInformation::new();
    grant_boot_slots(tid, &mut information, uart_interrupt_number);
    grant_real_time_clock(&mut information);
    let (fs_rights, fs_pool, fs_arm) = grant_file_service(tid, &mut information);
    let virtual_io_rng = grant_entropy_source(&mut information);
    let has_gpu = grant_graphics(&mut information);
    grant_machine_slots(tid, aspace_name);
    grant_kernel_log(tid);
    grant_usb_keyboard(tid);
    grant_screen_terminal(tid, !has_gpu);
    let virtual_io_net = grant_virtual_io_net(&mut information);
    grant_kernel_network_stack(tid, virtual_io_net.is_none());
    // Say that this boot worked, if a chooser started it (milestone 198 (a package manager)'s rung
    // 2b). Here and no earlier: the filesystem server above has mounted the installed disk and
    // reported ready, the latest criterion this system can evaluate without a person.
    // Only on the arm where the kernel mounted the disk itself: on the others, the server is the
    // progenitor's to start, after this, and on the NVMe one so is the confirmation.
    #[cfg(target_arch = "x86_64")]
    if fs_arm == FileServiceArm::Mounted {
        install_service::confirm();
    }
    grant_disk_tree(tid, fs_pool, fs_arm);
    grant_base_digest(tid);
    #[cfg(not(any(test, feature = "system_tests", feature = "bench")))]
    grant_self_test(tid, &mut information);
    grant_power_management_chip_route(tid);
    if let Some(value) = super::entropy_service::seed_instruction() {
        information.fact(Kind::SEED_INSTRUCTION, value);
    }
    information.grant(tid);
    // Last of the grants, so every frame the kernel takes for the boot is already taken and what
    // is left is the machine's to give.
    grant_build_region(tid);
    crate::sched::configure_thread_control_block(
        tid,
        VirtualCpuAddress::new(elf.entry()),
        VirtualCpuAddress::new(USER_STACK_TOP),
        aspace_name,
    )
    .expect("configure");
    // Start word 0 = the console UART's register shape, which the progenitor hands its console and
    // input drivers (`moho_abi::uart`); word 1 = the archive length; word 2 = the file-service
    // rights; word 3 = the kernel's version pair (`moho_abi::VERSION`), which the progenitor checks
    // each program it spawns against.
    let version = u64::from(moho_abi::VERSION);
    crate::sched::start_thread_control_block(
        tid,
        [uart_shape.to_word(), ramdisk_len, fs_rights, version],
    )
    .expect("start");

    // riscv64 arms only once the driver is running, because the boot-hart lottery forbids arming
    // earlier (`nifeos/record:notes/harts-and-pes.md`, [`VirtualIoBootGrant::intid`]): the UART's source, the
    // virtio-rng device's and the NIC's, all pinned to the boot hart, then external interrupts.
    #[cfg(target_arch = "riscv64")]
    {
        crate::arch::interrupt_controller::enable_at_boot_hart(uart_interrupt_number);
        if let Some(g) = &virtual_io_rng {
            crate::arch::interrupt_controller::enable_at_boot_hart(g.intid);
        }
        if let Some(g) = &virtual_io_net {
            crate::arch::interrupt_controller::enable_at_boot_hart(g.intid);
        }
        crate::arch::exceptions::enable_external();
    }
    #[cfg(not(target_arch = "riscv64"))]
    let _ = (&virtual_io_rng, &virtual_io_net);
    Ok(tid)
}

/// Read the progenitor out of the archive and check it against the trust root and the program
/// measurements before anything is built from it.
fn measured_progenitor(archive: &'static [u8]) -> Result<Elf<'static>, LoadError> {
    let fs = nifefs::Fs::parse(archive).expect("initial ramdisk is not a nifefs archive");
    let progenitor_bytes = fs
        .read(PROGENITOR_ENTRY)
        .unwrap_or_else(|| panic!("archive has no '{PROGENITOR_ENTRY}' program"));
    // The progenitor is this board's boot program, so it is in the trust root under its own name
    // and checked before its address space is built (milestone 22 (trusted init) phase B.1).
    crate::trust::require(PROGENITOR_ENTRY, progenitor_bytes);
    // And the table it measures every program it loads against (milestone 104 (the measurement
    // continues past init)).
    crate::trust::require_program_measurements(&fs);
    Elf::parse_with(
        progenitor_bytes,
        static_elf::NATIVE_MACHINE,
        FRAME_PAGE_BYTES,
    )
    .map_err(LoadError::NotLoadable)
}

/// Build the progenitor's address space (segments, stack, timebase page, initial ramdisk) and
/// register it, returning its name.
fn progenitor_address_space(
    elf: &Elf<'_>,
    ramdisk_start: u64,
    ramdisk_pages: u64,
) -> Result<u64, LoadError> {
    // Segments, a deep stack, the archive's page tables and its mapping log (the archive is the
    // largest window `map_physical` records: `crate::revoke::log_pages_for`), the windows it resets
    // a direct device through, the log of one image built at the progenitor's ceiling (its views and
    // its copy, `program_table::image_build`), and slack.
    let content: u64 = elf
        .segments()
        .map(|seg| {
            let pages = seg.page_range(FRAME_PAGE_BYTES);
            (pages.end - pages.start) / FRAME_BYTES
        })
        .sum::<u64>()
        + 1
        + ramdisk_pages / 512
        + crate::revoke::log_pages_for(ramdisk_pages)
        + PROGENITOR_STACK_PAGES
        + DEVICE_RESET_TABLE_PAGES
        + program_table::image_build::IMAGE_BUILD_LOG_PAGES
        + 8;
    let mut space =
        AddressSpace::new(content).ok_or(LoadError::Unmappable(MapError::OutOfPageFrames))?;
    map_segments(&mut space, elf)?;
    for k in 0..PROGENITOR_STACK_PAGES {
        let page = space
            .map_new(
                VirtualCpuAddress::new(USER_STACK_VA - k * FRAME_BYTES),
                Flags::user_data(),
            )
            .map_err(LoadError::Unmappable)?;
        // Painted so the kernel can say how deep this stack has ever been: see
        // `crate::progenitor_stack`, and `script/swish-check`, which fails on too little headroom.
        crate::progenitor_stack::paint_page(k, page);
    }
    // [`load`] maps the timebase page for the processes it builds; a hand-built space maps its own.
    #[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
    map_timebase_page(&mut space).map_err(LoadError::Unmappable)?;
    for i in 0..ramdisk_pages {
        space
            .map_physical(
                VirtualCpuAddress::new(INITIAL_RAMDISK_VIRTUAL_ADDRESS.get() + i * FRAME_BYTES),
                PhysicalMemoryAddress::new(ramdisk_start + i * FRAME_BYTES),
                Flags::user_read_only_data(),
                crate::revoke::PageMapSource::NoCapability,
            )
            .map_err(LoadError::Unmappable)?;
    }
    Ok(readopt_user_address_space(space).expect("register the progenitor's address space"))
}

/// Slots 0, 3 and 4, granted on every boot: the root budget, the clock page and the
/// inert-configuration page; and the console UART's device and interrupt, staged in `information`.
///
/// The budget carries `GRANT` so the progenitor can split budgets off for its children. The console
/// device is the UART's register page on aarch64 and riscv64 and a `PortRange` over COM1's eight
/// ports on `x86_64`. The configuration page is `READ | GRANT` (DECISIONS §111 (inert
/// configuration is a read-only page)). The clock page is `READ | WRITE | GRANT`, since the
/// progenitor's supervision tree builds the clock service, its one setter (§43 (reading the clock
/// is a page), milestone 811 (the boot services leave the kernel), step 4). Both sit ahead of the
/// conditional file-service pair, so their slots never move.
fn grant_boot_slots(
    tid: crate::thread::ThreadId,
    information: &mut BootInformation,
    uart_interrupt_number: u32,
) {
    #[cfg(not(target_arch = "x86_64"))]
    let uart = (
        crate::capability_object::device_frame_capability(
            UART_PHYS,
            Rights::WRITE.union(Rights::GRANT),
        ),
        1,
    );
    #[cfg(target_arch = "x86_64")]
    let uart = (
        crate::capability_object::port_range_capability(
            X86_COM1_PORT_BASE,
            X86_COM1_PORT_COUNT,
            Rights::WRITE.union(Rights::GRANT),
        ),
        0,
    );
    let interrupt = crate::capability_object::interrupt_capability_rights(
        uart_interrupt_number,
        Rights::READ.union(Rights::GRANT),
    );
    information.device(
        Kind::CONSOLE_SERIAL_PORT,
        0,
        [Some(uart), Some((interrupt, 0)), None],
    );
    grant_fixed(
        tid,
        page_frame_capability(
            boot_clock_page(),
            Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
        ),
        FixedSlot::CLOCK_PAGE,
        "the clock page",
    );
    grant_fixed(
        tid,
        page_frame_capability(boot_config_page(), Rights::READ.union(Rights::GRANT)),
        FixedSlot::CONFIGURATION_PAGE,
        "the config page",
    );
}

/// **The RTC, for the clock service the progenitor's tree builds**: on `x86_64` the CMOS's two
/// ports (§130 (how the userspace clock service reads the x86 CMOS RTC)), `WRITE | GRANT` because
/// the I/O permission bitmap cannot permit `in` without `out`; elsewhere the register page the
/// device tree named, `READ | GRANT`, which maps device read-only, all either driver reads. The
/// record's kind says which clock it is; a machine with no RTC this kernel found has no record.
fn grant_real_time_clock(information: &mut BootInformation) {
    #[cfg(target_arch = "x86_64")]
    let granted = {
        use driver_process_contract::clock::real_time_clock::{DATA_PORT, INDEX_PORT};
        Some((
            Kind::COMPLEMENTARY_METAL_OXIDE_SEMICONDUCTOR_REAL_TIME_CLOCK,
            crate::capability_object::port_range_capability(
                INDEX_PORT,
                DATA_PORT - INDEX_PORT + 1,
                Rights::WRITE.union(Rights::GRANT),
            ),
            0,
        ))
    };
    #[cfg(not(target_arch = "x86_64"))]
    let granted = crate::memory::rtc_region().and_then(|(physical_address, _, kind)| {
        let kind = match kind {
            driver_process_contract::clock::real_time_clock::PL031 => {
                Kind::PRIME_CELL_REAL_TIME_CLOCK
            }
            driver_process_contract::clock::real_time_clock::GOLDFISH => {
                Kind::GOLDFISH_REAL_TIME_CLOCK
            }
            _ => return None,
        };
        Some((
            kind,
            crate::capability_object::device_frame_capability(
                physical_address,
                Rights::READ.union(Rights::GRANT),
            ),
            1,
        ))
    });
    if let Some((kind, capability, pages)) = granted {
        information.device(kind, 0, [Some((capability, pages)), None, None]);
    }
}

/// **The least construction budget the progenitor can boot on, in pages.** 12288 built everything
/// the boot builds until milestone 811 (the boot services leave the kernel) moved the file
/// service's two servers into the progenitor's supervision tree, whose instances are made of this
/// budget too: the filesystem server's 2048-page heap, its stack and image, the block driver, and
/// the four supervision programs around them. Step 4's clock service adds 256: its instance (about
/// 70 pages), its scratch and its spawner. A second supervision tree for the virtio file service
/// adds its instance (256) and budget (256) pages; the block driver's stack grows from 1 to 4
/// pages (3 more); and the block driver's 24 KiB partition table buffer (`TABLE`, `TABLE_BLOCKS`
/// filesystem blocks of `.bss`, counted by `segment_pages` into `BlockDriver::program`'s
/// `budget_pages`) adds 6 pages. A machine that cannot give this much in one run does not boot.
/// The budget itself is what the machine has (see [`build_region_pages`]).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
const PROGENITOR_BUILD_PAGES: u64 = 12288 + 3584 + 256 + 512 + 3 + 6;

/// **The frames the kernel keeps for itself after the progenitor's budget is cut**: one
/// kernel-placed page for each thread that can exist (`address_space_registry::take_thread_page`),
/// one current-processor page for each address space (`revoke::MAXIMUM_SPACES`), and 2,048 more
/// for what the kernel takes on demand after the boot: an IOMMU domain's tables, its own map's
/// growth, and the services it starts when a device appears. About 16 MiB.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
const KERNEL_FRAME_RESERVE_PAGES: u64 =
    (crate::sched::MAXIMUM_THREADS + crate::revoke::MAXIMUM_SPACES) as u64 + 2048;

/// **How many pages the progenitor's root region gets**: every free frame but the kernel's
/// reserve, as far as the longest free run allows, since a region is one run. Never less than
/// [`PROGENITOR_BUILD_PAGES`]; `None` when even that does not fit. §336 (nife grows with the
/// hardware) leaves the share to no published interface, and user space is not limited to a fixed
/// share of memory (ruled 2026-12-12 UTC).
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
fn build_region_pages(free: u64, largest_run: u64) -> Option<u64> {
    let pages = free
        .saturating_sub(KERNEL_FRAME_RESERVE_PAGES)
        .min(largest_run);
    (pages >= PROGENITOR_BUILD_PAGES).then_some(pages)
}

/// **Cut the progenitor's root region from what the machine has left, and grant it at
/// [`FixedSlot::BUDGET`].** The transcript names the size, the longest run and the reserve, so a
/// boot that gave less than the machine has says why.
///
/// # BUGS
///
/// - **Memory in more than one run gives user space only the longest.** A region is one run, and
///   the boot grants one root, so the frames outside it (QEMU's aarch64 `virt` puts the device
///   tree and the initial ramdisk inside RAM; a firmware's map has holes) stay with the kernel.
///   One root per run would change the boot slot layout.
/// - The reserve is counted, not measured: nothing yet records the kernel's own low-water mark
///   after the boot, under a full `script/swish-check`, to show 2,048 pages of slack is enough.
fn grant_build_region(tid: crate::thread::ThreadId) {
    let free = memory::free_page_frames() as u64;
    let largest_run = memory::largest_free_run() as u64;
    let pages = build_region_pages(free, largest_run).unwrap_or_else(|| {
        panic!(
            "no building budget for the progenitor: {free} free pages, longest run \
             {largest_run}, {KERNEL_FRAME_RESERVE_PAGES} kept by the kernel, \
             {PROGENITOR_BUILD_PAGES} needed"
        )
    });
    let build_region = crate::memory_region::create_with_ceilings(
        pages,
        crate::memory_region::progenitor_ceilings(),
    )
    .expect("no building budget for the progenitor");
    crate::println!(
        "  progenitor budget: {pages} pages of {free} free (longest run {largest_run}, kernel keeps {KERNEL_FRAME_RESERVE_PAGES})"
    );
    grant_fixed(
        tid,
        crate::capability_object::memory_region_root_capability(build_region),
        FixedSlot::BUDGET,
        "the budget",
    );
}

/// Who serves the filesystem [`grant_file_service`] found.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FileServiceArm {
    /// None: this boot has no file disk.
    Absent,
    /// The kernel mounted it and granted the endpoint.
    Mounted,
    /// The progenitor starts the servers on the second virtio disk, the boot information page's
    /// block device instance 1.
    VirtualDisk,
    /// The progenitor starts the NVMe driver and the servers on the controller the boot
    /// information page names, and the disk tree beside them.
    NonVolatileMemoryExpress,
}

/// Slots 5 and 6, the file service and its client-window pool, when this boot has a filesystem
/// (milestone 50 (pipes and redirection)); or, with a second virtio disk, slot 6 and the disk's
/// trio staged in `information`, and the progenitor starts the servers; or, booted from an NVMe disk
/// with no virtio disk, slots 6 and 33 and the controller staged, and the progenitor starts the
/// driver as well.
///
/// Every grant carries `GRANT`: the progenitor narrows the endpoint into the shell, slices one
/// window per client out of the pool with `moho_abi::page_frame::SLICE` (milestone 599 (a frame per
/// filesystem client channel)), and passes the disk's capabilities to the spawner that builds its
/// driver. Returns the endpoint's rights, which `a2` tells the progenitor (0 for no file service,
/// the ordinary case with no file disk attached), the pool's physical base, and who serves it.
fn grant_file_service(
    tid: crate::thread::ThreadId,
    information: &mut BootInformation,
) -> (u64, Option<PhysicalMemoryAddress>, FileServiceArm) {
    let (pool, arm) = if let Some(dev) = crate::virtual_io::find_block_device_n(1) {
        (
            grant_file_system_disk(tid, information, dev),
            FileServiceArm::VirtualDisk,
        )
    } else if crate::virtual_io::find_block_device_n(0).is_none()
        && crate::memory::booted_from_nvme()
    {
        // The arm the kernel's mounted path took for this disk, which still decides whether to
        // mount it: the ext4 server writes on mount, so a stick booted on an installed machine must not.
        (
            grant_non_volatile_memory_express_disk(tid, information),
            FileServiceArm::NonVolatileMemoryExpress,
        )
    } else {
        let (rights, pool) = grant_mounted_file_service(tid);
        let arm = if rights == 0 {
            FileServiceArm::Absent
        } else {
            FileServiceArm::Mounted
        };
        return (rights, pool, arm);
    };
    match pool {
        Some(pool) => (
            moho_abi::file_system::directory::rights::ALL,
            Some(pool),
            arm,
        ),
        None => (0, None, FileServiceArm::Absent),
    }
}

/// The second virtio disk, registered and handed over unmounted: its transport, its interrupt and
/// its DMA run (the rings page, then the transfer pages) staged as block device instance 1, and a
/// fresh client-window pool at slot 6. The run's physical base is also written into its first page, as
/// `boot_virtual_io_rng_device`'s is, for the progenitor to relay as the driver's `arg1`.
///
/// The device is bound to no thread, so it outlives a driver that dies and its restart is
/// endowed with the same one. `None`, leaving nothing granted, when the transport refuses it.
///
/// A function [`virtual_io_grant::choose_for_hand_over`] grants direct is staged by
/// [`stage_direct`] instead.
fn grant_file_system_disk(
    tid: crate::thread::ThreadId,
    information: &mut BootInformation,
    dev: crate::virtual_io::BlockDevice,
) -> Option<PhysicalMemoryAddress> {
    match &dev.pci {
        Some(d) => match virtual_io_grant::choose_for_hand_over(d) {
            Ok((window, registers)) => match stage_direct(
                information,
                &DirectStage {
                    device: (Kind::VIRTUAL_IO_BLOCK, 1),
                    name: "fs disk",
                    function: (d, dev.intid, dev.rid),
                    grant: (&window, registers),
                    pages: 1 + moho_abi::block::TRANSFER_BLOCKS,
                },
                ::driver_process_contract::device_hand_off::BlockDriverRole::Serve,
            ) {
                Ok(_) => return Some(grant_file_client_windows(tid)),
                Err(DirectRefusal::Line) => return None,
                Err(DirectRefusal::Carve) => {}
            },
            Err(why) => crate::println!("  fs disk: mediated grant ({why:?})"),
        },
        None => crate::println!("  fs disk: mediated grant (virtio-mmio)"),
    }
    let pages = 1 + moho_abi::block::TRANSFER_BLOCKS;
    // Zeroed so neither stale descriptors nor stale file bytes are ever visible to the device or
    // the filesystem server.
    // A carve refused for want of memory falls back to here, so no region is a refusal, not a panic.
    let Some(dma) = crate::memory::alloc_contiguous_zeroed(pages) else {
        crate::println!("  fs disk: REFUSED, no contiguous DMA region is free");
        return None;
    };
    let dma = dma.physical_address();
    let Some(vid) =
        crate::virtual_io::register(dev.transport, dma, pages as u64 * FRAME_BYTES, dev.rid)
    else {
        crate::println!("  fs disk: REFUSED, the transport did not register it");
        for page in 0..pages as u64 {
            let start = PhysicalMemoryAddress::new(dma.get() + page * FRAME_BYTES);
            crate::memory::free(PageFrame::from_physical_address(start));
        }
        return None;
    };
    write_dma_phys(dma);
    // A line that already has a driver is refused (step 1 of milestone 1065 (MSI replaces the
    // interrupt lines on aarch64 and riscv64)), and the disk is not granted: its driver would wait
    // on interrupts that go to the other one.
    if !route_interrupt_or_report(
        dev.intid,
        crate::sched::create_rendezvous(),
        "fs disk",
        dev.rid,
    ) {
        crate::virtual_io::unregister(vid);
        for page in 0..pages as u64 {
            let start = PhysicalMemoryAddress::new(dma.get() + page * FRAME_BYTES);
            crate::memory::free(PageFrame::from_physical_address(start));
        }
        return None;
    }
    crate::arch::interrupt_controller::enable(dev.intid);
    information.device(
        Kind::VIRTUAL_IO_BLOCK,
        1,
        [
            Some((
                crate::capability_object::virtual_io_capability_rights(
                    vid,
                    Rights::WRITE.union(Rights::GRANT),
                ),
                0,
            )),
            Some((
                crate::capability_object::interrupt_capability_rights(
                    dev.intid,
                    Rights::READ.union(Rights::GRANT),
                ),
                0,
            )),
            Some((
                page_frame_run_capability(
                    dma,
                    page_frame_run_len(pages as u64),
                    Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
                ),
                pages as u32,
            )),
        ],
    );
    Some(grant_file_client_windows(tid))
}

/// What [`stage_direct`] grants a device on.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
pub(super) struct DirectStage<'a> {
    /// The device's kind and instance on the boot information page.
    pub(super) device: (Kind, u32),
    /// The name its lines in the transcript use.
    pub(super) name: &'static str,
    /// The function, and the line and requester its interrupt is routed by.
    pub(super) function: (&'a crate::pci::PciVirtualIoDevice, u32, Option<u32>),
    /// What [`virtual_io_grant::choose_for_hand_over`] answered for it.
    pub(super) grant: (
        &'a ::driver_process_contract::virtual_io::RegisterWindow,
        u64,
    ),
    /// How many pages its DMA run spans.
    pub(super) pages: usize,
}

/// Why [`stage_direct`] staged nothing.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
pub(super) enum DirectRefusal {
    /// The interrupt line already has a driver, or cannot be routed: no grant of this device can
    /// take its interrupts, so the caller stages nothing.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    Line,
    /// No DMA run or record frame was free, or the IOMMU refused to attach the function. The route
    /// is taken back, so the caller grants the device mediated instead; a mediated grant that then
    /// finds no memory, or is refused by the IOMMU too, stages nothing.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    Carve,
}

/// The sentence [`stage_direct`] prints after `{name}: ` when it falls back.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
const CARVE_REFUSED: &str = "its direct grant could not be carved, so it is granted mediated";

/// A device staged for a direct grant (milestone 1202 (direct transports for the other four virtio
/// drivers)): its interrupt and its DMA run as its own record, and its register run and device
/// handoff record beside them, which whoever builds its driver resets it through before each one.
/// The DMA run's physical base, or why nothing is staged ([`DirectRefusal`]). The line is routed
/// first; when the carve then fails the route is taken back before this returns, so the caller's
/// mediated grant can route the line again. Its rendezvous is left behind, sealed: one per refused
/// device.
///
/// Under the kernel's `direct_carve_refusal_probe` feature every carve is refused before it touches
/// the device, for `script/swish-check --direct-carve-refused`. An IOMMU refusal comes after
/// `virtual_io_grant::take_for_direct_grant` has reset the function and left it blocked; the
/// mediated grant resets and confines it again, and no test reaches that path.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
pub(super) fn stage_direct(
    information: &mut BootInformation,
    stage: &DirectStage<'_>,
    role: impl ::driver_process_contract::device_hand_off::DirectRole,
) -> Result<PhysicalMemoryAddress, DirectRefusal> {
    let (d, intid, rid) = stage.function;
    let (kind, instance) = stage.device;
    let ep = crate::sched::create_rendezvous();
    if !route_interrupt_or_report(intid, ep, stage.name, rid) {
        return Err(DirectRefusal::Line);
    }
    let carved = if cfg!(feature = "direct_carve_refusal_probe") {
        None
    } else {
        virtual_io_grant::carve_for_hand_over(d, stage.grant, role, stage.pages)
    };
    let Some(hand_over) = carved else {
        crate::sched::unbind_interrupt(intid, ep);
        crate::println!("  {}: {CARVE_REFUSED}", stage.name);
        return Err(DirectRefusal::Carve);
    };
    crate::arch::interrupt_controller::enable(intid);
    let all = Rights::READ.union(Rights::WRITE).union(Rights::GRANT);
    let pages = stage.pages as u64;
    information.device(
        kind,
        instance,
        [
            None,
            Some((
                crate::capability_object::interrupt_capability_rights(
                    intid,
                    Rights::READ.union(Rights::GRANT),
                ),
                0,
            )),
            Some((
                page_frame_run_capability(hand_over.region, page_frame_run_len(pages), all),
                pages as u32,
            )),
        ],
    );
    information.hand_off(
        kind,
        instance,
        (
            crate::capability_object::device_frame_run_capability(
                hand_over.registers,
                page_frame_run_len(hand_over.register_pages),
                all,
            ),
            hand_over.register_pages as u32,
        ),
        page_frame_capability(hand_over.record, Rights::READ.union(Rights::GRANT)),
    );
    crate::println!("  {}: direct grant", stage.name);
    Ok(hand_over.region)
}

/// A fresh client-window pool at [`FixedSlot::FILE_CLIENT_WINDOWS`]; its physical base.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
fn grant_file_client_windows(tid: crate::thread::ThreadId) -> PhysicalMemoryAddress {
    let pool = crate::memory::alloc_contiguous_zeroed(fs_service::FILE_POOL_PAGES as usize)
        .expect("no contiguous run for the file service's client windows")
        .physical_address();
    grant_fixed(
        tid,
        page_frame_run_capability(
            pool,
            page_frame_run_len(fs_service::FILE_POOL_PAGES),
            Rights::WRITE.union(Rights::GRANT),
        ),
        FixedSlot::FILE_CLIENT_WINDOWS,
        "the filesystem disk's client windows",
    );
    pool
}

/// The NVMe disk an installed system boots from, found, confined and handed over unmounted: BAR0's
/// register page with the confined DMA run, and its doorbell page as a record of its own, each page
/// a `DeviceFrame` of its own, all staged in `information`; a fresh client-window pool at slot 6
/// and one for the disk tree at 33.
/// The run's physical base is also written into its
/// [`PHYSICAL_BASE_PAGE`](::driver_process_contract::non_volatile_memory_express::PHYSICAL_BASE_PAGE),
/// for the progenitor to relay as both processes' `arg1`, and beside it the boot slot to confirm
/// ([`BOOT_SLOT_WORD_OFFSET`](::driver_process_contract::non_volatile_memory_express::BOOT_SLOT_WORD_OFFSET)).
///
/// Two frames because a `DeviceFrame` maps whole and nothing narrows one: the admin process maps
/// both pages and the data plane only the doorbells, and no two frames the kernel mints overlap
/// ([`crate::revoke::revoke_device_from_others`]). `None`, leaving nothing granted, when there is
/// no controller or the IOMMU refused it.
fn grant_non_volatile_memory_express_disk(
    tid: crate::thread::ThreadId,
    information: &mut BootInformation,
) -> Option<PhysicalMemoryAddress> {
    use ::driver_process_contract::non_volatile_memory_express::{
        BOOT_SLOT_WORD_OFFSET, DIRECT_MEMORY_ACCESS_PAGES, PHYSICAL_BASE_PAGE,
    };
    const _: () = assert!(
        BOOT_SLOT_WORD_OFFSET + 8 == DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET
    );
    let found = match crate::non_volatile_memory_express::find_and_confine() {
        Ok(found) => found,
        Err(why) => {
            crate::println!("  nvme disk   : not handed over: {why:?}");
            return None;
        }
    };
    let scope = crate::iommu::scope_of(found.rid);
    crate::println!(
        "  nvme disk   : rid {:#x}, confined by the IOMMU: {} ({scope:?}); the progenitor serves it",
        found.rid,
        found.admission.confined_by_iommu(),
    );
    write_run_word(
        found.dma,
        PHYSICAL_BASE_PAGE,
        DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET,
        found.dma.get(),
    );
    let boot_slot = crate::memory::boot_slot().map_or(0, |slot| u64::from(slot) + 1);
    write_run_word(
        found.dma,
        PHYSICAL_BASE_PAGE,
        BOOT_SLOT_WORD_OFFSET,
        boot_slot,
    );
    let pool = crate::memory::alloc_contiguous_zeroed(fs_service::FILE_POOL_PAGES as usize)
        .expect("no contiguous run for the file service's client windows")
        .physical_address();
    let tree_pool = crate::memory::alloc_contiguous_zeroed(super::disk_tree_service::POOL_PAGES)
        .expect("no contiguous run for the disk tree's client windows")
        .physical_address();
    let all = Rights::READ.union(Rights::WRITE).union(Rights::GRANT);
    information.device(
        Kind::NON_VOLATILE_MEMORY_EXPRESS_CONTROLLER,
        0,
        [
            Some((
                crate::capability_object::device_frame_capability(found.bar0, all),
                1,
            )),
            None,
            Some((
                page_frame_run_capability(
                    found.dma,
                    page_frame_run_len(DIRECT_MEMORY_ACCESS_PAGES),
                    all,
                ),
                DIRECT_MEMORY_ACCESS_PAGES as u32,
            )),
        ],
    );
    information.device(
        Kind::NON_VOLATILE_MEMORY_EXPRESS_DOORBELLS,
        0,
        [
            Some((
                crate::capability_object::device_frame_capability(found.bar0 + FRAME_BYTES, all),
                1,
            )),
            None,
            None,
        ],
    );
    let grants = [
        (
            page_frame_run_capability(
                pool,
                page_frame_run_len(fs_service::FILE_POOL_PAGES),
                Rights::WRITE.union(Rights::GRANT),
            ),
            FixedSlot::FILE_CLIENT_WINDOWS,
        ),
        (
            page_frame_run_capability(
                tree_pool,
                page_frame_run_len(super::disk_tree_service::POOL_PAGES as u64),
                Rights::WRITE.union(Rights::GRANT),
            ),
            FixedSlot::DISK_TREE_CLIENT_WINDOWS,
        ),
    ];
    for (capability, slot) in grants {
        grant_fixed(tid, capability, slot, "the NVMe disk");
    }
    Some(pool)
}

/// Write `value` at byte `offset` of page `page` of the run at `dma`.
fn write_run_word(dma: PhysicalMemoryAddress, page: u64, offset: u64, value: u64) {
    assert!(offset + 8 <= FRAME_BYTES);
    // SAFETY: page `page` of the run is a zeroed frame `find_and_confine` just allocated, owned by
    // no process yet, and the word sits inside it (the assertion above).
    unsafe {
        core::ptr::write_unaligned(
            (mmu::phys_to_virt(PhysicalMemoryAddress::new(dma.get() + page * FRAME_BYTES)).get()
                as *mut u8)
                .add(offset as usize)
                .cast::<u64>(),
            value,
        );
    }
}

/// Slots 5 and 6 for a filesystem the kernel mounts itself: a dev boot's one virtio disk, or an
/// NVMe disk the boot did not come from.
fn grant_mounted_file_service(
    tid: crate::thread::ThreadId,
) -> (u64, Option<PhysicalMemoryAddress>) {
    match program(fs_service::FILE_SERVER).and_then(|file_server| {
        fs_service::root_directory(fs_service::blk_server_image(), file_server)
    }) {
        Some((file_ep, file_shared)) => {
            grant_fixed(
                tid,
                rendezvous_capability(file_ep, Rights::WRITE.union(Rights::GRANT)),
                FixedSlot::FILE_SERVICE,
                "the file service",
            );
            grant_fixed(
                tid,
                page_frame_run_capability(
                    file_shared,
                    page_frame_run_len(fs_service::FILE_POOL_PAGES),
                    Rights::WRITE.union(Rights::GRANT),
                ),
                FixedSlot::FILE_CLIENT_WINDOWS,
                "the shared file page",
            );
            (
                moho_abi::file_system::directory::rights::ALL,
                Some(file_shared),
            )
        }
        None => (0, None),
    }
}

/// A virtio-rng device's trio, staged in `information`; returns the grant for the interrupt arming
/// after the start.
///
/// The trio carries `GRANT` so the progenitor can delegate it to the entropy service it builds; a
/// boot with no virtio-rng has no record for it on the boot information page, and the progenitor
/// builds the service on the page's seed-instruction fact instead. See
/// `boot_virtual_io_rng_device` and nifeos/record:notes/progenitor-boot.md.
///
/// On aarch64 the source is the PCI function behind the SMMU, granted direct
/// ([`grant_pci_entropy_source`]); the one virtio-mmio entropy device the runner keeps is reported
/// unconfined and no driver is started for it (milestone 1203 (the aarch64 and riscv64 runners
/// move virtio to PCI behind their IOMMU)).
#[cfg(target_arch = "aarch64")]
fn grant_entropy_source(information: &mut BootInformation) -> Option<VirtualIoBootGrant> {
    report_unconfined_entropy_device();
    grant_pci_entropy_source(information);
    None
}

/// Say that the virtio-mmio entropy device is there and has no driver. No IOMMU fronts the mmio
/// bus, so nothing could confine a driver's DMA, and since milestone 1203 (the aarch64 and riscv64
/// runners move virtio to PCI behind their IOMMU) no starter takes a device on that bus.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[cfg(target_arch = "aarch64")]
fn report_unconfined_entropy_device() {
    if let Some(d) = crate::virtual_io::find_entropy_device() {
        crate::println!(
            "  entropy   : a virtio-mmio device at {:#x}, unconfined (no IOMMU fronts that bus); \
             no driver is started for it",
            d.mmio_phys
        );
    }
}

/// Stage the virtio-rng function behind the SMMU, granted direct, as entropy instance 0. A function
/// with no vector of its own is not granted, since its driver would share an interrupt line (milestone 1065
/// (MSI replaces the interrupt lines on aarch64 and riscv64)); a refused carve or an IOMMU that
/// will not confine it stages nothing either, and the boot then has no entropy source.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1203-runners-virtio-pci.
#[cfg(target_arch = "aarch64")]
fn grant_pci_entropy_source(information: &mut BootInformation) {
    let Some(d) = crate::pci::find_rng_device() else {
        return;
    };
    if d.msix_vector == crate::pci::VIRTUAL_IO_MSIX_NO_VECTOR {
        crate::println!(
            "  entropy   : the virtio-rng function has no vector of its own; not granted"
        );
        return;
    }
    match virtual_io_grant::choose_for_hand_over(&d) {
        Ok((window, registers)) => {
            if let Err(DirectRefusal::Carve) = stage_direct(
                information,
                &DirectStage {
                    device: (Kind::VIRTUAL_IO_ENTROPY, 0),
                    name: "entropy",
                    function: (&d, d.intid, Some(d.rid)),
                    grant: (&window, registers),
                    pages: super::entropy_service::DMA_PAGE_FRAMES as usize,
                },
                ::driver_process_contract::device_hand_off::EntropyRole::Interrupt,
            ) {
                // `stage_direct` has printed why.
            }
        }
        Err(why) => crate::println!("  entropy   : REFUSED, no direct grant ({why:?})"),
    }
}

/// [`grant_entropy_source`] where the bus is virtio-mmio.
#[cfg(not(target_arch = "aarch64"))]
fn grant_entropy_source(information: &mut BootInformation) -> Option<VirtualIoBootGrant> {
    let virtual_io_rng = boot_virtual_io_rng_device();
    if let Some(g) = &virtual_io_rng {
        information.device(Kind::VIRTUAL_IO_ENTROPY, 0, virtual_io_trio(g));
        // aarch64's GIC has no hart lottery, so its source is armed here; riscv64's after the start.
        #[cfg(target_arch = "aarch64")]
        crate::arch::interrupt_controller::enable(g.intid);
    }
    virtual_io_rng
}

/// The virtio-gpu's and the virtio keyboard's raw materials when the bus has them, staged in
/// `information` for a `graphical_terminal` launch to build from; whether there is a gpu.
///
/// Nothing is built from them at boot (milestone 632 (graphics on demand)): the spawn service keeps
/// the grants, and a `graphical_terminal` launch builds the drivers. No gpu is wired
/// without `gpu_driver` and `display_terminal` in the archive, and no keyboard without a gpu beside
/// it; a graphical session's keystrokes then come over the UART (milestone 192 (a keyboard on real
/// silicon)'s option A). See nifeos/record:notes/progenitor-boot.md.
fn grant_graphics(information: &mut BootInformation) -> bool {
    let gpu = program("gpu_driver").is_some()
        && program("display_terminal").is_some()
        && grant_display(information).is_some();
    let keyboard =
        gpu && program("keyboard_driver").is_some() && grant_keyboard(information).is_some();
    if gpu {
        crate::println!(
            "  graphics  : a virtio-gpu and {}; the spawn service holds the grants, a `graphical_terminal` launch builds from them",
            if keyboard {
                "a virtio keyboard"
            } else {
                "no keyboard (a graphical terminal session's keystrokes come over the UART)"
            }
        );
    }
    gpu
}

/// Stage the gpu: its transport, or on a direct grant its registers and its device handoff record,
/// with its interrupt and its whole DMA run, and its surface run as a record of its own.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
fn grant_display(information: &mut BootInformation) -> Option<()> {
    let d = crate::pci::find_gpu_device()?;
    let run = display_service::GPU_DMA_RUN;
    let surface_run = display_service::GPU_SURFACE_RUN;
    let all = Rights::READ.union(Rights::WRITE).union(Rights::GRANT);
    let direct = match virtual_io_grant::choose_for_hand_over(&d) {
        Ok((window, registers)) => match stage_direct(
            information,
            &DirectStage {
                device: (Kind::VIRTUAL_IO_GRAPHICS, 0),
                name: "display",
                function: (&d, d.intid, Some(d.rid)),
                grant: (&window, registers),
                pages: run.get() as usize,
            },
            ::driver_process_contract::device_hand_off::DisplayRole::Serve,
        ) {
            Ok(region) => Some(region),
            Err(DirectRefusal::Line) => return None,
            Err(DirectRefusal::Carve) => None,
        },
        Err(why) => {
            crate::println!("  display: mediated grant ({why:?})");
            None
        }
    };
    let surface = match direct {
        Some(region) => PhysicalMemoryAddress::new(region.get() + FRAME_BYTES),
        None => {
            // Every refusal inside prints its own REFUSED line.
            let g = display_service::wire_device()?;
            stage_mediated(
                information,
                Kind::VIRTUAL_IO_GRAPHICS,
                (g.vid, g.intid),
                page_frame_run_capability(g.dma, run, all),
                run.get() as u32,
            );
            g.surface
        }
    };
    information.device(
        Kind::GRAPHICS_SURFACE,
        0,
        [
            None,
            None,
            Some((
                page_frame_run_capability(surface, surface_run, all),
                surface_run.get() as u32,
            )),
        ],
    );
    Some(())
}

/// Stage the keyboard: its transport, or on a direct grant its registers and its device handoff
/// record, with its interrupt and its DMA page. Its driver's role is the one that types into a
/// terminal, the only one a `graphical_terminal` launch starts.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
fn grant_keyboard(information: &mut BootInformation) -> Option<()> {
    let d = crate::pci::find_input_device()?;
    let direct = match virtual_io_grant::choose_for_hand_over(&d) {
        Ok((window, registers)) => match stage_direct(
            information,
            &DirectStage {
                device: (Kind::VIRTUAL_IO_KEYBOARD, 0),
                name: "keyboard",
                function: (&d, d.intid, Some(d.rid)),
                grant: (&window, registers),
                pages: keyboard_service::DMA_PAGE_FRAMES as usize,
            },
            ::driver_process_contract::device_hand_off::KeyboardRole::Direct,
        ) {
            Ok(_) => true,
            Err(DirectRefusal::Line) => return None,
            Err(DirectRefusal::Carve) => false,
        },
        Err(why) => {
            crate::println!("  keyboard: mediated grant ({why:?})");
            false
        }
    };
    if !direct {
        // Every refusal inside prints its own REFUSED line.
        let k = keyboard_service::wire_device()?;
        let all = Rights::READ.union(Rights::WRITE).union(Rights::GRANT);
        stage_mediated(
            information,
            Kind::VIRTUAL_IO_KEYBOARD,
            (k.vid, k.intid),
            page_frame_capability(k.dma, all),
            1,
        );
    }
    Some(())
}

/// Stage a mediated device's trio: the transport and the interrupt `(vid, intid)` name, and its
/// DMA `run` of `pages` pages.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
fn stage_mediated(
    information: &mut BootInformation,
    kind: Kind,
    (vid, intid): (u64, u32),
    run: crate::capability_object::Capability,
    pages: u32,
) {
    information.device(
        kind,
        0,
        [
            Some((
                crate::capability_object::virtual_io_capability_rights(
                    vid,
                    Rights::WRITE.union(Rights::GRANT),
                ),
                0,
            )),
            Some((
                crate::capability_object::interrupt_capability_rights(
                    intid,
                    Rights::READ.union(Rights::GRANT),
                ),
                0,
            )),
            Some((run, pages)),
        ],
    );
}

/// Slots 23, 28 and 31, granted on every boot so they never move: the machine statistics page, the
/// progenitor's own address space and the reboot object.
///
/// The statistics page is `READ | GRANT` (DECISIONS §225 (`free` sees the machine and your share)).
/// The address space is `WRITE` alone (§249 (a running address space stays nameable)), so the
/// progenitor can `UNMAP` the scratch pages it filled for a child and can pass the right to nobody.
/// The reboot object is `WRITE | GRANT` (DECISIONS §251 (restarting the machine is a kernel
/// object)): the progenitor never invokes it, but it must hold the `WRITE` it places in the one
/// child whose manifest declares `reboot`. See nifeos/record:notes/progenitor-boot.md.
fn grant_machine_slots(tid: crate::thread::ThreadId, aspace_name: u64) {
    grant_fixed(
        tid,
        page_frame_capability(
            crate::machine_statistics::page_phys(),
            Rights::READ.union(Rights::GRANT),
        ),
        FixedSlot::MACHINE_STATISTICS_PAGE,
        "the machine statistics page",
    );
    grant_fixed(
        tid,
        crate::capability_object::address_space_capability(aspace_name, Rights::WRITE),
        FixedSlot::OWN_ADDRESS_SPACE,
        "the progenitor's own address space",
    );
    grant_fixed(
        tid,
        crate::capability_object::reboot_capability(Rights::WRITE.union(Rights::GRANT)),
        FixedSlot::REBOOT,
        "the reboot object",
    );
}

/// Slots 32 and 33, the disk tree and its client-window pool, when this machine has an NVMe disk
/// (milestone 834 (ioping on nife and Linux)): the installed system's second mounted tree,
/// read-only at the prompt. `WRITE | GRANT` on both, for the file service's reason at slots 5 and
/// 6. Only beside a file service, whose window 0 the disk tree's window 0 becomes, and not on
/// [`FileServiceArm::NonVolatileMemoryExpress`], where the progenitor starts it and the kernel's
/// grant left slot 33 holding its pool.
fn grant_disk_tree(
    tid: crate::thread::ThreadId,
    fs_pool: Option<PhysicalMemoryAddress>,
    fs_arm: FileServiceArm,
) {
    if fs_arm == FileServiceArm::NonVolatileMemoryExpress {
        return;
    }
    let Some(tree) = fs_pool.and_then(super::disk_tree_service::start) else {
        return;
    };
    grant_fixed(
        tid,
        rendezvous_capability(tree.request, Rights::WRITE.union(Rights::GRANT)),
        FixedSlot::DISK_TREE,
        "the disk tree",
    );
    grant_fixed(
        tid,
        page_frame_run_capability(
            tree.pool,
            page_frame_run_len(super::disk_tree_service::POOL_PAGES as u64),
            Rights::WRITE.union(Rights::GRANT),
        ),
        FixedSlot::DISK_TREE_CLIENT_WINDOWS,
        "the disk tree's client windows",
    );
}

/// Slot 34, granted on every boot: the base digest page (milestone 695 (the kernel trusts two
/// digests from the loader), part 1).
///
/// The page carries the loader's `nife.base` digest in `base_digest_contract`'s layout, the digest
/// [`measured_progenitor`] already held the `program_measurements` table to, so the progenitor can
/// check the table itself before it reads it. `READ` alone: the progenitor maps it read-only and can
/// neither change it nor hand it on, since it has no `GRANT`. Past slot 33, the highest any other
/// grant reaches, so no slot moves and the number never depends on what the machine has. See
/// nifeos/record:notes/progenitor-boot.md.
fn grant_base_digest(tid: crate::thread::ThreadId) {
    let digest = crate::trust::base_digest()
        .expect("the table was held to the loader's nife.base before the progenitor was built");
    let bytes = base_digest_contract::build_page(&digest);
    // Zeroed, so a previous occupant's bytes are not visible past `PAGE_CONTENT_BYTES`.
    let phys = crate::memory::alloc_zeroed()
        .expect("no frame for the base digest page")
        .physical_address();
    // SAFETY: `phys` names that frame, direct-mapped and owned by nobody else yet, and `bytes` is
    // `PAGE_CONTENT_BYTES` (40) long, far under `FRAME_BYTES`, so the copy stays inside the frame.
    unsafe {
        core::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            crate::arch::mmu::phys_to_virt(phys).get() as *mut u8,
            bytes.len(),
        );
    }
    grant_fixed(
        tid,
        page_frame_capability(phys, Rights::READ),
        FixedSlot::BASE_DIGEST_PAGE,
        "the base digest page",
    );
}

/// Slot 41, on a board whose tree names the power controller's bus: the PMIC route's endpoint
/// (milestone 1062 (the device control planes leave the kernel), step 5; §251 (restarting the
/// machine is a kernel object the progenitor hands out), "A board's PMIC route runs in userspace").
/// `WRITE | GRANT`, the reboot object's rights at slot 31: the spawn service keeps it and hands
/// `WRITE` to the program that declares reboot. Past slot 40, the self-test's screen endpoint, so no slot moves; empty on every
/// machine CI boots. See nifeos/record:notes/progenitor-boot.md.
fn grant_power_management_chip_route(tid: crate::thread::ThreadId) {
    let Some(route) = super::power_management_chip_route_service::ensure() else {
        return;
    };
    grant_fixed(
        tid,
        rendezvous_capability(route, Rights::WRITE.union(Rights::GRANT)),
        FixedSlot::POWER_MANAGEMENT_CHIP_ROUTE,
        "the PMIC route",
    );
}

/// Slots 24 to 26: the kernel's log ring, its cursor page and its notification (milestone 342 (one
/// UART from two address spaces)).
///
/// The ring is read-only, so the log service can copy kernel lines out and never write them; the
/// cursor is read-write, so it can say how far it has read; the kernel signals the notification on
/// append. All three carry `GRANT`, because the progenitor is the spawner and not the reader. A boot
/// that could not allocate them grants nothing, and every kernel line goes direct.
fn grant_kernel_log(tid: crate::thread::ThreadId) {
    crate::kernel_log::publish();
    if let Some((ring, cursor, notification)) = crate::kernel_log::grants() {
        for (capability, slot, what) in [
            (
                page_frame_run_capability(
                    ring,
                    core::num::NonZeroU64::new(system_log_contract::kernel_ring::PAGES as u64)
                        .expect("the ring has pages"),
                    Rights::READ.union(Rights::GRANT),
                ),
                FixedSlot::KERNEL_LOG_RING,
                "the kernel's ring",
            ),
            (
                page_frame_capability(
                    cursor,
                    Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
                ),
                FixedSlot::KERNEL_LOG_CURSOR,
                "the kernel ring's cursor page",
            ),
            (
                crate::capability_object::notification_capability(
                    notification,
                    Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
                ),
                FixedSlot::KERNEL_LOG_NOTIFICATION,
                "the kernel ring's notification",
            ),
        ] {
            grant_fixed(tid, capability, slot, what);
        }
    }
}

/// Slot 27: a USB keyboard's attach endpoint, when the kernel started one (milestone 242 (USB host
/// and HID)).
///
/// `WRITE | GRANT`, so the progenitor can delegate the line discipline's endpoint through it and
/// then delete its own copy. Empty with no controller, a refused one, or a driver that reported a
/// failure. See [`boot_usb_keyboard`].
fn grant_usb_keyboard(tid: crate::thread::ThreadId) {
    let usb_keyboard = boot_usb_keyboard();
    if let Some(k) = &usb_keyboard {
        grant_fixed(
            tid,
            rendezvous_capability(k.attach, Rights::WRITE.union(Rights::GRANT)),
            FixedSlot::USB_KEYBOARD_ATTACH,
            "the USB keyboard's attach endpoint",
        );
    }
}

/// Slots 10 and 11, a terminal on the firmware's screen when there is no GPU (milestone 198's rung
/// 1b): the terminal's endpoint and its output page. Empty on every boot whose console has no
/// screen, which is every boot but a UEFI one. See [`boot_screen_terminal`].
fn grant_screen_terminal(tid: crate::thread::ThreadId, no_gpu: bool) {
    let screen = if no_gpu { boot_screen_terminal() } else { None };
    if let Some(t) = &screen {
        grant_fixed(
            tid,
            rendezvous_capability(t.term, Rights::WRITE.union(Rights::GRANT)),
            FixedSlot::SCREEN_TERMINAL,
            "the screen terminal's endpoint",
        );
        grant_fixed(
            tid,
            page_frame_capability(
                t.out,
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            FixedSlot::SCREEN_TERMINAL_OUTPUT,
            "the screen terminal's output page",
        );
    }
}

/// A virtio-net device's trio, staged in `information` (milestone 590 (the booted system starts its
/// network stack)); returns the grant for the interrupt arming after the start.
///
/// The virtio-rng trio's shape: `GRANT` on all three because the progenitor delegates them into
/// the `net_stack` it builds and deletes its own copies. Empty on every real
/// board and on any run with `NIFE_NET` unset. See [`boot_virtual_io_net_device`].
fn grant_virtual_io_net(information: &mut BootInformation) -> Option<VirtualIoBootGrant> {
    let virtual_io_net = boot_virtual_io_net_device();
    if let Some(g) = &virtual_io_net {
        information.device(Kind::VIRTUAL_IO_NETWORK, 0, virtual_io_trio(g));
        // aarch64 arms inline, riscv64 at the PLIC after the start, as for the virtio-rng source.
        #[cfg(target_arch = "aarch64")]
        crate::arch::interrupt_controller::enable(g.intid);
    }
    virtual_io_net
}

/// Slots 29 and 30: a network stack the kernel built itself, when there is no virtio-net NIC.
///
/// On an `e1000e` (milestone 198's rung 3a), or on riscv64 on radon's Ethernet port (milestone 53
/// (the board's own peripherals), gated by `designware_ethernet_service::PROVEN_ON_SILICON`). The
/// `Stack` endpoint carries every right, as the progenitor's own retype of it does on the virtio
/// path, and so does the lease endpoint: the progenitor takes it as its spawn endpoint, and the
/// stack's copy carries `spawn_protocol::LEASE_BADGE`, so the lease reaches the spawn loop whenever
/// it comes, as it does on the virtio path (milestone 1180 (the boot takes its DHCP lease when it
/// comes)). Never both. See [`boot_e1000e_network`].
fn grant_kernel_network_stack(tid: crate::thread::ThreadId, no_virtual_io_net: bool) {
    let kernel_stack = if no_virtual_io_net {
        let e1000e = boot_e1000e_network().map(|w| (w.stack, w.report));
        #[cfg(target_arch = "riscv64")]
        let e1000e = e1000e.or_else(boot_designware_network);
        e1000e
    } else {
        None
    };
    if let Some((stack, report)) = kernel_stack {
        grant_fixed(
            tid,
            rendezvous_capability(stack, INTERFACE_RIGHTS),
            FixedSlot::NETWORK_STACK,
            "the kernel-built stack's endpoint",
        );
        grant_fixed(
            tid,
            rendezvous_capability(report, INTERFACE_RIGHTS),
            FixedSlot::NETWORK_LEASE,
            "the kernel-built stack's lease endpoint",
        );
    }
}

/// A one-page virtio device's transport, interrupt and DMA page, as [`BootInformation::device`]
/// takes them, each carrying `GRANT` so the progenitor can delegate it to the driver it builds.
pub(super) fn virtual_io_trio(
    g: &VirtualIoBootGrant,
) -> [Option<(crate::capability_object::Capability, u32)>; 3] {
    [
        Some((
            crate::capability_object::virtual_io_capability_rights(
                g.vid,
                Rights::WRITE.union(Rights::GRANT),
            ),
            0,
        )),
        Some((
            crate::capability_object::interrupt_capability_rights(
                g.intid,
                Rights::READ.union(Rights::GRANT),
            ),
            0,
        )),
        Some((
            page_frame_capability(
                g.dma,
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            1,
        )),
    ]
}

#[cfg(test)]
mod build_region_tests {
    use super::*;

    /// **The root takes every free frame but the reserve, as far as the longest run allows, and
    /// never less than the old fixed budget**: a machine with room gets all of it, a split memory
    /// gets its longest run, a root exactly at the floor is granted, and one page short of the floor
    /// (or a reserve larger than what is free) refuses rather than wrapping.
    #[test_case]
    fn the_root_is_what_is_free_less_the_reserve_within_the_longest_run() {
        let floor = PROGENITOR_BUILD_PAGES;
        let reserve = KERNEL_FRAME_RESERVE_PAGES;
        assert_eq!(
            build_region_pages(reserve + 200_000, u64::MAX),
            Some(200_000)
        );
        assert_eq!(
            build_region_pages(reserve + 200_000, 150_000),
            Some(150_000)
        );
        assert_eq!(build_region_pages(reserve + floor, u64::MAX), Some(floor));
        assert_eq!(build_region_pages(reserve + floor - 1, u64::MAX), None);
        assert_eq!(build_region_pages(reserve + 200_000, floor - 1), None);
        assert_eq!(build_region_pages(reserve / 2, u64::MAX), None);
    }
}
