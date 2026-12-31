//! Physical memory: find out where RAM is, and hand it out in 4 KiB frames.
//!
//! This is the bottom of the memory hierarchy. Page tables (milestone 4), the kernel
//! heap, DMA buffers (milestone 8), and user process pages (milestone 7) all ultimately
//! ask this for their memory, and there is nothing underneath it to ask.
//!
//! The allocator itself lives in the `frames` crate and the device tree parser in
//! `device_tree_blob`, because both are pure logic and belong in host-testable crates (DECISIONS
//! §7). What's left here is the part that can only happen on the real machine: the **bootstrap**.

use device_tree_blob::Region;
#[cfg(not(target_arch = "x86_64"))] // the device-tree front end
use machine_discovery::root_register_regions;
use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_frames::{FRAME_BYTES, PageFrame, PageFrameAllocator, Stats};

use crate::arch::mmu::{phys_to_virt, virt_to_phys};
use crate::println;
use crate::sync::{InterruptSafeMutualExclusionLock, rank};

/// The frame allocator.
///
/// `InterruptSafeMutualExclusionLock`, not a bare spinlock: an interrupt handler that tried to allocate while
/// the interrupted code held this lock would spin forever waiting for code that cannot
/// run. See sync.rs and DECISIONS §9.
///
/// The discipline that goes with it: **interrupt handlers do not allocate.** They record
/// what happened and defer the work. The lock being interrupt-safe is the belt; that rule
/// is the braces.
static ALLOCATOR: InterruptSafeMutualExclusionLock<Option<PageFrameAllocator<'static>>> =
    InterruptSafeMutualExclusionLock::new(rank::PAGE_FRAMES, None);

/// The most `/memory` nodes and `/memreserve` entries we'll cope with.
///
/// QEMU's `virt` has exactly one of the former and none of the latter. Real boards have
/// more, and a fixed-size array is the right shape here because **we have no heap yet**.
/// The `Vec` we'd reach for in userspace is precisely the thing this milestone is a
/// prerequisite for.
const MAXIMUM_REGIONS: usize = 16;

/// **Find out where RAM is and which devices the machine has, and bring the frame allocator up.**
///
/// One step on all three architectures, read from whatever this machine describes itself with: a
/// device tree on aarch64 and riscv64, the PVH handoff and ACPI on `x86_64`
/// (`arch::discovery::initialize`, milestone 890 (riscv64 and `x86_64` join the shared boot path)).
/// Both front ends end in [`bring_up_page_frames`], the half that does not care where RAM came
/// from.
///
/// Name: provisional. Spelled out under the `init` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md.
pub fn initialize() {
    #[cfg(target_arch = "x86_64")]
    crate::arch::discovery::initialize();
    #[cfg(not(target_arch = "x86_64"))]
    initialize_from_device_tree();
}

/// **Copy every region `lookup` yields into `out`** and return how many there were. Panics with
/// `unreadable` on a refusal, and naming `what` when more than `out` holds arrive.
///
/// `lookup` builds the iterator here and not in the caller, and `inline(never)` keeps it here: an
/// iterator carries the cell counts of every open node, and three of them put
/// [`initialize_from_device_tree`] over the 4,096-byte guard page. The loop borrows it, because an
/// unoptimized build keeps a second copy of an iterator that a `for` takes by value.
///
/// Name: provisional.
#[inline(never)]
#[cfg(not(target_arch = "x86_64"))]
fn read_regions<I: Iterator<Item = Result<Region, device_tree_blob::Error>>>(
    lookup: impl FnOnce() -> I,
    out: &mut [Region; MAXIMUM_REGIONS],
    unreadable: &str,
    what: &str,
) -> usize {
    let mut regions = lookup();
    let mut count = 0;
    for region in &mut regions {
        let region = region.expect(unreadable);
        assert!(
            count < MAXIMUM_REGIONS,
            "the device tree describes more than {MAXIMUM_REGIONS} {what}"
        );
        out[count] = region;
        count += 1;
    }
    count
}

/// [`initialize`]'s device-tree front end.
#[cfg(not(target_arch = "x86_64"))]
fn initialize_from_device_tree() {
    // The blob's own physical address, which is claimed as forbidden below so the frame allocator
    // never hands out the tree it was built from.
    let dtb_phys = crate::DTB.load(core::sync::atomic::Ordering::Relaxed) as u64;
    let dtb = crate::device_tree().expect("device tree is unreadable");

    let mut ram = [Region::new(0, 0); MAXIMUM_REGIONS];
    let ram_count = read_regions(
        || dtb.memory_regions(),
        &mut ram,
        "cannot read the memory map",
        "memory regions",
    );
    let ram = &ram[..ram_count];
    assert!(!ram.is_empty(), "the device tree describes no RAM at all");

    let mut reserved = [Region::new(0, 0); MAXIMUM_REGIONS];
    let reserved_count = read_regions(
        || dtb.memory_reservations(),
        &mut reserved,
        "cannot read the memory reservations",
        "memory reservations",
    );
    let reserved = &reserved[..reserved_count];

    record_interrupt_controllers(&dtb);
    record_devices(&dtb);

    // Everything already spoken for, which must never be allocated: the image, the tree, the
    // initial ramdisk and the handed-over screen (4; nobody else protects the ramdisk), then the legacy reservation block and
    // /reserved-memory (up to MAXIMUM_REGIONS each).
    let mut forbidden = [Region::new(0, 0); 2 * MAXIMUM_REGIONS + 4];
    let mut n = 0;

    let mut claim = |r: Region| {
        if r.size_bytes() > 0 {
            forbidden[n] = r;
            n += 1;
        }
    };

    claim(Region::new(
        image_start().get(),
        image_end().get() - image_start().get(),
    ));
    claim(Region::new(dtb_phys, dtb.total_size_bytes() as u64));
    // The loader's two digests, from `/chosen/bootargs`, read while the tree is the boot map's.
    crate::trust::record_loader_digests(dtb.boot_arguments().expect("cannot read /chosen"));
    // And the board and the owner's words the DMA gate reads (`unconfined_device`).
    crate::unconfined_device::record(
        dtb.boot_arguments().expect("cannot read /chosen"),
        dtb.root().property(b"model"),
    );
    #[cfg(feature = "usb_host_probe")]
    crate::usb_host_probe::record(dtb.boot_arguments().expect("cannot read /chosen"));
    if let Some(image) = dtb.initial_ramdisk().expect("cannot read /chosen") {
        INITIAL_RAMDISK_START.store(
            image.start() as usize,
            core::sync::atomic::Ordering::Relaxed,
        );
        INITIAL_RAMDISK_SIZE.store(
            image.size_bytes() as usize,
            core::sync::atomic::Ordering::Relaxed,
        );
        claim(image);
    }
    for r in reserved {
        claim(*r);
    }
    // The /reserved-memory node's children, distinct from the legacy reservation block above. This
    // is where RISC-V firmware (OpenSBI) reserves its own region below the kernel; without it the
    // allocator would hand out OpenSBI's PMP-protected memory and the first write would fault.
    let mut resv_mem = [Region::new(0, 0); MAXIMUM_REGIONS];
    let resv_mem_count = read_regions(
        || dtb.reserved_memory_regions(),
        &mut resv_mem,
        "cannot read /reserved-memory",
        "reserved-memory regions",
    );
    for r in &resv_mem[..resv_mem_count] {
        claim(*r);
    }
    // The screen the loader left running (milestone 157 (real display output on the board)): its pixels are in RAM, and a frame handed
    // out there would be scanned out as picture. The node is read here, while the tree is
    // reachable, and kept for `screen::attach_handed_over` to use once the fine map is on.
    let handed_over = machine_discovery::simple_frame_buffer::discover(&dtb);
    if let Ok(Some(found)) = handed_over {
        claim(Region::new(found.reserved.0, found.reserved.1));
    }
    *HANDED_OVER_SCREEN.lock() = handed_over;
    let forbidden = &forbidden[..n];

    bring_up_page_frames(ram, forbidden);
}

/// Find the interrupt controller in the tree: aarch64's GIC, or the RISC-V PLIC.
#[cfg(not(target_arch = "x86_64"))] // the device-tree front end
fn record_interrupt_controllers(dtb: &device_tree_blob::DeviceTreeBlob<'_>) {
    // aarch64's GIC, found by its binding (`machine_discovery::gic`), not by node name: a GICv3's
    // `reg[1]` is the redistributor array, not a CPU interface. An unknown binding is refused by
    // name, and `arch::interrupt_controller::initialize` then checks the hardware agrees with the
    // tree.
    #[cfg(target_arch = "aarch64")]
    match machine_discovery::gic::discover(dtb) {
        Ok(found) => *GIC_REGIONS.lock() = found,
        Err(machine_discovery::gic::Refusal::UnknownController { compatible }) => panic!(
            "the device tree's interrupt controller is {:?}, which is not a GIC this kernel drives \
             (it drives {:?} and {:?}); refusing to guess",
            core::str::from_utf8(compatible).unwrap_or("<not UTF-8>"),
            machine_discovery::gic::GICV2_COMPATIBLE,
            machine_discovery::gic::GICV3_COMPATIBLE,
        ),
        Err(refusal) => panic!("cannot read the device tree's GIC: {refusal:?}"),
    }

    // The RISC-V PLIC, found by its binding because the node name is the board author's (QEMU's
    // `plic@c000000`, the JH7110's `interrupt-controller@c000000`); the name `plic` is only a
    // fallback for a compatible we do not know. One register block.
    {
        let mut plic = [Region::new(0, 0); 1];
        // One compatible list, shared with the context map, so the two lookups cannot disagree
        // about what a PLIC is (`machine_discovery::plic::COMPATIBLES` names each string's machine).
        let found = machine_discovery::plic::COMPATIBLES.iter().any(|compat| {
            matches!(
                refuse_untranslatable(
                    "PLIC",
                    root_register_regions::of_compatible(dtb, compat, &mut plic)
                ),
                Ok(Some((_, 1..)))
            )
        }) || matches!(
            refuse_untranslatable(
                "PLIC",
                root_register_regions::of_named(dtb, b"plic", &mut plic)
            ),
            Ok(Some((_, 1..)))
        );
        if found {
            *PLIC_REGION.lock() = Some((plic[0].start(), plic[0].size_bytes()));
        }
    }

    // The RISC-V AIA's supervisor-level interrupt files and APLIC (milestone 1065 (MSI replaces
    // the interrupt lines on aarch64 and riscv64)), found by binding and told apart from the machine-level pair by
    // what they raise (`machine_discovery::advanced_interrupt_architecture`). A tree the parser refuses is a machine this
    // kernel cannot take interrupts on, so the refusal is fatal and named.
    #[cfg(target_arch = "riscv64")]
    match machine_discovery::advanced_interrupt_architecture::discover(dtb) {
        Ok(found) => *ADVANCED_INTERRUPT_ARCHITECTURE.lock() = found,
        Err(refusal) => panic!("cannot read the device tree's AIA: {refusal:?}"),
    }
}

/// **Refuse the boot on a device the tree places behind a bus it does not translate.** A device's
/// `reg` is an address on its own bus, and the kernel maps the processor's physical one; a node
/// behind a bus with no `ranges`, or a register no window holds, has no physical address the
/// tree states. Passing over it would boot without a device the tree described, and mapping the
/// bus address would map whatever the processor finds there, so the boot stops and names it.
/// Every other answer passes through unchanged for the caller to read as it did.
#[cfg(not(target_arch = "x86_64"))] // the device-tree front end
fn refuse_untranslatable<T>(
    device: &str,
    found: Result<T, device_tree_blob::Error>,
) -> Result<T, device_tree_blob::Error> {
    if let Err(error) = &found
        && error.kind() == device_tree_blob::ErrorKind::Untranslatable
    {
        panic!(
            "the device tree places the {device} behind a bus it does not translate to a physical \
             address (refused at byte {:#x} of the tree); refusing to map a bus address as a \
             physical one",
            error.offset()
        );
    }
    found
}

/// Record where the tree puts the devices the kernel drives or maps later: the JH7110's
/// controllers, the SMMUv3, the real-time clock, the UART's interrupt line and the PCIe host bridge.
#[cfg(not(target_arch = "x86_64"))] // the device-tree front end
fn record_devices(dtb: &device_tree_blob::DeviceTreeBlob<'_>) {
    // The JH7110's STG clock-and-reset generator, recorded only on a JH7110 (the tree names a
    // clock controller, or the TRNG whose clocks it ungates): its discovery falls back to a
    // constant, and mapping that on another board maps an address nobody named. The SYS window and
    // the PMIC bus's plan ride the same guard, read now while the tree is in hand.
    record_jh7110(dtb);
    // The JH7110's SD/MMC controllers, under the same guard: `snps,dw-mshc` names no board.
    record_jh7110_storage(dtb);
    // The JH7110's watchdog (milestone 593 (a wedged kernel resets itself), provisional), only in
    // a build that arms it: the soak or the storage bench's self-reset. Its own node is the guard.
    #[cfg(jh7110_watchdog_built)]
    record_jh7110_watchdog(dtb);

    // The SMMUv3 (milestone 16b), present only when the machine was started with
    // `iommu=smmuv3`. Absent, the kernel runs exactly as before; present, iommu::initialize drives
    // it.
    {
        let mut smmu = [Region::new(0, 0); 1];
        if let Ok(Some((_, 1..))) = refuse_untranslatable(
            "SMMUv3",
            root_register_regions::of_named(dtb, b"smmuv3", &mut smmu),
        ) {
            *SMMU_REGION.lock() = Some((smmu[0].start(), smmu[0].size_bytes()));
        }
    }

    // The GICv3 ITS (nifeos/record:design/roadmap/1068, step 4), a child of the GIC's node on a
    // `virt` started with `gic-version=3` under TCG. Absent (GICv2, or QEMU under HVF, which gives
    // a GICv2m instead), no LPIs exist and every device keeps its wired line.
    #[cfg(target_arch = "aarch64")]
    {
        let mut its = [Region::new(0, 0); 1];
        if let Ok(Some((_, 1..))) = refuse_untranslatable(
            "GICv3 ITS",
            root_register_regions::of_compatible(dtb, b"arm,gic-v3-its", &mut its),
        ) {
            *INTERRUPT_TRANSLATION_SERVICE_REGION.lock() =
                Some((its[0].start(), its[0].size_bytes()));
        }
    }

    // The RTC, by `compatible`: no node-name prefix finds both `virt` boards' (`pl031@9010000`,
    // `rtc@101000`). None means the clock service says it does not know the time.
    {
        let mut rtc = [Region::new(0, 0); 1];
        for (compat, kind) in [
            (
                &b"arm,pl031"[..],
                driver_process_contract::clock::real_time_clock::PL031,
            ),
            (
                &b"google,goldfish-rtc"[..],
                driver_process_contract::clock::real_time_clock::GOLDFISH,
            ),
        ] {
            if let Ok(Some((_, 1..))) = refuse_untranslatable(
                "real-time clock",
                root_register_regions::of_compatible(dtb, compat, &mut rtc),
            ) {
                *RTC_REGION.lock() = Some((rtc[0].start(), rtc[0].size_bytes(), kind));
                break;
            }
        }
    }

    // The console UART's interrupt line, decoded per the tree's own `#interrupt-cells`
    // (`machine_discovery::interrupt_id`): the JH7110's UART0 is line 32, not QEMU's 10. None when
    // the tree does not say, and the callers fall back to the QEMU constant and say so.
    if let Ok(Some(interrupt_number)) =
        machine_discovery::interrupt_id::of_node(dtb, crate::console::UART_NODE)
    {
        *UART_INTERRUPT_NUMBER.lock() = Some(interrupt_number);
    }

    // The PCIe host bridge, by the generic-ECAM binding: `reg` is the config window and the 32-bit
    // non-prefetchable `ranges` entry the BAR window
    // (`machine_discovery::pci_host_bridge::memory_window_32_bit_of`). It must come from the tree:
    // QEMU's BAR window is DRAM on the JH7110, which has no such node. Both windows are
    // translated to processor addresses, and a bridge behind a bus the tree does not translate
    // stops the boot rather than being mapped at its bus address.
    {
        let mut ecam = [Region::new(0, 0); 1];
        if let Ok(Some((bridge, 1..))) = refuse_untranslatable(
            "the PCI host bridge's configuration window",
            root_register_regions::of_compatible(dtb, b"pci-host-ecam-generic", &mut ecam),
        ) && let Ok(Some(mem32)) = refuse_untranslatable(
            "the PCI host bridge's 32-bit memory window",
            machine_discovery::pci_host_bridge::memory_window_32_bit_of(&bridge),
        ) {
            PCI_REGIONS.lock()[0] = Some(((ecam[0].start(), ecam[0].size_bytes()), mem32));
        }
    }
}

/// **Record the JH7110's SD/MMC controllers** (milestone 53 (the board's own peripherals: network
/// and storage on real silicon)): slot 0, the eMMC socket, and slot 1, the microSD slot, each as
/// the tree describes it, and nothing when the tree describes neither. Only on a machine
/// `record_jh7110` has already found to be a JH7110. Its own frame for `record_jh7110`'s reason.
#[inline(never)]
#[cfg(not(target_arch = "x86_64"))] // the device-tree front end
fn record_jh7110_storage(dtb: &device_tree_blob::DeviceTreeBlob<'_>) {
    if JH7110_CRG.lock().is_none() {
        return;
    }
    let slot = |i| {
        machine_discovery::jh7110::designware_mobile_storage::discover(dtb, i)
            .ok()
            .flatten()
    };
    let slots = [slot(0), slot(1)];
    if slots.iter().any(Option::is_some) {
        *JH7110_STORAGE.lock() = Some(slots);
    }
}

/// **Record the JH7110's clock-and-reset windows and the PMIC bus's plan** (milestones 220 and
/// 592), under the guard the comment above the call describes.
///
/// Its own frame, and `inline(never)` so it stays one: [`initialize_from_device_tree`] is already
/// close to the 4,096-byte guard page in an unoptimised build, and the two `Found`s and the
/// `PowerManagementChipBus` here pushed it over (`script/stack-frame-check`, 4,352 bytes on
/// aarch64, 2026-09-25). A call keeps these locals off its frame instead of raising any ceiling.
#[inline(never)]
#[cfg(not(target_arch = "x86_64"))] // the device-tree front end
fn record_jh7110(dtb: &device_tree_blob::DeviceTreeBlob<'_>) {
    let crg = machine_discovery::jh7110::clock_and_reset::discover(dtb).ok();
    let has_trng = matches!(
        machine_discovery::jh7110::entropy::discover(dtb),
        Ok(Some(_))
    );
    if let Some(found) = crg
        && (found.is_from_tree() || has_trng)
    {
        *JH7110_CRG.lock() = Some(found);
        if let (Ok(sys), Ok(bus)) = (
            machine_discovery::jh7110::clock_and_reset::discover_sys(dtb),
            machine_discovery::jh7110::clock_and_reset::pmic_bus(dtb),
        ) {
            *JH7110_PMIC_BUS.lock() = Some((sys, bus));
        }
        record_jh7110_pci_express(dtb);
    }
    record_jh7110_ethernet(dtb);
}

/// **Record the JH7110's two root ports and the SYS clock-and-reset window their clocks live in**
/// (milestone 163 (the JH7110's PCIe root complex)): port 1, the M.2 slot, and port 0, which holds
/// the VL805 on a `VisionFive` 2. Each is recorded or refused on its own node, so a tree that names
/// only one still gives that one.
///
/// Two guards. The caller has already established a JH7110 (the STG window is recorded), and the
/// port's own node must name it with `status = "okay"`: its discovery has no constant fallback, so
/// QEMU's `virt` and a tree without the node record nothing. Its own frame for
/// [`record_jh7110`]'s reason.
#[inline(never)]
#[cfg(not(target_arch = "x86_64"))] // the device-tree front end
fn record_jh7110_pci_express(dtb: &device_tree_blob::DeviceTreeBlob<'_>) {
    for number in JH7110_PORT_ORDER {
        let why = match machine_discovery::jh7110::pci_express::discover(dtb, number) {
            Err(_) => "the tree could not be read for it",
            Ok(None) => {
                "the tree names no `starfive,jh7110-pcie` node for it with `reg-names` `apb` and \
                 `cfg` and a 32-bit memory range"
            }
            Ok(Some(found)) if !found.status_okay => "its node's `status` is not `okay`",
            Ok(Some(found)) => {
                match machine_discovery::jh7110::clock_and_reset::discover_sys(dtb) {
                    Ok(sys) => {
                        JH7110_PCI_EXPRESS.lock()[port_slot(number)] = Ok(Jh7110PciExpress {
                            port: found.port,
                            sys,
                        });
                        continue;
                    }
                    Err(_) => "the SYS clock and reset window was not found",
                }
            }
        };
        JH7110_PCI_EXPRESS.lock()[port_slot(number)] = Err(why);
    }
}

/// **Record the JH7110's first Ethernet port and the three windows its bring-up writes**
/// (milestone 53 (the board's own peripherals: network and storage on real silicon)): the
/// controller, the AON and SYS clock-and-reset generators, and the AON syscon.
///
/// The guard is the port itself. A tree naming `starfive,jh7110-dwmac` or the vendor's
/// `starfive,jh7110-eqos-5.20` is a JH7110 by its own statement, which is a stronger warrant than
/// the TRNG guard above has; the three discoveries after it fall back to constants (both trees
/// agree on each) and so are only read once that is established. QEMU's `virt` names neither, so
/// nothing is recorded or mapped there. Its own frame for `record_jh7110`'s reason.
#[inline(never)]
#[cfg(not(target_arch = "x86_64"))] // the device-tree front end
fn record_jh7110_ethernet(dtb: &device_tree_blob::DeviceTreeBlob<'_>) {
    let mut ports = [None; 2];
    for (slot, port) in ports
        .iter_mut()
        .zip(&machine_discovery::jh7110::designware_ethernet::PORTS)
    {
        if let Ok(found) = machine_discovery::jh7110::designware_ethernet::discover_port(dtb, port)
        {
            *slot = found;
        }
    }
    if ports.iter().all(Option::is_none) {
        return;
    }
    if let (Ok(aon), Ok(sys), Ok(syscon)) = (
        machine_discovery::jh7110::clock_and_reset::discover_aon(dtb),
        machine_discovery::jh7110::clock_and_reset::discover_sys(dtb),
        machine_discovery::jh7110::designware_ethernet::discover_aon_syscon(dtb),
    ) {
        *JH7110_ETHERNET.lock() = Some(Jh7110Ethernet {
            ports,
            aon,
            sys,
            syscon,
        });
    }
}

/// **Record the JH7110's watchdog and the SYS window its clocks and resets live in** (milestone
/// 593, provisional). The guard is the watchdog's own node: a tree naming `starfive,jh7110-wdt` or
/// the vendor's `starfive,dskit-wdt` is a JH7110 by its own statement, so the SYS discovery's
/// constant fallback is only read once that is established. QEMU's `virt` names neither. The
/// storage bench's self-reset reads it beside the soak. Its own frame for `record_jh7110`'s reason.
#[inline(never)]
#[cfg(jh7110_watchdog_built)]
fn record_jh7110_watchdog(dtb: &device_tree_blob::DeviceTreeBlob<'_>) {
    if let (Ok(Some(watchdog)), Ok(sys)) = (
        jh7110_watchdog::discover(dtb),
        machine_discovery::jh7110::clock_and_reset::discover_sys(dtb),
    ) {
        *JH7110_WATCHDOG.lock() = Some((watchdog, sys));
    }
}

/// **Bring the frame allocator up over a described machine**, given RAM and everything already
/// spoken for: the half of [`initialize`] that does not care where the description came from.
///
/// `ram` is all real, allocatable memory; `forbidden` is everything something else already owns,
/// and **must include the kernel image**. Panics if no RAM run can hold the frame bitmap. See
/// nifeos/record:notes/physical-memory.md.
///
/// # BUGS
/// - The seam's type is still `device_tree_blob::Region`, a device-tree type on every machine.
/// - At most `MAXIMUM_REGIONS` RAM regions; more indexes past the map.
pub(crate) fn bring_up_page_frames(ram: &[Region], forbidden: &[Region]) {
    assert!(!ram.is_empty(), "the machine describes no RAM at all");

    // Track the span, not the sum: frames in a hole between regions are never freed.
    {
        let mut map = RAM.lock();
        for (i, r) in ram.iter().enumerate() {
            map.regions[i] = (r.start(), r.size_bytes());
        }
        map.count = ram.len();
    }

    let base = ram.iter().map(|r| r.start()).min().unwrap();

    // The bitmap's span is RAM's widened by whatever `forbidden` reaches past it (x86_64's PVH
    // initial ramdisk can end past e820's usable RAM), so every claimed frame is in range and
    // reads as used. See nifeos/record:notes/physical-memory.md.
    let top = ram
        .iter()
        .map(|r| r.end())
        .chain(forbidden.iter().map(|r| r.end()))
        .max()
        .unwrap();
    // A `forbidden` region need not be frame-aligned, so the span rounds up to cover its last frame.
    let total_frames = PageFrameAllocator::page_frames_covering(top - base);

    // --- the bootstrap problem ---
    //
    // The allocator needs somewhere to put its bitmap, and there is no allocator. Carve it out of
    // the memory it is about to manage, at the first frame-aligned run that clears everything
    // spoken for (nothing past `__image_end` is promised to us), and reserve it from itself.
    let bitmap_size_bytes = PageFrameAllocator::bitmap_size_bytes(total_frames);
    let bitmap_start = place_bitmap(bitmap_size_bytes as u64, ram, forbidden);
    BITMAP_START.store(bitmap_start as usize, core::sync::atomic::Ordering::Relaxed);
    BITMAP_BYTES.store(bitmap_size_bytes, core::sync::atomic::Ordering::Relaxed);

    // SAFETY: `place_bitmap` guarantees this range is inside a RAM region and overlaps
    // nothing that is already spoken for. Nothing else in the kernel touches it, and we
    // mark it used below so nothing ever will. 'static because the allocator outlives
    // everything.
    // `bitmap_start` is a physical address (it names frames). To *write* to it we need the
    // virtual name for the same bytes.
    let bitmap: &'static mut [u8] = unsafe {
        core::slice::from_raw_parts_mut(
            phys_to_virt(PhysicalMemoryAddress::new(bitmap_start)).get() as *mut u8,
            bitmap_size_bytes,
        )
    };

    // Everything starts USED. Memory is guilty until proven innocent: a frame is only
    // handed out once someone has said "this is real RAM." Default-free would cheerfully
    // allocate the MMIO hole and hand out the UART's registers as scratch space.
    let mut allocator =
        PageFrameAllocator::new(PhysicalMemoryAddress::new(base), total_frames, bitmap);

    // Now prove innocence, region by region.
    for r in ram {
        allocator.mark_free(PhysicalMemoryAddress::new(r.start()), r.size_bytes());
    }

    // And immediately take back everything that is already spoken for. Order matters:
    // free first, then reserve, because reserving is what has to win.
    for r in forbidden {
        allocator.mark_used(PhysicalMemoryAddress::new(r.start()), r.size_bytes());
    }
    let bitmap_address = PhysicalMemoryAddress::new(bitmap_start);
    allocator.mark_used(bitmap_address, bitmap_size_bytes as u64);

    *ALLOCATOR.lock() = Some(allocator);
}

/// Find somewhere to put the frame bitmap that overlaps nothing already spoken for.
///
/// Scans RAM in order and returns the first frame-aligned run of `need` bytes that clears
/// every forbidden region. When a candidate collides, jump past the *end* of whatever it
/// hit rather than nudging forward by a frame: the regions are large and stepping through
/// a 200 KiB initial ramdisk one page at a time would be silly.
fn place_bitmap(need: u64, ram: &[Region], forbidden: &[Region]) -> u64 {
    for region in ram {
        let mut candidate = align_up(region.start(), FRAME_BYTES);

        'scan: while candidate + need <= region.end() {
            for f in forbidden {
                if overlaps(candidate, need, f.start(), f.size_bytes()) {
                    candidate = align_up(f.start() + f.size_bytes(), FRAME_BYTES);
                    continue 'scan;
                }
            }
            return candidate;
        }
    }

    panic!("no room anywhere in RAM for a {need}-byte frame bitmap");
}

/// Do `[a, a+alen)` and `[b, b+blen)` share a byte?
fn overlaps(a: u64, alen: u64, b: u64, blen: u64) -> bool {
    a < b.saturating_add(blen) && b < a.saturating_add(alen)
}

/// **The fewest frames that were ever free at once on this boot**, and what was refused.
///
/// The frame ledger in `testing.rs` reads the allocator before the first test and after the last;
/// this says how close the middle came, and the first refusal says where it went over. It reports
/// and does not gate. Kept under the allocator lock by [`alloc`] and [`alloc_contiguous`], so a
/// plain load and store suffice; atomics only because a `static` must be `Sync`. See
/// nifeos/record:notes/physical-memory.md for the ledger at the low-water.
static FREE_LOW_WATER: AtomicUsize = AtomicUsize::new(usize::MAX);
/// How many allocations the allocator refused, and the largest request among them, in frames.
static REFUSED: AtomicUsize = AtomicUsize::new(0);
static LARGEST_REFUSED: AtomicUsize = AtomicUsize::new(0);

/// Record an allocation's outcome against [`FREE_LOW_WATER`] and [`REFUSED`]. Called with the
/// allocator still held, so the reading is the one this allocation produced.
fn note_allocation(allocator: &PageFrameAllocator<'static>, count: usize, granted: bool) {
    publish_counts(allocator);
    let free = allocator.stats().free_frames();
    if free < FREE_LOW_WATER.load(core::sync::atomic::Ordering::Relaxed) {
        FREE_LOW_WATER.store(free, core::sync::atomic::Ordering::Relaxed);
    }
    if !granted {
        REFUSED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        LARGEST_REFUSED.fetch_max(count, core::sync::atomic::Ordering::Relaxed);
    }
}

/// `(low_water, refused, largest_refused)`: see [`FREE_LOW_WATER`]. The low-water is `usize::MAX`
/// until the first allocation. Printed by the test suite's closing summary.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // the closing summary is the only reader
pub(crate) fn allocation_pressure() -> (usize, usize, usize) {
    use core::sync::atomic::Ordering::Relaxed;
    (
        FREE_LOW_WATER.load(Relaxed),
        REFUSED.load(Relaxed),
        LARGEST_REFUSED.load(Relaxed),
    )
}

pub fn alloc() -> Option<PageFrame> {
    let mut guard = ALLOCATOR.lock();
    let allocator = guard.as_mut()?;
    let frame = allocator.allocate();
    note_allocation(allocator, 1, frame.is_some());
    frame
}

/// Physically contiguous frames, for hardware that does DMA and has no MMU to hide a
/// scattered buffer behind. Milestone 8 needs this.
pub(crate) fn alloc_contiguous(count: usize) -> Option<PageFrame> {
    let mut guard = ALLOCATOR.lock();
    let allocator = guard.as_mut()?;
    let run = allocator.allocate_contiguous(count).ok();
    note_allocation(allocator, count, run.is_some());
    run
}

/// **`count` contiguous frames starting on a multiple of `align_frames` frames, zeroed.** For a
/// table a device takes by a register field that drops the low address bits: the GICv3
/// redistributor's LPI pending table is one, 64 KiB aligned.
///
/// The RISC-V IOMMU's second-stage root is another, 16 KiB aligned.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-gicv3-its.
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
pub(crate) fn alloc_contiguous_aligned_zeroed(
    count: usize,
    align_frames: usize,
) -> Option<PageFrame> {
    let run = {
        let mut guard = ALLOCATOR.lock();
        let allocator = guard.as_mut()?;
        let run = allocator
            .allocate_contiguous_aligned(count, align_frames)
            .ok();
        note_allocation(allocator, count, run.is_some());
        run
    }?;
    zero_frames(run, count);
    Some(run)
}

/// A freshly allocated frame, zeroed.
///
/// The argument that writing over a fresh frame is sound is made once, in `zero_frames`, rather
/// than at every caller (DECISIONS §94 (what may live in a userspace library, and what must be
/// per-binary)). Callers who want the bytes left alone call [`alloc`].
/// Zeroing is a `FRAME_BYTES` memory touch, done after the allocator lock is released.
pub fn alloc_zeroed() -> Option<PageFrame> {
    let frame = alloc()?;
    zero_frames(frame, 1);
    Some(frame)
}

/// Physically contiguous frames, zeroed. [`alloc_contiguous`] plus [`alloc_zeroed`]'s argument,
/// for the DMA regions that need both: contiguous because the device has no MMU to hide a
/// scattered buffer behind, zeroed because a stale word in a descriptor ring is a word the device
/// will act on.
pub fn alloc_contiguous_zeroed(count: usize) -> Option<PageFrame> {
    let frame = alloc_contiguous(count)?;
    zero_frames(frame, count);
    Some(frame)
}

/// The one hand-written assertion the two functions above exist to hold.
///
/// `frame` came out of this module's own allocator moments ago and `count` is the run length that
/// allocator returned, so nothing else in the system holds a reference to these bytes yet.
fn zero_frames(frame: PageFrame, count: usize) {
    // SAFETY: `frame` is a run of `count` frames the allocator has just marked used and handed to
    // this caller alone, so no other reference to these bytes exists; `phys_to_virt` is the direct
    // map, which covers all of RAM, so the destination is writable for the whole run.
    unsafe {
        core::ptr::write_bytes(
            phys_to_virt(frame.physical_address()).get() as *mut u8,
            0,
            count * FRAME_BYTES as usize,
        );
    }
}

/// **The free count, for the machine statistics page** (milestone 126 (the `procps` package),
/// DECISIONS §225 (`free` sees the machine and your share)), written by whoever just changed it and
/// under the same lock, so the page never shows a count the allocator never had.
fn publish_counts(allocator: &PageFrameAllocator<'_>) {
    let s = allocator.stats();
    crate::machine_statistics::frames(s.frames(), s.free_frames());
}

pub fn free(frame: PageFrame) {
    let mut guard = ALLOCATOR.lock();
    let allocator = guard
        .as_mut()
        .expect("freeing a frame before memory::initialize");
    allocator.free(frame);
    publish_counts(allocator);
}

/// Return the `count` frames from `first` that one [`alloc_contiguous`] or
/// [`alloc_contiguous_zeroed`] of `count` handed out. Panics, with the bitmap unchanged, on a run
/// the allocator does not own whole or that holds a free frame.
///
/// Name: provisional, minted 2026-11-22 (UTC) by lane 1103-finish-review, after the crate's own.
pub fn free_contiguous(first: PageFrame, count: usize) {
    let mut guard = ALLOCATOR.lock();
    let allocator = guard
        .as_mut()
        .expect("freeing a run before memory::initialize");
    allocator.free_contiguous(first, count);
    publish_counts(allocator);
}

pub fn stats() -> Option<Stats> {
    Some(ALLOCATOR.lock().as_ref()?.stats())
}

/// Free frames right now. For tests that prove reclamation actually returns memory (the memory
/// region flat-frame-count property, nifeos/record:notes/memory-regions.md): a region reclaimed by object revocation should
/// bring this exactly back to where it stood before the region was created.
pub fn free_page_frames() -> usize {
    ALLOCATOR
        .lock()
        .as_ref()
        .map_or(0, |a| a.stats().free_frames())
}

/// **Is the frame at `pa` allocated right now?** `None` when the allocator does not manage that
/// address at all (outside RAM, or before `memory::initialize`), which is also the answer that says
/// the direct map may not cover it. For a kill report walking tables that may have been written
/// over: a table the space still links whose frame reads as free was handed back while still in
/// use.
///
/// Name: provisional (lane `maintainer/pipeline-fetch-fault`, 2026-10-14 UTC).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))] // the x86_64 kill report is the caller
pub fn frame_is_allocated(pa: PhysicalMemoryAddress) -> Option<bool> {
    let address = PhysicalMemoryAddress::new(pa.get() & !(FRAME_BYTES - 1));
    ALLOCATOR
        .lock()
        .as_ref()?
        .is_used(PageFrame::from_physical_address(address))
}

/// **The longest run of free frames**, in frames: what `alloc_contiguous` could still satisfy.
///
/// The companion to [`free_page_frames`], and the one the test boot actually runs out of. A boot can hold
/// a comfortable free total and still refuse a 128-page request because the free frames are in
/// pieces, which is exactly what milestone 107 measured (137 free, no run of 128) and read as
/// exhaustion. The frame ledger prints both, so the next person meets the distinction rather than
/// deducing it. See nifeos/record:notes/frames.md.
pub(crate) fn largest_free_run() -> usize {
    ALLOCATOR
        .lock()
        .as_ref()
        .map_or(0, |a| a.largest_free_run())
}

/// Is this address inside the kernel image?
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // this file's bootstrap tests are the callers
pub fn is_in_kernel_image(addr: u64) -> bool {
    (image_start().get()..image_end().get()).contains(&addr)
}

/// Where the kernel image begins and ends, per the linker.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // this file's bootstrap tests are the callers
pub fn image_bounds() -> (u64, u64) {
    (image_start().get(), image_end().get())
}

/// Is this frame currently marked used?
///
/// **The scoped form of [`free_page_frames`]**, and the one to reach for when a test knows which
/// frame it is asking about: a machine-wide free count moves whenever any other part of the kernel
/// allocates or frees, so a test bracketing it is asserting that the rest of the system held still.
/// `user/current_cpu_tests.rs` is the worked example (nifeos/record:notes/load-sensitive-assertions.md).
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // this file's bootstrap tests and user/current_cpu_tests.rs
pub fn is_page_frame_used(frame: PageFrame) -> Option<bool> {
    ALLOCATOR.lock().as_ref()?.is_used(frame)
}

/// **The interrupt controller, as the device tree describes it**: which GIC version its binding
/// names, and its register blocks in the roles that version gives them, all **physical**. Stashed
/// at `initialize` because that is the only moment we have the device tree parsed. `None` on a
/// machine whose tree names no GIC, and always on RISC-V and `x86_64`. The version travels with the
/// addresses because a GICv3's blocks are not a GICv2's.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))] // riscv has a PLIC, x86 an APIC
pub(crate) fn gic_regions() -> Option<machine_discovery::gic::Gic> {
    *GIC_REGIONS.lock()
}

/// The PLIC's register block (start, size), both **physical**, from the device tree. `None` on
/// aarch64 or before `initialize`. RISC-V's `mmu::initialize` maps it device-typed, like the GIC.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // the PLIC is riscv's controller; x86 answers with its APIC
pub(crate) fn plic_region() -> Option<(u64, u64)> {
    *PLIC_REGION.lock()
}

/// The supervisor-level AIA the device tree names: the IMSIC's interrupt files and the APLIC
/// domain that feeds them, physical addresses. `None` on a PLIC machine or before `initialize`.
/// RISC-V's `mmu::initialize` maps both device-typed.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // the AIA is riscv's; Kani compiles its IOMMU driver on aarch64
pub(crate) fn advanced_interrupt_architecture()
-> Option<machine_discovery::advanced_interrupt_architecture::AdvancedInterruptArchitecture> {
    *ADVANCED_INTERRUPT_ARCHITECTURE.lock()
}

/// **The JH7110's SD/MMC controllers** (milestone 53 (the board's own peripherals: network and
/// storage on real silicon)): slot 0 (the eMMC socket) and slot 1 (the microSD slot), each `None`
/// when the tree does not describe it, and the whole answer `None` on every machine that is not a
/// JH7110, which is every machine CI boots. RISC-V's `mmu::initialize` maps the first page of each.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
pub(crate) fn jh7110_storage()
-> Option<[Option<machine_discovery::jh7110::designware_mobile_storage::Slot>; 2]> {
    *JH7110_STORAGE.lock()
}

/// The JH7110's STG clock-and-reset window (milestone 220): where it is, and **whether the device
/// tree said so or the corroborated constant did**. `None` on every machine that is not a
/// `StarFive` JH7110, which is every machine this repository's CI boots. RISC-V's `mmu::initialize`
/// maps it device-typed, like the PLIC.
///
/// The whole `Found` rather than a `(start, size)` pair, because `from_tree` is the field a bench
/// transcript most needs and a pair would drop it: an address nobody on that machine confirmed
/// and an address the firmware named are different claims, and by the time anyone reads the log
/// they cannot be told apart from the number alone.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
pub(crate) fn jh7110_clock_and_reset()
-> Option<jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::SystemTopGroup>> {
    *JH7110_CRG.lock()
}

/// **The JH7110's SYS clock-and-reset window, and the plan that brings the PMIC's I2C bus back
/// up** (milestone 592, provisional). `None` on every machine that is not a JH7110, under exactly
/// [`jh7110_clock_and_reset()`]'s guard. RISC-V's `mmu::initialize` maps the window device-typed.
///
/// The only caller is the rebooting soak, just before SBI SRST: on radon OpenSBI performs every
/// reset as an I2C write to the AXP15060, and U-Boot hands over with that bus's clock gated and its
/// reset asserted. See `nifeos/record:design/roadmap/0592-radons-reboot-dies-in-opensbis-pmic-write.md`.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
pub(crate) fn jh7110_pmic_bus() -> Option<(
    jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::System>,
    machine_discovery::jh7110::clock_and_reset::PowerManagementChipBus,
)> {
    *JH7110_PMIC_BUS.lock()
}

/// **The JH7110's first Ethernet port and the windows its bring-up needs** (milestone 53), or
/// `None` on every machine whose tree names no such port, which is every machine CI boots.
/// RISC-V's `mmu::initialize` maps all four windows device-typed.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
pub(crate) fn jh7110_ethernet() -> Option<Jh7110Ethernet> {
    *JH7110_ETHERNET.lock()
}

/// **The SYS clock-and-reset window, if anything on this machine needs it**: the PMIC bus's
/// (milestone 592 (radon's cold reboot dies in OpenSBI's PMIC write)), the Ethernet port's
/// (milestone 53), the PCI Express port's (milestone 163) or the watchdog's (milestone 593). All come from the same `discover_sys`, so
/// they are the same window, and `mmu::initialize` maps it once through this rather than once per
/// user.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
pub(crate) fn jh7110_sys_window()
-> Option<jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::System>> {
    let sys = jh7110_pmic_bus()
        .map(|(sys, _)| sys)
        .or_else(|| jh7110_ethernet().map(|e| e.sys))
        .or_else(|| jh7110_pci_express().map(|p| p.sys));
    #[cfg(jh7110_watchdog_built)]
    let sys = sys.or_else(|| jh7110_watchdog().map(|(_, sys)| sys));
    sys
}

/// **The JH7110's watchdog and the SYS window that holds its clocks and resets** (milestone 593,
/// provisional), or `None` on every machine whose tree names no such watchdog, which is every
/// machine CI boots. RISC-V's `mmu::initialize` maps both device-typed.
#[cfg(jh7110_watchdog_built)]
pub(crate) fn jh7110_watchdog() -> Option<(
    jh7110_watchdog::Discovered,
    jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::System>,
)> {
    *JH7110_WATCHDOG.lock()
}

/// What [`jh7110_ethernet`] answers: the port as the tree describes it, and the three windows
/// outside the controller that its bring-up writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Jh7110Ethernet {
    /// The tree's ports in `PORTS` order (`gmac0`, then `gmac1`): each controller, its PHY's
    /// settings and its station address if the tree has one, or `None` for a port the tree does
    /// not name. At least one is `Some`.
    pub ports: [Option<machine_discovery::jh7110::designware_ethernet::Discovered>; 2],
    /// The AON clock-and-reset window: `gmac0`'s bus clocks, transmit clock and resets.
    pub aon: jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::AlwaysOn>,
    /// The SYS clock-and-reset window: the transmit and PTP clocks of `gmac0`, and all of
    /// `gmac1`'s.
    pub sys: jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::System>,
    /// The AON syscon: `gmac0`'s interface select. `gmac1`'s is in the SYS syscon, which no
    /// discovery names (both trees put it at one address).
    pub syscon: machine_discovery::jh7110::designware_ethernet::SystemController,
}

impl Jh7110Ethernet {
    /// The physical base of the syscon page holding `port`'s interface select.
    #[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
    pub(crate) fn interface_select_page(
        &self,
        port: &machine_discovery::jh7110::designware_ethernet::Port,
    ) -> u64 {
        use machine_discovery::jh7110::designware_ethernet::InterfaceSelectController as Which;
        match port.interface_select_controller {
            Which::AlwaysOn => self.syscon.base_physical_address,
            Which::System => {
                machine_discovery::jh7110::designware_ethernet::SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS
            }
        }
    }
}

/// What [`jh7110_pci_express()`] answers: the root port as the tree describes it, and the SYS
/// clock-and-reset window that holds the bus clock its bring-up ungates first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Jh7110PciExpress {
    /// The port's windows and its `PERST#` pin.
    pub port: jh7110_pci_express::Port,
    /// The SYS clock-and-reset window: `NOC_BUS_STG_AXI` and its reset.
    pub sys: jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::System>,
}

/// The order the kernel brings the JH7110's root ports up, and so the order they become PCI hosts
/// ([`pci_host_regions`]): the M.2 slot first, because the NVMe path was written against one host
/// and the NVMe drive sits behind it, then the port the VL805 sits behind.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
pub(crate) const JH7110_PORT_ORDER: [jh7110_pci_express::PortNumber; 2] = [
    jh7110_pci_express::PortNumber::One,
    jh7110_pci_express::PortNumber::Zero,
];

/// Where `number`'s record sits in [`JH7110_PCI_EXPRESS`], which is its place in
/// [`JH7110_PORT_ORDER`].
fn port_slot(number: jh7110_pci_express::PortNumber) -> usize {
    match number {
        jh7110_pci_express::PortNumber::One => 0,
        jh7110_pci_express::PortNumber::Zero => 1,
    }
}

/// **The JH7110's M.2 root port and the windows its bring-up writes** (milestone 163), or `None`
/// on every machine whose tree names no such port with `status = "okay"`, which is every machine
/// CI boots. RISC-V's `mmu::initialize` maps the page of each window the bring-up touches, and
/// `drivers::jh7110_pci_express` brings the port up; only then does [`pci_regions`] name it.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
pub(crate) fn jh7110_pci_express() -> Option<Jh7110PciExpress> {
    JH7110_PCI_EXPRESS.lock()[0].ok()
}

/// **One of the JH7110's root ports as the tree describes it**, or `None` when the tree names it
/// no `status = "okay"` node (milestone 163).
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
pub(crate) fn jh7110_pci_express_port(
    number: jh7110_pci_express::PortNumber,
) -> Option<Jh7110PciExpress> {
    JH7110_PCI_EXPRESS.lock()[port_slot(number)].ok()
}

/// **Why a JH7110's tree gave no such root port to bring up**, for the boot log; `None` when it
/// gave one, or when the machine is not a JH7110 (the clock and reset generator was not found).
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))]
pub(crate) fn jh7110_pci_express_absent(
    number: jh7110_pci_express::PortNumber,
) -> Option<&'static str> {
    match JH7110_PCI_EXPRESS.lock()[port_slot(number)] {
        Err(why) if !why.is_empty() => Some(why),
        _ => None,
    }
}

/// The PCIe host bridge's windows, from the device tree: `(ecam, mem32)`, each `(start, size)`,
/// all **physical**. ECAM is the config window the bridge's `reg` names; `mem32` is the 32-bit
/// non-prefetchable memory window BARs are placed in. `None` before `initialize`, and on a machine
/// whose tree describes no `pci-host-ecam-generic` bridge. The JH7110 describes none: its
/// controller answers configuration reads only after a bring-up, so `drivers::jh7110_pci_express`
/// records its windows through [`record_pci_regions`] once the root port forwards. Absence
/// degrades the way an absent virtio device does: `mmu::map_everything` maps no window and every
/// probe in kernel/src/pci.rs reports nobody home without touching MMIO.
pub(crate) fn pci_regions() -> Option<((u64, u64), (u64, u64))> {
    pci_host_regions(0)
}

/// **How many host bridges a machine can have** (milestone 163): the two root ports of a JH7110.
/// Every other machine records one.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
pub(crate) const MAXIMUM_PCI_HOSTS: usize = 2;

/// **Host `host`'s windows**, `(ecam, mem32)` as [`pci_regions`] gives them, or `None` past the
/// last host recorded. Host 0 is what [`pci_regions`] answers.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
pub(crate) fn pci_host_regions(host: usize) -> Option<((u64, u64), (u64, u64))> {
    PCI_REGIONS.lock().get(host).copied().flatten()
}

/// **Record another host bridge's windows** after the ones already recorded, and answer its host
/// number; `None` when [`MAXIMUM_PCI_HOSTS`] are recorded already. For a machine with two root
/// complexes, where the second one's bring-up finds the first one's windows in
/// [`record_pci_regions`]' slot.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.
#[cfg_attr(not(target_arch = "riscv64"), allow(dead_code))] // no JH7110 anywhere but a JH7110
pub(crate) fn record_pci_host(ecam: (u64, u64), mem32: (u64, u64)) -> Option<usize> {
    let mut hosts = PCI_REGIONS.lock();
    let host = hosts.iter().position(Option::is_none)?;
    hosts[host] = Some((ecam, mem32));
    Some(host)
}

/// **Record the PCIe host bridge's windows directly**, for a machine with no device tree to read
/// them from. `x86_64`'s counterpart of `initialize`'s `pci-host-ecam-generic` node parse: ACPI's
/// MCFG names the ECAM window, and there is no `_CRS` reader for the BAR window (that needs an AML
/// interpreter, which this kernel does not have), so `main.rs` supplies both from what it already
/// knows and fills the same static every consumer already reads. See nifeos/record:notes/x86-port/acpi-and-pci.md.
///
/// Two callers: `x86_64`'s boot tour, and on riscv64 the JH7110 root port's bring-up once the port
/// forwards, since that controller's windows decode nothing before it. aarch64 fills the same
/// static from its device tree inside `initialize` instead.
#[cfg_attr(
    any(target_arch = "aarch64", target_arch = "riscv64"),
    allow(dead_code)
)]
pub(crate) fn record_pci_regions(ecam: (u64, u64), mem32: (u64, u64)) {
    PCI_REGIONS.lock()[0] = Some((ecam, mem32));
}

/// The SMMUv3's register block (start, size), both **physical**, from the device tree. `None`
/// when the machine has no SMMU (riscv, or aarch64 without `iommu=smmuv3`). Presence here is what
/// gates the whole aarch64 IOMMU path: no node, no register reads, no faults on a machine that
/// never had the device.
#[cfg_attr(target_arch = "x86_64", allow(dead_code))] // VT-d init takes the DMAR's units, not one base (milestone 594)
pub(crate) fn smmu_region() -> Option<(u64, u64)> {
    *SMMU_REGION.lock()
}

/// The GICv3 ITS's register block (start, size), both **physical**, from the device tree. `None`
/// when the machine has none, which is every GICv2 and every GICv3 QEMU builds under HVF.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-gicv3-its.
#[cfg(target_arch = "aarch64")]
pub(crate) fn interrupt_translation_service_region() -> Option<(u64, u64)> {
    *INTERRUPT_TRANSLATION_SERVICE_REGION.lock()
}

/// **Every VT-d unit's register block** (start, size), both **physical**, one per DRHD the DMAR
/// named, in table order; `None` past the last. All `None` on a machine with no VT-d unit, or
/// before [`record_vtd_region`] has run. Presence here is what gates `mmu::map_everything` mapping
/// each window, the same role [`smmu_region`] plays for the SMMU. Every unit and not only one
/// since milestone 594 (every VT-d unit translates its own devices), which brings every unit up. Name: provisional.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn vtd_regions()
-> [Option<(u64, u64)>; machine_discovery::acpi::MAXIMUM_TRANSLATION_UNITS] {
    *VTD_REGIONS.lock()
}

/// **Record one VT-d unit's register block**, for a machine with no device tree to read it from.
/// `x86_64`'s counterpart of [`record_pci_regions`]: ACPI's DMAR names the DRHDs, and `main.rs`
/// calls this once per unit before `arch::mmu::initialize()` runs, so every window is recorded
/// before `mmu::map_everything` decides what to map. Must run before `mmu::initialize`; calling it
/// after would record a fact the fine map can no longer act on. A unit past the array is a panic,
/// not a silent drop: the DMAR decoder holds no more units than this array does.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn record_vtd_region(base: u64, size: u64) {
    let mut g = VTD_REGIONS.lock();
    let slot = g
        .iter_mut()
        .find(|r| r.is_none())
        .expect("more VT-d units than the DMAR decoder records");
    *slot = Some((base, size));
}

/// **Every AMD-Vi unit's register block** (start, size), both physical, one per IVHD the IVRS
/// named, in table order; `None` past the last. [`vtd_regions`]' counterpart on an AMD machine,
/// and read by `mmu::map_everything` for the same reason. Name: provisional (lane `amd-vi`).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn amd_vi_regions()
-> [Option<(u64, u64)>; machine_discovery::acpi::ivrs::MAXIMUM_TRANSLATION_UNITS] {
    *AMD_VI_REGIONS.lock()
}

/// **Record one AMD-Vi unit's register block.** Must run before `mmu::initialize`, as
/// [`record_vtd_region`] must, and a unit past the array is a panic for the same reason. Name:
/// provisional (lane `amd-vi`).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn record_amd_vi_region(base: u64, size: u64) {
    let mut g = AMD_VI_REGIONS.lock();
    let slot = g
        .iter_mut()
        .find(|r| r.is_none())
        .expect("more AMD-Vi units than the IVRS decoder records");
    *slot = Some((base, size));
}

/// **The part of the screen's aperture this kernel maps** (start, size), both **physical**: what the
/// boot handoff described, less any rows that did not read back (`console::attach_screen`).
/// `None` on a machine that reported no linear framebuffer, which is every machine booted by
/// anything but `uefi_loader` today.
///
/// Presence here is what gates `mmu::map_everything` mapping the window device-typed, the same role
/// [`vtd_regions`] plays for VT-d. The console does not read this: it holds the address it was armed
/// with. This exists so that the *mapping* survives the fine map replacing the boot map, which is
/// the moment a console armed on the boot tables would otherwise start faulting.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn framebuffer() -> Option<(u64, u64)> {
    FRAMEBUFFER.lock().map(|(base, mapped, _)| (base, mapped))
}

/// **The whole of the screen's aperture** (start, size), both **physical**, as the boot handoff
/// described it. The device decodes all of it, rows [`framebuffer`] leaves out included, so nothing
/// else may be placed there. Name: provisional (lane `screen-readback-clip`).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn framebuffer_aperture() -> Option<(u64, u64)> {
    FRAMEBUFFER
        .lock()
        .map(|(base, _, aperture)| (base, aperture))
}

/// **The screen the loader handed over in the device tree**, as [`initialize`] read it
/// (milestone 157). Name: provisional.
#[cfg(not(target_arch = "x86_64"))]
pub(crate) fn handed_over_screen() -> Result<
    Option<machine_discovery::simple_frame_buffer::Found>,
    machine_discovery::simple_frame_buffer::Refusal,
> {
    *HANDED_OVER_SCREEN.lock()
}

/// **Record the screen's aperture**, from the boot command line (`machine_discovery::framebuffer`):
/// `mapped` bytes of it to map, of the `aperture` bytes the device decodes.
///
/// Must run before `mmu::initialize`, exactly as [`record_vtd_region`] must, and for the identical
/// reason: `mmu::map_everything` reads this to decide what to map, and a fact recorded afterwards
/// is a fact the fine map can no longer act on. The failure that would cause is unusually nasty,
/// which is why it is stated twice: the console keeps writing to an address that stopped being
/// mapped, so the first `println!` after the `mov cr3` takes a page fault, and the fault handler
/// prints, and it faults.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn record_framebuffer(base: u64, mapped: u64, aperture: u64) {
    *FRAMEBUFFER.lock() = Some((base, mapped, aperture));
}

/// The real-time clock's register block and which binding it is: `(start, size, kind)`, the
/// address **physical** and the kind one of `driver_process_contract::clock::real_time_clock`. `None` on a machine whose device
/// tree describes no RTC we can drive, which is a state the clock service has an answer for rather
/// than a case it papers over.
///
/// The kind travels with the address on purpose. The clock service picks its register layout from
/// what the machine said, not from `target_arch`, because the VisionFive 2 is riscv64 and has
/// neither of these devices; an ISA-keyed driver would compile clean and read garbage on the first
/// real board (DECISIONS §43 (reading the clock is a page)).
pub(crate) fn rtc_region() -> Option<(u64, u64, u64)> {
    *RTC_REGION.lock()
}

/// The console UART's interrupt line, as the machine states it: PLIC source 10 on QEMU's
/// riscv64 `virt`, 32 on the JH7110, GIC INTID 33 on QEMU's aarch64 `virt`, and on `x86_64` the
/// global system interrupt COM1's legacy ISA interrupt 4 resolves to (milestone 176 (the x86_64
/// discovery seam's wide half: COM1's IRQ and a CMOS RTC)), filled by
/// [`record_uart_interrupt_number`] rather than by [`initialize`] since there is no tree to read.
/// `None` before
/// either has run, and on a device-tree machine whose tree does not say (no `interrupts`, no
/// resolvable parent, or an entry shape the decoder refuses; see
/// `machine_discovery::interrupt_id`). The callers own the fallback (`user::UART_RECEIVE_INTID`,
/// the QEMU constant) and print which source won, so a bench transcript is diagnosable.
#[doc(alias = "irq")]
pub(crate) fn uart_interrupt_number() -> Option<u32> {
    *UART_INTERRUPT_NUMBER.lock()
}

/// **Record the console UART's interrupt line directly**, for a machine with no device tree to
/// read it from. `x86_64`'s counterpart of `initialize`'s
/// [`machine_discovery::interrupt_id::of_node`] call. It takes COM1's **legacy** line, ISA
/// interrupt 4,
/// because that is what an intid is on `x86_64`; `arch::interrupt_controller::enable` resolves it
/// through any MADT
/// override when the line is armed. It fills the same static every consumer already reads
/// (`user::uart_interrupt_number_and_source`), which the input driver's `Interrupt` capability is
/// minted from since
/// milestone 505 (an x86_64 input driver that never lets the core idle).
///
/// Its only caller is `x86_64`'s boot tour; the other two architectures fill the same static from
/// their device tree inside `initialize` instead.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
#[doc(alias = "irq")]
pub(crate) fn record_uart_interrupt_number(interrupt_number: u32) {
    *UART_INTERRUPT_NUMBER.lock() = Some(interrupt_number);
}

/// The RAM regions the device tree told us about.
///
/// The MMU needs these: with paging on, a physical address the kernel cannot *name* is a
/// physical address it cannot use, and it must be able to touch any frame the allocator
/// hands it (to zero a new page table, to fill a new user page).
pub(crate) fn ram_regions() -> impl Iterator<Item = (u64, u64)> {
    // Copy the whole map (256 bytes) out under ONE lock acquisition, so no kernel lock is held,
    // interrupts masked, across the caller's iteration (DECISIONS §9 (locking: IrqSafeMutex, plus
    // a discipline)).
    let map = *RAM.lock();
    (0..map.count).map(move |i| map.regions[i])
}

/// Where the frame bitmap landed, and how big it is. Test support.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))] // this file's bootstrap tests are the callers
pub fn bitmap_region() -> (u64, u64) {
    (
        BITMAP_START.load(core::sync::atomic::Ordering::Relaxed) as u64,
        BITMAP_BYTES.load(core::sync::atomic::Ordering::Relaxed) as u64,
    )
}

/// **Record where the loader put the initial ramdisk**, for a front end that is not the device
/// tree's: `x86_64` reads it from PVH's module list (`arch::x86_64::machine::initial_ramdisk`).
///
/// It does not reserve the region: the caller is already building the `forbidden` slice it hands
/// [`bring_up_page_frames`]. Dead on the device-tree architectures, which [`initialize`] serves; an
/// `allow` says so rather than a `cfg` that would make a seam look like an x86 detail. See
/// nifeos/record:notes/physical-memory.md.
///
/// Name: ratified 2026-10-12 (calef, #1998, milestone 139 (drive the unsafe count down) round 11).
/// His words: "B for #1998." Refused `record_initrd` (the foreign spelling, which stops at the
/// boundary where it arrives).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub fn record_initial_ramdisk(start: u64, size: u64) {
    INITIAL_RAMDISK_START.store(start as usize, core::sync::atomic::Ordering::Relaxed);
    INITIAL_RAMDISK_SIZE.store(size as usize, core::sync::atomic::Ordering::Relaxed);
}

/// The initial ramdisk, if the bootloader gave us one. Test support.
///
/// Name: ratified 2026-10-12 (calef, #1998, milestone 139 (drive the unsafe count down) round 11).
/// His words: "B for #1998." Refused `initrd_region` (the foreign spelling, which stops at the
/// boundary where it arrives).
pub fn initial_ramdisk_region() -> Option<(u64, u64)> {
    let start = INITIAL_RAMDISK_START.load(core::sync::atomic::Ordering::Relaxed) as u64;
    let size = INITIAL_RAMDISK_SIZE.load(core::sync::atomic::Ordering::Relaxed) as u64;
    (size > 0).then_some((start, size))
}

/// **Where the loader left a copy of its own file**, from the second PVH module
/// (`arch::x86_64::machine::boot_file`). Milestone 198 (a package manager, and the trivial install
/// that makes a second customer possible)'s rung 2a.
///
/// Recorded exactly the way [`record_initial_ramdisk`] is, and for the same reason: the caller is
/// already building the `forbidden` slice, so this stores the fact and reserves nothing.
///
/// **What it is for, in one sentence**: the running system does not otherwise have its own file,
/// and an installer has to write that file to a disk's EFI system partition. `uefi_loader`'s
/// `place_boot_file` has the argument.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn record_boot_file(start: u64, size: u64) {
    BOOT_FILE_START.store(start as usize, core::sync::atomic::Ordering::Relaxed);
    BOOT_FILE_SIZE.store(size as usize, core::sync::atomic::Ordering::Relaxed);
}

/// **The boot file, if this boot came from one a loader could read back.** `None` on every boot
/// that did not: QEMU's `-kernel` PVH path, the device-tree architectures, and a UEFI boot whose
/// volume did not hold the removable-media path. A system that cannot answer this cannot install
/// itself, which is a limitation rather than a failure.
///
/// Only `user::install_service` reads it, and that module is `x86_64` only for the reasons stated
/// at its declaration, so on the other two architectures this is dead. Saying so here is cheaper
/// than a `cfg` that would make a portable fact look like an x86 detail, which is
/// [`record_initial_ramdisk`]'s own reasoning for the same attribute.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn boot_file_region() -> Option<(PhysicalMemoryAddress, u64)> {
    let start = BOOT_FILE_START.load(core::sync::atomic::Ordering::Relaxed) as u64;
    let size = BOOT_FILE_SIZE.load(core::sync::atomic::Ordering::Relaxed) as u64;
    (size > 0).then_some((PhysicalMemoryAddress::new(start), size))
}

/// **Which boot slot started this image** (`arch::x86_64::machine::boot_slot`), recorded at memory
/// bring-up from the token the chooser wrote onto the kernel's command line.
///
/// Stored as `slot + 1` so that zero is "no chooser started this boot", which is the ordinary case
/// and has to be distinguishable from slot 0 rather than confused with it: confirming slot 0 on a
/// machine that actually booted slot 1 would mark an image good that never ran.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn record_boot_slot(slot: Option<u8>) {
    let encoded = slot.map_or(0, |s| s as usize + 1);
    BOOT_SLOT_PLUS_ONE.store(encoded, core::sync::atomic::Ordering::Relaxed);
}

/// **The boot slot this image was started from, if a chooser started it.**
///
/// `None` for a stick, a `-kernel` boot, and an installed machine whose chooser fell back to the
/// image in its own file. All three are boots with nothing to confirm, and `None` is the answer
/// that leaves the disk alone.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn boot_slot() -> Option<u8> {
    match BOOT_SLOT_PLUS_ONE.load(core::sync::atomic::Ordering::Relaxed) {
        0 => None,
        n => Some((n - 1) as u8),
    }
}

/// **Whether this boot came from the internal NVMe disk** (`arch::x86_64::machine`), from the
/// `boot_slot::medium` token `uefi_loader` writes. `false` for a stick, a `-kernel` boot, and every
/// other architecture, all of which leave the internal disk unmounted: the ext4 server writes on mount, and
/// a boot that did not come from the disk has not been asked to change it (the live stick
/// proposal's G2; calef's ruling on PR #1652, 2026-10-04 UTC).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) fn record_booted_from_nvme(yes: bool) {
    BOOTED_FROM_NVME.store(yes, core::sync::atomic::Ordering::Relaxed);
}

/// What [`record_booted_from_nvme`] recorded.
pub(crate) fn booted_from_nvme() -> bool {
    BOOTED_FROM_NVME.load(core::sync::atomic::Ordering::Relaxed)
}

/// Written once at boot, before any reader exists; see [`INITIAL_RAMDISK_START`].
static BOOTED_FROM_NVME: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Where [`record_boot_slot`] puts it. Zero means no chooser; see [`INITIAL_RAMDISK_START`] for why
/// this is an atomic written once at boot rather than a lock.
static BOOT_SLOT_PLUS_ONE: AtomicUsize = AtomicUsize::new(0);

/// Where [`record_boot_file`] puts the boot file's base. See [`INITIAL_RAMDISK_START`] for why this
/// is an atomic written once at boot rather than a lock.
static BOOT_FILE_START: AtomicUsize = AtomicUsize::new(0);
/// How many bytes of it there are; zero means there is none.
static BOOT_FILE_SIZE: AtomicUsize = AtomicUsize::new(0);

use core::sync::atomic::AtomicUsize;

// Locks that guard struct fields in this file:
//     R    `RAM`

/// The RAM map, kept so the MMU can map it.
///
/// One lock for the whole map: it is a constant computed at boot, written once while
/// single-threaded and read forever after. Fixed-size because `memory::initialize` runs before the
/// heap.
#[derive(Clone, Copy)]
struct RamMap {
    regions: [(u64, u64); MAXIMUM_REGIONS], // [R]
    count: usize,                           // [R]
}

static RAM: InterruptSafeMutualExclusionLock<RamMap> = InterruptSafeMutualExclusionLock::new(
    rank::RAM,
    RamMap {
        regions: [(0, 0); MAXIMUM_REGIONS],
        count: 0,
    },
);

/// The GIC the device tree names, with its version (milestone 227). Physical addresses.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
static GIC_REGIONS: InterruptSafeMutualExclusionLock<Option<machine_discovery::gic::Gic>> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The PLIC's single register block, from the device tree (milestone 20). `None` on aarch64 (no such
/// node) and until `initialize` has run.
static PLIC_REGION: InterruptSafeMutualExclusionLock<Option<(u64, u64)>> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The supervisor-level AIA, from the device tree (milestone 1065). `None` on a PLIC machine and
/// until `initialize` has run.
static ADVANCED_INTERRUPT_ARCHITECTURE: InterruptSafeMutualExclusionLock<
    Option<machine_discovery::advanced_interrupt_architecture::AdvancedInterruptArchitecture>,
> = InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The JH7110's SD/MMC controllers (milestone 53). `None` until `initialize`, and on every machine
/// that is not a JH7110.
static JH7110_STORAGE: InterruptSafeMutualExclusionLock<
    Option<[Option<machine_discovery::jh7110::designware_mobile_storage::Slot>; 2]>,
> = InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The JH7110's STG clock-and-reset window, from the device tree or from the constant both
/// published trees agree on (milestone 220 (this kernel drives no clock or reset controller)).
/// `None` until `initialize`, and on every machine that is not a JH7110.
static JH7110_CRG: InterruptSafeMutualExclusionLock<
    Option<jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::SystemTopGroup>>,
> = InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The JH7110's SYS clock-and-reset window and the PMIC bus's plan (milestone 592). `None` until
/// `initialize`, and on every machine that is not a JH7110.
static JH7110_PMIC_BUS: InterruptSafeMutualExclusionLock<
    Option<(
        jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::System>,
        machine_discovery::jh7110::clock_and_reset::PowerManagementChipBus,
    )>,
> = InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The JH7110's watchdog and its SYS window (milestone 593). `None` until `initialize`, and on
/// every machine whose tree names no such watchdog.
#[cfg(jh7110_watchdog_built)]
static JH7110_WATCHDOG: InterruptSafeMutualExclusionLock<
    Option<(
        jh7110_watchdog::Discovered,
        jh7110_clock_and_reset::WindowLocation<jh7110_clock_and_reset::System>,
    )>,
> = InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The JH7110's first Ethernet port and its bring-up windows (milestone 53). `None` until
/// `initialize`, and on every machine whose tree names no such port.
static JH7110_ETHERNET: InterruptSafeMutualExclusionLock<Option<Jh7110Ethernet>> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The JH7110's root ports in [`JH7110_PORT_ORDER`], each with its SYS window (milestone 163), or
/// why a JH7110's tree gave none.
/// The empty reason until `initialize`, and on every machine that is not a JH7110.
static JH7110_PCI_EXPRESS: InterruptSafeMutualExclusionLock<
    [Result<Jh7110PciExpress, &'static str>; 2],
> = InterruptSafeMutualExclusionLock::new(rank::RAM, [Err(""); 2]);

/// The generic-ECAM PCIe host bridge's windows: (ecam, mem32), each (base, size). Physical.
type PciWindows = ((u64, u64), (u64, u64));

/// `None` until `initialize`, and on a machine whose device tree has no such node (the JH7110,
/// until its root port is brought up).
static PCI_REGIONS: InterruptSafeMutualExclusionLock<[Option<PciWindows>; MAXIMUM_PCI_HOSTS]> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, [None; MAXIMUM_PCI_HOSTS]);

/// The SMMUv3's register block, from the device tree (milestone 16b). `None` unless the machine was
/// started with `-machine virt,iommu=smmuv3` (and always on riscv, whose IOMMU is a PCI function
/// found by enumeration, not a platform device with a node).
static SMMU_REGION: InterruptSafeMutualExclusionLock<Option<(u64, u64)>> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The GICv3 ITS's register block, from the device tree. `None` unless the machine was started
/// with `gic-version=3` under TCG (and always off aarch64).
#[cfg(target_arch = "aarch64")]
static INTERRUPT_TRANSLATION_SERVICE_REGION: InterruptSafeMutualExclusionLock<Option<(u64, u64)>> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// VT-d's register blocks (base, size), one per DRHD in table order (milestone 161 (the
/// `x86_64` kernel port), roadmap item 6; every unit since milestone 594 (every VT-d unit
/// translates its own devices)). All `None` on a machine with no `-device intel-iommu`, or
/// before they are recorded. `x86_64`'s
/// counterpart of `SMMU_REGION`: filled by `main.rs`'s boot tour rather than by `initialize`, for
/// the same reason [`record_pci_regions`] is, and read by `mmu::map_everything` so the register
/// file is a mapped device window before `arch::iommu::initialize` ever reads it
/// (`arch::x86_64::iommu`'s own accessors go through `phys_to_virt`, which is arithmetic, not a
/// promise the address is mapped).
static VTD_REGIONS: InterruptSafeMutualExclusionLock<
    [Option<(u64, u64)>; machine_discovery::acpi::MAXIMUM_TRANSLATION_UNITS],
> = InterruptSafeMutualExclusionLock::new(
    rank::RAM,
    [None; machine_discovery::acpi::MAXIMUM_TRANSLATION_UNITS],
);

/// AMD-Vi's register blocks (base, size), one per IVHD the IVRS names (lane `amd-vi`). The same
/// role as [`VTD_REGIONS`] on an AMD machine, kept apart rather than shared because the two are
/// named for the hardware they hold and a machine has one kind or the other.
static AMD_VI_REGIONS: InterruptSafeMutualExclusionLock<
    [Option<(u64, u64)>; machine_discovery::acpi::ivrs::MAXIMUM_TRANSLATION_UNITS],
> = InterruptSafeMutualExclusionLock::new(
    rank::RAM,
    [None; machine_discovery::acpi::ivrs::MAXIMUM_TRANSLATION_UNITS],
);

/// The screen the boot handoff described (milestone 243). See [`framebuffer`].
static FRAMEBUFFER: InterruptSafeMutualExclusionLock<Option<(u64, u64, u64)>> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// What the device tree's `simple-framebuffer` node said (milestone 157): `Ok(None)` until
/// `initialize` has run and on a machine whose loader left no screen, a refusal when a node was
/// there and unusable.
static HANDED_OVER_SCREEN: InterruptSafeMutualExclusionLock<
    Result<
        Option<machine_discovery::simple_frame_buffer::Found>,
        machine_discovery::simple_frame_buffer::Refusal,
    >,
> = InterruptSafeMutualExclusionLock::new(rank::RAM, Ok(None));

/// The RTC's register block and binding kind (milestone 51 (wall-clock time, the `date` command,
/// and an NTP service)). `None` until `initialize` has run, and on a machine whose device tree
/// describes neither RTC we can drive.
static RTC_REGION: InterruptSafeMutualExclusionLock<Option<(u64, u64, u64)>> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, None);

/// The console UART's interrupt line, from the device tree. `None` until `initialize`, and on a
/// tree that does not say.
#[doc(alias = "irq")]
static UART_INTERRUPT_NUMBER: InterruptSafeMutualExclusionLock<Option<u32>> =
    InterruptSafeMutualExclusionLock::new(rank::RAM, None);

static BITMAP_START: AtomicUsize = AtomicUsize::new(0);
static BITMAP_BYTES: AtomicUsize = AtomicUsize::new(0);
static INITIAL_RAMDISK_START: AtomicUsize = AtomicUsize::new(0);
static INITIAL_RAMDISK_SIZE: AtomicUsize = AtomicUsize::new(0);

/// The boot banner's memory line. Only the banner in `main.rs` calls it, and the test build and the
/// `bench` boot mode both compile the banner out, so it has no caller in exactly those two.
#[cfg_attr(
    any(test, feature = "system_tests", feature = "bench"),
    allow(dead_code)
)]
pub(crate) fn print_summary() {
    let Some(s) = stats() else {
        println!("  memory           : uninitialized");
        return;
    };

    let mebibytes = |frames: usize| (frames as u64 * FRAME_BYTES) / (1024 * 1024);
    let kibibytes = |frames: usize| (frames as u64 * FRAME_BYTES) / 1024;

    println!(
        "  memory           : {} MiB total, {} MiB free ({} KiB in use)",
        mebibytes(s.frames()),
        mebibytes(s.free_frames()),
        kibibytes(s.used_frames()),
    );
}

/// `__image_start` and `__image_end` are invented by the linker script, which is the only
/// thing that knows where we ended up. See nifeos/record:notes/linker-scripts.md.
///
/// **They are VIRTUAL addresses**, because the kernel is linked high. Everything in this
/// module deals in *physical* frames, so we convert on the way in. Getting this backwards
/// would reserve frames that don't exist and hand out the ones that hold our code.
///
/// `pub(crate)` because `x86_64` assembles its own forbidden list and needs the image's bounds.
pub(crate) fn image_start() -> PhysicalMemoryAddress {
    unsafe extern "C" {
        static __image_start: core::ffi::c_void;
    }
    virt_to_phys(VirtualCpuAddress::new((&raw const __image_start) as u64))
}

pub(crate) fn image_end() -> PhysicalMemoryAddress {
    unsafe extern "C" {
        static __image_end: core::ffi::c_void;
    }
    virt_to_phys(VirtualCpuAddress::new((&raw const __image_end) as u64))
}

fn align_up(value: u64, to: u64) -> u64 {
    value.div_ceil(to) * to
}

#[cfg(test)]
mod tests {
    //! Tests for the physical memory map and the frame allocator.
    //!
    //! The allocator's *logic* is tested exhaustively on the host (`cargo test -p frames`, 14
    //! tests, no emulator). What only the real machine can tell us is whether we pointed it at the
    //! right memory, and whether the frames it hands out are actually reachable. That is all these
    //! check.

    /// The JH7110 Ethernet port's find half reports absence: every machine `script/test` boots is
    /// QEMU's, whose tree names no such port (x86_64 reads no tree at all), so its starter has
    /// nothing to confine and its control process is never spawned.
    #[test_case]
    fn no_machine_the_suite_boots_describes_a_jh7110_ethernet_port() {
        assert!(crate::memory::jh7110_ethernet().is_none());
    }

    /// Proves we read a plausible memory map out of the device tree.
    ///
    /// Not an exact size: QEMU's runner passes 256 MiB and the VisionFive 2's tree describes 4 GiB.
    /// The parse must produce something real, not the handful of bytes a wrong cell width or
    /// endianness reads back as.
    #[test_case]
    fn memory_map_came_from_the_device_tree() {
        use page_frames::FRAME_BYTES;

        let s = crate::memory::stats().expect("allocator not initialized");

        // If this reads zero, or something absurd, we have misparsed `reg` (which is big-endian,
        // and whose cell width is declared by the *parent* node, both of which are easy to get
        // wrong). 16 MiB is well below every machine this kernel has run on (QEMU's 256 MiB
        // runner default, the VisionFive 2's 4 GiB tree) and well above what a cell-width or
        // endianness bug would produce.
        let total_bytes = s.frames() as u64 * FRAME_BYTES;
        assert!(
            total_bytes >= 16 * 1024 * 1024,
            "unexpectedly small RAM size: {total_bytes} bytes; likely a misparsed reg property"
        );

        // Some memory must already be spoken for: at minimum the kernel image, the
        // bitmap, and the device tree. A zero here means we reserved nothing, which
        // means we are about to hand out our own code.
        assert!(s.used_frames() > 0, "nothing is reserved?");
        assert!(s.free_frames() > 0, "no free memory at all?");
    }

    /// **The one that matters.** Every frame the kernel image touches must be reserved.
    ///
    /// The image's end is not frame-aligned, so its last frame is only partly ours; rounding that
    /// end down would free it and let the tail of the kernel be overwritten. Checking the bitmap
    /// covers every frame of the image and allocates nothing. See nifeos/record:notes/physical-memory.md.
    #[test_case]
    fn every_frame_of_the_kernel_image_is_reserved() {
        use page_frames::{FRAME_BYTES, PageFrame};

        let (start, end) = crate::memory::image_bounds();
        let mut addr = start - start % FRAME_BYTES; // round DOWN to the containing frame

        while addr < end {
            let address = memory_address_kinds::PhysicalMemoryAddress::new(addr);
            assert_eq!(
                crate::memory::is_page_frame_used(PageFrame::from_physical_address(address)),
                Some(true),
                "frame {addr:#x} overlaps the kernel image but is marked FREE"
            );
            addr += FRAME_BYTES;
        }
    }

    /// And prove `alloc` actually respects that bitmap.
    ///
    /// Keep this array SMALL. It was `[Option<PageFrame>; 1024]` (16 KiB) on a 64 KiB stack,
    /// and it silently overflowed into .bss, .data, and .text, and hung the machine while
    /// printing something unrelated. See notes/stack.md. The canary catches that now, but
    /// the right move is to not do it.
    #[test_case]
    fn allocator_never_hands_out_the_kernel() {
        let mut taken = [None; 64];

        for slot in taken.iter_mut() {
            let Some(frame) = crate::memory::alloc() else {
                break;
            };
            assert!(
                !crate::memory::is_in_kernel_image(frame.physical_address().get()),
                "allocator handed out {:#x}, which is inside the kernel image",
                frame.physical_address().get()
            );
            *slot = Some(frame);
        }

        // `iter_mut().take()`, not `into_iter()`: a debug build gives the by-value move its own
        // stack temporary, measured at 4224 bytes, over the 4096-byte guard page.
        for slot in taken.iter_mut() {
            if let Some(frame) = slot.take() {
                crate::memory::free(frame);
            }
        }
    }

    /// Proves a frame we were given is real, writable memory that nothing else owns.
    ///
    /// Host tests prove the *bookkeeping* is right. Only the machine can prove the
    /// bookkeeping corresponds to actual RAM. Writing a pattern and reading it back is
    /// the cheapest way to find out we've been handing out an MMIO hole.
    #[test_case]
    fn an_allocated_frame_is_real_memory() {
        use page_frames::FRAME_BYTES;

        let frame = crate::memory::alloc().expect("out of memory");
        // The allocator speaks physical; we must name it virtually to touch it.
        let ptr = crate::arch::mmu::phys_to_virt(frame.physical_address()).get() as *mut u64;
        let words = (FRAME_BYTES / 8) as usize;

        // SAFETY: the allocator just gave us this frame, so we own it exclusively. The
        // MMU is off, so the physical address is directly usable.
        unsafe {
            for i in 0..words {
                core::ptr::write_volatile(ptr.add(i), 0xcafe_f00d_0000_0000 | i as u64);
            }
            for i in 0..words {
                assert_eq!(
                    core::ptr::read_volatile(ptr.add(i)),
                    0xcafe_f00d_0000_0000 | i as u64,
                    "frame {:#x} word {i} did not hold what we wrote",
                    frame.physical_address().get()
                );
            }
        }

        crate::memory::free(frame);
    }

    /// The bitmap must not sit on top of anything already spoken for: nothing past `__image_end`
    /// is promised to us, so the placement is scanned, and this checks the scan.
    #[test_case]
    fn bitmap_overlaps_nothing() {
        let (bstart, bsize) = crate::memory::bitmap_region();
        assert!(bsize > 0, "bitmap has no size?");

        let (istart, iend) = crate::memory::image_bounds();
        assert!(
            bstart + bsize <= istart || bstart >= iend,
            "bitmap {bstart:#x}+{bsize:#x} overlaps the kernel image {istart:#x}..{iend:#x}"
        );

        let dtb = crate::DTB.load(core::sync::atomic::Ordering::Relaxed) as u64;
        assert!(
            bstart + bsize <= dtb || bstart >= dtb + 64 * 1024,
            "bitmap {bstart:#x}+{bsize:#x} is sitting on the device tree at {dtb:#x}"
        );

        if let Some((istart, isize)) = crate::memory::initial_ramdisk_region() {
            assert!(
                bstart + bsize <= istart || bstart >= istart + isize,
                "bitmap {bstart:#x}+{bsize:#x} is sitting on the initial ramdisk"
            );
        }
    }

    /// If the bootloader gave us an initial ramdisk, the allocator must never hand it out.
    ///
    /// Skips on a boot with no initial ramdisk (no `-initrd`), so a boot that never looked is not
    /// counted as a pass.
    #[test_case]
    fn initial_ramdisk_is_reserved_if_present() {
        use page_frames::{FRAME_BYTES, PageFrame};

        let Some((start, size)) = crate::memory::initial_ramdisk_region() else {
            crate::testing::skip!("no initial ramdisk region on this boot (no -initrd passed)");
        };

        let mut addr = start - start % FRAME_BYTES;
        while addr < start + size {
            let address = memory_address_kinds::PhysicalMemoryAddress::new(addr);
            assert_eq!(
                crate::memory::is_page_frame_used(PageFrame::from_physical_address(address)),
                Some(true),
                "frame {addr:#x} is part of the initial ramdisk but is marked FREE"
            );
            addr += FRAME_BYTES;
        }
    }

    /// Proves alloc and free actually balance, on the real memory map.
    #[test_case]
    fn alloc_and_free_balance() {
        let before = crate::memory::stats().unwrap();

        let a = crate::memory::alloc().unwrap();
        let b = crate::memory::alloc_contiguous(8).unwrap();

        assert_eq!(
            crate::memory::stats().unwrap().used_frames(),
            before.used_frames() + 9
        );

        crate::memory::free(a);
        crate::memory::free_contiguous(b, 8);

        assert_eq!(
            crate::memory::stats().unwrap(),
            before,
            "frames leaked or were double-counted"
        );
    }
}
