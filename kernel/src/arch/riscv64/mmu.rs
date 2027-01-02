//! RISC-V virtual memory: the Sv39 half of the `arch` page-table contract.
//!
//! The descriptor format is `page_tables::Sv39` (DECISIONS §17 (the second architecture: RISC-V)). This
//! module composes `satp`, builds the kernel's W^X tables, maps user pages through `Mapper<_, _,
//! Sv39>`, shares the kernel half into every process root, and does TLB maintenance with
//! `sfence.vma`.
//!
//! See nifeos/record:notes/riscv-port/memory.md.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{Flags, Half, MapError, Mapper, PAGE_SIZE, PageSize, PageTable};

use super::instructions;
use crate::memory;

/// This architecture's page-table format, which portable code names `arch::mmu::Format`.
///
/// Per machine: the TH1520 build uses `Sv39Mae`, whose leaves carry T-Head memory types because
/// firmware turns `XTheadMae` on. `arch::isa::initialize` refuses a hart that disagrees.
#[cfg(not(feature = "board_th1520"))]
pub type Format = page_tables::Sv39;
#[cfg(feature = "board_th1520")]
pub(crate) type Format = page_tables::Sv39Mae;

/// The console UART, mapped as device memory so printing survives the switch off the boot table.
const UART_BASE: u64 = super::machine::CONSOLE_UART_PHYS;
const UART_SIZE: u64 = 0x1000;

/// The `satp` MODE field value for Sv39 (bits 63:60).
const SATP_MODE_SV39: u64 = 8 << 60;
/// `satp.ASID` sits at bits 59:44 on rv64 Sv39.
const SATP_ASID_SHIFT: u64 = 44;
/// `satp.PPN` is the low 44 bits.
const SATP_PPN_MASK: u64 = (1 << 44) - 1;

/// The kernel's fine-map root, saved by [`initialize`] so a secondary hart can adopt it.
static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);

/// Read `satp`. One instruction, in [`instructions`], so a proof can stub it (see `mod proofs`).
fn read_satp() -> u64 {
    instructions::read_satp()
}

/// Install a whole address space (kernel high half and user low half) by writing `satp`.
///
/// Flushes the whole TLB only when [`asid_tagging_is_trusted`] is false. See
/// nifeos/record:notes/riscv-tlb-shootdown.md.
///
/// # Safety
/// `satp` must name a well-formed, live Sv39 root that contains the kernel's high half. It is the
/// whole address space on this ISA, so a root missing the kernel half faults on the very next
/// instruction fetch, and a root whose frames have been freed hands this hart somebody else's
/// memory. The table must stay live until some later write to `satp` replaces it.
#[inline(always)] // on the context switch's hot path; see `switch_user_root`'s note
unsafe fn write_satp(satp: u64) {
    // SAFETY: this function's own `# Safety` contract is exactly the one this write needs; it
    // forwards, it does not weaken.
    unsafe { instructions::write_satp(satp) };

    if !asid_tagging_is_trusted() {
        // The tag cannot keep two spaces apart here, so only a full sweep makes the switch safe.
        instructions::sfence_vma_all();
    }
}

/// The physical address of the currently-installed root page table (`satp.PPN << 12`).
fn current_root_pa() -> PhysicalMemoryAddress {
    PhysicalMemoryAddress::new((read_satp() & SATP_PPN_MASK) << 12)
}

/// The base of the kernel's virtual address space, the Sv39 high half (bits 63:38 all one). Must
/// match `KERNEL_VA_BASE` in link-riscv64.ld.
pub const KERNEL_VA_BASE: u64 = 0xffff_ffc0_0000_0000;

/// The device window's physical base: the top gigabyte of a 40-bit physical space, named at the
/// top gigabyte of the Sv39 high half ([`DEVICE_WINDOW_VA`], root index 511).
///
/// It names devices above the direct map's 254 GiB, such as the TH1520's at `0xff_d800_0000`. See
/// nifeos/record:notes/riscv-port/memory.md.
pub(crate) const DEVICE_WINDOW_PA: u64 = 0xff_c000_0000;
/// One gigabyte: one root entry.
pub(crate) const DEVICE_WINDOW_SIZE: u64 = 1 << 30;
/// Root index 511, the last gigabyte of the high half.
pub(crate) const DEVICE_WINDOW_VA: u64 = 0xffff_ffff_c000_0000;

/// Where kernel thread stacks live, virtually (`thread.rs`'s `STACK_AREA`): root index 510,
/// `0xffff_ffff_8000_0000..0xffff_ffff_c000_0000`. The direct map ends at [`DIRECT_MAP_LIMIT`],
/// whose name would be this area, so no direct-map address overlaps the stacks and RAM crossing
/// physical 64 GiB maps normally; boot refuses RAM past [`DIRECT_MAP_LIMIT`] in
/// [`refuse_unnameable_ram`].
///
/// Name: provisional (milestone 161 (the `x86_64` kernel port)): this was a portable expression in
/// `thread.rs` (`KERNEL_VA_BASE | 0x10_0000_0000`) until `x86_64` arrived, where the expression is
/// not merely wrong but a no-op -- `KERNEL_VA_BASE` there already has every bit of `0x10_0000_0000`
/// set, so the OR yielded the kernel image's own base and every kernel thread stack would have been
/// mapped over `.text`. Rule 1 says an architecture's addresses live under `arch/`; this is that.
pub const THREAD_STACK_AREA: u64 = DEVICE_WINDOW_VA - THREAD_STACK_AREA_BYTES;

/// The span the thread-stack area occupies: one gigabyte, the top-level entry the stacks share.
const THREAD_STACK_AREA_BYTES: u64 = 1 << 30;

// Thread stacks fit in one top-level entry, which every process root copies (`share_kernel_half`).
const _: () = assert!(
    crate::sched::MAXIMUM_THREADS as u64 * crate::thread::STACK_SLOT_SPAN
        <= THREAD_STACK_AREA_BYTES
);

/// The first physical address the direct map does not reach: 254 GiB, one gigabyte below the device
/// window and at the start of the thread-stack area. `pa + KERNEL_VA_BASE` for it is
/// [`THREAD_STACK_AREA`], so the direct map stops one gigabyte short of [`DEVICE_WINDOW_VA`].
pub(crate) const DIRECT_MAP_LIMIT: u64 = THREAD_STACK_AREA - KERNEL_VA_BASE;

// The arithmetic the two translations rest on, checked by the compiler rather than by a reader.
const _: () = {
    assert!(DEVICE_WINDOW_VA == KERNEL_VA_BASE + 255 * (1 << 30));
    assert!(THREAD_STACK_AREA + THREAD_STACK_AREA_BYTES <= DEVICE_WINDOW_VA);
    assert!(DEVICE_WINDOW_PA + DEVICE_WINDOW_SIZE == 1 << 40);
    assert!(DEVICE_WINDOW_PA >= DIRECT_MAP_LIMIT);
    // The window round-trips at both edges, and the direct map at its last page.
    assert!(
        virt_to_phys(phys_to_virt(PhysicalMemoryAddress::new(DEVICE_WINDOW_PA))).get()
            == DEVICE_WINDOW_PA
    );
    assert!(phys_to_virt(PhysicalMemoryAddress::new(DEVICE_WINDOW_PA)).get() == DEVICE_WINDOW_VA);
    assert!(
        virt_to_phys(phys_to_virt(PhysicalMemoryAddress::new(
            DEVICE_WINDOW_PA + DEVICE_WINDOW_SIZE - 1
        )))
        .get()
            == DEVICE_WINDOW_PA + DEVICE_WINDOW_SIZE - 1
    );
    assert!(
        virt_to_phys(phys_to_virt(PhysicalMemoryAddress::new(
            DIRECT_MAP_LIMIT - 1
        )))
        .get()
            == DIRECT_MAP_LIMIT - 1
    );
    assert!(
        phys_to_virt(PhysicalMemoryAddress::new(DIRECT_MAP_LIMIT - 1)).get() < DEVICE_WINDOW_VA
    );
    // Every console address a machine can choose is nameable.
    assert!(
        UART_BASE < DIRECT_MAP_LIMIT
            || (UART_BASE >= DEVICE_WINDOW_PA && UART_BASE < DEVICE_WINDOW_PA + DEVICE_WINDOW_SIZE)
    );
};

/// The boot page table: one Sv39 root of RWX gigapage leaves, identity-mapped and aliased at
/// `KERNEL_VA_BASE`, that lasts until `mmu::initialize` installs the W^X tables.
///
/// `boot.s` adds a read-only high alias of the gigapage or two holding the device tree, where this
/// has none.
///
/// `boot.s` loads its physical address into `satp`, so it is a real static in `.data`. See
/// nifeos/record:notes/riscv-port/memory.md for which gigapages it maps and why.
#[repr(C, align(4096))]
struct BootTable([u64; page_tables::ENTRIES]);

const fn boot_table() -> BootTable {
    // Sv39 gigapage leaf: V R W X A D set.
    const LEAF: u64 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 6) | (1 << 7);
    // With `XTheadMae` on every leaf names a T-Head memory type: C, B and SH for memory, SO and SH
    // for a device, as `page_tables::Sv39Mae` and OpenBSD's riscv64 `pmap.c` set them. Elsewhere
    // bits 63:59 are reserved, and a set one is a page fault.
    #[cfg(feature = "board_th1520")]
    const MEMORY: u64 = 0b0111 << 60;
    #[cfg(feature = "board_th1520")]
    const DEVICE: u64 = 0b1001 << 60;
    #[cfg(not(feature = "board_th1520"))]
    const MEMORY: u64 = 0;
    #[cfg(not(feature = "board_th1520"))]
    const DEVICE: u64 = 0;
    // A 1 GiB-aligned physical base, as a gigapage PTE (PPN at bits 53:10).
    const fn giga(pa: u64) -> u64 {
        let memory_type = if pa >= DEVICE_WINDOW_PA {
            DEVICE
        } else {
            MEMORY
        };
        ((pa >> 12) << 10) | LEAF | memory_type
    }
    let mut t = [0u64; page_tables::ENTRIES];
    t[0] = giga(0x0000_0000); // identity: 0..1 GiB, covers the UART at 0x1000_0000
    t[1] = giga(0x4000_0000); // identity: 1..2 GiB, the VF2's low DRAM and U-Boot's default DTB
    t[2] = giga(0x8000_0000); // identity: 2..3 GiB, covers the kernel/RAM at 0x8020_0000
    t[256] = t[0]; // high alias of index 0 (KERNEL_VA_BASE adds 256 to the top-level index)
    t[257] = t[1]; // high alias of index 1
    t[258] = t[2]; // high alias of index 2
    // The TH1520 maps all 16 GiB of its RAM: its U-Boot may place the device tree anywhere.
    #[cfg(feature = "board_th1520")]
    {
        let mut g = 3;
        while g < 16 {
            t[g] = giga(g as u64 * (1 << 30));
            t[256 + g] = t[g];
            g += 1;
        }
    }
    // The device window, high alias only, so a console there can print before `mmu::initialize`.
    t[511] = giga(DEVICE_WINDOW_PA);
    BootTable(t)
}

/// The boot table instance `boot.s` points `satp` at, unmangled so the assembly can name it. `mut`
/// because `boot.s` writes it, before any Rust runs.
#[unsafe(no_mangle)]
static mut BOOT_PAGE_TABLE: BootTable = boot_table();

/// The physical base of the virtio-mmio transport window on QEMU's `virt` machine.
///
/// Name: provisional. Spelled out from `VIRTIO_MMIO_BASE`.
#[doc(alias = "virtio")]
pub const VIRTUAL_IO_MMIO_BASE: u64 = 0x1000_1000;
/// The size of the virtio-mmio window (8 slots of 0x1000).
pub(crate) const VIRTUAL_IO_MMIO_SIZE: u64 = 8 * 0x1000;
/// The PLIC interrupt id of the first virtio-mmio slot on `virt`; the driver adds the slot index.
#[doc(alias = "irq")]
pub(crate) const VIRTUAL_IO_INTERRUPT_NUMBER_BASE: u32 = 1;
/// The distance between virtio-mmio slots on RISC-V's `virt`, which `virtual_io::find_block_device`
/// walks.
pub(crate) const VIRTUAL_IO_SLOT_STRIDE: u64 = 0x1000;
pub(crate) const VIRTUAL_IO_SLOTS: u64 = 8;

/// Whether `map_everything` mapped the virtio-mmio window, which it does only when the device tree
/// names a `virtio,mmio` node (milestone 89). Written once on the primary hart before any probe.
static VIRTUAL_IO_MMIO_MAPPED: AtomicBool = AtomicBool::new(false);

/// How many virtio-mmio slots the probe may read: [`VIRTUAL_IO_SLOTS`] when the device tree names the
/// bus, else zero. On the JH7110 and the TH1520 that address is a UART and DRAM.
///
/// Name: provisional, milestone 89 (Scaleway EM-RV1)'s lane, 2026-10-06 (UTC). The same name on all three architectures.
#[doc(alias = "virtio")]
pub fn virtual_io_slots() -> u64 {
    if VIRTUAL_IO_MMIO_MAPPED.load(Ordering::Relaxed) {
        VIRTUAL_IO_SLOTS
    } else {
        0
    }
}

/// How many PCIe ECAM buses the kernel maps before a survey: bus 0 only. The window itself comes
/// from the device tree (`memory::pci_regions`).
///
/// `pci::ecam_buses()` is what is mapped; no survey runs on this architecture, so it stays 1. See
/// nifeos/record:notes/riscv-port/memory.md.
pub(crate) const PCI_ECAM_BUSES: u16 = 1;

/// How much of the 32-bit PCI memory window the kernel maps and assigns BARs from: 2 MB, room for
/// dozens of 16 KB virtio BARs. OpenSBI programs no BAR, so kernel/src/pci.rs places them.
pub(crate) const PCI_BAR_MAPPED: u64 = 0x20_0000;

/// The PLIC input for INTx line A on `virt`'s root complex; B, C and D follow, by the standard
/// swizzle in `machine_discovery::pci_host_bridge::intx_interrupt_number`.
#[doc(alias = "irq")]
pub(crate) const PCI_INTERRUPT_NUMBER_BASE: u32 = 32;

/// Physical to kernel-virtual: `pa + KERNEL_VA_BASE`, or [`DEVICE_WINDOW_VA`] onward inside the
/// device window, by one branchless mask.
///
/// `pa` must be below [`DIRECT_MAP_LIMIT`] or inside the window; any other address is a
/// thread-stack address or aliases another frame. [`refuse_unnameable_ram`] and `direct_map` check
/// that at boot. See nifeos/record:notes/riscv-port/memory.md.
pub const fn phys_to_virt(pa: PhysicalMemoryAddress) -> VirtualCpuAddress {
    VirtualCpuAddress::new((pa.get() & ((1 << 38) - 1)) | KERNEL_VA_BASE)
}

/// Whether [`phys_to_virt`] names `[pa_start, pa_end)` truthfully: the range lies wholly in the
/// direct map (below [`DIRECT_MAP_LIMIT`]) or wholly in the device window. Anywhere else the result
/// is a thread-stack address or the mask aliases it onto some other physical address. Checked when
/// mappings are built, never per call.
const fn is_nameable(pa_start: u64, pa_end: u64) -> bool {
    pa_end <= DIRECT_MAP_LIMIT
        || (pa_start >= DEVICE_WINDOW_PA && pa_end <= DEVICE_WINDOW_PA + DEVICE_WINDOW_SIZE)
}

/// Whether the direct map gives the physical range `[physical_start, physical_end)` an address of
/// its own: [`is_nameable`] names the direct map below [`DIRECT_MAP_LIMIT`] and the device window;
/// the thread-stack area is `THREAD_STACK_AREA = KERNEL_VA_BASE + DIRECT_MAP_LIMIT`, so a physical
/// range whose direct-map name is a stack address is not nameable.
///
/// Name: provisional, minted by lane nifeos/nife#5401 (2026-12-26 UTC). The same name on all
/// three architectures.
pub(crate) const fn direct_map_address_is_own(physical_start: u64, physical_end: u64) -> bool {
    is_nameable(physical_start, physical_end)
}

/// Panic if any RAM region reaches [`DIRECT_MAP_LIMIT`], where [`phys_to_virt`] would give it a
/// thread-stack address or alias it.
///
/// Called first in [`initialize`], before any frame is named through the direct map. A machine with
/// that much RAM needs a second window or Sv48.
fn refuse_unnameable_ram() {
    for (start, size) in memory::ram_regions() {
        let end = start.saturating_add(size);
        assert!(
            end <= DIRECT_MAP_LIMIT,
            "RAM {start:#x}..{end:#x} reaches past the 254 GiB the Sv39 direct map can name; \
             phys_to_virt would give it a thread-stack address or alias it (arch/riscv64/mmu.rs, DIRECT_MAP_LIMIT)"
        );
    }
}

/// Kernel-virtual to physical. The inverse of [`phys_to_virt`].
pub const fn virt_to_phys(va: VirtualCpuAddress) -> PhysicalMemoryAddress {
    let va = va.get();
    PhysicalMemoryAddress::new(if va >= DEVICE_WINDOW_VA {
        va - DEVICE_WINDOW_VA + DEVICE_WINDOW_PA
    } else {
        va - KERNEL_VA_BASE
    })
}

/// A physical page-table address as a kernel pointer through the direct map.
pub fn phys_to_ptr(pa: PhysicalMemoryAddress) -> *mut PageTable {
    phys_to_virt(pa).get() as *mut PageTable
}

/// Build the kernel's W^X Sv39 tables, switch `satp` to them, and probe the ASID width.
///
/// The fine tables map the same kernel addresses to the same frames as the boot table, so the
/// switch is seamless. Runs once, on the primary hart, before any secondary or user space exists.
///
/// Name: provisional. Spelled out under the `init` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md.
pub fn initialize() {
    refuse_unnameable_ram();
    let root = memory::alloc()
        .expect("no frame for the root page table")
        .physical_address();
    // SAFETY: a fresh frame; zero it before the hardware can ever walk it.
    unsafe {
        (*phys_to_ptr(root)).entries = [0; page_tables::ENTRIES];
    }

    // SAFETY: `root` is zeroed and page-aligned; `phys_to_ptr` is valid because the boot table's
    // direct-map gigapages cover all of RAM (so every frame the mapper allocates is addressable).
    let mut mapper = unsafe {
        Mapper::<_, _, Format>::new(
            root,
            Half::High,
            table_frame as fn() -> _,
            phys_to_ptr as fn(_) -> _,
        )
    };

    map_everything(&mut mapper).expect("failed to build the kernel page tables");
    verify(&mapper);

    // SAFETY: the fine map covers this function's code, its stack, and the UART; we checked.
    unsafe { install(root) };

    KERNEL_ROOT.store(root.get(), Ordering::Relaxed);

    // Probe after `install`, against the real kernel root.
    ASID_BITS.store(probe_asid_bits(), Ordering::Relaxed);

    // Settled before any secondary or user space exists, so every `write_satp` reads one value.
    ASID_TAGGING_TRUSTED.store(
        ASID_BITS.load(Ordering::Relaxed) >= ASID_BITS_NEEDED as usize,
        Ordering::Relaxed,
    );
    // Through the accessor, so its "was it probed" assertion fires here if the order moves. The
    // boot's `isa` line reports it.
    super::isa::record_asid_bits(asid_bits());
}

/// Switch `satp` to the Sv39 tables rooted at physical `root`, and flush the TLB.
///
/// # Safety
/// `root` must be a complete Sv39 kernel map covering the currently-executing code, stack, and any
/// memory touched before the next `sfence`; otherwise the instruction after the `csrw` faults.
unsafe fn install(root: PhysicalMemoryAddress) {
    let satp = SATP_MODE_SV39 | (root.get() >> 12);
    // Bracketed by `sfence.vma` so no stale boot-table entry survives. None of the three is
    // `nomem`, so no memory access moves into the gaps.
    instructions::sfence_vma_all();
    // SAFETY: caller's contract.
    unsafe { instructions::write_satp(satp) };
    instructions::sfence_vma_all();
}

/// How many `satp.ASID` bits this hardware actually implements, discovered at boot.
///
/// `usize::MAX` until [`probe_asid_bits`] runs, so a read before the probe is loud rather than a
/// plausible zero.
static ASID_BITS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(usize::MAX);

/// The widest ASID the architecture allows in Sv39: `satp` bits 59:44.
const SATP_ASID_WIDTH: u32 = 16;

/// Return how many `satp.ASID` bits this hart implements, which `crates/address_space_id`
/// needs to be at least [`ASID_BITS_NEEDED`].
///
/// `satp.ASID` is WARL and may be zero bits wide. The probe writes ones into the live `satp`'s ASID
/// field, reads back what stuck, and restores `satp` exactly; only the tag moves. Code the compiler
/// places between the writes runs on the same root under another tag, and none of the five
/// wrappers is `nomem`, so no memory access moves past the closing `sfence.vma`. `mod proofs`
/// proves both promises. See nifeos/record:notes/riscv-tlb-shootdown.md and nifeos/record:notes/riscv-port/memory.md.
fn probe_asid_bits() -> usize {
    let original = read_satp();
    let all_ones = original | (((1u64 << SATP_ASID_WIDTH) - 1) << SATP_ASID_SHIFT);
    // SAFETY: MODE and PPN are carried over from the live `satp`, so this installs the same root
    // page table under a different ASID tag. Bracketed by `sfence.vma` so no entry tagged with the
    // probe value outlives the probe.
    unsafe { instructions::write_satp(all_ones) };
    instructions::sfence_vma_all();
    let readback = read_satp();
    // SAFETY: `original` is the value the hardware was walking a moment ago.
    unsafe { instructions::write_satp(original) };
    instructions::sfence_vma_all();
    let implemented = (readback >> SATP_ASID_SHIFT) & ((1 << SATP_ASID_WIDTH) - 1);
    // WARL bits need not be contiguous, so count them rather than assume a low-bit mask.
    implemented.count_ones() as usize
}

/// How many `satp.ASID` bits this hardware implements. Panics if read before [`initialize`] probed.
pub(crate) fn asid_bits() -> usize {
    let n = ASID_BITS.load(core::sync::atomic::Ordering::Relaxed);
    assert_ne!(
        n,
        usize::MAX,
        "asid_bits() read before mmu::initialize probed it"
    );
    n
}

/// How many `satp.ASID` bits the allocator needs to hold its largest tag,
/// `address_space_id::ASIDS - 1`. Derived, so raising `ASIDS` moves the gate.
///
/// `arch::riscv64::isa`'s record test checks [`asid_tagging_is_trusted`] against it.
pub(crate) const ASID_BITS_NEEDED: u32 = (address_space_id::ASIDS as u64 - 1).ilog2() + 1;

/// Whether two live address spaces are guaranteed distinct in this hart's TLB. False until
/// [`initialize`] probes, so every earlier `satp` write flushes.
static ASID_TAGGING_TRUSTED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Whether the context switch may skip its TLB flush: `satp.ASID` is wide enough to hold every
/// number the allocator hands out, so two spaces can never share a hardware tag.
///
/// Relaxed: it is written once at boot, before any secondary hart or user space exists.
pub(crate) fn asid_tagging_is_trusted() -> bool {
    ASID_TAGGING_TRUSTED.load(core::sync::atomic::Ordering::Relaxed)
}

/// Adopt the kernel's W^X map on a secondary hart, switching from the boot table to the shared
/// `KERNEL_ROOT` the primary built. Nothing per hart is built.
///
/// `secondary_main` calls it twice, the second time to sweep after the join.
pub(crate) fn initialize_secondary() {
    let root = PhysicalMemoryAddress::new(KERNEL_ROOT.load(Ordering::Relaxed));
    // SAFETY: the primary built this root and is running on it; it covers this code, this hart's
    // stack (mapped in the kernel image), and the UART, so the switch is seamless.
    unsafe { install(root) };
    instructions::fence_i();
}

/// Step 2 of [`map_everything`]: the kernel image, section by section, at its linked VAs. W^X.
fn map_kernel_image(m: &mut KernelMapper) -> Result<(), MapError> {
    map_range(m, text_start(), text_end(), Flags::kernel_code())?;
    map_range(
        m,
        rodata_start(),
        rodata_end(),
        Flags::kernel_read_only_data(),
    )?;
    map_range(m, data_start(), bss_end(), Flags::kernel_data())
}

/// Map every hart's supervisor interrupt file, device-typed though the kernel never writes there,
/// and the APLIC domain it programs. Maps nothing without an AIA.
fn map_advanced_interrupt_architecture(m: &mut KernelMapper) -> Result<(), MapError> {
    let Some(aia) = memory::advanced_interrupt_architecture() else {
        return Ok(());
    };
    let files = aia.interrupt_files.region;
    direct_map(
        m,
        files.start(),
        files.start() + files.size_bytes(),
        Flags::device(),
    )?;
    if let Some(aplic) = aia.platform_controller {
        let r = aplic.region;
        direct_map(m, r.start(), r.start() + r.size_bytes(), Flags::device())?;
    }
    Ok(())
}

/// A mapper over the kernel's own half: [`table_frame`] allocates its tables, and [`phys_to_ptr`]
/// reaches them.
type KernelMapper = Mapper<
    fn() -> Option<PhysicalMemoryAddress>,
    fn(PhysicalMemoryAddress) -> *mut PageTable,
    Format,
>;

/// A frame for a new kernel page table, or `None` when no frame is free.
fn table_frame() -> Option<PhysicalMemoryAddress> {
    memory::alloc().map(|f| f.physical_address())
}

/// Build every mapping the kernel needs in `m`: the direct map of RAM, the W^X kernel sections, the
/// stacks, and the devices the device tree names. See nifeos/record:notes/riscv-port/memory.md.
fn map_everything(m: &mut KernelMapper) -> Result<(), MapError> {
    // 1. The direct map of RAM, less the kernel image: the mapper refuses to overwrite, and the
    //    image's sections get tighter permissions below.
    let image_lo = virt_to_phys(VirtualCpuAddress::new(image_start())).get();
    let image_hi = virt_to_phys(VirtualCpuAddress::new(image_end())).get();
    for (start, size) in memory::ram_regions() {
        let end = start + size;
        direct_map(m, start, image_lo.min(end), Flags::kernel_data())?;
        direct_map(m, image_hi.max(start), end, Flags::kernel_data())?;
    }

    map_kernel_image(m)?;

    // 3. The guard page stays unmapped. 4. The stack.
    map_range(m, stack_bottom(), stack_top(), Flags::kernel_data())?;

    // 4b. Secondary stacks one slot at a time, so each slot's bottom page stays a guard hole.
    for id in 0..crate::cpu::MAXIMUM_CPUS {
        let (bottom, top) = crate::smp::secondary_stack_span(id);
        map_range(m, bottom, top, Flags::kernel_data())?;
    }

    // 4c. Interrupt stacks, slot by slot for 4b's reason.
    for id in 0..crate::cpu::MAXIMUM_CPUS {
        let (bottom, top) = crate::interrupt_stack::span(id);
        map_range(m, bottom, top, Flags::kernel_data())?;
    }

    // 5. The UART.
    direct_map(m, UART_BASE, UART_BASE + UART_SIZE, Flags::device())?;

    // 6. The PLIC, where the device tree names one.
    if let Some((start, size)) = memory::plic_region() {
        direct_map(m, start, start + size, Flags::device())?;
    }

    // 6a. The AIA, where the device tree names one.
    map_advanced_interrupt_architecture(m)?;

    // 6b. The JH7110's STG clock and reset generator, which ungates the TRNG.
    if let Some(crg) = memory::jh7110_clock_and_reset() {
        direct_map_device_window(m, crg.base_physical_address(), crg.size_bytes())?;
    }

    // 6c. The JH7110's SYS clock and reset generator: I2C5 for the PMIC reset, gmac0's clocks, and
    //     the PCI Express port's bus clock.
    if let Some(sys) = memory::jh7110_sys_window() {
        direct_map_device_window(m, sys.base_physical_address(), sys.size_bytes())?;
    }

    // 6c'. The SYS syscon, the PLL words the PMIC route's starter derives the I2C clock from. The
    // bus's I2C controller stays out of the direct map, since the PMIC route holds it (milestone
    // 1062 (the device control planes leave the kernel), step 5).
    if memory::jh7110_pmic_bus().is_some() {
        direct_map(
            m,
            jh7110_clock_and_reset::SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS,
            jh7110_clock_and_reset::SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS
                + jh7110_clock_and_reset::SYSTEM_CONTROLLER_SIZE_BYTES,
            Flags::device(),
        )?;
    }

    // 6d. The JH7110's Ethernet ports the tree names, the AON clock-and-reset window and the AON
    //     syscon page, and the SYS syscon page where `gmac1` is described (the PMIC route's 6c'
    //     has mapped it already when it is there).
    map_jh7110_ethernet(m)?;

    // 6e. The JH7110's watchdog, the registers the driver touches, in a soak or storage bench self-reset that arms it.
    #[cfg(jh7110_watchdog_built)]
    if let Some((w, _sys)) = memory::jh7110_watchdog() {
        let used = jh7110_watchdog::WINDOW_USED_BYTES.min(w.size_bytes());
        direct_map(
            m,
            w.base_physical_address(),
            w.base_physical_address() + used,
            Flags::device(),
        )?;
    }

    // 6f. The JH7110's M.2 root port: the page of each register window its bring-up touches, the
    //     two buses of its `cfg` window, and the slice of its 32-bit memory range BARs go in. Its
    //     clocks live in the STG and SYS windows 6b and 6c already map. `pci_regions` stays `None`
    //     until the port forwards, so step 9 maps nothing for it.
    map_jh7110_pci_express(m)?;

    // 6g. The JH7110 TRNG's first page, in the boot that reads it from the kernel; every other
    //     build leaves the TRNG to the entropy service's own mapping.
    #[cfg(feature = "entropy_bring_up_bench")]
    map_jh7110_trng(m)?;

    // 6h. The JH7110 pin mux's first page, in the boot that routes the PWMDAC to the jack, and the
    //     DMA engine's first page, whose registers that boot samples; every other build leaves the
    //     pin mux as the boot firmware set it and the engine to its driver.
    #[cfg(feature = "audio_bench")]
    map_jh7110_pin_multiplexer(m)?;

    // 7. QEMU's `sifive_test` finisher, which `arch::semihosting::exit` writes. Boards have none.
    #[cfg(not(feature = "board"))]
    direct_map(m, 0x10_0000, 0x10_1000, Flags::device())?;

    // 8. The virtio-mmio window, only where the device tree names the bus: elsewhere that address
    //    may be RAM already mapped in step 1 (nifeos/record:notes/visionfive2.md).
    let named = crate::device_tree().is_ok_and(|dt| {
        // Whether a transport has a register block, not where: the window mapped is the constant
        // above, so no bus address is read here and none needs translating.
        dt.find_compatible(b"virtio,mmio")
            .is_some_and(|transport| matches!(transport.register_regions().next(), Some(Ok(_))))
    });
    if named {
        direct_map(
            m,
            VIRTUAL_IO_MMIO_BASE,
            VIRTUAL_IO_MMIO_BASE + VIRTUAL_IO_MMIO_SIZE,
            Flags::device(),
        )?;
        VIRTUAL_IO_MMIO_MAPPED.store(true, Ordering::Relaxed);
    }

    // 9. The PCIe ECAM and BAR windows, only where the device tree names a host, for 8's reason.
    if let Some(((ecam, ecam_size), (bar, bar_size))) = memory::pci_regions() {
        direct_map(
            m,
            ecam,
            ecam + crate::pci::ecam_size_bytes().min(ecam_size),
            Flags::device(),
        )?;
        direct_map(m, bar, bar + PCI_BAR_MAPPED.min(bar_size), Flags::device())?;
    }

    // 10. The JH7110's SD/MMC controllers, the registers and data FIFO the driver touches.
    if let Some(slots) = memory::jh7110_storage() {
        for s in slots.iter().flatten() {
            let used = u64::from(designware_mobile_storage::registers::USED_REGISTER_WINDOW_BYTES)
                .min(s.registers_size_bytes);
            direct_map(
                m,
                s.registers_physical_address,
                s.registers_physical_address + used,
                Flags::device(),
            )?;
        }
    }

    Ok(())
}

/// Map a range of *virtual* addresses to the physical ones they were linked against.
fn map_range(
    m: &mut KernelMapper,
    va_start: u64,
    va_end: u64,
    flags: Flags,
) -> Result<(), MapError> {
    if va_end <= va_start {
        return Ok(());
    }
    let pages = (va_end - va_start).div_ceil(PAGE_SIZE);
    let va = VirtualCpuAddress::new(va_start);
    m.map_range(va, virt_to_phys(va), pages, flags)
}

/// `map_everything`'s step 6d: the JH7110 Ethernet ports' registers and the syscon pages their
/// interface selects live in, when the tree names a port.
fn map_jh7110_ethernet(m: &mut KernelMapper) -> Result<(), MapError> {
    if let Some(e) = memory::jh7110_ethernet() {
        for port in e.ports.iter().flatten() {
            direct_map(
                m,
                port.registers_physical_address,
                port.registers_physical_address + port.registers_size_bytes,
                Flags::device(),
            )?;
        }
        if e.ports[1].is_some() && memory::jh7110_pmic_bus().is_none() {
            let syscon = machine_discovery::jh7110::designware_ethernet::SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS;
            direct_map(m, syscon, syscon + 0x1000, Flags::device())?;
        }
        direct_map_device_window(m, e.aon.base_physical_address(), e.aon.size_bytes())?;
        direct_map(
            m,
            e.syscon.base_physical_address,
            e.syscon.base_physical_address + e.syscon.size_bytes,
            Flags::device(),
        )?;
    }
    Ok(())
}

/// `map_everything`'s step 6g: the JH7110 TRNG's first page, device-typed, when the tree names the
/// TRNG. Only the `entropy_bring_up_bench` boot reads it from the kernel.
#[cfg(feature = "entropy_bring_up_bench")]
fn map_jh7110_trng(m: &mut KernelMapper) -> Result<(), MapError> {
    let Some(trng) = crate::user::entropy_service::jh7110_trng_device() else {
        return Ok(());
    };
    let bytes = crate::entropy_bring_up_bench::TRNG_MAPPED_BYTES.min(trng.registers_size_bytes);
    direct_map(
        m,
        trng.registers_physical_address,
        trng.registers_physical_address + bytes,
        Flags::device(),
    )
}

/// `map_everything`'s step 6h: the JH7110 pin mux's first page and the DMA engine's first page,
/// device-typed, when the tree names the PWMDAC and its DMA engine. Only the `audio_bench` boot
/// writes the pin mux, and it only reads the engine.
#[cfg(feature = "audio_bench")]
fn map_jh7110_pin_multiplexer(m: &mut KernelMapper) -> Result<(), MapError> {
    if !crate::user::jh7110_audio_output_service::devices_named() {
        return Ok(());
    }
    let base = jh7110_audio_output::converter::PIN_MULTIPLEXER_BASE_PHYSICAL_ADDRESS;
    direct_map(
        m,
        base,
        base + crate::audio_bench::PIN_MULTIPLEXER_MAPPED_BYTES,
        Flags::device(),
    )?;
    let engine = jh7110_audio_output::direct_memory_access::BASE_PHYSICAL_ADDRESS;
    direct_map(m, engine, engine + 0x1000, Flags::device())
}

/// `map_everything`'s step 6f: each JH7110 root port's windows (the M.2 slot's port 1 and the
/// VL805's port 0), for every port the tree names.
fn map_jh7110_pci_express(m: &mut KernelMapper) -> Result<(), MapError> {
    for number in memory::JH7110_PORT_ORDER {
        let Some(p) = memory::jh7110_pci_express_port(number) else {
            continue;
        };
        for (start, size) in crate::drivers::jh7110_pci_express::regions(&p.port) {
            // A window the port does not use is `(0, 0)`.
            if size != 0 {
                direct_map_shared_device_window(m, start, size)?;
            }
        }
        let bar = p.port.memory_32_bit;
        direct_map_device_window(m, bar.physical_address, PCI_BAR_MAPPED.min(bar.size_bytes))?;
    }
    Ok(())
}

/// [`direct_map_device_window`] for a window another owner may have mapped already: the two root
/// ports share the STG syscon and GPIO pages, and the PMIC route maps the SYS syscon that port
/// zero also uses. A page already in the direct map is left as it is.
///
/// Name: provisional, lane jh7110-pcie-shared-windows (2026-12-27 UTC).
fn direct_map_shared_device_window(
    m: &mut KernelMapper,
    physical_base: u64,
    size: u64,
) -> Result<(), MapError> {
    for page in (physical_base..physical_base + size).step_by(PAGE_SIZE as usize) {
        if m.translate(phys_to_virt(PhysicalMemoryAddress::new(page)))
            .is_none()
        {
            direct_map(m, page, page + PAGE_SIZE, Flags::device())?;
        }
    }
    Ok(())
}

/// A device window given as its physical base and size, mapped as [`direct_map`] maps a device.
fn direct_map_device_window(
    m: &mut KernelMapper,
    physical_base: u64,
    size: u64,
) -> Result<(), MapError> {
    direct_map(m, physical_base, physical_base + size, Flags::device())
}

/// Map physical `[pa_start, pa_end)` into the direct map with `flags`. Panics on a range
/// [`phys_to_virt`] cannot name.
///
/// RAM goes in the largest leaf that fits; devices stay in 4 KiB pages.
fn direct_map(
    m: &mut KernelMapper,
    pa_start: u64,
    pa_end: u64,
    flags: Flags,
) -> Result<(), MapError> {
    if pa_end <= pa_start {
        return Ok(());
    }
    // Boot time only, never on the IPC path.
    assert!(
        is_nameable(pa_start, pa_end),
        "{pa_start:#x}..{pa_end:#x} is outside the direct map and the device window; \
         phys_to_virt would give it a thread-stack address or alias it (arch/riscv64/mmu.rs, DIRECT_MAP_LIMIT)"
    );
    let len = (pa_end - pa_start).next_multiple_of(PAGE_SIZE);
    let largest = if flags.is_device() {
        PageSize::FourKibibytes
    } else {
        PageSize::OneGibibyte
    };
    let va = phys_to_virt(PhysicalMemoryAddress::new(pa_start));
    let pa = PhysicalMemoryAddress::new(pa_start);
    m.map_span(va, pa, len, flags, largest)
}

/// Walk `m` in software and panic on anything that would kill the machine at the `satp` switch:
/// this code not executable, the UART unmapped, or a guard page mapped.
fn verify(m: &KernelMapper) {
    let at = |va: u64| {
        m.translate(VirtualCpuAddress::new(va))
            .map(|(pa, flags)| (pa.get(), flags))
    };
    let here = initialize as *const () as u64;
    let (pa, flags) =
        at(here).expect("the code switching tables is not mapped: we would die on the next fetch");
    assert_eq!(
        pa,
        virt_to_phys(VirtualCpuAddress::new(here)).get(),
        "our .text maps to the wrong frame"
    );
    assert!(
        flags.is_kernel_executable(),
        "our own .text is not executable"
    );
    assert!(
        !flags.is_writable(),
        "our own .text is writable (W^X violated)"
    );

    assert!(
        at(phys_to_virt(PhysicalMemoryAddress::new(UART_BASE)).get()).is_some(),
        "the UART is not mapped: the machine would go silent"
    );

    assert!(
        at(stack_guard()).is_none(),
        "the guard page IS mapped: stack overflow protection is off"
    );

    for id in 0..crate::cpu::MAXIMUM_CPUS {
        assert!(
            at(crate::smp::secondary_stack_guard(id)).is_none(),
            "a secondary's guard page IS mapped: its stack overflow protection is off"
        );
    }

    for id in 0..crate::cpu::MAXIMUM_CPUS {
        assert!(
            at(crate::interrupt_stack::guard(id)).is_none(),
            "an interrupt stack's guard page IS mapped: its overflow protection is off"
        );
    }
}

macro_rules! linker_symbol {
    ($name:ident, $sym:ident) => {
        // `pub`: `stack::guard_page_at` asks for the boot stack's guard page on every ISA.
        pub fn $name() -> u64 {
            unsafe extern "C" {
                static $sym: c_void;
            }
            (&raw const $sym) as u64
        }
    };
}

linker_symbol!(image_start, __image_start);
linker_symbol!(image_end, __image_end);
linker_symbol!(text_start, __text_start);
linker_symbol!(text_end, __text_end);
linker_symbol!(rodata_start, __rodata_start);
linker_symbol!(rodata_end, __rodata_end);
linker_symbol!(data_start, __data_start);
linker_symbol!(bss_end, __bss_end);
linker_symbol!(stack_guard, __stack_guard);
linker_symbol!(stack_bottom, __stack_bottom);
linker_symbol!(stack_top, __stack_top);

/// Compose the full `satp` value naming the space at `root` with tag `asid`: Sv39 mode, ASID, PPN.
///
/// Named like aarch64's so portable `user.rs` is shared. `root` must contain the kernel high half
/// ([`share_kernel_half`]).
pub(crate) fn ttbr0_value(root: PhysicalMemoryAddress, asid: u16) -> u64 {
    SATP_MODE_SV39 | ((asid as u64) << SATP_ASID_SHIFT) | (root.get() >> 12)
}

/// Read the ASID back out of a composed [`ttbr0_value`], for portable tests.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))] // the tests are its only caller; the kernel composes, never decomposes
pub fn asid_of(satp: u64) -> u16 {
    ((satp >> SATP_ASID_SHIFT) & 0xffff) as u16
}

/// Discard every TLB entry tagged with `asid` on every online hart. Only after it returns may the
/// number tag another space.
///
/// Local `sfence.vma x0, asid` first, which leaves the global kernel half alone, then an SBI RFENCE
/// that returns once every other online hart has run it. See nifeos/record:notes/riscv-tlb-shootdown.md.
pub fn flush_asid(asid: u16) {
    super::fence_every_hart(
        || instructions::sfence_vma_asid(asid as u64),
        |others| super::sbi_remote_sfence_vma_asid(others, asid),
    );
}

/// Let S-mode load and store through `U` pages (`sstatus.SUM`) when `allowed`, else forbid it;
/// returns whether it was permitted before.
///
/// Test builds only, so a shipping kernel that strays into the low half faults. See
/// nifeos/record:notes/riscv-port/memory.md.
#[cfg(any(test, feature = "system_tests"))]
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))] // the system tests call it; a unit-test boot on some ISAs does not
pub fn permit_kernel_access_to_user_pages(allowed: bool) -> bool {
    const SSTATUS_SUM: u64 = 1 << 18;
    let previous = if allowed {
        instructions::read_and_set_sstatus(SSTATUS_SUM)
    } else {
        instructions::read_and_clear_sstatus(SSTATUS_SUM)
    };
    previous & SSTATUS_SUM != 0
}

/// Install a user address space by writing its composed `satp`.
///
/// # Safety
/// `satp` must name a well-formed Sv39 root that includes the kernel high-half (else the next
/// instruction fetch faults); the caller owns that invariant, as on aarch64.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))] // the system tests are the callers, as on the other two
pub unsafe fn activate_user(satp: u64) {
    synchronize_user_tables();
    // SAFETY: this function's own `# Safety` contract is exactly the one this call needs; it
    // forwards, it does not weaken.
    unsafe { write_satp(satp) };
}

/// Remove the user address space from this hart: fall back to the kernel-only reserved root.
pub fn deactivate_user() {
    // SAFETY: `reserved_root()` composes `KERNEL_ROOT`, the fine map `initialize` built and stored,
    // which is `'static` and contains the kernel high half by construction. Its low half is empty,
    // so every user address faults, which is the point.
    unsafe { switch_user_root(reserved_root()) };
}

/// The leaf the hardware would find for `va` on this hart, in whichever half `va` names.
///
/// [`translate_user`] walks only the low half, so it answers `None` for every kernel address.
fn translate_in_either_half(va: u64) -> Option<(u64, Flags)> {
    let root = current_root_pa();
    // SAFETY: `root` is the live installed root; the direct map makes `phys_to_ptr` valid; a
    // translate allocates nothing, so the `|| None` allocator is never called.
    let half = |h| unsafe { Mapper::<_, _, Format>::new(root, h, || None, phys_to_ptr) };
    let va = VirtualCpuAddress::new(va);
    half(Half::Low)
        .translate(va)
        .or_else(|| half(Half::High).translate(va))
        .map(|(pa, flags)| (pa.get(), flags))
}

/// Whether U-mode may read `va` in the installed space, by walking both halves and checking `U`.
///
/// RISC-V has no `AT S1E0R`. The system tests are the only caller
/// (`the_page_tables_say_u_mode_cannot_read_the_kernels_memory`).
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub fn user_can_read(va: u64) -> bool {
    translate_in_either_half(va).is_some_and(|(_, f)| f.is_user_accessible())
}

/// Whether U-mode may write `va`: user-accessible and writable. Same disposition, same test.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub fn user_can_write(va: u64) -> bool {
    translate_in_either_half(va).is_some_and(|(_, f)| f.is_user_accessible() && f.is_writable())
}

/// The physical root of the currently installed address space (`satp.PPN << 12`).
pub fn current_user_root() -> PhysicalMemoryAddress {
    current_root_pa()
}

/// Unmap one user page at `va` in the space rooted at `root`, invalidate the TLB, and return the
/// frame it named.
pub(crate) fn unmap_user_at(
    root: PhysicalMemoryAddress,
    va: VirtualCpuAddress,
) -> Option<PhysicalMemoryAddress> {
    // SAFETY: `root` is a live low-half-owning root; `unmap` allocates nothing; the direct map makes
    // `phys_to_ptr` valid.
    let mut mapper = unsafe { Mapper::<_, _, Format>::new(root, Half::Low, || None, phys_to_ptr) };
    let (pa, flush) = mapper.unmap(va).ok()?;
    flush.flush(flush_tlb);
    Some(pa)
}

/// Unmap many user pages of the space at `root` and invalidate once, by `asid`, for
/// [`crate::revoke::revoke_region`]. Name provisional (lane 2451, 2026-10-20 UTC).
///
/// `each` calls the unmap it is handed once per address; unmapped pages are skipped. The caller
/// must not free any frame before this returns. See nifeos/record:notes/riscv-port/memory.md.
pub(crate) fn unmap_user_pages(
    root: PhysicalMemoryAddress,
    asid: u16,
    each: impl FnOnce(&mut dyn FnMut(VirtualCpuAddress)),
) {
    // SAFETY: as `unmap_user_at`.
    let mut mapper = unsafe { Mapper::<_, _, Format>::new(root, Half::Low, || None, phys_to_ptr) };
    let mut unmapped = false;
    each(&mut |va| {
        if let Ok((_, flush)) = mapper.unmap(va) {
            flush.flush(|_| {}); // owed to, and paid by, the one flush_asid below
            unmapped = true;
        }
    });
    if unmapped {
        flush_asid(asid);
    }
}

/// Cut the page table at `table` out of the walk to `va` in the space at `root`, and flush tag
/// `asid` on every core. Name provisional (the page-tables-outlive-destroy lane, 2026-10-05 UTC).
///
/// Returns the span that went with it as `(base, size)`, or `None` if the walk no longer passes
/// through `table`. By tag, because the walk caches above the leaves must go too.
pub(crate) fn cut_user_table(
    root: PhysicalMemoryAddress,
    va: VirtualCpuAddress,
    table: u64,
    asid: u16,
) -> Option<(VirtualCpuAddress, u64)> {
    // SAFETY: `root` is a live low-half table (the registry forgets a root before its space frees
    // it); the direct map makes `phys_to_ptr` valid; a cut allocates nothing.
    let mut mapper = unsafe { Mapper::<_, _, Format>::new(root, Half::Low, || None, phys_to_ptr) };
    let (base, span, flush) = mapper.unlink_table(va, PhysicalMemoryAddress::new(table))?;
    flush.flush(|_| flush_asid(asid));
    Some((base, span))
}

/// Translate `va` in the space rooted at physical `root`.
pub fn translate_at(
    root: PhysicalMemoryAddress,
    va: u64,
) -> Option<(PhysicalMemoryAddress, Flags)> {
    // SAFETY: `root` is a page table; the direct map makes `phys_to_ptr` valid; no allocation.
    let mapper = unsafe { Mapper::<_, _, Format>::new(root, Half::Low, || None, phys_to_ptr) };
    mapper.translate(VirtualCpuAddress::new(va))
}

/// **The first page mapped at or above `cursor` in the user tables at `root`, reading at most
/// `budget` entries**, for `moho_abi::address_space::LIST`. Reads the tables in memory and touches
/// no register. The caller holds the lock that keeps `root`'s tables alive (`revoke`'s `SPACES`).
/// See `page_tables::Mapper::next_mapped`.
///
/// Name: provisional, minted 2026-12-10 (UTC) by milestone/1248-list-cursor-is-a-user-address.
pub(crate) fn next_mapped_at(
    root: PhysicalMemoryAddress,
    cursor: VirtualCpuAddress,
    budget: usize,
) -> Result<page_tables::NextMapped, page_tables::MapError> {
    // SAFETY: `root` is a live user root; the direct map makes `phys_to_ptr` valid; no allocation.
    let mapper = unsafe { Mapper::<_, _, Format>::new(root, Half::Low, || None, phys_to_ptr) };
    mapper.next_mapped(cursor, budget)
}

/// A run of user pages mapped into the current space, invalidated once when it drops, for
/// `PageFrame::MAP`. Name provisional (lane 2451, 2026-10-20 UTC).
///
/// Holds the span mapped so far. The drop fences each page locally and every other hart once, or
/// sweeps every translation if the run created a table ([`flush_new_leaf`] has the rule). See
/// nifeos/record:notes/riscv-port/memory.md.
pub(crate) struct UserMapBatch {
    lo: VirtualCpuAddress,
    hi: VirtualCpuAddress,
    table_created: bool,
}

impl UserMapBatch {
    pub(crate) const fn new() -> Self {
        Self {
            lo: VirtualCpuAddress::new(u64::MAX),
            hi: VirtualCpuAddress::new(0),
            table_created: false,
        }
    }

    /// Map one page as [`map_current_user_page_frame`] does, leaving its invalidate to the drop.
    pub(crate) fn map(
        &mut self,
        va: VirtualCpuAddress,
        phys: PhysicalMemoryAddress,
        flags: Flags,
        mut alloc: impl FnMut() -> Option<PhysicalMemoryAddress>,
    ) -> Result<(), MapError> {
        let root = current_root_pa();
        let table_created = &mut self.table_created;
        let alloc = || {
            let frame = alloc();
            *table_created |= frame.is_some();
            frame
        };
        // SAFETY: as `map_current_user_page_frame`.
        let mut mapper =
            unsafe { Mapper::<_, _, Format>::new(root, Half::Low, alloc, phys_to_ptr) };
        mapper.map(va, phys, flags)?;
        self.lo = self.lo.min(va);
        self.hi = self.hi.max(
            va.checked_add(PAGE_SIZE)
                .expect("a mapped user page has a next address"),
        );
        Ok(())
    }
}

impl Drop for UserMapBatch {
    fn drop(&mut self) {
        if self.table_created {
            flush_every_translation();
            return;
        }
        if self.lo >= self.hi {
            return;
        }
        super::fence_every_hart(
            || {
                let mut va = self.lo;
                while va < self.hi {
                    instructions::sfence_vma_page(va.get());
                    va = va
                        .checked_add(PAGE_SIZE)
                        .expect("a mapped user page has a next address");
                }
            },
            |others| {
                let size = (self.hi.get() - self.lo.get()) as usize;
                super::sbi_remote_sfence_vma(others, self.lo.get() as usize, size);
            },
        );
    }
}

/// Map one user page at `va` onto the owned frame `phys` in the current space, drawing tables from
/// `alloc`, then take the step [`flush_new_leaf`] describes. A failed map that created a table
/// sweeps too.
pub(crate) fn map_current_user_page_frame(
    va: VirtualCpuAddress,
    phys: PhysicalMemoryAddress,
    flags: Flags,
    mut alloc: impl FnMut() -> Option<PhysicalMemoryAddress>,
) -> Result<(), MapError> {
    let root = current_root_pa();
    let mut table_created = false;
    let alloc = || {
        let frame = alloc();
        table_created |= frame.is_some();
        frame
    };
    // SAFETY: `root` is the live installed root; the direct map makes `phys_to_ptr` valid.
    let mut mapper = unsafe { Mapper::<_, _, Format>::new(root, Half::Low, alloc, phys_to_ptr) };
    let result = mapper.map(va, phys, flags);
    if result.is_ok() {
        flush_new_leaf(va, table_created);
    } else if table_created {
        flush_every_translation();
    }
    result
}

/// The `satp` a thread with no user space runs on: the kernel root, whose empty low half faults
/// every user address.
pub(crate) fn reserved_root() -> u64 {
    ttbr0_value(
        PhysicalMemoryAddress::new(KERNEL_ROOT.load(Ordering::Relaxed)),
        0,
    )
}

/// Install the address space named by the composed `satp`, unless the live `satp` already is it.
///
/// `#[inline(always)]`, with [`write_satp`], so both stay in `.text.hot` with the context switch.
/// See nifeos/record:notes/riscv-port/memory.md.
///
/// In the round-trip division image (nifeos/nife#5611) a variant other than `AsShipped` writes the
/// register with `instructions::write_satp`, never this module's [`write_satp`], which fences by
/// itself when the tag is not trusted, then runs exactly the chosen fence, even when `satp` is
/// unchanged.
///
/// # Safety
/// `satp` must be a value [`ttbr0_value`] composed over a **live** `AddressSpace`'s root, or
/// [`reserved_root`]. Same contract as [`write_satp`]; see the aarch64 twin for why the liveness
/// half of it cannot be carried by a type instead.
#[inline(always)]
pub(crate) unsafe fn switch_user_root(satp: u64) {
    #[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
    {
        use crate::round_trip_division::{SwitchFence, switch_fence};
        let fence = switch_fence();
        if fence != SwitchFence::AsShipped {
            // SAFETY: this function's own `# Safety` contract is the one this write needs.
            // `UserOnly` is set only when the ASID tag is trusted or 0 bits wide, so entries of
            // another space are either told apart or dropped.
            unsafe { instructions::write_satp(satp) };
            match fence {
                SwitchFence::AsShipped => {}
                SwitchFence::Full => instructions::sfence_vma_all(),
                SwitchFence::FullTwice => {
                    instructions::sfence_vma_all();
                    instructions::sfence_vma_all();
                }
                SwitchFence::UserOnly => instructions::sfence_vma_asid(0),
            }
            return;
        }
    }
    if read_satp() == satp {
        return;
    }
    // SAFETY: this function's own `# Safety` contract is exactly the one this call needs; it
    // forwards, it does not weaken. `satp` is already a composed value (from `ttbr0_value` or
    // `reserved_root`), so it is written directly.
    unsafe { write_satp(satp) };
}

/// Write the live `satp` back with the bare `csrw`, no fence: the round-trip division image's unit
/// cost of the write (nifeos/nife#5611). The read of the live value is part of the turn.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[inline(always)]
pub(crate) fn time_unit_satp_rewrite() {
    let satp = read_satp();
    // SAFETY: the value is the live one, so it names the root this hart already runs on.
    unsafe { instructions::write_satp(satp) };
}

/// One full `sfence.vma`, alone (nifeos/nife#5611).
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[inline(always)]
pub(crate) fn time_unit_fence_full() {
    instructions::sfence_vma_all();
}

/// One `sfence.vma` of ASID 0's non-global translations, alone (nifeos/nife#5611).
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[inline(always)]
pub(crate) fn time_unit_fence_user_only() {
    instructions::sfence_vma_asid(0);
}

/// Serializes edits to the kernel's live tables across harts, at aarch64's lock rank.
static KERNEL_MMU: crate::sync::InterruptSafeMutualExclusionLock<()> =
    crate::sync::InterruptSafeMutualExclusionLock::new(crate::sync::rank::KERNEL_MMU, ());

/// The kernel's live page tables, as a `Mapper` rooted at `KERNEL_ROOT`, which every hart shares,
/// drawing new tables from `alloc`.
///
/// Call only while holding [`KERNEL_MMU`].
#[allow(clippy::type_complexity)]
fn kernel_mapper<A: FnMut() -> Option<PhysicalMemoryAddress>>(
    alloc: A,
) -> Mapper<A, fn(PhysicalMemoryAddress) -> *mut PageTable, Format> {
    let root = PhysicalMemoryAddress::new(KERNEL_ROOT.load(Ordering::Relaxed));
    // SAFETY: `root` is the fine kernel table built by `initialize`; the direct map makes
    // `phys_to_ptr` valid for every table frame.
    unsafe { Mapper::new(root, Half::High, alloc, phys_to_ptr) }
}

/// Map one page into the kernel's own (high-half) address space, then take the step
/// [`flush_new_leaf`] describes. A failed map that created a table sweeps too.
///
/// Takes [`KERNEL_MMU`].
pub(crate) fn map_page(
    va: VirtualCpuAddress,
    pa: PhysicalMemoryAddress,
    flags: Flags,
) -> Result<(), MapError> {
    let _guard = KERNEL_MMU.lock(); // exclusive: two harts must not mutate the tables at once
    let mut table_created = false;
    let result = kernel_mapper(|| {
        let frame = memory::alloc().map(|f| f.physical_address());
        table_created |= frame.is_some();
        frame
    })
    .map(va, pa, flags);
    if result.is_ok() {
        flush_new_leaf(va, table_created);
    } else if table_created {
        flush_every_translation();
    }
    result
}

/// Sweep every translation, on this hart and on every other online hart.
fn flush_every_translation() {
    super::fence_every_hart(instructions::sfence_vma_all, |others| {
        super::sbi_remote_sfence_vma(others, 0, super::remote_fence::SBI_RFENCE_ALL);
    });
}

/// What follows making a user address space's entries visible to a hart that may walk them:
/// [`flush_every_translation`].
pub(crate) fn synchronize_user_tables() {
    flush_every_translation();
}

/// What follows making the leaf for `va` valid.
///
/// A hart may keep using the invalid entry until `sfence.vma` (privileged specification,
/// "Supervisor Memory-Management Fence Instruction"), so the page is flushed here and on every
/// other online hart. `sfence.vma` with an address orders leaf entries only. So when the map
/// created a table, a non-leaf entry changed and every translation is swept, with rs1 as x0 (same
/// section).
fn flush_new_leaf(va: VirtualCpuAddress, table_created: bool) {
    if table_created {
        #[cfg(test)]
        if va.get() == WATCHED_PAGE.load(Ordering::Relaxed) {
            WATCHED_PAGE_SWEEPS.fetch_add(1, Ordering::Relaxed);
        }
        flush_every_translation();
    } else {
        flush_tlb(va);
    }
}

/// The page the tests watch; 0 is none.
#[cfg(test)]
static WATCHED_PAGE: AtomicU64 = AtomicU64::new(0);
/// How often [`flush_tlb`] was asked for the watched page.
#[cfg(test)]
static WATCHED_PAGE_FLUSHES: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
/// How often [`flush_new_leaf`] swept for the watched page.
#[cfg(test)]
static WATCHED_PAGE_SWEEPS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// Remove one page at `va` from the kernel's space, invalidate it on every hart, and return the
/// frame, which the caller frees.
///
/// Takes [`KERNEL_MMU`].
pub(crate) fn unmap_page(va: VirtualCpuAddress) -> Result<PhysicalMemoryAddress, MapError> {
    let _guard = KERNEL_MMU.lock(); // exclusive: see map_page
    let (pa, flush) = kernel_mapper(table_frame).unmap(va)?;
    flush.flush(flush_tlb);
    Ok(pa)
}

/// Invalidate `va`'s translation, for every ASID, on every online hart. Discharges a
/// `page_tables::TranslationLookasideBufferFlush`.
///
/// `sfence.vma` orders the preceding page-table write and completes locally, so the local fence
/// needs no barrier. Other harts get an SBI RFENCE once they are online.
pub(crate) fn flush_tlb(va: VirtualCpuAddress) {
    #[cfg(test)]
    if va.get() == WATCHED_PAGE.load(Ordering::Relaxed) {
        WATCHED_PAGE_FLUSHES.fetch_add(1, Ordering::Relaxed);
    }
    super::fence_every_hart(
        || instructions::sfence_vma_page(va.get()),
        |others| super::sbi_remote_sfence_vma(others, va.get() as usize, PAGE_SIZE as usize),
    );
}

/// Whether paging is on: `satp`'s MODE field is not Bare (0). True from `boot.s`'s Sv39 switch on.
pub(crate) fn is_enabled() -> bool {
    read_satp() >> 60 != 0
}

/// Translate a kernel virtual address through the live kernel tables.
///
/// Takes [`KERNEL_MMU`].
pub fn translate(va: u64) -> Option<(PhysicalMemoryAddress, Flags)> {
    let _guard = KERNEL_MMU.lock();
    kernel_mapper(table_frame).translate(VirtualCpuAddress::new(va))
}

/// Translate a user virtual address through the currently installed address space.
pub fn translate_user(va: u64) -> Option<(PhysicalMemoryAddress, Flags)> {
    translate_at(current_root_pa(), va)
}

/// The live `satp` and the leaf a walk of it finds for `va` now, for the user-fault report.
///
/// A `satp` that is not the thread's own says the wrong space was live; a leaf that permits the
/// access says the refusal came from something cached. Read after the fault (`classify`'s BUGS).
///
/// Name: provisional (lane maintainer/ntp-c906-flake, 2026-10-13 UTC).
pub fn installed_satp_and_leaf(va: u64) -> (u64, Option<Flags>) {
    (read_satp(), translate_in_either_half(va).map(|(_, f)| f))
}

/// Whether `va` has any translation in the space installed on this hart, in either half, for the
/// fault classifier.
///
/// Both halves, because a user thread reaching for kernel memory names a high-half address, which
/// the process root carries ([`share_kernel_half`]).
pub(crate) fn is_mapped_in_current_space(va: u64) -> bool {
    let root = current_root_pa();
    // SAFETY: `root` is the live installed root; the direct map makes `phys_to_ptr` valid; a
    // translate allocates nothing, so the `|| None` allocator is never called.
    let half = |h| unsafe { Mapper::<_, _, Format>::new(root, h, || None, phys_to_ptr) };
    let va = VirtualCpuAddress::new(va);
    half(Half::Low).translate(va).is_some() || half(Half::High).translate(va).is_some()
}

/// Whether kernel address `va` is mapped, asked without taking [`KERNEL_MMU`], for fault handlers
/// whose lock holder may be the thread that just died.
///
/// Walks this hart's installed root, which carries the kernel half ([`share_kernel_half`]).
///
/// Name: provisional (2026-08-17): calef has not ruled on it.
pub fn is_mapped(va: u64) -> bool {
    let root = current_root_pa();
    // SAFETY: `root` is the live installed root; the direct map makes `phys_to_ptr` valid; a
    // translate allocates nothing, so the `|| None` allocator is never called.
    let mapper = unsafe { Mapper::<_, _, Format>::new(root, Half::High, || None, phys_to_ptr) };
    mapper.translate(VirtualCpuAddress::new(va)).is_some()
}

/// Copy the kernel root's top-level entries 256..512 into the fresh process root at `root`, so one
/// `satp` sees the user low half and the whole shared kernel high half.
///
/// Called by `user::AddressSpace` right after it allocates a root. See nifeos/record:notes/riscv-port/memory.md.
///
/// A kernel map made after the first process root must not need a new top-level entry, since
/// existing roots hold copies. Thread stacks fit in one: [`crate::sched::MAXIMUM_THREADS`] slots of
/// `STACK_SLOT_SPAN` are under 1 GiB.
pub(crate) fn share_kernel_half(root: PhysicalMemoryAddress) {
    let kernel_root = KERNEL_ROOT.load(Ordering::Relaxed);
    // SAFETY: both are page-aligned root tables reachable through the direct map. We copy only the
    // high-half entries; the low half stays zero for the process's own user mappings.
    unsafe {
        let dst = &mut (*phys_to_ptr(root)).entries;
        let src = &(*phys_to_ptr(PhysicalMemoryAddress::new(kernel_root))).entries;
        debug_assert!(
            src[(THREAD_STACK_AREA >> 30) as usize % page_tables::ENTRIES] & 1 != 0,
            "a process root copied the kernel half before the thread stack entry was valid"
        );
        dst[256..page_tables::ENTRIES].copy_from_slice(&src[256..page_tables::ENTRIES]);
    }
}

/// Print a human summary of the kernel's mapping for the machine description: `satp`, the kernel
/// root and the live root.
#[cfg_attr(
    any(test, feature = "system_tests", feature = "bench"),
    allow(dead_code)
)]
pub(crate) fn print_summary() {
    crate::println!(
        "  mmu              : Sv39 {}, one satp, kernel high half at {:#018x}",
        if is_enabled() {
            "on, fine-grained W^X tables installed"
        } else {
            "OFF (still on the boot map)"
        },
        KERNEL_VA_BASE,
    );
    crate::println!(
        "                  : kernel root {:#018x}, live satp root {:#018x}",
        KERNEL_ROOT.load(Ordering::Relaxed),
        current_root_pa().get(),
    );
}

#[cfg(test)]
mod tests;

/// Proofs of the logic around `satp`, against stubs of `csrr satp`, `csrw satp` and `sfence.vma`.
///
/// The stubs model the hardware from the privileged specification, unchecked against silicon, and
/// the proofs hold only under that model. See nifeos/record:notes/riscv-port/memory.md and
/// nifeos/record:notes/kernel-proofs/stubbing-an-instruction.md.
#[cfg(kani)]
mod proofs;
