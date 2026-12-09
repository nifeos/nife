//! The RISC-V Sv39 format: three levels, 4 KiB pages, 39-bit virtual addresses. A PTE is a leaf
//! when any of R/W/X is set, and one RSW bit (9:8) carries "device memory", which base Sv39 lacks.
//!
//! ```text
//!  38      30 29      21 20      12 11         0
//! ┌──────────┬──────────┬──────────┬────────────┐
//! │ VPN[2]   │ VPN[1]   │ VPN[0]   │   offset   │
//! │  9 bits  │  9 bits  │  9 bits  │  12 bits   │
//! └──────────┴──────────┴──────────┴────────────┘
//! ```

use crate::{
    ACCESS_DEVICE, ACCESS_GLOBAL, ACCESS_KERNEL_EXEC, ACCESS_USER, ACCESS_USER_EXEC, ACCESS_WRITE,
    Flags, PageFormat, PageSize,
};

const V: u64 = 1 << 0; // Valid
const R: u64 = 1 << 1; // Readable
const W: u64 = 1 << 2; // Writable
const X: u64 = 1 << 3; // eXecutable
const U: u64 = 1 << 4; // User-accessible
const G: u64 = 1 << 5; // Global
const A: u64 = 1 << 6; // Accessed
const D: u64 = 1 << 7; // Dirty

/// Bit 8, one of the two RSW (reserved-for-software) bits. We use it to record device-typed memory,
/// which base Sv39 has no PTE encoding for (real hardware would use Svpbmt's bits 62:61). On QEMU's
/// `virt` the memory type actually comes from the physical address, so this bit is bookkeeping that
/// keeps the portable [`Flags`] round-trip exact rather than something the hardware reads.
const SW_DEVICE: u64 = 1 << 8;

/// The PPN occupies bits [53:10] of a PTE: 44 bits.
const PPN_SHIFT: u32 = 10;
const PPN_MASK: u64 = (1 << 44) - 1;

/// **A PTE's fields share no bit**: the PPN field (bits 53 to 10, written as a literal mask
/// because the encoder shifts a masked address into it, and the Kani harnesses and tests spell the
/// same positions as literals), V, and each of R, W, X, U, G, A, D and the software
/// device bit. Every `|` in `Sv39::attributes`, `table_entry`, `leaf_entry` and `is_block` joins words
/// from this list, so each is its own `^`, and the mutation exclusions for them name this
/// constant: the compiler checks what no test can.
///
/// Name: provisional, minted 2026-10-31 (UTC) by lane/954-paging-noise.
pub const THE_PAGE_TABLE_ENTRY_FIELDS_SHARE_NO_BIT: () = {
    assert_share_no_bit!(0x003f_ffff_ffff_fc00, V, R, W, X, U, G, A, D, SW_DEVICE);
};

/// The RISC-V Sv39 three-level page-table format (the RISC-V privileged architecture, "Sv39: Page-Based
/// 39-bit Virtual-Memory System"). Name provisional.
#[doc(alias = "RISC-V")]
#[doc(alias = "riscv64")]
pub struct Sv39;

impl Sv39 {
    /// Encode the permission/attribute bits (not the PPN or V) for a leaf with `flags`. A leaf is
    /// always readable (R), and we set A/D eagerly so the hardware never faults to update them (the
    /// Sv39 analog of always setting aarch64's Access Flag). D is set only for writable pages.
    const fn attributes(flags: Flags) -> u64 {
        let mut bits = R | A;
        if flags.is_writable() {
            bits |= W | D;
        }
        // Sv39 has one execute bit; the U bit decides at which privilege it applies (U-mode can
        // execute a U page, S-mode a non-U page, and never the other's). So the aarch64 PXN/UXN
        // split maps to X together with U.
        if flags.is_user_executable() || flags.is_kernel_executable() {
            bits |= X;
        }
        if flags.is_user_accessible() {
            bits |= U;
        }
        if flags.is_global() {
            bits |= G;
        }
        if flags.is_device() {
            bits |= SW_DEVICE;
        }
        bits
    }
}

impl PageFormat for Sv39 {
    const LEVELS: usize = 3;
    const SPLIT_SHIFT: u32 = 38;
    const LOW_HALF_MAPPING_END: u64 = 1 << Self::SPLIT_SHIFT;

    fn is_present(entry: u64) -> bool {
        entry & V != 0
    }

    fn entry_physical_address(entry: u64) -> u64 {
        ((entry >> PPN_SHIFT) & PPN_MASK) << 12
    }

    fn table_entry(physical_address: u64, _level: usize) -> u64 {
        // A pointer PTE: PPN plus V, and R=W=X=0 (that zero is what marks it a pointer, not a leaf).
        (((physical_address >> 12) & PPN_MASK) << PPN_SHIFT) | V
    }

    fn leaf_entry(physical_address: u64, flags: Flags) -> u64 {
        (((physical_address >> 12) & PPN_MASK) << PPN_SHIFT) | V | Self::attributes(flags)
    }

    fn leaf_flags(entry: u64) -> Flags {
        let mut access = 0;
        if entry & W != 0 {
            access |= ACCESS_WRITE;
        }
        if entry & U != 0 {
            access |= ACCESS_USER;
        }
        if entry & X != 0 {
            // Execute permission belongs to whichever privilege the U bit names.
            if entry & U != 0 {
                access |= ACCESS_USER_EXEC;
            } else {
                access |= ACCESS_KERNEL_EXEC;
            }
        }
        if entry & G != 0 {
            access |= ACCESS_GLOBAL;
        }
        if entry & SW_DEVICE != 0 {
            access |= ACCESS_DEVICE;
        }
        Flags::from_access(access)
    }

    /// A megapage (2 MiB, at level 1) or gigapage (1 GiB, at level 0): **the same leaf encoding at
    /// a higher level**, since Sv39 marks a leaf by R/W/X rather than by position. What changes is
    /// the PPN: its low 9 (megapage) or 18 (gigapage) bits must be zero, or the hardware raises a
    /// misaligned-superpage page fault, so the address is masked to the block's alignment.
    fn block_entry(physical_address: u64, flags: Flags, size: PageSize) -> Option<u64> {
        Some(Self::leaf_entry(
            physical_address & !(size.size_bytes() - 1),
            flags,
        ))
    }

    /// R, W or X set: a leaf, at whatever level. All three clear: a pointer.
    fn is_block(entry: u64) -> bool {
        entry & (R | W | X) != 0
    }
}

/// **Sv39 with T-Head's memory-type bits** (`XTheadMae`): the format a C906 or C910 walks once
/// firmware has set `MAEE` in `th.mxstatus`. Which firmware stage sets it on the TH1520 is not known
/// here: OpenSBI 1.9's `platform/generic/thead` writes no T-Head status register, and OpenBSD does
/// not read the bit, it infers the extension from `mvendorid`, `marchid` and `mimpid`. The core then
/// reads PTE bits 63:60, reserved in standard Sv39, on every leaf (SO, C, B, SH below), and the
/// specification lists no memory type with SO, C and B all clear. Bit 59 stays clear. The bits and the memory-type table come
/// from T-Head's `XTheadMae` specification (thead-extension-spec `xtheadmae.adoc`, version 1.0);
/// the values are OpenBSD's (`sys/arch/riscv64/riscv64/pmap.c` 1.49, `pmap_bootstrap`, with the
/// bits from `include/pte.h` 1.5): memory is C, B and SH (`pmap_pma`, the specification's cacheable
/// memory), a device SO and SH (`pmap_io`, its non-bufferable device), and pointer entries carry
/// none.
///
/// Everything else is delegated to [`Sv39`]; the kernel picks the type per machine at compile
/// time (`board_th1520`). See notes/paging.md, "T-Head memory types".
///
/// Name: provisional, milestone 89 (Scaleway EM-RV1)'s lane, 2026-10-06 (UTC).
#[doc(alias = "XTheadMae")]
#[doc(alias = "T-Head memory attribute extension")]
pub struct Sv39Mae;

/// Strongly ordered: no speculation, no reordering, which a device register needs.
const MAE_SO: u64 = 1 << 63;
/// Cacheable.
const MAE_C: u64 = 1 << 62;
/// Bufferable: writes may be merged and posted.
const MAE_B: u64 = 1 << 61;
/// `SH` in OpenBSD (`PTE_THEAD_SH`), which does not expand the name; the `XTheadMae` specification
/// names bit 60 `T`, trustable. OpenBSD sets it on every leaf.
const MAE_SH: u64 = 1 << 60;
/// The four memory-type bits and bit 59 below them, which a decoder must mask and a pointer must
/// never set.
const MAE_MASK: u64 = 0b11111 << 59;

/// **The memory-type bits share no bit with each other or with anything a standard Sv39 leaf
/// carries** (bits 53 and below: the PPN field, V, R, W, X, U, G, A, D, the software device bit).
/// So the `|` joins in `memory_type` and the one that adds the type to `Sv39`'s leaf and block
/// words are each their own `^`, and the mutation exclusions for them name this constant: the
/// compiler checks what no test can. The highest Sv39 bit is the PPN field's bit 53, asserted
/// below bit 59.
///
/// Name: provisional, minted 2026-10-31 (UTC) by lane/954-paging-noise.
pub const THE_MEMORY_TYPE_BITS_SHARE_NO_BIT: () = {
    assert_share_no_bit!(MAE_SO, MAE_C, MAE_B, MAE_SH);
    // Everything Sv39 writes sits below bit 54, and the type bits start at bit 60.
    assert!(MAE_MASK & 0x003f_ffff_ffff_ffff == 0);
    assert!(MAE_SO & 0x003f_ffff_ffff_ffff == 0);
    assert!(MAE_C & 0x003f_ffff_ffff_ffff == 0);
    assert!(MAE_B & 0x003f_ffff_ffff_ffff == 0);
    assert!(MAE_SH & 0x003f_ffff_ffff_ffff == 0);
};

impl Sv39Mae {
    /// The memory type for a leaf with `flags`. The RSW device bit [`Sv39`] already keeps is what
    /// decides, so the portable [`Flags::device`] is the one input on both formats.
    const fn memory_type(flags: Flags) -> u64 {
        if flags.is_device() {
            MAE_SO | MAE_SH
        } else {
            MAE_C | MAE_B | MAE_SH
        }
    }

    /// The memory-type field of a leaf, for a test or a bench line that wants to show it.
    pub const fn memory_type_of(entry: u64) -> u64 {
        entry & MAE_MASK
    }
}

impl PageFormat for Sv39Mae {
    const LEVELS: usize = Sv39::LEVELS;
    const SPLIT_SHIFT: u32 = Sv39::SPLIT_SHIFT;
    const LOW_HALF_MAPPING_END: u64 = Sv39::LOW_HALF_MAPPING_END;

    fn is_present(entry: u64) -> bool {
        Sv39::is_present(entry)
    }

    fn entry_physical_address(entry: u64) -> u64 {
        // The PPN mask already stops at bit 53, so the memory type cannot leak into the address.
        Sv39::entry_physical_address(entry)
    }

    fn table_entry(physical_address: u64, level: usize) -> u64 {
        Sv39::table_entry(physical_address, level)
    }

    fn leaf_entry(physical_address: u64, flags: Flags) -> u64 {
        Sv39::leaf_entry(physical_address, flags) | Self::memory_type(flags)
    }

    fn leaf_flags(entry: u64) -> Flags {
        Sv39::leaf_flags(entry & !MAE_MASK)
    }

    fn block_entry(physical_address: u64, flags: Flags, size: PageSize) -> Option<u64> {
        Some(Sv39::block_entry(physical_address, flags, size)? | Self::memory_type(flags))
    }

    fn is_block(entry: u64) -> bool {
        Sv39::is_block(entry)
    }
}

#[cfg(test)]
mod mae_tests {
    use super::*;

    const ALL: [Flags; 8] = [
        Flags::kernel_code(),
        Flags::kernel_read_only_data(),
        Flags::kernel_data(),
        Flags::device(),
        Flags::user_code(),
        Flags::user_read_only_data(),
        Flags::user_data(),
        Flags::user_device(),
    ];

    /// **OpenBSD's two values, bit for bit.** Written as literals rather than through this file's
    /// constants, so a wrong constant cannot agree with itself: memory is `0x7 << 60` (`pmap_pma`,
    /// C, B and SH), a device `(1 << 63) | (1 << 60)` (`pmap_io`, SO and SH).
    #[test]
    fn memory_and_devices_carry_the_specified_memory_types() {
        for flags in ALL {
            let want = if flags.is_device() {
                0x9000_0000_0000_0000
            } else {
                0x7000_0000_0000_0000
            };
            let leaf = Sv39Mae::leaf_entry(0xff_e701_4000, flags);
            assert_eq!(leaf >> 59 << 59, want, "{flags:?}");
            assert_eq!(Sv39Mae::memory_type_of(leaf), want, "{flags:?}");
            for size in [PageSize::TwoMebibytes, PageSize::OneGibibyte] {
                let block = Sv39Mae::block_entry(0x8000_0000, flags, size).unwrap();
                assert_eq!(block >> 59 << 59, want, "{flags:?} block");
            }
        }
    }

    /// **Below bit 59 the word is plain Sv39's**, so everything already proved about that format
    /// (W^X, the address field, the A and D bits) holds here unchanged; and the flags round-trip.
    #[test]
    fn below_the_memory_type_it_is_sv39() {
        for flags in ALL {
            for physical_address in [0, 0x8020_0000, 0xff_e701_4000, 0x3_ffff_f000] {
                let leaf = Sv39Mae::leaf_entry(physical_address, flags);
                assert_eq!(leaf & !MAE_MASK, Sv39::leaf_entry(physical_address, flags));
                assert_eq!(Sv39Mae::entry_physical_address(leaf), physical_address);
                assert_eq!(Sv39Mae::leaf_flags(leaf), flags);
                assert!(Sv39Mae::is_block(leaf));
            }
        }
    }

    /// **A pointer entry carries no memory type.** OpenBSD's `pmap` adds the bits only to a leaf's
    /// attributes, and builds its pointer entries without them.
    #[test]
    fn a_pointer_carries_no_memory_type() {
        let e = Sv39Mae::table_entry(0x8100_0000, 0);
        assert_eq!(e, Sv39::table_entry(0x8100_0000, 0));
        assert!(Sv39Mae::is_present(e) && !Sv39Mae::is_present(0));
        assert_eq!(Sv39Mae::memory_type_of(e), 0);
        assert!(!Sv39Mae::is_block(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Every leaf is present, readable, and accessed.** V and R make it a valid readable leaf; A
    /// set eagerly avoids an access fault on first touch (the Sv39 analog of aarch64's AF).
    #[test]
    fn every_leaf_is_valid_readable_and_accessed() {
        for flags in [
            Flags::kernel_code(),
            Flags::kernel_data(),
            Flags::user_code(),
            Flags::user_data(),
        ] {
            let leaf = Sv39::leaf_entry(0x8020_0000, flags);
            assert_ne!(leaf & V, 0, "not valid: {flags:?}");
            assert_ne!(leaf & R, 0, "not readable: {flags:?}");
            assert_ne!(leaf & A, 0, "accessed bit not set: {flags:?}");
        }
    }

    /// **A writable leaf is pre-dirtied, and a read-only one has nothing to dirty.** D is set for
    /// the same reason as A: hardware that has to set it itself takes a store fault on the first
    /// write to every page. Neither bit reaches the portable [`Flags`], so the round-trip test below
    /// cannot see D go missing.
    #[test]
    fn a_writable_leaf_is_pre_dirtied() {
        assert_ne!(
            Sv39::leaf_entry(0x8020_0000, Flags::kernel_data()) & D,
            0,
            "a writable leaf faults on its first store to set D",
        );
        assert_eq!(
            Sv39::leaf_entry(0x8020_0000, Flags::kernel_code()) & D,
            0,
            "a read-only page cannot be dirtied",
        );
    }

    /// **A table-pointer entry has R=W=X=0** (that is what distinguishes it from a leaf) and V=1.
    #[test]
    fn a_table_entry_is_a_pointer_not_a_leaf() {
        let e = Sv39::table_entry(0x8100_0000, 0);
        assert_ne!(e & V, 0);
        assert_eq!(e & (R | W | X), 0, "a pointer must have R=W=X clear");
        assert_eq!(Sv39::entry_physical_address(e), 0x8100_0000);
    }

    /// **Every constructor round-trips through encode/decode**, including the RSW device bit.
    #[test]
    fn flags_round_trip_through_a_leaf() {
        for flags in [
            Flags::kernel_code(),
            Flags::kernel_read_only_data(),
            Flags::kernel_data(),
            Flags::device(),
            Flags::user_code(),
            Flags::user_read_only_data(),
            Flags::user_data(),
            Flags::user_device(),
        ] {
            let leaf = Sv39::leaf_entry(0x8020_0000, flags);
            assert_eq!(Sv39::entry_physical_address(leaf), 0x8020_0000);
            assert_eq!(
                Sv39::leaf_flags(leaf),
                flags,
                "round-trip failed for {flags:?}"
            );
        }
    }

    /// **Any one of R, W and X makes an entry a leaf.** Every walk above the bottom level asks
    /// this before it descends, so an entry it misreads as a pointer is a megapage whose data is
    /// walked as though it were a page table.
    #[test]
    fn any_permission_bit_makes_a_leaf_and_none_makes_a_pointer() {
        for bits in [R, W, X, R | W, R | X] {
            assert!(Sv39::is_block(V | bits), "{bits:#x}");
        }
        assert!(!Sv39::is_block(Sv39::table_entry(0x8020_0000, 0)));
    }

    /// **A write-combining request is encoded as plain device memory here**: correct, because
    /// device memory is the stricter of the two, and slower.
    /// Nothing on this architecture maps a device aperture as a screen yet; when something does,
    /// this is the test that says the request is being ignored.
    #[test]
    fn write_combining_is_encoded_as_device_memory() {
        assert_eq!(
            Sv39::leaf_entry(0x1000_0000, Flags::write_combining()),
            Sv39::leaf_entry(0x1000_0000, Flags::device()),
        );
    }
}

/// Machine-checked proofs of the Sv39 format, mirroring the aarch64 module's. The shared `Mapper`
/// walk inherits both formats' guarantees. See `nifeos/record:notes/verification.md`.
#[cfg(kani)]
mod verification {
    use super::*;
    use crate::{Half, PAGE_SIZE, PageSize};

    /// **The walk never indexes past a table** (three levels here).
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.index_is_always_in_bounds.patch`
    #[kani::proof]
    fn index_is_always_in_bounds() {
        let virtual_address: u64 = kani::any();
        let level: usize = kani::any();
        kani::assume(level < Sv39::LEVELS);
        assert!(Sv39::index(virtual_address, level) < crate::ENTRIES);
    }

    /// **The three indices and the offset tile the low 39 bits exactly.**
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.the_indices_and_offset_tile_the_address.patch`
    #[kani::proof]
    fn the_indices_and_offset_tile_the_address() {
        let virtual_address: u64 = kani::any();
        let reconstructed = ((Sv39::index(virtual_address, 0) as u64) << 30)
            | ((Sv39::index(virtual_address, 1) as u64) << 21)
            | ((Sv39::index(virtual_address, 2) as u64) << 12)
            | (virtual_address & (PAGE_SIZE - 1));
        assert_eq!(reconstructed, virtual_address & 0x0000_007f_ffff_ffff);
    }

    /// **Distinct pages take distinct paths** within the 39-bit VA.
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.distinct_pages_take_distinct_paths.patch`
    #[kani::proof]
    fn distinct_pages_take_distinct_paths() {
        let a: u64 = kani::any::<u64>() & 0x0000_007f_ffff_f000;
        let b: u64 = kani::any::<u64>() & 0x0000_007f_ffff_f000;
        kani::assume(
            Sv39::index(a, 0) == Sv39::index(b, 0)
                && Sv39::index(a, 1) == Sv39::index(b, 1)
                && Sv39::index(a, 2) == Sv39::index(b, 2),
        );
        assert_eq!(a, b);
    }

    /// **The two halves are disjoint** at the Sv39 split (bit 38).
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.the_two_halves_are_disjoint.patch`
    #[kani::proof]
    fn the_two_halves_are_disjoint() {
        let virtual_address: u64 = kani::any();
        assert!(
            !(Sv39::is_in_half(Half::Low, virtual_address)
                && Sv39::is_in_half(Half::High, virtual_address))
        );
    }

    /// **The user-VA gate admits exactly the aligned low half**, never the high one.
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.the_user_va_gate_admits_only_the_aligned_low_half.patch`
    #[kani::proof]
    fn the_user_va_gate_admits_only_the_aligned_low_half() {
        let virtual_address: u64 = kani::any();
        assert_eq!(
            crate::is_user_page_virtual_address::<Sv39>(virtual_address),
            virtual_address & 0xfff == 0 && virtual_address >> 38 == 0
        );
        if crate::is_user_page_virtual_address::<Sv39>(virtual_address) {
            assert!(
                Sv39::is_in_half(Half::Low, virtual_address)
                    && !Sv39::is_in_half(Half::High, virtual_address)
            );
        }
    }

    /// **No encoded leaf is both writable and executable**, over every constructor. A leaf with `W` (bit 2) set
    /// has `X` (bit 3) clear.
    ///
    /// Stated in raw bits written as literals, never through `leaf_flags` or this file's own
    /// constants: a decoder or a constant that moved with the encoder would otherwise hide the
    /// defect (the trap `the_leaf_keeps_address_and_permissions_apart` records). Milestone 718
    /// (provisional) added it so §19 (architectural parity is a tenet) gate hold: this claim is proved on all three ISAs.
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.no_encoded_leaf_is_both_writable_and_executable.patch`
    #[kani::proof]
    fn no_encoded_leaf_is_both_writable_and_executable() {
        let physical_address: u64 = kani::any();
        kani::assume(physical_address & !0x00ff_ffff_ffff_f000 == 0);

        let all = Flags::ALL;
        let i: usize = kani::any();
        kani::assume(i < all.len());

        let leaf = Sv39::leaf_entry(physical_address, all[i]);
        assert!(leaf & (1 << 2) == 0 || leaf & (1 << 3) == 0);
    }

    /// **A megapage or gigapage keeps the address and the permissions apart and is a leaf**, for
    /// every physical address and every `Flags` constructor. Literals for every bit position: the
    /// PPN is bits [53:10], and its low 9 (megapage) or 18 (gigapage) bits must be zero, or the
    /// hardware raises a misaligned-superpage fault on the first access.
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.a_block_keeps_address_and_permissions_apart.patch`
    #[kani::proof]
    fn a_block_keeps_address_and_permissions_apart() {
        let physical_address: u64 = kani::any();
        kani::assume(physical_address >> 56 == 0); // Sv39 physical addresses are 56 bits
        let two_mebibytes: bool = kani::any();
        let (size, physical_address_bits) = if two_mebibytes {
            (PageSize::TwoMebibytes, 0x00ff_ffff_ffe0_0000u64)
        } else {
            (PageSize::OneGibibyte, 0x00ff_ffff_c000_0000u64)
        };
        let all = Flags::ALL;
        let i: usize = kani::any();
        kani::assume(i < all.len());
        let flags = all[i];

        let block =
            Sv39::block_entry(physical_address, flags, size).expect("Sv39 encodes both sizes");
        // PPN at [53:10] is physical_address[55:12]; read it out of the word by hand.
        let ppn_as_address = ((block >> 10) & 0x0000_0fff_ffff_ffff) << 12;
        assert_eq!(
            ppn_as_address,
            physical_address & physical_address_bits,
            "the address left its field"
        );
        assert_eq!(block & 1, 1, "a block must be valid");
        assert_ne!(
            block & 0b1110,
            0,
            "R, W or X must be set, or this is a pointer"
        );
        assert!(Sv39::is_block(block));
        assert_eq!(Sv39::leaf_flags(block), flags.without_write_combining());
    }

    /// **No pointer PTE ever reads as a leaf**, for every address.
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.a_table_entry_is_never_a_block.patch`
    #[kani::proof]
    fn a_table_entry_is_never_a_block() {
        let physical_address: u64 = kani::any();
        assert!(!Sv39::is_block(Sv39::table_entry(physical_address, 0)));
    }

    /// **A leaf keeps the address and the permissions apart, and the permissions round-trip.**
    /// Falsification: replayable `crates/page_tables/falsifications/sv39.verification.the_leaf_keeps_address_and_permissions_apart.patch`
    #[kani::proof]
    fn the_leaf_keeps_address_and_permissions_apart() {
        // Page-aligned physical address within Sv39's 56-bit physical space.
        let physical_address: u64 = kani::any();
        kani::assume(physical_address & !(PPN_MASK << 12) == 0);

        let all = Flags::ALL;
        let i: usize = kani::any();
        kani::assume(i < all.len());
        let flags = all[i];

        let leaf = Sv39::leaf_entry(physical_address, flags);
        // **The address field read out of the word, not through `entry_physical_address`**
        // (milestone 211 (a harness that states its property through the function under test
        // cannot see that function break)).
        // `leaf_entry` and `entry_physical_address` are an encoder and its own decoder, so a round trip
        // between them is satisfied by any pair that agree: a shift wrong in both would leave
        // this green while the hardware read the wrong page. The line below states where the
        // architecture puts the address, which is the one thing the implementation does not
        // get to choose, and it is spelled as a literal rather than through this crate's own
        // ADDR_MASK or PPN_SHIFT: a defect in one of those constants moves the implementation
        // and any harness that cited it together, which is the same trap one level down.
        // `no_vtd_entry_ever_sets_a_reserved_bit` in this crate already works this way; this
        // is the same move on the portable leaf.
        assert_eq!(
            ((leaf >> 10) & ((1 << 44) - 1)) << 12,
            physical_address,
            "the address left bits 10..54 of the PTE",
        );
        assert_eq!(leaf & 1, 1, "a leaf must have the valid bit set");
        assert_eq!(Sv39::entry_physical_address(leaf), physical_address);
        // Write-combining is encoded as plain device memory here, so it decodes as device.
        assert_eq!(Sv39::leaf_flags(leaf), flags.without_write_combining());
    }
}
