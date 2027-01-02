//! **Loading an image**: checking an ELF against the image band, mapping its segments and the
//! timebase page, and finding a program in the initial ramdisk. See nifeos/record:notes/user-address-spaces.md.
//!
//! Name: provisional (milestone 872's lane, 2026-10-11 UTC; §281 (the kernel's user-mode file
//! splits into child modules of `user`)).

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;

// The timebase page stays above every band of the address-space map, so a program's image, stack,
// heap or windows can never be placed over it. Checked here, where both are linked, and not in the
// page's own crate, which knows nothing of the map; each architecture's build checks its own
// address. aarch64 has no such page: `CNTFRQ_EL0` is open to EL0.
#[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
const _: () = assert!(
    moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS.get()
        >= moho_abi::layout::CODE_MODEL_CEILING_VIRTUAL_ADDRESS.get()
);

/// Why a binary was refused.
///
/// **A bad user program must not be a kernel panic.** Every one of these is a thing a file can
/// simply *say*, and the answer is to decline and kill the thread, not to take the machine down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// The file is not an aarch64 static ELF we are willing to run. See `static_elf::Error`.
    NotLoadable(static_elf::Error),

    /// It asked to be loaded somewhere it may not go.
    ///
    /// **Including a KERNEL address.** An ELF gets to name its own load address, so this is
    /// exactly the thing a hostile binary tries: ask to be mapped over the kernel. It is
    /// refused by construction rather than by a check, because the `Mapper` is built with
    /// `Half::Low` and a high address is not a thing it can express (`MapError::WrongHalf`).
    Unmappable(MapError),

    /// **It does not fit the address-space map's image band**: too large, which names the image's
    /// end and the stack's base, or linked somewhere else entirely (milestone 206, DECISIONS §171
    /// (where a program image starts) option A). Refused before a page is mapped. Its `Display` is
    /// the sentence the boot prints.
    Misplaced(moho_abi::layout::Error),

    /// **The spawner's window list cannot be written as a startup page**: a duplicate kind, a
    /// malformed window or too many of them. A spawner bug rather than a bad file, refused before
    /// the program runs rather than handed a page a reader could misread. Name provisional.
    StartupPage(startup_page_contract::Refusal),
}

impl core::fmt::Display for LoadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            LoadError::Misplaced(p) => write!(f, "{p}"),
            other => write!(f, "{other:?}"),
        }
    }
}

/// **Refuse an image the address-space map has no room for**, before anything is mapped.
///
/// An image that starts in the kernel's half is left to the `Mapper`, which refuses a kernel-half
/// address by construction (`MapError::WrongHalf`) and must keep being the thing that does:
/// `an_elf_that_asks_to_be_loaded_over_the_kernel_is_refused` proves the construction, and a band
/// check in front of it would prove only the check. Every other image the map has no room for,
/// including one linked for the old layout at `0x40_0000`, is refused here.
fn check_image_band(elf: &Elf) -> Result<(), LoadError> {
    let mut lo = u64::MAX;
    let mut hi = 0;
    for seg in elf.segments() {
        let pages = seg.page_range(FRAME_PAGE_BYTES);
        lo = lo.min(pages.start);
        hi = hi.max(pages.end);
    }
    if lo == u64::MAX || mmu::KERNEL_VA_BASE <= lo {
        return Ok(());
    }
    moho_abi::layout::check_image(
        memory_address_kinds::VirtualCpuAddress::new(lo),
        memory_address_kinds::VirtualCpuAddress::new(hi),
    )
    .map_err(LoadError::Misplaced)
}

/// Parse an ELF, build an address space, and put it in memory. Do **not** run it.
///
/// `image` is the ELF, `windowed` is how many pages the caller will map into the new space itself
/// (zero for none), and `windows` is the list the startup page carries, which this maps read-only
/// at `startup_page_contract::PAGE_VIRTUAL_ADDRESS` in every space it builds, empty or not. Returns
/// the space and the entry point, or the [`LoadError`] that refused the image. Split from [`run`] because this is the part that can fail, and a test can call it
/// without dying.
///
/// Mapped windows cost table and log pages out of this space's own region, so the budget charges
/// `windowed` here, less [`WINDOW_IN_OVERHEAD`], rather than asking each caller to widen it. See
/// nifeos/record:notes/user-address-spaces.md.
pub fn load(
    image: &[u8],
    windowed: u64,
    windows: &[startup_page_contract::Window],
) -> Result<(AddressSpace, u64), LoadError> {
    let elf = Elf::parse_with(image, static_elf::NATIVE_MACHINE, FRAME_PAGE_BYTES)
        .map_err(LoadError::NotLoadable)?;
    build_space(&elf, windowed, windows)
}

/// **Build the address space for a parsed image**: [`load`] after the parse, with the arguments,
/// result and refusals [`load`] states.
///
/// Separate and never inlined so the parse does not run on top of this frame:
/// `script/stack-depth-check` walks the thread-stack chain through it.
#[inline(never)]
fn build_space(
    elf: &Elf,
    windowed: u64,
    windows: &[startup_page_contract::Window],
) -> Result<(AddressSpace, u64), LoadError> {
    check_image_band(elf)?;

    // Counted from the file before anything is carved: a binary that lies about its size exhausts
    // its own region and fails to map, spending nobody else's memory.
    let content: u64 = elf
        .segments()
        .map(|seg| {
            let pages = seg.page_range(FRAME_PAGE_BYTES);
            (pages.end - pages.start) / FRAME_BYTES
        })
        .sum::<u64>()
        + 1
        + STARTUP_PAGE_COST
        + (windowed / 512 + crate::revoke::log_pages_for(windowed))
            .saturating_sub(WINDOW_IN_OVERHEAD);

    let mut space =
        AddressSpace::new(content).ok_or(LoadError::Unmappable(MapError::OutOfPageFrames))?;

    map_segments_in_band(&mut space, elf)?;
    map_fixed_pages(&mut space, windows)?;

    Ok((space, elf.entry()))
}

/// **Map the pages every loaded program gets whatever its image says**: the user stack page, the
/// startup page carrying `windows`, and on `x86_64` and `riscv64` the timebase page. Refuses with
/// the [`LoadError`] of the mapping or the startup page that failed.
///
/// Separate and never inlined so these mappings' temporaries are not live across the segment loop,
/// which `script/stack-depth-check` walks on the thread-stack chain.
#[inline(never)]
fn map_fixed_pages(
    space: &mut AddressSpace,
    windows: &[startup_page_contract::Window],
) -> Result<(), LoadError> {
    space
        .map_new(VirtualCpuAddress::new(USER_STACK_VA), Flags::user_data())
        .map_err(LoadError::Unmappable)?;

    // The startup page, read-only to the program and written here through the direct map before
    // anything runs in the space, so it has one writer and no reader yet.
    let page = space
        .map_new(
            VirtualCpuAddress::new(startup_page_contract::PAGE_VIRTUAL_ADDRESS),
            Flags::user_read_only_data(),
        )
        .map_err(LoadError::Unmappable)?;
    startup_page_contract::write(page, windows).map_err(LoadError::StartupPage)?;

    // The timebase page: `user_mode_runtime::counter_ticks()`'s rate where there is no `CNTFRQ_EL0` to read
    // (`x86_64` measures it, `riscv64` reads it from the device tree). Mapped rather than carved,
    // so it spends none of `content`.
    #[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
    if let Some(phys) = timebase_page_phys() {
        space
            .map_physical(
                moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS,
                phys,
                Flags::user_read_only_data(),
                crate::revoke::PageMapSource::NoCapability,
            )
            .map_err(LoadError::Unmappable)?;
    }

    Ok(())
}

/// **What the startup page costs a space's region**: the page itself, and the two tables under
/// it (the table for its gigabyte and the one for its 2 MiB), since nothing else a kernel-loaded
/// program maps shares them unless it has pair pages. Charged here and not left to
/// `AS_OVERHEAD`'s margin, which other windows already lean on. Name provisional.
const STARTUP_PAGE_COST: u64 = 3;

/// **The timebase page's one physical frame**, written once and mapped read-only into every process
/// on `x86_64` and `riscv64`, since the rate does not change while the machine runs. aarch64 needs
/// none: `CNTFRQ_EL0` is architected and open to EL0.
///
/// `None` only if the frame allocator is out of memory. If the rate has not resolved yet the frame
/// stays zeroed, which [`moho_abi::counter_frequency::CounterFrequencyPage::hertz`] reads as unknown.
#[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
fn timebase_page_phys() -> Option<PhysicalMemoryAddress> {
    use core::sync::atomic::{AtomicU64, Ordering};
    static PAGE_PHYS: AtomicU64 = AtomicU64::new(0);

    let cached = PAGE_PHYS.load(Ordering::Acquire);
    if cached != 0 {
        return Some(PhysicalMemoryAddress::new(cached));
    }

    // `alloc_zeroed`: only the first bytes are written, and the whole frame is mapped into every
    // process on this architecture.
    let phys = crate::memory::alloc_zeroed()?.physical_address();
    let dst = mmu::phys_to_virt(phys).get() as *mut u8;
    // `build_page` refuses a rate outside the plausible band, which `frequency_checked` never
    // answers; a refusal would leave the frame zeroed, as an unmeasured rate does.
    match crate::arch::timer::frequency_checked().map(moho_abi::counter_frequency::build_page) {
        Some(Ok(bytes)) => {
            // SAFETY: `dst` names a freshly allocated frame, reachable through the direct map and
            // owned by nobody else yet; `bytes` is `PAGE_CONTENT_BYTES` (16) bytes, far under the frame's
            // `FRAME_BYTES`, so the copy does not run past it.
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
        }
        // Not yet measured: the frame stays zero, which reads as unknown.
        // SAFETY: as the arm above: `dst` names a freshly allocated, exclusively owned frame, and
        // `PAGE_CONTENT_BYTES` is far under `FRAME_BYTES`.
        _ => unsafe {
            core::ptr::write_bytes(dst, 0, moho_abi::counter_frequency::PAGE_CONTENT_BYTES);
        },
    }

    PAGE_PHYS.store(phys.get(), Ordering::Release);
    Some(phys)
}

/// Map the timebase page into `space`, for a process the kernel builds by hand rather than through
/// [`load`].
///
/// [`spawn_elf_child_builder`] and the test harnesses that hand a narrowed archive to one program
/// build their spaces this way, and `load`'s own mapping reaches none of them. One function, so
/// every such site maps the page the same way; see nifeos/record:notes/user-address-spaces.md.
#[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
pub fn map_timebase_page(space: &mut AddressSpace) -> Result<(), MapError> {
    if let Some(phys) = timebase_page_phys() {
        space.map_physical(
            moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS,
            phys,
            Flags::user_read_only_data(),
            crate::revoke::PageMapSource::NoCapability,
        )?;
    }
    Ok(())
}

/// Lay an ELF's loadable segments into `space`, honouring their permissions exactly; the
/// progenitor's userspace loader mirrors it. A read-only segment gets `user_read_only_data`, not
/// `user_data`, and `.bss` is free because `map_new` zeroes every page.
pub fn map_segments(space: &mut AddressSpace, elf: &Elf) -> Result<(), LoadError> {
    // Enforced here as well as in [`build_space`], which checks before it sizes a region so a huge
    // image is told it is too large rather than that memory ran out.
    check_image_band(elf)?;
    map_segments_in_band(space, elf)
}

/// [`map_segments`] after its band check, for [`build_space`], which has made that check already.
/// A separate function so the check's frame and the mapping loop's do not stack: the deepest kernel
/// thread chain on aarch64 runs through here, and with both frames on it the chain no longer fits
/// the thread stack (`script/stack-depth-check`).
fn map_segments_in_band(space: &mut AddressSpace, elf: &Elf) -> Result<(), LoadError> {
    #[cfg(feature = "coverage")]
    {
        space.instrumented = elf
            .segments()
            .any(|seg| coverage_wire::contains_marker(seg.data()));
    }
    for seg in elf.segments() {
        let flags = if seg.is_executable() {
            Flags::user_code()
        } else if seg.is_writable() {
            Flags::user_data()
        } else {
            Flags::user_read_only_data()
        };

        let pages = seg.page_range(FRAME_PAGE_BYTES);
        let mut va = pages.start;
        while va < pages.end {
            let page = space
                .map_new(VirtualCpuAddress::new(va), flags)
                .map_err(LoadError::Unmappable)?;

            // Which of the file's bytes land in this page? An intersection, because `p_vaddr`
            // need not be page-aligned.
            let file_lo = seg.virtual_address();
            let file_hi = seg.virtual_address() + seg.data().len() as u64;
            let lo = va.max(file_lo);
            let hi = (va + FRAME_BYTES).min(file_hi);
            if lo < hi {
                let dst = (lo - va) as usize;
                let src = (lo - file_lo) as usize;
                let n = (hi - lo) as usize;
                page[dst..dst + n].copy_from_slice(&seg.data()[src..src + n]);
            }

            if seg.is_executable() {
                sync_icache(page.as_ptr() as u64, FRAME_BYTES as usize);
            }
            va += FRAME_BYTES;
        }
    }
    Ok(())
}

/// The program QEMU loaded into RAM for us, found via the device tree.
///
/// **The same road Linux's initramfs travels.** Nothing about this binary is known to the kernel
/// at build time: QEMU put a file somewhere in RAM and wrote the address into
/// `/chosen/linux,initrd-start`, and `memory::initialize` read it there and told the frame
/// allocator to keep its hands off. That reservation was written at milestone 3 (hand out physical
/// memory, and detect a smashed stack), for this.
///
/// Name: ratified 2026-10-12 (calef, #1998, milestone 139 (drive the unsafe count down) round 11).
/// His words: "B for #1998." Refused `initrd` (the foreign spelling, which stops at the boundary
/// where it arrives).
#[cfg_attr(feature = "bench", allow(dead_code))] // the bench boot runs no user programs
pub fn initial_ramdisk() -> Option<&'static [u8]> {
    let (start, size) = memory::initial_ramdisk_region()?;

    // SAFETY: the region came from the device tree, it is inside RAM, the frame allocator has
    // been told it is forbidden, and the direct map names it. Nothing else will ever write here.
    Some(unsafe {
        core::slice::from_raw_parts(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(start)).get() as *const u8,
            size as usize,
        )
    })
}

/// **Whether an initial ramdisk of `bytes` fits its window** on the address-space map, which holds
/// [`INITIAL_RAMDISK_MAXIMUM_BYTES`] up to the next runtime window. The decision of
/// [`require_initial_ramdisk_fits`] without the halt, so a test can ask it.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/initial-ramdisk-bound.
pub(crate) fn initial_ramdisk_fits(bytes: u64) -> bool {
    bytes <= INITIAL_RAMDISK_MAXIMUM_BYTES
}

/// **Halt unless the initial ramdisk fits its window**, as `moho_abi` says a kernel does. Called with
/// the archive's length before anything maps it into a process, because the pages past [`INITIAL_RAMDISK_MAXIMUM_BYTES`] would land on the next runtime window.
/// One line names the size and the bound, and the boot thread leaves the scheduler the way a
/// measurement refusal does (`crate::trust::require`). `initial_ramdisk_writer` refuses such an
/// archive at build time; this holds an archive from anywhere else to the same bound.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/initial-ramdisk-bound.
// Called by `boot_progenitor` and `spawn_elf_child_builder`; a configuration that reaches neither
// (a `bench`, `soak_test`, `job_mix`, `disk_throughput` or `network_bench` boot) leaves it unused.
#[cfg_attr(
    any(
        feature = "bench",
        feature = "soak_test",
        feature = "job_mix",
        feature = "disk_throughput",
        feature = "network_bench"
    ),
    allow(dead_code)
)]
pub(crate) fn require_initial_ramdisk_fits(bytes: u64) {
    if initial_ramdisk_fits(bytes) {
        return;
    }
    crate::println!();
    crate::println!(
        "  INITIAL RAMDISK REFUSED: the archive is {bytes} bytes, larger than the \
         {INITIAL_RAMDISK_MAXIMUM_BYTES} bytes its window holds; halting rather than mapping it"
    );
    crate::sched::exit();
}

/// The bytes of the program named `name` inside the initial ramdisk archive (milestone 19f (run a
/// real workload)). The initial ramdisk is a nifefs image carrying the progenitor plus the programs
/// it loads. The milestone tour and the kernel-side service demos ask for whichever program they
/// wire, by name, one program per demo. [`spawn_elf_child_builder`] and [`boot_progenitor`] instead
/// take the whole archive, because the progenitor parses the rest itself.
/// Returns `None` if there is no initial ramdisk, it will not parse, or it holds no such program.
// Used by the milestone tour, the kernel-wired virtio/console/shell demos, and the tests that load
// a user program; dead only in the bench boot, which runs no user programs.
#[cfg_attr(feature = "bench", allow(dead_code))]
pub fn program(name: &str) -> Option<&'static [u8]> {
    nifefs::Fs::parse(initial_ramdisk()?).ok()?.read(name)
}

/// The largest initial ramdisk the address-space map holds, which [`require_initial_ramdisk_fits`]
/// holds the archive to. `moho_abi`'s, so the writer and the kernel read one number.
use moho_abi::layout::INITIAL_RAMDISK_MAXIMUM_BYTES;
/// Where the kernel maps the initial ramdisk read-only into the progenitor's address space
/// (milestone 19d): the progenitor reads the ELF to parse it here. A runtime window on the
/// address-space map (milestone 206 (a program image has under 896 KiB)): the kernel places it for
/// a program that did not choose the address.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(unused_imports))]
// becomes the boot path at 19d.2; test-driven until then
pub use moho_abi::layout::INITIAL_RAMDISK_VIRTUAL_ADDRESS;

#[cfg(test)]
mod tests {
    //! The initial ramdisk's bound, decided without the halt.

    use super::*;

    /// The window holds exactly [`INITIAL_RAMDISK_MAXIMUM_BYTES`]: the bound fits, a byte more does
    /// not, and the archive this run was handed fits.
    #[test_case]
    fn the_initial_ramdisk_window_holds_exactly_its_maximum() {
        assert!(initial_ramdisk_fits(0));
        assert!(initial_ramdisk_fits(INITIAL_RAMDISK_MAXIMUM_BYTES));
        assert!(!initial_ramdisk_fits(INITIAL_RAMDISK_MAXIMUM_BYTES + 1));
        assert!(!initial_ramdisk_fits(u64::MAX));
        if let Some((_, length)) = memory::initial_ramdisk_region() {
            assert!(initial_ramdisk_fits(length));
        }
    }
}
