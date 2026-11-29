//! **Booting the progenitor**: loading it, measuring it and endowing it with the boot capability
//! set. See nifeos/record:notes/progenitor-boot.md.
//!
//! Name: provisional (milestone 872's lane, 2026-10-11 UTC; §281 (the kernel's user-mode file
//! splits into child modules of `user`)).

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
/// Fourteen pages (56 KiB), from `crate::progenitor_stack`'s measured peaks on
/// `script/swish-check`. Debug is the deep build, at 42 to 44 KB after `jig rollback` on all three
/// architectures, and the gauge's floor (`progenitor_stack::HEADROOM_FLOOR`, 8 KiB) is what fails
/// `swish-check`. nifeos/record:notes/stack/progenitor-stack.md has the frames and the tables.
///
/// Name: ratified 2026-10-18 (calef: "Progenitors numbers are ratified."), replacing `INIT_STACK_PAGES`.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub const PROGENITOR_STACK_PAGES: u64 = 14;
const _: () = assert!(PROGENITOR_STACK_PAGES <= address_space_layout::MAXIMUM_STACK_PAGES);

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
    let ramdisk_pages = ramdisk_len.div_ceil(FRAME_BYTES);
    let elf = measured_progenitor(archive)?;

    let aspace_name = progenitor_address_space(&elf, ramdisk_start, ramdisk_pages)?;

    // Route the UART receive interrupt to an endpoint; the input driver's Interrupt cap will WAIT
    // on it.
    let interrupt_ep = crate::sched::create_rendezvous();
    crate::sched::bind_interrupt(uart_interrupt_number, interrupt_ep);
    // aarch64's GIC has no boot-hart lottery, so its line is armed here; riscv64's waits until the
    // driver runs. On `x86_64` the IO APIC entry goes live now, and nothing raises the line until
    // the input driver sets the 16550's receive enable.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    crate::arch::interrupt_controller::enable(uart_interrupt_number);
    let build_region = crate::memory_region::create_with_ceilings(
        PROGENITOR_BUILD_PAGES,
        crate::memory_region::progenitor_ceilings(),
    )
    .expect("no building budget for the progenitor");

    let thread_control_block_region = crate::memory_region::create(2).expect("no tcb region");
    let tid =
        crate::sched::create_thread_control_block(thread_control_block_region).expect("no tcb");
    grant_boot_slots(tid, build_region, uart_interrupt_number);
    grant_real_time_clock(tid);
    let (fs_rights, fs_pool, fs_arm) = grant_file_service(tid);
    let virtual_io_rng = grant_entropy_source(tid);
    let (gpu, keyboard) = wire_graphics();
    grant_machine_slots(tid, aspace_name);
    grant_kernel_log(tid);
    grant_usb_keyboard(tid);
    grant_screen_terminal(tid, gpu.is_none());
    grant_graphics(tid, gpu.as_ref(), keyboard.as_ref());
    let virtual_io_net = grant_virtual_io_net(tid);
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
    grant_self_test(tid);
    grant_power_management_chip_route(tid);
    crate::sched::configure_thread_control_block(tid, elf.entry(), USER_STACK_TOP, aspace_name)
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
    // earlier (`nifeos/record:notes/harts-and-pes.md`, [`VirtualIoBootGrant::intid`]): the UART's PLIC source, the
    // virtio-rng device's and the NIC's, all pinned to the boot hart, then external interrupts.
    #[cfg(target_arch = "riscv64")]
    {
        crate::drivers::plic::enable(
            uart_interrupt_number,
            crate::arch::interrupt_controller::boot_s_context(),
        );
        if let Some(g) = &virtual_io_rng {
            crate::drivers::plic::enable(
                g.intid,
                crate::arch::interrupt_controller::boot_s_context(),
            );
        }
        if let Some(g) = &virtual_io_net {
            crate::drivers::plic::enable(
                g.intid,
                crate::arch::interrupt_controller::boot_s_context(),
            );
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
    // largest window `map_physical` records: `crate::revoke::log_pages_for`), and slack.
    let content: u64 = elf
        .segments()
        .map(|seg| {
            let (s, e) = seg.page_range(FRAME_PAGE_BYTES);
            (e - s) / FRAME_BYTES
        })
        .sum::<u64>()
        + 1
        + ramdisk_pages / 512
        + crate::revoke::log_pages_for(ramdisk_pages)
        + PROGENITOR_STACK_PAGES
        + 8;
    let mut space =
        AddressSpace::new(content).ok_or(LoadError::Unmappable(MapError::OutOfPageFrames))?;
    map_segments(&mut space, elf)?;
    for k in 0..PROGENITOR_STACK_PAGES {
        let page = space
            .map_new(USER_STACK_VA - k * FRAME_BYTES, Flags::user_data())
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
                INITIAL_RAMDISK_VIRTUAL_ADDRESS + i * FRAME_BYTES,
                ramdisk_start + i * FRAME_BYTES,
                Flags::user_read_only_data(),
                crate::revoke::PageMapSource::NoCapability,
            )
            .map_err(LoadError::Unmappable)?;
    }
    Ok(readopt_user_address_space(space).expect("register the progenitor's address space"))
}

/// Slots 0 to 4, granted on every boot: the root budget, the console device, the UART interrupt,
/// the clock page and the inert-configuration page.
///
/// The budget carries `GRANT` so the progenitor can split budgets off for its children. The console
/// device is the UART's register page on aarch64 and riscv64 and a `PortRange` over COM1's eight
/// ports on `x86_64`. The configuration page is `READ | GRANT` (DECISIONS §111 (inert
/// configuration is a read-only page)). The clock page is `READ | WRITE | GRANT`, since the
/// progenitor's supervision tree builds the clock service, its one setter (§43 (reading the clock
/// is a page), milestone 811 (the boot services leave the kernel), step 4). Both sit ahead of the
/// conditional file-service pair, so their slots never move.
fn grant_boot_slots(tid: crate::thread::ThreadId, build_region: u64, uart_interrupt_number: u32) {
    let s0 = crate::sched::thread_control_block_insert_capability(
        tid,
        crate::capability_object::memory_region_root_capability(build_region),
        None,
    )
    .expect("insert budget");
    assert_eq!(s0, 0);
    #[cfg(not(target_arch = "x86_64"))]
    let uart_slot = crate::capability_object::device_frame_capability(
        UART_PHYS,
        Rights::WRITE.union(Rights::GRANT),
    );
    #[cfg(target_arch = "x86_64")]
    let uart_slot = crate::capability_object::port_range_capability(
        X86_COM1_PORT_BASE,
        X86_COM1_PORT_COUNT,
        Rights::WRITE.union(Rights::GRANT),
    );
    let s1 = crate::sched::thread_control_block_insert_capability(tid, uart_slot, Some(1))
        .expect("insert uart device");
    assert_eq!(s1, 1);
    let s2 = crate::sched::thread_control_block_insert_capability(
        tid,
        crate::capability_object::interrupt_capability_rights(
            uart_interrupt_number,
            Rights::READ.union(Rights::GRANT),
        ),
        Some(2),
    )
    .expect("insert uart interrupt");
    assert_eq!(s2, 2);
    let s3 = crate::sched::thread_control_block_insert_capability(
        tid,
        page_frame_capability(
            boot_clock_page(),
            Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
        ),
        Some(3),
    )
    .expect("insert the clock page");
    assert_eq!(s3, 3);
    let s4 = crate::sched::thread_control_block_insert_capability(
        tid,
        page_frame_capability(boot_config_page(), Rights::READ.union(Rights::GRANT)),
        Some(4),
    )
    .expect("insert the config page");
    assert_eq!(s4, 4);
}

/// The slots the machine's RTC is granted at, one per kind, and the progenitor tells the kind by
/// which is filled (milestone 811 (the boot services leave the kernel), step 4, ruled 2026-11-29
/// UTC): a PL031's register page, a Goldfish RTC's register page, or the CMOS's `PortRange`. All
/// three empty means the machine has no RTC this kernel found. Past
/// [`NON_VOLATILE_MEMORY_EXPRESS_DISK_SLOTS`], and the same on every ISA.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.
const REAL_TIME_CLOCK_SLOTS: [u64; 3] = [48, 49, 50];

/// **The RTC, for the clock service the progenitor's tree builds**: on `x86_64` the CMOS's two
/// ports (§130 (how the userspace clock service reads the x86 CMOS RTC)), `WRITE | GRANT` because
/// the I/O permission bitmap cannot permit `in` without `out`; elsewhere the register page the
/// device tree named, `READ | GRANT`, which maps device read-only, all either driver reads.
fn grant_real_time_clock(tid: crate::thread::ThreadId) {
    let [pl031, goldfish, cmos] = REAL_TIME_CLOCK_SLOTS;
    #[cfg(target_arch = "x86_64")]
    let granted = {
        use clock_contract::real_time_clock::{DATA_PORT, INDEX_PORT};
        let _ = (pl031, goldfish);
        Some((
            crate::capability_object::port_range_capability(
                INDEX_PORT,
                DATA_PORT - INDEX_PORT + 1,
                Rights::WRITE.union(Rights::GRANT),
            ),
            cmos,
        ))
    };
    #[cfg(not(target_arch = "x86_64"))]
    let granted = {
        let _ = cmos;
        crate::memory::rtc_region().and_then(|(physical_address, _, kind)| {
            let slot = match kind {
                clock_contract::real_time_clock::PL031 => pl031,
                clock_contract::real_time_clock::GOLDFISH => goldfish,
                _ => return None,
            };
            Some((
                crate::capability_object::device_frame_capability(
                    physical_address,
                    Rights::READ.union(Rights::GRANT),
                ),
                slot,
            ))
        })
    };
    if let Some((capability, slot)) = granted {
        let at = crate::sched::thread_control_block_insert_capability(tid, capability, Some(slot))
            .expect("insert the RTC");
        assert_eq!(at, slot);
    }
}

/// **The progenitor's construction budget, in pages.** 12288 built everything the boot builds
/// until milestone 811 (the boot services leave the kernel) moved the file service's two servers
/// into the progenitor's supervision tree, whose instances are made of this budget too: the
/// filesystem server's 2048-page heap, its stack and image, the block driver, and the four
/// supervision programs around them. Step 4's clock service adds 256: its instance (about 70
/// pages), its scratch and its spawner.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
const PROGENITOR_BUILD_PAGES: u64 = 12288 + 3584 + 256;

/// The slots the second virtio disk's transport, interrupt and DMA run are granted at, when the
/// progenitor builds the file service (milestone 811 (the boot services leave the kernel)). Past
/// slot 41, the highest any other grant uses.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
const FILE_SYSTEM_DISK_SLOTS: [u64; 3] = [42, 43, 44];

/// Who serves the filesystem [`grant_file_service`] found.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FileServiceArm {
    /// None: this boot has no RedoxFS disk.
    Absent,
    /// The kernel mounted it and granted the endpoint.
    Mounted,
    /// The progenitor starts the servers on the virtio disk granted at [`FILE_SYSTEM_DISK_SLOTS`].
    VirtualDisk,
    /// The progenitor starts the NVMe driver and the servers on the controller granted at
    /// [`NON_VOLATILE_MEMORY_EXPRESS_DISK_SLOTS`], and the disk tree beside them.
    NonVolatileMemoryExpress,
}

/// Slots 5 and 6, the file service and its client-window pool, when this boot has a filesystem
/// (milestone 50 (pipes and redirection)); or, with a second virtio disk, slot 6 and the disk's
/// trio at [`FILE_SYSTEM_DISK_SLOTS`], and the progenitor starts the servers; or, booted from an
/// NVMe disk with no virtio disk, slots 6 and 33 and the controller at
/// [`NON_VOLATILE_MEMORY_EXPRESS_DISK_SLOTS`], and the progenitor starts the driver as well.
///
/// Every grant carries `GRANT`: the progenitor narrows the endpoint into the shell, slices one
/// window per client out of the pool with `moho_abi::page_frame::SLICE` (milestone 599 (a frame per
/// filesystem client channel)), and passes the disk's capabilities to the spawner that builds its
/// driver. Returns the endpoint's rights, which `a2` tells the progenitor (0 for no file service,
/// the ordinary case with no RedoxFS disk attached), the pool's physical base, and who serves it.
fn grant_file_service(tid: crate::thread::ThreadId) -> (u64, Option<u64>, FileServiceArm) {
    let (pool, arm) = if let Some(dev) = crate::virtual_io::find_block_device_n(1) {
        (
            grant_file_system_disk(tid, dev),
            FileServiceArm::VirtualDisk,
        )
    } else if crate::virtual_io::find_block_device_n(0).is_none()
        && crate::memory::booted_from_nvme()
    {
        // The arm the kernel's mounted path took for this disk, which still decides whether to
        // mount it: RedoxFS writes on mount, so a stick booted on an installed machine must not.
        (
            grant_non_volatile_memory_express_disk(tid),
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
            file_system_contract::directory::rights::ALL,
            Some(pool),
            arm,
        ),
        None => (0, None, FileServiceArm::Absent),
    }
}

/// The second virtio disk, registered and handed over unmounted: its transport at slot 42, its
/// interrupt at 43 and its DMA run (the rings page, then the transfer pages) at 44, and a fresh
/// client-window pool at slot 6. The run's physical base is also written into its first page, as
/// [`boot_virtual_io_rng_device`]'s is, for the progenitor to relay as the driver's `arg1`.
///
/// The device is bound to no thread, so it outlives a driver that dies and its restart is
/// endowed with the same one. `None`, leaving nothing granted, when the transport refuses it.
fn grant_file_system_disk(
    tid: crate::thread::ThreadId,
    dev: crate::virtual_io::BlockDevice,
) -> Option<u64> {
    let pages = 1 + file_system_contract::block::TRANSFER_BLOCKS;
    // Zeroed so neither stale descriptors nor stale file bytes are ever visible to the device or
    // the filesystem server.
    let dma = crate::memory::alloc_contiguous_zeroed(pages)
        .expect("no DMA region for the filesystem disk")
        .physical_address();
    let Some(vid) =
        crate::virtual_io::register(dev.transport, dma, pages as u64 * FRAME_BYTES, dev.rid)
    else {
        for page in 0..pages as u64 {
            crate::memory::free(PageFrame::from_physical_address(dma + page * FRAME_BYTES));
        }
        return None;
    };
    write_dma_phys(dma);
    crate::sched::bind_interrupt(dev.intid, crate::sched::create_rendezvous());
    crate::arch::interrupt_controller::enable(dev.intid);
    let pool = crate::memory::alloc_contiguous_zeroed(fs_service::FILE_POOL_PAGES as usize)
        .expect("no contiguous run for the file service's client windows")
        .physical_address();
    let [transport, interrupt, run] = FILE_SYSTEM_DISK_SLOTS;
    let grants = [
        (
            crate::capability_object::virtual_io_capability_rights(
                vid,
                Rights::WRITE.union(Rights::GRANT),
            ),
            transport,
        ),
        (
            crate::capability_object::interrupt_capability_rights(
                dev.intid,
                Rights::READ.union(Rights::GRANT),
            ),
            interrupt,
        ),
        (
            page_frame_run_capability(
                dma,
                page_frame_run_len(pages as u64),
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            run,
        ),
        (
            page_frame_run_capability(
                pool,
                page_frame_run_len(fs_service::FILE_POOL_PAGES),
                Rights::WRITE.union(Rights::GRANT),
            ),
            6,
        ),
    ];
    for (capability, slot) in grants {
        let granted =
            crate::sched::thread_control_block_insert_capability(tid, capability, Some(slot))
                .expect("insert the filesystem disk");
        assert_eq!(granted, slot);
    }
    Some(pool)
}

/// The slots the NVMe controller's register page, its doorbell page and its DMA run are granted
/// at, when the progenitor builds the file service on it (milestone 811 (the boot services leave
/// the kernel)). Past [`FILE_SYSTEM_DISK_SLOTS`], which a boot granting these leaves empty.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-nvme-arm.
const NON_VOLATILE_MEMORY_EXPRESS_DISK_SLOTS: [u64; 3] = [45, 46, 47];

/// The NVMe disk an installed system boots from, found, confined and handed over unmounted: BAR0's
/// register page at slot 45 and its doorbell page at 46, each a `DeviceFrame` of its own, the
/// confined DMA run at 47, a fresh client-window pool at slot 6 and one for the disk tree at 33.
/// The run's physical base is also written into its
/// [`PHYSICAL_BASE_PAGE`](::driver_process_contract::non_volatile_memory_express::PHYSICAL_BASE_PAGE),
/// for the progenitor to relay as both processes' `arg1`, and beside it the boot slot to confirm
/// ([`BOOT_SLOT_WORD_OFFSET`](::driver_process_contract::non_volatile_memory_express::BOOT_SLOT_WORD_OFFSET)).
///
/// Two frames because a `DeviceFrame` maps whole and nothing narrows one: the admin process maps
/// both pages and the data plane only the doorbells, and no two frames the kernel mints overlap
/// ([`crate::revoke::revoke_device_from_others`]). `None`, leaving nothing granted, when there is
/// no controller or the IOMMU refused it.
fn grant_non_volatile_memory_express_disk(tid: crate::thread::ThreadId) -> Option<u64> {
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
        scope.is_confining(),
    );
    write_run_word(
        found.dma,
        PHYSICAL_BASE_PAGE,
        DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET,
        found.dma,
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
    let [registers, doorbells, run] = NON_VOLATILE_MEMORY_EXPRESS_DISK_SLOTS;
    let grants = [
        (
            crate::capability_object::device_frame_capability(found.bar0, all),
            registers,
        ),
        (
            crate::capability_object::device_frame_capability(found.bar0 + FRAME_BYTES, all),
            doorbells,
        ),
        (
            page_frame_run_capability(
                found.dma,
                page_frame_run_len(DIRECT_MEMORY_ACCESS_PAGES),
                all,
            ),
            run,
        ),
        (
            page_frame_run_capability(
                pool,
                page_frame_run_len(fs_service::FILE_POOL_PAGES),
                Rights::WRITE.union(Rights::GRANT),
            ),
            6,
        ),
        (
            page_frame_run_capability(
                tree_pool,
                page_frame_run_len(super::disk_tree_service::POOL_PAGES as u64),
                Rights::WRITE.union(Rights::GRANT),
            ),
            33,
        ),
    ];
    for (capability, slot) in grants {
        let granted =
            crate::sched::thread_control_block_insert_capability(tid, capability, Some(slot))
                .expect("insert the NVMe disk");
        assert_eq!(granted, slot);
    }
    Some(pool)
}

/// Write `value` at byte `offset` of page `page` of the run at `dma`.
fn write_run_word(dma: u64, page: u64, offset: u64, value: u64) {
    assert!(offset + 8 <= FRAME_BYTES);
    // SAFETY: page `page` of the run is a zeroed frame `find_and_confine` just allocated, owned by
    // no process yet, and the word sits inside it (the assertion above).
    unsafe {
        core::ptr::write_unaligned(
            (mmu::phys_to_virt(dma + page * FRAME_BYTES) as *mut u8)
                .add(offset as usize)
                .cast::<u64>(),
            value,
        );
    }
}

/// Slots 5 and 6 for a filesystem the kernel mounts itself: a dev boot's one virtio disk, or an
/// NVMe disk the boot did not come from.
fn grant_mounted_file_service(tid: crate::thread::ThreadId) -> (u64, Option<u64>) {
    match program("redoxfs_server").and_then(|redoxfs_server| {
        fs_service::root_directory(fs_service::blk_server_image(), redoxfs_server)
    }) {
        Some((file_ep, file_shared)) => {
            let s5 = crate::sched::thread_control_block_insert_capability(
                tid,
                rendezvous_capability(file_ep, Rights::WRITE.union(Rights::GRANT)),
                Some(5),
            )
            .expect("insert the file service");
            assert_eq!(s5, 5);
            let s6 = crate::sched::thread_control_block_insert_capability(
                tid,
                page_frame_run_capability(
                    file_shared,
                    page_frame_run_len(fs_service::FILE_POOL_PAGES),
                    Rights::WRITE.union(Rights::GRANT),
                ),
                Some(6),
            )
            .expect("insert the shared file page");
            assert_eq!(s6, 6);
            (
                file_system_contract::directory::rights::ALL,
                Some(file_shared),
            )
        }
        None => (0, None),
    }
}

/// Slots 7 to 9 for a virtio-rng device, or slot 16 for the instruction entropy service when there
/// is none; returns the virtio-rng grant for the interrupt arming after the start.
///
/// The trio carries `GRANT` so the progenitor can delegate it to the entropy service it builds; its
/// probe of an ungranted slot (`NoSuchSlot`) is how it tells an absent device. The slots are
/// explicit rather than first-free, because the file-service pair before them is conditional. See
/// [`boot_virtual_io_rng_device`], [`boot_instruction_entropy`] and nifeos/record:notes/progenitor-boot.md.
fn grant_entropy_source(tid: crate::thread::ThreadId) -> Option<VirtualIoBootGrant> {
    let virtual_io_rng = boot_virtual_io_rng_device();
    if let Some(g) = &virtual_io_rng {
        let s7 = crate::sched::thread_control_block_insert_capability(
            tid,
            crate::capability_object::virtual_io_capability_rights(
                g.vid,
                Rights::WRITE.union(Rights::GRANT),
            ),
            Some(7),
        )
        .expect("insert the virtio-rng transport");
        assert_eq!(s7, 7);
        let s8 = crate::sched::thread_control_block_insert_capability(
            tid,
            crate::capability_object::interrupt_capability_rights(
                g.intid,
                Rights::READ.union(Rights::GRANT),
            ),
            Some(8),
        )
        .expect("insert the virtio-rng interrupt");
        assert_eq!(s8, 8);
        let s9 = crate::sched::thread_control_block_insert_capability(
            tid,
            page_frame_capability(
                g.dma,
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            Some(9),
        )
        .expect("insert the virtio-rng DMA page");
        assert_eq!(s9, 9);
        // aarch64's GIC has no hart lottery, so its source is armed here; riscv64's after the start.
        #[cfg(target_arch = "aarch64")]
        crate::arch::interrupt_controller::enable(g.intid);
    }
    if virtual_io_rng.is_none()
        && let Some(request) = boot_instruction_entropy()
    {
        let s16 = crate::sched::thread_control_block_insert_capability(
            tid,
            rendezvous_capability(request, Rights::WRITE.union(Rights::GRANT)),
            Some(16),
        )
        .expect("insert the instruction entropy service");
        assert_eq!(s16, 16);
    }
    virtual_io_rng
}

/// Wire the virtio-gpu and virtio keyboard when present, and say what this boot has.
///
/// Nothing is built from them at boot (milestone 632 (graphics on demand)): the progenitor hands
/// the grants to the shell, and a `graphical_terminal` launch builds the drivers. No gpu is wired
/// without `gpu_driver` and `display_terminal` in the archive, and no keyboard without a gpu beside
/// it; a graphical session's keystrokes then come over the UART (milestone 192 (a keyboard on real
/// silicon)'s option A). See nifeos/record:notes/progenitor-boot.md.
fn wire_graphics() -> (
    Option<display_service::GpuDevice>,
    Option<keyboard_service::KeyboardDevice>,
) {
    let gpu = if program("gpu_driver").is_some() && program("display_terminal").is_some() {
        display_service::wire_device()
    } else {
        None
    };
    let keyboard = if gpu.is_some() && program("keyboard_driver").is_some() {
        keyboard_service::wire_device()
    } else {
        None
    };
    if gpu.is_some() {
        crate::println!(
            "  graphics  : a virtio-gpu and {}; the spawn service holds the grants, a `graphical_terminal` launch builds from them",
            if keyboard.is_some() {
                "a virtio keyboard"
            } else {
                "no keyboard (a graphical terminal session's keystrokes come over the UART)"
            }
        );
    }
    (gpu, keyboard)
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
    let s23 = crate::sched::thread_control_block_insert_capability(
        tid,
        page_frame_capability(
            crate::machine_statistics::page_phys(),
            Rights::READ.union(Rights::GRANT),
        ),
        Some(23),
    )
    .expect("insert the machine statistics page");
    assert_eq!(s23, 23);
    let s28 = crate::sched::thread_control_block_insert_capability(
        tid,
        crate::capability_object::address_space_capability(aspace_name, Rights::WRITE),
        Some(28),
    )
    .expect("insert the progenitor's own address space");
    assert_eq!(s28, 28);
    let s31 = crate::sched::thread_control_block_insert_capability(
        tid,
        crate::capability_object::reboot_capability(Rights::WRITE.union(Rights::GRANT)),
        Some(31),
    )
    .expect("insert the reboot object");
    assert_eq!(s31, 31);
}

/// Slots 32 and 33, the disk tree and its client-window pool, when this machine has an NVMe disk
/// (milestone 834 (ioping on nife and Linux)): the installed system's second mounted tree,
/// read-only at the prompt. `WRITE | GRANT` on both, for the file service's reason at slots 5 and
/// 6. Only beside a file service, whose window 0 the disk tree's window 0 becomes, and not on
/// [`FileServiceArm::NonVolatileMemoryExpress`], where the progenitor starts it and the kernel's
/// grant left slot 33 holding its pool.
fn grant_disk_tree(tid: crate::thread::ThreadId, fs_pool: Option<u64>, fs_arm: FileServiceArm) {
    if fs_arm == FileServiceArm::NonVolatileMemoryExpress {
        return;
    }
    let Some(tree) = fs_pool.and_then(super::disk_tree_service::start) else {
        return;
    };
    let s32 = crate::sched::thread_control_block_insert_capability(
        tid,
        rendezvous_capability(tree.request, Rights::WRITE.union(Rights::GRANT)),
        Some(32),
    )
    .expect("insert the disk tree");
    assert_eq!(s32, 32);
    let s33 = crate::sched::thread_control_block_insert_capability(
        tid,
        page_frame_run_capability(
            tree.pool,
            page_frame_run_len(super::disk_tree_service::POOL_PAGES as u64),
            Rights::WRITE.union(Rights::GRANT),
        ),
        Some(33),
    )
    .expect("insert the disk tree's client windows");
    assert_eq!(s33, 33);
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
            crate::arch::mmu::phys_to_virt(phys) as *mut u8,
            bytes.len(),
        );
    }
    let s34 = crate::sched::thread_control_block_insert_capability(
        tid,
        page_frame_capability(phys, Rights::READ),
        Some(34),
    )
    .expect("insert the base digest page");
    assert_eq!(s34, 34);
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
    let s41 = crate::sched::thread_control_block_insert_capability(
        tid,
        rendezvous_capability(route, Rights::WRITE.union(Rights::GRANT)),
        Some(41),
    )
    .expect("insert the PMIC route");
    assert_eq!(s41, 41);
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
                24,
                "the kernel's ring",
            ),
            (
                page_frame_capability(
                    cursor,
                    Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
                ),
                25,
                "the kernel ring's cursor page",
            ),
            (
                crate::capability_object::notification_capability(
                    notification,
                    Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
                ),
                26,
                "the kernel ring's notification",
            ),
        ] {
            let s =
                crate::sched::thread_control_block_insert_capability(tid, capability, Some(slot))
                    .unwrap_or_else(|_| panic!("insert {what}"));
            assert_eq!(s, slot, "{what} landed in the wrong slot");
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
        let s27 = crate::sched::thread_control_block_insert_capability(
            tid,
            rendezvous_capability(k.attach, Rights::WRITE.union(Rights::GRANT)),
            Some(27),
        )
        .expect("insert the USB keyboard's attach endpoint");
        assert_eq!(s27, 27);
    }
}

/// Slots 10 and 11, a terminal on the firmware's screen when there is no GPU (milestone 198's rung
/// 1b): the terminal's endpoint and its output page. Empty on every boot whose console has no
/// screen, which is every boot but a UEFI one. See [`boot_screen_terminal`].
fn grant_screen_terminal(tid: crate::thread::ThreadId, no_gpu: bool) {
    let screen = if no_gpu { boot_screen_terminal() } else { None };
    if let Some(t) = &screen {
        let s10 = crate::sched::thread_control_block_insert_capability(
            tid,
            rendezvous_capability(t.term, Rights::WRITE.union(Rights::GRANT)),
            Some(10),
        )
        .expect("insert the screen terminal's endpoint");
        assert_eq!(s10, 10);
        let s11 = crate::sched::thread_control_block_insert_capability(
            tid,
            page_frame_capability(
                t.out,
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            Some(11),
        )
        .expect("insert the screen terminal's output page");
        assert_eq!(s11, 11);
    }
}

/// Slots 12 and 17 to 22: the gpu's and keyboard's raw materials, for a `graphical_terminal` launch
/// to build from.
fn grant_graphics(
    tid: crate::thread::ThreadId,
    gpu: Option<&display_service::GpuDevice>,
    keyboard: Option<&keyboard_service::KeyboardDevice>,
) {
    let insert = |granted, slot: u64, what: &str| {
        let s = crate::sched::thread_control_block_insert_capability(tid, granted, Some(slot))
            .unwrap_or_else(|_| panic!("insert {what}"));
        assert_eq!(s, slot, "{what} landed in the wrong slot");
    };
    if let Some(g) = gpu {
        insert(
            page_frame_run_capability(
                g.surface,
                display_service::GPU_SURFACE_RUN,
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            12,
            "the gpu's surface run",
        );
        insert(
            crate::capability_object::virtual_io_capability_rights(
                g.vid,
                Rights::WRITE.union(Rights::GRANT),
            ),
            17,
            "the gpu transport",
        );
        insert(
            crate::capability_object::interrupt_capability_rights(
                g.intid,
                Rights::READ.union(Rights::GRANT),
            ),
            18,
            "the gpu interrupt",
        );
        insert(
            page_frame_run_capability(
                g.dma,
                display_service::GPU_DMA_RUN,
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            19,
            "the gpu's DMA run",
        );
    }
    if let Some(k) = keyboard {
        insert(
            crate::capability_object::virtual_io_capability_rights(
                k.vid,
                Rights::WRITE.union(Rights::GRANT),
            ),
            20,
            "the keyboard transport",
        );
        insert(
            crate::capability_object::interrupt_capability_rights(
                k.intid,
                Rights::READ.union(Rights::GRANT),
            ),
            21,
            "the keyboard interrupt",
        );
        insert(
            page_frame_capability(
                k.dma,
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            22,
            "the keyboard's DMA page",
        );
    }
}

/// Slots 13 to 15 for a virtio-net device (milestone 590 (the booted system starts its network
/// stack)); returns the grant for the interrupt arming after the start.
///
/// The virtio-rng trio's shape: explicit slots, and `GRANT` on all three because the progenitor
/// delegates them into the `net_stack` it builds and deletes its own copies. Empty on every real
/// board and on any run with `NIFE_NET` unset. See [`boot_virtual_io_net_device`].
fn grant_virtual_io_net(tid: crate::thread::ThreadId) -> Option<VirtualIoBootGrant> {
    let virtual_io_net = boot_virtual_io_net_device();
    if let Some(g) = &virtual_io_net {
        let s13 = crate::sched::thread_control_block_insert_capability(
            tid,
            crate::capability_object::virtual_io_capability_rights(
                g.vid,
                Rights::WRITE.union(Rights::GRANT),
            ),
            Some(13),
        )
        .expect("insert the virtio-net transport");
        assert_eq!(s13, 13);
        let s14 = crate::sched::thread_control_block_insert_capability(
            tid,
            crate::capability_object::interrupt_capability_rights(
                g.intid,
                Rights::READ.union(Rights::GRANT),
            ),
            Some(14),
        )
        .expect("insert the virtio-net interrupt");
        assert_eq!(s14, 14);
        let s15 = crate::sched::thread_control_block_insert_capability(
            tid,
            page_frame_capability(
                g.dma,
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
            Some(15),
        )
        .expect("insert the virtio-net DMA page");
        assert_eq!(s15, 15);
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
        let s29 = crate::sched::thread_control_block_insert_capability(
            tid,
            rendezvous_capability(stack, INTERFACE_RIGHTS),
            Some(29),
        )
        .expect("insert the kernel-built stack's endpoint");
        assert_eq!(s29, 29);
        let s30 = crate::sched::thread_control_block_insert_capability(
            tid,
            rendezvous_capability(report, INTERFACE_RIGHTS),
            Some(30),
        )
        .expect("insert the kernel-built stack's lease endpoint");
        assert_eq!(s30, 30);
    }
}
