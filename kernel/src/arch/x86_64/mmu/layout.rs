//! **Where things are**: the kernel half's PML4 slots, the kernel image's base, the direct map and
//! its two translations, the thread-stack area, and the fixed physical addresses of the devices
//! every PC has.
//!
//! The kernel half follows OpenBSD amd64's order (`sys/arch/amd64/include/pmap.h` 1.95 and
//! `vmparam.h` 1.27): the image in the last slot, a direct-map window drawn below it, and kernel
//! space from slot 256. OpenBSD's window is 35 slots directly under the image, with no guard slots;
//! the guards and the 131-slot window are nife's own. [`KERNEL_HALF`] lists every region from the
//! top down: the image at slot 511 (`L4_SLOT_KERNBASE`), a guard at 510, the direct-map window at
//! 379 to 509, a guard at 378, nothing at 258 to 377, a guard at 257 and the stacks at 256
//! (`L4_SLOT_KERN`). The assertions under it hold four rules at build time: every region is
//! canonical and in the kernel half, no two overlap, a guard slot separates each pair, and the
//! image sits where the code model puts it. `boot.s` draws the direct map's start at random, as
//! OpenBSD's `locore0.S` does from `pmap_direct_rand`; [`DIRECT_MAP_START_CHOICES`] says how. See
//! nifeos/record:notes/x86-port/kernel-page-tables.md.
//!
//! Name: provisional (lane `maintainer/last-three-over-2000`, 2026-10-12 UTC), for the module and
//! the file. Every slot constant below is provisional too (lane `bsd-x86-64-kernel-layout`,
//! milestone 161 (the `x86_64` kernel port)).

use core::sync::atomic::{AtomicU64, Ordering};

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

/// The bytes one PML4 slot maps: 512 GiB.
const PML4_SLOT_BYTES: u64 = 1 << 39;

/// The first slot of the kernel half: the one whose addresses have bit 47 set.
const KERNEL_HALF_FIRST_SLOT: u64 = 256;

/// The canonical virtual address of PML4 slot `slot`'s first byte. A kernel-half slot has bit 47
/// set, so bits 63 to 48 are its sign extension, all ones.
const fn slot_address(slot: u64) -> u64 {
    let address = slot * PML4_SLOT_BYTES;
    if slot >= KERNEL_HALF_FIRST_SLOT {
        address | 0xffff_0000_0000_0000
    } else {
        address
    }
}

/// The base of the kernel **image**'s virtual addresses.
///
/// **Fixed at 0xffffffff80000000 by the target's code model**, not chosen for taste: see
/// link-x86_64.ld. It decomposes as PML4[511], PDPT[510], PD[0], which is why `boot.s` can alias
/// the first gigabyte into the high half with a single PDPT entry.
///
/// This is deliberately **not** where physical memory is mapped; see [`direct_map_base`].
pub const KERNEL_VA_BASE: u64 = 0xffff_ffff_8000_0000;

/// The image's slot: the top one, where OpenBSD puts its own (`L4_SLOT_KERNBASE`).
const KERNEL_IMAGE_SLOT: u64 = 511;

/// **How many PML4 slots the direct map spans: 4, which is 2 TiB, OpenBSD's
/// `DIRECT_MAP_PML4_SLOTS`.**
///
/// The map covers physical 0 up to [`DIRECT_MAP_BYTES`], so it bounds the RAM nife can use and the
/// highest device register it can reach. 2 TiB is over 8000 times the suite's 256 MiB machines and
/// over a hundred times xenon's 16.7 GiB, and RAM above it is clipped, as OpenBSD clips it
/// (`machdep.c`'s `max_dm_size`), rather than mapped. The half has room for a wider map: at 128
/// starts the window fits up to 125 slots, so a larger machine changes this one constant.
///
/// Name: provisional (lane `bsd-x86-64-kernel-layout`).
pub(crate) const DIRECT_MAP_SLOTS: u64 = 4;

/// The bytes the direct map covers, physical 0 up to this.
pub(crate) const DIRECT_MAP_BYTES: u64 = DIRECT_MAP_SLOTS * PML4_SLOT_BYTES;

/// **How many first slots `boot.s` chooses among: 128, 7 bits of placement.** A power of two, so
/// the draw is a mask, as OpenBSD's `DIRECT_MAP_START_MASK` is. OpenBSD chooses among 32, 5 bits,
/// and `pmap.h` gives no reason. 128 is the largest power of two whose window fits in the half
/// beside the image, the stacks and the guards. The draw is `RDRAND` mixed with the time-stamp
/// counter, or the counter alone on a processor without `RDRAND`, which is weak;
/// [`direct_map_draw_used_rdrand`] says which, and the boot prints it.
///
/// Name: provisional (lane `bsd-x86-64-kernel-layout`).
pub(crate) const DIRECT_MAP_START_CHOICES: u64 = 128;

/// The mask `boot.s` applies to its random draw.
pub(crate) const DIRECT_MAP_START_MASK: u64 = DIRECT_MAP_START_CHOICES - 1;

/// The window the direct map is placed in: room for the map at every start, which is OpenBSD's
/// `DIRECT_MAP_RESERVED_PML4_SLOTS`.
const DIRECT_MAP_WINDOW_SLOTS: u64 = DIRECT_MAP_SLOTS + DIRECT_MAP_START_CHOICES - 1;

/// The window's first slot, derived from the top: below the image, one guard slot, then the window.
///
/// Name: provisional (lane `bsd-x86-64-kernel-layout`).
pub(crate) const DIRECT_MAP_WINDOW_FIRST_SLOT: u64 =
    KERNEL_IMAGE_SLOT - 1 - DIRECT_MAP_WINDOW_SLOTS;

/// **Where kernel thread stacks live, virtually** (`thread.rs`'s `STACK_AREA`): PML4[256], the
/// first slot of the kernel half, where OpenBSD's kernel area begins (`L4_SLOT_KERN`,
/// `VM_MIN_KERNEL_ADDRESS`).
///
/// The expression this once shared with the other architectures, `KERNEL_VA_BASE | 0x10_0000_0000`,
/// would be the identity here, because this `KERNEL_VA_BASE` already has every one of those bits
/// set, and would put every stack over `.text`.
///
/// Name: provisional (milestone 161, roadmap item 4).
pub const THREAD_STACK_AREA: u64 = slot_address(THREAD_STACK_SLOT);

/// The stack area's slot.
const THREAD_STACK_SLOT: u64 = KERNEL_HALF_FIRST_SLOT;

/// One region of the kernel half: `slots` PML4 slots from `first`.
struct Region {
    first: u64,
    slots: u64,
}

/// **Every region of the kernel half, from the top of the address space down.** A slot no region
/// names is unmapped. The assertions below read this table, so a region added anywhere else is a
/// region no assertion checks.
const KERNEL_HALF: [Region; 3] = [
    // The kernel image.
    Region {
        first: KERNEL_IMAGE_SLOT,
        slots: 1,
    },
    // The direct-map window.
    Region {
        first: DIRECT_MAP_WINDOW_FIRST_SLOT,
        slots: DIRECT_MAP_WINDOW_SLOTS,
    },
    // The thread stacks.
    Region {
        first: THREAD_STACK_SLOT,
        slots: 1,
    },
];

const _: () = {
    let mut i = 0;
    while i < KERNEL_HALF.len() {
        let r = &KERNEL_HALF[i];
        assert!(r.slots > 0, "a region of no slots");
        assert!(
            r.first >= KERNEL_HALF_FIRST_SLOT && r.first + r.slots <= 512,
            "every region lies in the kernel half, slots 256 to 511"
        );
        assert!(
            slot_address(r.first) >> 47 == 0x1_ffff,
            "every region is canonically high, or every address in it faults"
        );
        if i > 0 {
            let above = &KERNEL_HALF[i - 1];
            assert!(
                r.first + r.slots < above.first,
                "the table runs top down, no two regions overlap, and a guard slot separates each pair"
            );
        }
        i += 1;
    }
    assert!(
        (KERNEL_VA_BASE >> 39) & 0x1ff == KERNEL_HALF[0].first,
        "the image's slot is the one the code model fixes"
    );
    assert!(
        DIRECT_MAP_START_CHOICES.is_power_of_two(),
        "boot.s draws the start with a mask, which needs a power of two"
    );
    assert!(
        crate::sched::MAXIMUM_THREADS as u64 * crate::thread::STACK_SLOT_SPAN <= PML4_SLOT_BYTES,
        "every thread's stack fits the one stack slot, so none reaches the guard above it"
    );
};

/// **The base of the direct map: where physical address `pa` is readable as `pa + this`.**
///
/// Written once, by `boot.s`'s `_start_high`, before the first Rust instruction, from the slot the
/// 32-bit entry drew (see the module header). It is a slot boundary in the window, and never
/// changes after. `#[unsafe(no_mangle)]` because the assembly writes it by name.
///
/// Name: provisional (milestone 161 (the `x86_64` kernel port)). The tree's analogous name is
/// [`KERNEL_VA_BASE`], which is why this is `_BASE` too.
#[unsafe(no_mangle)]
static DIRECT_MAP_BASE: AtomicU64 = AtomicU64::new(0);

/// Whether `boot.s`'s draw for the direct map's start included `RDRAND`: 1 if it did, 0 if the
/// processor lacks it or it failed ten times, which leaves the time-stamp counter alone. Written by
/// `_start_high` next to [`DIRECT_MAP_BASE`].
///
/// Name: provisional (lane `bsd-x86-64-kernel-layout`).
#[unsafe(no_mangle)]
static DIRECT_MAP_DRAW_RDRAND: AtomicU64 = AtomicU64::new(0);

/// Whether the direct map's placement this boot drew on `RDRAND`, rather than the time-stamp
/// counter alone.
pub(crate) fn direct_map_draw_used_rdrand() -> bool {
    DIRECT_MAP_DRAW_RDRAND.load(Ordering::Relaxed) != 0
}

/// The direct map's base this boot: one relaxed load of a word nothing writes after boot, which
/// compiles to a plain `mov`.
///
/// Name: provisional (lane `bsd-x86-64-kernel-layout`).
#[inline(always)]
pub fn direct_map_base() -> u64 {
    DIRECT_MAP_BASE.load(Ordering::Relaxed)
}

/// The window's bounds as `(first byte, one past the last)`, for the test that the drawn base lies
/// inside it.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) const fn direct_map_window() -> (u64, u64) {
    (
        slot_address(DIRECT_MAP_WINDOW_FIRST_SLOT),
        slot_address(DIRECT_MAP_WINDOW_FIRST_SLOT + DIRECT_MAP_WINDOW_SLOTS),
    )
}

/// The kernel's view of physical address `pa`: its address in the direct map.
///
/// **Not for the kernel image's own frames.** The direct map skips them on purpose (a second,
/// writable alias of `.text` would undo W^X; `claims::direct_map_claims` step 1), so the result for
/// an image frame is unmapped and a read through it faults. Nor for `pa` at or above
/// [`DIRECT_MAP_BYTES`], which the map does not reach.
#[inline(always)]
pub fn phys_to_virt(pa: PhysicalMemoryAddress) -> VirtualCpuAddress {
    let pa = pa.get();
    debug_assert!(
        pa <= DIRECT_MAP_BYTES,
        "phys_to_virt({pa:#x}) lies past the direct map's end"
    );
    VirtualCpuAddress::new(pa + direct_map_base())
}

/// **Whether the direct map reaches the physical range `lo..hi`.** When it does not, this prints
/// one line naming `what` and saying it is left out, and returns false.
///
/// The initial ramdisk and the boot file pass here before anything records them
/// (`machine::reachable_loader_modules`), because past [`DIRECT_MAP_BYTES`] the kernel has no
/// address for them. A refused module is never recorded, reserved, mapped or read, so a module
/// past the map costs that module and not the boot.
///
/// OpenBSD's amd64 kernel never meets the ramdisk case: its ramdisk is an array inside the kernel
/// image (`rd_root_image`, `sys/dev/rd.c` 1.14). For memory past the map, `init_x86_64` discards
/// it (`sys/arch/amd64/amd64/machdep.c` 1.316, under `max_dm_size`), and this does the same with
/// a range the boot names: it is left out, and the boot line says so.
///
/// `hi` is one past the last byte; an empty range (`hi <= lo`) is reached when `hi` is. A caller
/// with a start and a size passes `start.saturating_add(size)`, so a size that wraps is refused
/// rather than read as a small range.
///
/// Name: provisional (lane `boot-claim-past-direct-map`).
pub(crate) fn direct_map_reaches(what: &str, lo: u64, hi: u64) -> bool {
    if hi <= DIRECT_MAP_BYTES {
        return true;
    }
    crate::println!(
        "  {what:<17}: {lo:#x}..{hi:#x} lies past the direct map's {} GiB; left out",
        DIRECT_MAP_BYTES >> 30,
    );
    false
}

/// Whether the direct map gives the physical range `[physical_start, physical_end)` an address of
/// its own: the range ends at or below [`DIRECT_MAP_BYTES`]. The thread-stack area has a top-level
/// slot of its own, so no stack address shares a direct-map address.
///
/// Name: provisional, minted by lane nifeos/nife#5401 (2026-12-26 UTC). The same name on all
/// three architectures.
pub(crate) const fn direct_map_address_is_own(_physical_start: u64, physical_end: u64) -> bool {
    physical_end <= DIRECT_MAP_BYTES
}

/// The physical address behind kernel virtual address `va`.
///
/// **Two branches, because this architecture has two kernel bases** (see the module header). An
/// address at or above [`KERNEL_VA_BASE`] is part of the kernel image, linked there by
/// link-x86_64.ld; anything else in the high half is a direct-map address. Both callers exist:
/// `memory::image_start` hands this a linker symbol, and `sched`/`kmem` hand it pointers that came
/// out of [`phys_to_virt`].
///
/// It is the exact inverse of [`phys_to_virt`] over the direct map. **Not for any other kernel
/// address.** Below the direct map's base, such as a thread stack's, the subtraction overflows and
/// panics in every build; past the map's end it would return a physical address the map does not
/// reach. A debug build names the address in either case.
#[inline(always)]
pub fn virt_to_phys(va: VirtualCpuAddress) -> PhysicalMemoryAddress {
    let va = va.get();
    PhysicalMemoryAddress::new(if va >= KERNEL_VA_BASE {
        va - KERNEL_VA_BASE
    } else {
        debug_assert!(
            va >= direct_map_base(),
            "virt_to_phys({va:#x}) lies below the direct map"
        );
        let pa = va - direct_map_base();
        debug_assert!(
            pa <= DIRECT_MAP_BYTES,
            "virt_to_phys({va:#x}) lies past the direct map's end"
        );
        pa
    })
}

/// COM1's I/O port on every x86 machine since the PC/AT, and on QEMU's `q35`. Not an address in the
/// memory space at all; see `arch/x86_64/port.rs` for what that means and why the console reaches it
/// through a different accessor than the other two architectures' UARTs.
pub(crate) const COM1_PORT: usize = 0x3f8;

/// The local APIC's default physical base. Relocatable through `IA32_APIC_BASE`, and nothing
/// relocates it; the constant is where the machine puts it at reset.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) const LOCAL_APIC_PHYS: u64 = 0xfee0_0000;

/// The IO APIC's default physical base on a PC-compatible machine, used only when the ACPI MADT
/// did not say. `interrupt_controller::io_apic_phys()` is what the machine actually reported, and
/// q35 reports
/// exactly this.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) const IO_APIC_PHYS: u64 = 0xfec0_0000;

/// **Where q35 puts the PCIe ECAM window**, QEMU's q35 default. Not mapped directly: the real
/// window comes from ACPI's MCFG through `memory::pci_regions()`. It stays as the value
/// `machine::print_acpi_summary` prints the MCFG's answer against, which on x86 is no equality
/// invariant: firmware places the window (OVMF at `0xe000_0000`, xenon at `0xf000_0000`), so the
/// two agree only on q35 under `SeaBIOS`. See nifeos/record:notes/x86-port/kernel-page-tables.md.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) const PCI_ECAM_PHYS: u64 = 0xb000_0000;

/// How many PCI buses of the ECAM window the kernel maps **before it has asked the machine**. One
/// bus is 1 MiB of configuration space, and the MCFG on the first real machine this port met
/// describes a hundred and twenty-eight of them.
///
/// **The floor, not the answer, since milestone 320.** `pci::ecam_buses()` is what the kernel maps
/// and reads: this value until `pci::survey` has run, and the topology the survey found afterwards.
/// The survey runs from `kernel_main` while the boot tables still cover the low 4 GiB
/// indiscriminately, which is the only window in the boot where every bus the MCFG describes is
/// readable; `map_everything` runs after it and maps what it found.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) const PCI_ECAM_BUSES: u16 = 1;

/// A page table at physical address `pa`, reached through the direct map.
pub fn phys_to_ptr(pa: PhysicalMemoryAddress) -> *mut page_tables::PageTable {
    phys_to_virt(pa).get() as *mut page_tables::PageTable
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The base `boot.s` drew is a slot boundary inside the window, with the whole map inside it
    /// too, and the two translations invert each other through it.
    #[test_case]
    fn the_direct_map_lies_on_a_slot_in_its_window() {
        let base = direct_map_base();
        let (window_start, window_end) = direct_map_window();
        assert_eq!(
            base % PML4_SLOT_BYTES,
            0,
            "the base is not a slot boundary: {base:#x}"
        );
        assert!(
            base >= window_start,
            "the base {base:#x} is below the window"
        );
        assert!(
            base + DIRECT_MAP_BYTES <= window_end,
            "the map from {base:#x} runs past the window's end {window_end:#x}"
        );
        assert_eq!(
            phys_to_virt(PhysicalMemoryAddress::new(0x1000)).get(),
            base + 0x1000
        );
        assert_eq!(
            virt_to_phys(phys_to_virt(PhysicalMemoryAddress::new(0x1000))),
            PhysicalMemoryAddress::new(0x1000)
        );
        assert_eq!(
            virt_to_phys(VirtualCpuAddress::new(KERNEL_VA_BASE + 0x1000)),
            PhysicalMemoryAddress::new(0x1000)
        );
    }

    /// The live kernel root holds the table's regions and nothing else in the kernel half: the
    /// stack slot, the four drawn direct-map slots and the image slot. Every guard, the empty
    /// slots and the rest of the window are absent.
    #[test_case]
    fn the_live_kernel_half_has_only_the_table_s_slots() {
        let root = super::super::kernel_map::KERNEL_ROOT.load(Ordering::Relaxed);
        assert_ne!(root, 0, "the fine kernel map is not installed yet");
        let first_drawn = (direct_map_base() >> 39) & 0x1ff;
        // SAFETY: `root` is the fine kernel table `initialize` built, one page of 512 entries,
        // and the direct map reaches it, as it reaches every table frame.
        let entries = unsafe {
            core::slice::from_raw_parts(
                phys_to_virt(PhysicalMemoryAddress::new(root)).get() as *const u64,
                512,
            )
        };
        for slot in 256..512u64 {
            let present = entries[slot as usize] & 1 != 0;
            let named = slot == THREAD_STACK_AREA >> 39 & 0x1ff
                || slot == KERNEL_IMAGE_SLOT
                || (first_drawn..first_drawn + DIRECT_MAP_SLOTS).contains(&slot);
            assert!(
                !present || named,
                "PML4 slot {slot} is present but no region names it"
            );
        }
        assert!(
            entries[first_drawn as usize] & 1 != 0,
            "the drawn slot {first_drawn} is absent"
        );
        assert!(
            entries[KERNEL_IMAGE_SLOT as usize] & 1 != 0,
            "the image slot is absent"
        );
    }

    /// The table in the module header, as numbers: the window is slots 379 to 509, the stacks are
    /// slot 256.
    #[test_case]
    fn the_slot_table_is_the_one_the_header_draws() {
        assert_eq!(DIRECT_MAP_WINDOW_FIRST_SLOT, 379);
        assert_eq!(
            DIRECT_MAP_WINDOW_FIRST_SLOT + DIRECT_MAP_WINDOW_SLOTS - 1,
            509
        );
        assert_eq!(THREAD_STACK_AREA, 0xffff_8000_0000_0000);
        assert_eq!(
            direct_map_window(),
            (0xffff_bd80_0000_0000, 0xffff_ff00_0000_0000)
        );
    }
}
