//! The aarch64 format: four levels, 4 KiB pages, 48-bit virtual addresses. The descriptor is full
//! of traps; the constants below carry the ones that bite. See `nifeos/record:notes/page-tables.md`.
//!
//! ```text
//!  47      39 38      30 29      21 20      12 11         0
//! ┌──────────┬──────────┬──────────┬──────────┬────────────┐
//! │ L0 index │ L1 index │ L2 index │ L3 index │   offset   │
//! │  9 bits  │  9 bits  │  9 bits  │  9 bits  │  12 bits   │
//! └──────────┴──────────┴──────────┴──────────┴────────────┘
//! ```

use crate::{
    ACCESS_DEVICE, ACCESS_GLOBAL, ACCESS_KERNEL_EXEC, ACCESS_USER, ACCESS_USER_EXEC, ACCESS_WRITE,
    Flags, PageFormat, PageSize,
};

/// Bits [1:0] = 0b11: "valid, and a table pointer" at L0-L2, or **"valid, and a page"** at L3. The
/// same two bits mean different things by level: a descriptor is not self-describing, which is why
/// you cannot walk a page table without knowing what level you are at.
const VALID: u64 = 1 << 0;
const TABLE_OR_PAGE: u64 = 1 << 1;

/// **Bit 10, the Access Flag. Forget this and nothing works.** If AF is clear, the first access
/// faults instead of succeeding (it exists for page-replacement policy we do not do). We set it
/// eagerly. Leaving it clear produces a fault that looks nothing like "you forgot a bit".
const AF: u64 = 1 << 10;

/// Bits [9:8], shareability. `0b11` = inner shareable: how far coherency must extend for normal
/// cacheable memory on a multi-core system. Wrong here and caches quietly stop being coherent.
const SH_INNER: u64 = 0b11 << 8;

/// Bits [4:2]: which `MAIR_EL1` slot describes this memory's *type* (one level of indirection so the
/// eight attribute combinations fit in three bits per page).
const fn attr_index(slot: u64) -> u64 {
    (slot & 0b111) << 2
}

/// Bits [7:6], access permission. Read it as: **bit 7 = read-only, bit 6 = userspace may touch it.**
///
/// | AP | EL1 (kernel) | EL0 (user) |
/// |----|--------------|------------|
/// | 00 | read/write   | no access  |
/// | 01 | read/write   | read/write |
/// | 10 | read-only    | no access  |
/// | 11 | read-only    | read-only  |
const AP_RW_EL1: u64 = 0b00 << 6;
const AP_RW_EL0: u64 = 0b01 << 6;
const AP_RO_EL1: u64 = 0b10 << 6;
const AP_RO_EL0: u64 = 0b11 << 6;
const AP_RO: u64 = 1 << 7; // read-only bit
const AP_USER: u64 = 1 << 6; // user-accessible bit

/// **Bit 11, not-global (`nG`).** A TLB entry from an `nG` mapping is tagged with the ASID live at
/// walk time and only matches that ASID (milestone 15). Every user mapping sets it, so a context
/// switch flushes nothing; kernel mappings leave it clear, global on purpose.
const NG: u64 = 1 << 11;

/// Bit 53: Privileged eXecute Never. The kernel may not execute this page.
const PXN: u64 = 1 << 53;

/// Bit 54: Unprivileged eXecute Never. Userspace may not execute this page.
const UXN: u64 = 1 << 54;

/// Physical address bits of a descriptor: [47:12].
const ADDR_MASK: u64 = 0x0000_ffff_ffff_f000;

/// **The descriptor's fields share no bit**: the address field, the valid and table-or-page bits,
/// and every field `attributes` writes (the access flag, the shareability field, the three-bit
/// attribute index at \[4:2\], the two-bit access permission at \[7:6\], not-global, and the two
/// execute-never bits). Every `|` in `table_entry`, `leaf_entry` and `block_entry` joins words
/// from this list, so each is its own `^`, and the mutation exclusions for those three functions
/// name this constant: the compiler checks what no test can. The index and permission fields are
/// written as their masks because `attr_index` and the `AP_*` words only ever fill them.
///
/// Name: provisional, minted 2026-10-31 (UTC) by lane/954-paging-noise.
pub const THE_DESCRIPTOR_FIELDS_SHARE_NO_BIT: () = {
    assert_share_no_bit!(
        ADDR_MASK,
        VALID,
        TABLE_OR_PAGE,
        AF,
        SH_INNER,
        0b1_1100,
        0b1100_0000,
        NG,
        PXN,
        UXN
    );
};

/// **Memory attribute indirection**: which `MAIR_EL1` (memory attribute indirection register) slot
/// describes what. Set up in the kernel; the numbers must agree. Kept public because the kernel's
/// `mmu::initialize` programs `MAIR_EL1` from these and a test cross-checks the UART.
#[doc(alias = "MAIR_EL1")]
#[doc(alias = "MAIR")]
#[doc(alias = "mair")]
#[doc(alias = "memory attribute indirection register")]
pub mod memory_attribute_indirection {
    /// Slot 0: device memory, nGnRnE (no gathering, reordering, or early write ack): the strictest
    /// ordering, which MMIO needs. Mapping the UART as normal memory would let the CPU cache and
    /// reorder register writes, which is catastrophic.
    pub const DEVICE: u64 = 0;
    /// Slot 1: normal write-back cacheable memory.
    pub const NORMAL: u64 = 1;

    /// The `MAIR_EL1` value: slot 1 = normal (0xff), slot 0 = device (0x00, so it contributes
    /// nothing to the value but is the default and is what makes MMIO device-typed).
    pub const VALUE: u64 = 0xff << 8;
}

/// The aarch64 stage 1 four-level descriptor format with a 4 KiB granule. Name provisional.
#[doc(alias = "AArch64")]
#[doc(alias = "arm64")]
pub struct Aarch64;

impl Aarch64 {
    /// Encode the attribute/permission bits (not the address or valid/type bits) for `flags`.
    const fn attributes(flags: Flags) -> u64 {
        let mut bits = AF;
        if !flags.is_device() {
            bits |= SH_INNER; // shareability is meaningless (and ignored) for device memory
        }
        bits |= attr_index(if flags.is_device() {
            memory_attribute_indirection::DEVICE
        } else {
            memory_attribute_indirection::NORMAL
        });
        // Access permission from (user?, writable?).
        bits |= match (flags.is_user_accessible(), flags.is_writable()) {
            (true, true) => AP_RW_EL0,
            (true, false) => AP_RO_EL0,
            (false, true) => AP_RW_EL1,
            (false, false) => AP_RO_EL1,
        };
        if !flags.is_kernel_executable() {
            bits |= PXN;
        }
        if !flags.is_user_executable() {
            bits |= UXN;
        }
        if !flags.is_global() {
            bits |= NG;
        }
        bits
    }
}

impl PageFormat for Aarch64 {
    const LEVELS: usize = 4;
    const SPLIT_SHIFT: u32 = 48;
    const LOW_HALF_MAPPING_END: u64 = 1 << Self::SPLIT_SHIFT;

    fn is_present(entry: u64) -> bool {
        entry & VALID != 0
    }

    fn entry_physical_address(entry: u64) -> u64 {
        entry & ADDR_MASK
    }

    fn table_entry(physical_address: u64, _level: usize) -> u64 {
        // A table descriptor: address plus valid/table bits, no attributes. Permissions on an
        // intermediate table would be an additional restriction on everything beneath it; we want
        // the leaf to be the single source of truth.
        (physical_address & ADDR_MASK) | TABLE_OR_PAGE | VALID
    }

    fn leaf_entry(physical_address: u64, flags: Flags) -> u64 {
        // At L3, `0b11` means PAGE, not TABLE. Same bits, different meaning by level.
        (physical_address & ADDR_MASK) | Self::attributes(flags) | TABLE_OR_PAGE | VALID
    }

    fn leaf_flags(entry: u64) -> Flags {
        let mut access = 0;
        if entry & AP_RO == 0 {
            access |= ACCESS_WRITE;
        }
        if entry & AP_USER != 0 {
            access |= ACCESS_USER;
        }
        if entry & UXN == 0 {
            access |= ACCESS_USER_EXEC;
        }
        if entry & PXN == 0 {
            access |= ACCESS_KERNEL_EXEC;
        }
        if entry & NG == 0 {
            access |= ACCESS_GLOBAL;
        }
        if (entry >> 2) & 0b111 == memory_attribute_indirection::DEVICE {
            access |= ACCESS_DEVICE;
        }
        Flags::from_access(access)
    }

    /// An L2 (2 MiB) or L1 (1 GiB) **block descriptor**: bits `[1:0]` = `0b01`, valid and *not* a
    /// table, with the page leaf's attributes in the same positions. The address is masked to the
    /// block's own alignment: below it, an L2 block's bits `[20:12]` and an L1 block's `[29:12]` are
    /// `RES0`. (An L0 block would be 512 GiB and does not exist with a 4 KiB granule, which
    /// [`PageSize`] cannot name anyway.)
    fn block_entry(physical_address: u64, flags: Flags, size: PageSize) -> Option<u64> {
        match size {
            PageSize::FourKibibytes => Some(Self::leaf_entry(physical_address, flags)),
            PageSize::TwoMebibytes | PageSize::OneGibibyte => Some(
                (physical_address & ADDR_MASK & !(size.size_bytes() - 1))
                    | Self::attributes(flags)
                    | VALID,
            ),
        }
    }

    /// Above L3, `0b01` is a block and `0b11` a table: the bit that is PAGE at L3 is TABLE here.
    fn is_block(entry: u64) -> bool {
        entry & TABLE_OR_PAGE == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Every leaf sets the Access Flag.** If AF is clear, the first access to the page faults
    /// instead of succeeding, and the fault looks nothing like "you forgot a bit", which is the most
    /// common aarch64 paging bug. The bit lives in the format now, so the test does too.
    #[test]
    fn every_leaf_sets_the_access_flag() {
        for flags in [
            Flags::kernel_code(),
            Flags::kernel_read_only_data(),
            Flags::kernel_data(),
            Flags::device(),
            Flags::user_code(),
            Flags::user_data(),
        ] {
            let leaf = Aarch64::leaf_entry(0x4000_0000, flags);
            assert_ne!(leaf & AF, 0, "AF not set in {flags:?}");
        }
    }

    /// **Device memory encodes to the device MAIR slot.** Mapping MMIO as normal memory would let
    /// the CPU cache and reorder register writes, which is catastrophic (reading a FIFO register has
    /// a side effect).
    #[test]
    fn device_memory_encodes_the_device_mair_slot() {
        let leaf = Aarch64::leaf_entry(0x0900_0000, Flags::device());
        assert_eq!(
            (leaf >> 2) & 0b111,
            memory_attribute_indirection::DEVICE,
            "MMIO is not device-typed"
        );
    }

    /// **The MAIR value agrees with the slot numbers.** Slot 0 = 0x00 (Device-nGnRnE), slot 1 = 0xff
    /// (Normal WB). The `AttrIndx` in a descriptor is an index into this register; if the two disagree
    /// the UART gets mapped cacheable and the machine behaves like it is haunted.
    #[test]
    fn mair_value_matches_the_slots() {
        assert_eq!(
            (memory_attribute_indirection::VALUE >> (8 * memory_attribute_indirection::DEVICE))
                & 0xff,
            0x00
        );
        assert_eq!(
            (memory_attribute_indirection::VALUE >> (8 * memory_attribute_indirection::NORMAL))
                & 0xff,
            0xff
        );
    }

    /// **Both low bits, on both kinds of descriptor.** `is_present` reads bit 0 alone, so a
    /// descriptor that lost bit 1 walks and translates perfectly in software: every test here and in
    /// `tests/mapping.rs` still passes. The hardware disagrees. `0b01` at L3 is a translation fault,
    /// and at L0-L2 it is a *block* descriptor, which maps a 1 GiB or 2 MiB span from bits the walk
    /// meant as a table pointer.
    #[test]
    fn a_descriptor_carries_the_table_or_page_bit_as_well_as_valid() {
        assert_eq!(Aarch64::table_entry(0x4000_0000, 0) & 0b11, 0b11);
        assert_eq!(
            Aarch64::leaf_entry(0x4000_0000, Flags::kernel_data()) & 0b11,
            0b11,
        );
    }

    /// **Normal memory is inner-shareable; device memory is not.** SH is how far hardware coherency
    /// extends: a normal page that loses it gets a core-private view that another core's write never
    /// invalidates, which is a data race the code looks innocent of. Nothing else in the crate
    /// notices, because portable [`Flags`] have no shareability and `leaf_flags` never decodes SH,
    /// so the round-trip below is blind to these bits.
    #[test]
    fn normal_memory_is_inner_shareable_and_device_memory_is_not() {
        let normal = Aarch64::leaf_entry(0x4000_0000, Flags::kernel_data());
        assert_eq!((normal >> 8) & 0b11, 0b11, "normal memory is not shareable");
        let device = Aarch64::leaf_entry(0x0900_0000, Flags::device());
        assert_eq!((device >> 8) & 0b11, 0, "device memory took a shareability");
    }

    /// **Every constructor round-trips through encode/decode**, the property the Kani proof checks
    /// symbolically, here as a fast concrete smoke test.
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
            let leaf = Aarch64::leaf_entry(0x4000_0000, flags);
            assert_eq!(Aarch64::entry_physical_address(leaf), 0x4000_0000);
            assert_eq!(
                Aarch64::leaf_flags(leaf),
                flags,
                "round-trip failed for {flags:?}"
            );
        }
    }

    /// **A write-combining request is encoded as plain device memory here**: correct, because
    /// device memory is the stricter of the two, and slower.
    /// Nothing on this architecture maps a device aperture as a screen yet; when something does,
    /// this is the test that says the request is being ignored.
    #[test]
    fn write_combining_is_encoded_as_device_memory() {
        assert_eq!(
            Aarch64::leaf_entry(0x1000_0000, Flags::write_combining()),
            Aarch64::leaf_entry(0x1000_0000, Flags::device()),
        );
    }
}

/// Machine-checked proofs of the aarch64 format (DECISIONS §14/§17).
///
/// The walk in `Mapper` is memory-safe and isolating only if the index math is right for every
/// address and the leaf keeps address and permissions apart. These prove exactly that for this
/// format, symbolically. The Sv39 module proves the same properties for its format; the shared walk
/// inherits both. See `nifeos/record:notes/verification.md`.
#[cfg(kani)]
mod verification {
    use super::*;
    use crate::{Half, PAGE_SIZE, PageSize};

    /// **The walk never indexes past a table.** For every address and level, the index is < 512.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.index_is_always_in_bounds.patch`
    #[kani::proof]
    fn index_is_always_in_bounds() {
        let virtual_address: u64 = kani::any();
        let level: usize = kani::any();
        kani::assume(level < Aarch64::LEVELS);
        assert!(Aarch64::index(virtual_address, level) < crate::ENTRIES);
    }

    /// **The four indices and the offset tile the address exactly**, which is what proves the shift
    /// arithmetic: if two levels shared a bit, two addresses could walk to one entry.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.the_indices_and_offset_tile_the_address.patch`
    #[kani::proof]
    fn the_indices_and_offset_tile_the_address() {
        let virtual_address: u64 = kani::any();
        let reconstructed = ((Aarch64::index(virtual_address, 0) as u64) << 39)
            | ((Aarch64::index(virtual_address, 1) as u64) << 30)
            | ((Aarch64::index(virtual_address, 2) as u64) << 21)
            | ((Aarch64::index(virtual_address, 3) as u64) << 12)
            | (virtual_address & (PAGE_SIZE - 1));
        assert_eq!(reconstructed, virtual_address & 0x0000_ffff_ffff_ffff);
    }

    /// **Distinct pages take distinct paths.** Two page-aligned addresses with the same four indices
    /// are the same page: the arithmetic core of address-space isolation.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.distinct_pages_take_distinct_paths.patch`
    #[kani::proof]
    fn distinct_pages_take_distinct_paths() {
        let a: u64 = kani::any::<u64>() & ADDR_MASK;
        let b: u64 = kani::any::<u64>() & ADDR_MASK;
        kani::assume(
            Aarch64::index(a, 0) == Aarch64::index(b, 0)
                && Aarch64::index(a, 1) == Aarch64::index(b, 1)
                && Aarch64::index(a, 2) == Aarch64::index(b, 2)
                && Aarch64::index(a, 3) == Aarch64::index(b, 3),
        );
        assert_eq!(a, b);
    }

    /// **The two halves are disjoint.** No address belongs to both the low and high half.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.the_two_halves_are_disjoint.patch`
    #[kani::proof]
    fn the_two_halves_are_disjoint() {
        let virtual_address: u64 = kani::any();
        assert!(
            !(Aarch64::is_in_half(Half::Low, virtual_address)
                && Aarch64::is_in_half(Half::High, virtual_address))
        );
    }

    /// **The user-VA gate admits exactly the aligned low half**, and never the high one.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.the_user_va_gate_admits_only_the_aligned_low_half.patch`
    #[kani::proof]
    fn the_user_va_gate_admits_only_the_aligned_low_half() {
        let virtual_address: u64 = kani::any();
        assert_eq!(
            crate::is_user_page_virtual_address::<Aarch64>(virtual_address),
            virtual_address & 0xfff == 0 && virtual_address >> 48 == 0
        );
        if crate::is_user_page_virtual_address::<Aarch64>(virtual_address) {
            assert!(
                Aarch64::is_in_half(Half::Low, virtual_address)
                    && !Aarch64::is_in_half(Half::High, virtual_address)
            );
        }
    }

    /// **No encoded leaf is both writable and executable**, over every constructor. A leaf that is not read-only (`AP[2]`, bit 7, clear) is writable at some level, and
    /// must then carry both `PXN` (bit 53) and `UXN` (bit 54), so no privilege can fetch from it.
    ///
    /// Stated in raw bits written as literals, never through `leaf_flags` or this file's own
    /// constants: a decoder or a constant that moved with the encoder would otherwise hide the
    /// defect (the trap `the_leaf_keeps_address_and_permissions_apart` records). Milestone 718
    /// (provisional) added it so §19 (architectural parity is a tenet) gate hold: this claim is proved on all three ISAs.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.no_encoded_leaf_is_both_writable_and_executable.patch`
    #[kani::proof]
    fn no_encoded_leaf_is_both_writable_and_executable() {
        let physical_address: u64 = kani::any();
        kani::assume(physical_address & !ADDR_MASK == 0);

        let all = Flags::ALL;
        let i: usize = kani::any();
        kani::assume(i < all.len());

        let leaf = Aarch64::leaf_entry(physical_address, all[i]);
        assert!(leaf & (1 << 7) != 0 || (leaf & (1 << 53) != 0 && leaf & (1 << 54) != 0));
    }

    /// **A block descriptor keeps the address and the permissions apart and is typed as a block**,
    /// for every physical address and every `Flags` constructor, at both block sizes. Literals for
    /// every bit position: bits [1:0] are `0b01` (valid, not a table), the address is [47:21] for
    /// an L2 block and [47:30] for an L1 block, and what lies below it is `RES0`.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.a_block_keeps_address_and_permissions_apart.patch`
    #[kani::proof]
    fn a_block_keeps_address_and_permissions_apart() {
        let physical_address: u64 = kani::any();
        let two_mebibytes: bool = kani::any();
        let (size, address_bits) = if two_mebibytes {
            (PageSize::TwoMebibytes, 0x0000_ffff_ffe0_0000u64)
        } else {
            (PageSize::OneGibibyte, 0x0000_ffff_c000_0000u64)
        };
        let all = Flags::ALL;
        let i: usize = kani::any();
        kani::assume(i < all.len());
        let flags = all[i];

        let block = Aarch64::block_entry(physical_address, flags, size)
            .expect("aarch64 encodes both sizes");
        assert_eq!(
            block & address_bits,
            physical_address & address_bits,
            "the address left its field"
        );
        assert_eq!(
            block & 0x0000_ffff_ffff_f000 & !address_bits,
            0,
            "a RES0 bit below the block's alignment is set"
        );
        assert_eq!(block & 0b11, 0b01, "not a block descriptor");
        assert!(Aarch64::is_block(block));
        assert_eq!(Aarch64::leaf_flags(block), flags.without_write_combining());
    }

    /// **No table descriptor ever reads as a block**, for every address.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.a_table_entry_is_never_a_block.patch`
    #[kani::proof]
    fn a_table_entry_is_never_a_block() {
        let physical_address: u64 = kani::any();
        assert!(!Aarch64::is_block(Aarch64::table_entry(
            physical_address,
            0
        )));
    }

    /// **A leaf keeps the address and the permissions apart, and the permissions round-trip.**
    /// `leaf_entry` writes address + attributes + valid/type; `entry_physical_address` and `leaf_flags` read the two
    /// halves back exactly. No permission bit can redirect the address, no address bit can grant a
    /// permission, and decoding a freshly-encoded leaf returns the same `Flags`.
    /// Falsification: replayable `crates/page_tables/falsifications/aarch64.verification.the_leaf_keeps_address_and_permissions_apart.patch`
    #[kani::proof]
    fn the_leaf_keeps_address_and_permissions_apart() {
        let physical_address: u64 = kani::any();
        kani::assume(physical_address & !ADDR_MASK == 0);

        let all = Flags::ALL;
        let i: usize = kani::any();
        kani::assume(i < all.len());
        let flags = all[i];

        let leaf = Aarch64::leaf_entry(physical_address, flags);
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
            leaf & 0x0000_ffff_ffff_f000,
            physical_address,
            "the address left bits 12..48 of the descriptor"
        );
        assert_eq!(leaf & 0b11, 0b11, "a leaf must be a valid page descriptor");
        assert_eq!(Aarch64::entry_physical_address(leaf), physical_address);
        // Write-combining is encoded as device memory here, so it decodes as device.
        assert_eq!(Aarch64::leaf_flags(leaf), flags.without_write_combining());
    }
}
