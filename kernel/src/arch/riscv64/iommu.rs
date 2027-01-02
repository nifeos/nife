//! The RISC-V IOMMU (v1.0.1) driver, in front of the PCIe bus: the twin of aarch64's SMMUv3.
//!
//! A device directory keyed by requester id holds each device's context, whose `iosatp` names an
//! Sv39 domain the portable seam built. A command queue carries invalidations and a fault queue
//! records blocked transactions. `initialize` installs an all-invalid directory (DECISIONS §20
//! (IOMMU-backed DMA isolation)).
//!
//! Where the unit offers it, every context also names one identity Sv39x4 second stage that the
//! whole machine shares, tagged with the device's own GSCID, so that the context may carry an MSI
//! page table: the specification forbids `msiptp` on a context whose second stage is `Bare`. Each
//! device's table is its own, and its entries are in MRIF mode: a message written to the page for
//! identity `i` raises `i` on the hart the entry names, whatever data the device wrote, and a
//! message to a page the device was not granted faults (cause 262). So a confined function raises
//! only its own identities. Milestone 1068 (the kernel turns interrupt remapping on where an IOMMU
//! offers it), ruled B on 2026-12-09 (UTC).
//!
//! See nifeos/record:notes/iommu.md and nifeos/record:notes/riscv-port/iommu.md.

//! # BUGS
//!
//! - A unit that offers no Sv39x4 second stage, or no MRIF-mode flat MSI page table, gets neither:
//!   its contexts keep `iohgatp` and `msiptp` off, every domain maps every hart's whole interrupt
//!   file ([`for_each_reserved_region`]), and a confined function can forge another device's
//!   interrupt there. The boot's machine description says which a unit got.
//! - The memory-resident interrupt file every MSI entry names is one, shared, and never read: the
//!   kernel takes each message from the notice, and the pending bits only accumulate.
//! - A device's MSI page table, once allocated, is never freed, as a leaf is not.
//! - What the second stage costs a DMA walk is not measured: QEMU does not model walk time, and no
//!   owned board has this IOMMU.
//! - Untestable on owned silicon: no board ships the ratified IOMMU, so the base context format
//!   and the MSI page table have run only under QEMU's model.
//! - The two-level directory holds requester ids 0 to 32767 in the extended format, buses 0 to
//!   127. `attach` refuses a device on bus 128 or above with
//!   [`AttachError::BeyondDeviceTable`]; the three-level mode would reach them.
//! - A leaf, once allocated, is never freed.
//!
//! Details in nifeos/record:notes/riscv-port/iommu.md, BUGS.

use memory_address_kinds::PhysicalMemoryAddress;

use crate::arch::mmu::phys_to_virt;
use crate::iommu::AttachError;
use crate::sync::{InterruptSafeMutualExclusionLock, rank};

// --- Register file (offsets into BAR 0; RISC-V IOMMU spec ch. 5, QEMU's riscv-iommu-bits.h) ---
const CAPS: u64 = 0x00; // 64-bit
const FCTL: u64 = 0x08;
const DDTP: u64 = 0x10; // 64-bit
const CQB: u64 = 0x18; // 64-bit
const CQH: u64 = 0x20;
const CQT: u64 = 0x24;
const FQB: u64 = 0x28; // 64-bit
const FQH: u64 = 0x30;
const FQT: u64 = 0x34;
const CQCSR: u64 = 0x48;
const FQCSR: u64 = 0x4c;

const CAP_SV39: u64 = 1 << 9;
/// `CAPS.Sv39x4`: the unit walks an Sv39x4 second stage.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
#[doc(alias = "Sv39x4")]
const CAP_SV39X4: u64 = 1 << 17;
const CAP_MSI_FLAT: u64 = 1 << 22;
/// `CAPS.MSI_MRIF`: MSI page table entries may be in MRIF mode.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const CAP_MSI_MRIF: u64 = 1 << 23;

// ddtp: mode in bits [3:0], busy at 4, PPN at [53:10].
const DDTP_BUSY: u64 = 1 << 4;

/// `ddtp.iommu_mode` = 3, `2LVL`: a two-level device directory (RISC-V IOMMU spec 5.2). The root
/// frame holds 512 non-leaf entries, each naming one leaf frame of device contexts.
///
/// Name: provisional.
#[doc(alias = "2LVL")]
const DEVICE_DIRECTORY_MODE_TWO_LEVEL: u64 = 3;

/// How many non-leaf entries the root frame holds: 512 of eight bytes, the spec's nine-bit `DDI[1]`.
///
/// Name: provisional.
const ROOT_ENTRIES: u32 = 512;

/// A non-leaf device directory entry's valid bit, bit 0; its leaf's PPN is in `[53:10]`.
///
/// Name: provisional.
#[doc(alias = "V")]
const NON_LEAF_ENTRY_VALID: u64 = 1 << 0;

// The root frame is one frame of eight-byte entries.
const _: () = assert!(ROOT_ENTRIES as u64 * 8 == page_frames::FRAME_BYTES);

// cqcsr/fqcsr: enable at 0, active ("on") at 16, busy at 17; error bits 8..11 for diagnostics.
const QUEUE_EN: u32 = 1 << 0;
const QUEUE_ON: u32 = 1 << 16;
const QUEUE_BUSY: u32 = 1 << 17;

// Queue geometry: the base register's bits [4:0] hold log2(entries) - 1, PPN at [53:10]. One
// frame each: 256 commands of 16 bytes; 128 fault records of 32 bytes.
const CQ_LOG2: u32 = 8;
const CMD_BYTES: u64 = 16;
const FQ_LOG2: u32 = 7;
const FQ_BYTES: u64 = 32;

// Commands: opcode bits [6:0], function bits [9:7] of dword 0.
const CMD_IOTINVAL_VMA: u64 = 1; // func 0
/// `IOTINVAL.GVMA`: opcode 1, function 1, which drops second-stage and MSI translations.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const CMD_IOTINVAL_GVMA: u64 = 1 | 1 << 7;
/// `IOTINVAL`'s `AV`: the `ADDR` field in the second doubleword is valid.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const CMD_IOTINVAL_ADDRESS_VALID: u64 = 1 << 10;
/// `IOTINVAL`'s `GV`: the `GSCID` field is valid.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const CMD_IOTINVAL_GSCID_VALID: u64 = 1 << 33;
/// `IOTINVAL`'s `GSCID`, bits `[59:44]`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const CMD_IOTINVAL_GSCID_SHIFT: u32 = 44;
const CMD_IOFENCE_C: u64 = 2; // func 0
const CMD_IODIR_INVAL_DDT: u64 = 3; // func 0
const CMD_DV: u64 = 1 << 33; // IODIR: the DID field is valid
const CMD_DID_SHIFT: u32 = 40;

// Device context fields. tc.V validates the entry; fsc = iosatp: mode Sv39 (8) in [63:60], PPN
// in [43:0]. ta.PSCID in [31:12] tags this domain's entries in the IOMMU's address translation
// cache the way an ASID tags the CPU TLB.
const DC_TC_V: u64 = 1 << 0;
const FSC_MODE_SV39: u64 = 8 << 60;
const TA_PSCID_SHIFT: u32 = 12;

/// `iohgatp.MODE` = 8, Sv39x4, in `[63:60]`; `GSCID` in `[59:44]`, the root's PPN in `[43:0]`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
#[doc(alias = "Sv39x4")]
const IOHGATP_MODE_SV39X4: u64 = 8 << 60;
/// `iohgatp.GSCID`'s shift.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const IOHGATP_GSCID_SHIFT: u32 = 44;
/// `msiptp.MODE` = 1, Flat, in `[63:60]`; the table's PPN in `[43:0]`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const MSIPTP_MODE_FLAT: u64 = 1 << 60;

/// **How many frames the second stage's root takes**: Sv39x4's root holds 2048 entries, 16 KiB,
/// and must be 16 KiB aligned (RISC-V IOMMU 1.0.1, "Device-context fields"; a misaligned root is
/// cause 259).
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const SECOND_STAGE_ROOT_FRAMES: usize = 4;
/// **How many 1 GiB leaves the second stage's root holds**: 41 bits of guest physical address,
/// Sv39x4's whole input.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const SECOND_STAGE_LEAVES: u64 = 2048;
// The root is exactly the frames it is given.
const _: () =
    assert!(SECOND_STAGE_LEAVES * 8 == SECOND_STAGE_ROOT_FRAMES as u64 * page_frames::FRAME_BYTES);

/// **A second-stage leaf's permission bits**: valid, readable, writable, user (a G-stage leaf must
/// have `U` set, as for the hypervisor's G-stage), accessed and dirty, so no walk needs to set
/// either. Not executable: no device fetches instructions here.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const SECOND_STAGE_LEAF_FLAGS: u64 = 1 | 1 << 1 | 1 << 2 | 1 << 4 | 1 << 6 | 1 << 7;

/// **Where the MSI window starts**: page `i` of the window is identity `i`'s message page. Every
/// device's domain maps the window at the same address (an identity map, like the rest of the
/// domain), and `msi_addr_pattern` names it. The address is RAM and MMIO on no machine this IOMMU
/// sits on, below Sv39's 2^38 and so inside Sv39x4's 41 bits; [`initialize`] checks it against
/// the machine's RAM, PCI windows and interrupt files.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
pub(crate) const MSI_WINDOW_BASE: u64 = 0x3f_fff0_0000;
/// **How many identities the window holds**: the route table's bound, so the whole flat table is
/// one frame of 16-byte entries.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const MSI_WINDOW_IDENTITIES: u64 = 256;
// The prover compiles this file alone, on another architecture, so the bound is spelled here and
// checked against the route table's where the route table exists.
#[cfg(target_arch = "riscv64")]
const _: () =
    assert!(MSI_WINDOW_IDENTITIES == super::interrupt_controller::ROUTABLE_IDENTITIES as u64);
/// **`msi_addr_mask`**: the page-number bits that pick the interrupt file, so the window's low
/// eight page bits.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const MSI_ADDRESS_MASK: u64 = MSI_WINDOW_IDENTITIES - 1;
const _: () = assert!(MSI_WINDOW_IDENTITIES.is_power_of_two());
const _: () = assert!(MSI_WINDOW_IDENTITIES * 16 == page_frames::FRAME_BYTES);
const _: () = assert!(MSI_WINDOW_BASE.is_multiple_of(MSI_WINDOW_IDENTITIES << 12));
const _: () = assert!(MSI_WINDOW_BASE + (MSI_WINDOW_IDENTITIES << 12) <= 1 << 38);

/// An MSI page table entry's `V`, bit 0, and `M` = 1 (MRIF mode) in `[2:1]`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
const MSI_ENTRY_VALID_MRIF: u64 = 1 | 1 << 1;

/// One recorded fault, in portable terms. `code` is the specification's CAUSE (15 = store/AMO page
/// fault, no mapping for that IOVA; 258 = invalid device-directory entry). Only tests read it.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub struct Fault {
    pub rid: u32,
    pub code: u32,
    /// The device address that faulted. Always `Some` from this unit; `None` exists for `x86_64`'s
    /// AMD-Vi, whose QEMU model writes no address into its event records (see
    /// `arch/x86_64/amd_vi.rs`'s BUGS), so a test can tell "no address" from "address 0".
    pub addr: Option<u64>,
}

// Locks that guard struct fields in this file:
//     I    `IOMMU`

struct Iommu {
    base: u64, // [I]
    /// The device directory's root frame: [`ROOT_ENTRIES`] non-leaf entries, each invalid until
    /// its leaf exists.
    ddt: u64, // [I]
    /// The device context size: 64 bytes with `MSI_FLAT`, else 32, decided once at init.
    dc_size_bytes: u64, // [I]
    /// `CAPS.MSI_FLAT`: whether this unit offers the flat MSI page table, for the machine
    /// description. A capability, kept apart from the layout [`Self::dc_size_bytes`] it implies.
    msi_flat: bool, // [I]
    /// The shared identity second stage's root, when this unit walks Sv39x4; `None` keeps every
    /// context's `iohgatp` `Bare`.
    second_stage: Option<u64>, // [I]
    /// The shared memory-resident interrupt file every MSI entry names, when this unit and machine
    /// remap messages: Sv39x4, the flat MSI page table in MRIF mode, and the AIA's interrupt files.
    /// `None` keeps every context's `msiptp` off.
    interrupt_file: Option<u64>, // [I]
    cq: u64,   // [I]
    cq_tail: u32, // [I]
    // Read by take_fault (the confinement test); no production fault handler yet.
    #[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
    fq: u64, // [I]
    #[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
    fq_head: u32, // [I]
}

static IOMMU: InterruptSafeMutualExclusionLock<Option<Iommu>> =
    InterruptSafeMutualExclusionLock::new(rank::IOMMU, None);

fn r32(base: u64, off: u64) -> u32 {
    // SAFETY: the IOMMU's BAR lies inside the PCI window mapped device-typed by
    // mmu::map_everything; these register reads are side-effect-free.
    unsafe {
        core::ptr::read_volatile(
            phys_to_virt(PhysicalMemoryAddress::new(base + off)).get() as *const u32
        )
    }
}
fn w32(base: u64, off: u64, v: u32) {
    // SAFETY: as above.
    unsafe {
        core::ptr::write_volatile(
            phys_to_virt(PhysicalMemoryAddress::new(base + off)).get() as *mut u32,
            v,
        );
    }
}
fn r64(base: u64, off: u64) -> u64 {
    // SAFETY: as above; the 64-bit registers are 8-byte aligned.
    unsafe {
        core::ptr::read_volatile(
            phys_to_virt(PhysicalMemoryAddress::new(base + off)).get() as *const u64
        )
    }
}
fn w64(base: u64, off: u64, v: u64) {
    // SAFETY: as above.
    unsafe {
        core::ptr::write_volatile(
            phys_to_virt(PhysicalMemoryAddress::new(base + off)).get() as *mut u64,
            v,
        );
    }
}

fn zeroed_page_frame(what: &str) -> u64 {
    let pa = crate::memory::alloc()
        .unwrap_or_else(|| panic!("no frame for the IOMMU {what}"))
        .physical_address();
    // SAFETY: a fresh frame, reachable through the direct map, owned by this module from here on.
    unsafe {
        core::ptr::write_bytes(
            phys_to_virt(pa).get() as *mut u8,
            0,
            page_frames::FRAME_BYTES as usize,
        );
    }
    pa.get()
}

/// A queue base register value: PPN in `[53:10]`, log2(entries)-1 in `[4:0]`.
fn queue_base(pa: u64, log2: u32) -> u64 {
    ((pa >> 12) << 10) | (log2 as u64 - 1)
}

/// Where one device's context sits in the two-level directory: which leaf, and the byte offset
/// into that leaf's frame.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirectoryPosition {
    /// The root entry that names the leaf: `DDI[1]`.
    leaf: usize,
    /// The byte offset of the context in the leaf: `DDI[0]` times the context size.
    offset: u64,
}

/// How many requester ids the two-level directory holds with `dc_size_bytes`-long contexts: 512 leaves
/// of one frame each, so 32768 extended (64-byte) contexts or 65536 base (32-byte) ones.
///
/// Name: provisional.
const fn directory_limit(dc_size_bytes: u64) -> u64 {
    ROOT_ENTRIES as u64 * (page_frames::FRAME_BYTES / dc_size_bytes)
}

/// **Where device `rid`'s context sits** in the two-level directory of `dc_size_bytes`-long contexts,
/// or `None` past it. This is the only thing between a requester id and a raw write, so it is a
/// function of its own, and a refusal is a value and never a panic: a requester id comes from the
/// bus. `no_device_can_reach_another_devices_context` proves it.
///
/// The split is the spec's: a leaf frame holds `FRAME_BYTES / dc_size_bytes` contexts, so `DDI[0]` is 6
/// bits extended or 7 base, and `DDI[1]` is the next 9.
///
/// Name: provisional.
fn directory_position(rid: u32, dc_size_bytes: u64) -> Option<DirectoryPosition> {
    if rid as u64 >= directory_limit(dc_size_bytes) {
        return None;
    }
    let per_leaf = page_frames::FRAME_BYTES / dc_size_bytes;
    Some(DirectoryPosition {
        leaf: (rid as u64 / per_leaf) as usize,
        offset: (rid as u64 % per_leaf) * dc_size_bytes,
    })
}

/// **The non-leaf directory entry that names a leaf at `leaf`**: valid, the leaf's PPN in `[53:10]`,
/// every other bit zero (QEMU reports a set reserved bit as `DDT_MISCONFIGURED`).
///
/// Name: provisional.
fn non_leaf_entry(leaf: u64) -> u64 {
    ((leaf >> 12) << 10) | NON_LEAF_ENTRY_VALID
}

/// **The leaf a valid non-leaf entry names**: the inverse of [`non_leaf_entry`], its PPN in
/// `[53:10]` back to an address.
///
/// Name: provisional.
fn non_leaf_entry_leaf(entry: u64) -> u64 {
    ((entry >> 10) & ((1 << 44) - 1)) << 12
}

/// **What a context names beyond its first stage**: the shared second stage, the device's GSCID,
/// and its MSI page table where the unit remaps messages.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
#[derive(Debug, Clone, Copy)]
struct SecondStage {
    /// The shared identity Sv39x4 root, 16 KiB aligned.
    root: u64,
    /// This device's guest soft-context id: its MSI translations are cached under it.
    gscid: u16,
    /// This device's flat MSI page table, one frame.
    msi_table: Option<u64>,
}

/// A device context's words in directory order: `tc`, `iohgatp`, `ta`, `fsc`, then the extended
/// format's four MSI words. The base (32-byte) format writes only the first four. Pure so that
/// `the_iommu_is_handed_exactly_the_domain_the_kernel_built` can read each field
/// back at the spec's bit positions.
fn device_context(root: u64, pscid: u16, second: Option<SecondStage>) -> [u64; 8] {
    let iohgatp = second.map_or(0, |second| second_stage_pointer(second.root, second.gscid));
    let (msiptp, mask, pattern) = match second.and_then(|second| second.msi_table) {
        Some(table) => (
            MSIPTP_MODE_FLAT | (table >> 12),
            MSI_ADDRESS_MASK,
            MSI_WINDOW_BASE >> 12,
        ),
        None => (0, 0, 0),
    };
    [
        DC_TC_V,                          // tc: valid, faults reported (DTF clear)
        iohgatp,                          // iohgatp: the shared second stage, or Bare
        (pscid as u64) << TA_PSCID_SHIFT, // ta
        FSC_MODE_SV39 | (root >> 12),     // fsc = iosatp
        msiptp,                           // msiptp: Flat, or Off
        mask,                             // msi_addr_mask
        pattern,                          // msi_addr_pattern
        0,                                // reserved
    ]
}

/// **`iohgatp` for the second stage at `root`, tagged `gscid`**: Sv39x4, the GSCID in `[59:44]`
/// and the root's PPN in `[43:0]`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn second_stage_pointer(root: u64, gscid: u16) -> u64 {
    IOHGATP_MODE_SV39X4 | (gscid as u64) << IOHGATP_GSCID_SHIFT | (root >> 12)
}

/// **The second stage's leaf at `index`**: identity, so guest physical address `index` GiB is
/// physical address `index` GiB, with [`SECOND_STAGE_LEAF_FLAGS`]. A 1 GiB leaf's PPN is
/// `index << 18`, in `[53:10]`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn second_stage_leaf(index: u64) -> u64 {
    (index << 18) << 10 | SECOND_STAGE_LEAF_FLAGS
}

/// **The GSCID of device `rid`**: its requester id, which the extended directory bounds to 15 bits,
/// so no two devices on this unit share one. Each device has its own MSI page table, and the
/// IOMMU caches MSI translations under GSCID and guest physical address (RISC-V IOMMU 1.0.1,
/// "Identifiers used to tag IOATC entries": "MSI page table | `GSCID`, `GPA`"); two devices
/// sharing a GSCID would share each other's cached entries. See also the specification's `msiptp`
/// note: without a valid GSCID there is nothing to associate an MSI page table's translations with.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
#[doc(alias = "GSCID")]
fn guest_soft_context_id(rid: u32) -> u16 {
    rid as u16
}

/// **The page a device writes to raise `identity`**: page `identity` of the MSI window.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
pub(crate) fn msi_window_page(identity: u32) -> u64 {
    MSI_WINDOW_BASE + ((identity as u64) << 12)
}

/// **The MSI page table entry for `identity`, in MRIF mode**: a write to its page sets a pending
/// bit in the memory-resident interrupt file at `interrupt_file` (512-byte aligned), then sends
/// the notice, `identity` itself, to the interrupt file at `notice` (a hart's supervisor file,
/// 4 KiB aligned). The notice is fixed here and not taken from the device, so a device that
/// writes another identity's number still raises only `identity`.
///
/// First doubleword: `V`, `M` = 1, the MRIF's address bits `[55:9]` in `[53:7]`, `C` clear.
/// Second: `NID[9:0]` in `[9:0]`, the notice page number in `[53:10]`, `NID[10]` in bit 60
/// (RISC-V IOMMU 1.0.1, "MSI page table entry, MRIF mode").
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn msi_entry(interrupt_file: u64, identity: u32, notice: u64) -> [u64; 2] {
    let identity = identity as u64;
    [
        MSI_ENTRY_VALID_MRIF | (interrupt_file >> 9) << 7,
        (identity & 0x3ff) | (notice >> 12) << 10 | ((identity >> 10) & 1) << 60,
    ]
}

/// **`IOTINVAL` for everything cached under `gscid`**, or under `gscid` at `address` alone: the
/// guidelines' form after a change to a context or to its MSI page table (RISC-V IOMMU 1.0.1,
/// "Guidelines for invalidations"). `gvma` picks `IOTINVAL.GVMA` (second stage and MSI entries)
/// over `IOTINVAL.VMA` (first stage under this GSCID). Returns both doublewords.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn iotinval_gscid(gvma: bool, gscid: u16, address: Option<u64>) -> (u64, u64) {
    let opcode = if gvma {
        CMD_IOTINVAL_GVMA
    } else {
        CMD_IOTINVAL_VMA
    };
    let dword0 = opcode
        | CMD_IOTINVAL_GSCID_VALID
        | (gscid as u64) << CMD_IOTINVAL_GSCID_SHIFT
        | if address.is_some() {
            CMD_IOTINVAL_ADDRESS_VALID
        } else {
            0
        };
    (dword0, address.map_or(0, |address| (address >> 12) << 10))
}

/// `IODIR.INVAL_DDT` for exactly device `rid`: opcode 3, function 0, and DV set, so the IOMMU
/// honours the DID field rather than dropping every device's cached context.
fn iodir_inval_ddt(rid: u32) -> u64 {
    CMD_IODIR_INVAL_DDT | CMD_DV | ((rid as u64) << CMD_DID_SHIFT)
}

/// Enable a queue through its control/status register and wait for it to come on.
fn queue_enable(base: u64, csr: u64, what: &str) {
    w32(base, csr, QUEUE_EN);
    let mut spins = 0u32;
    loop {
        let v = r32(base, csr);
        if v & QUEUE_ON != 0 && v & QUEUE_BUSY == 0 {
            break;
        }
        spins += 1;
        assert!(
            spins < 1_000_000,
            "IOMMU {what} queue never came on ({v:#x})"
        );
    }
}

/// Bring the IOMMU up: queues live, an all-invalid device directory installed. From here every
/// device faults until `attach` writes its context.
///
/// Name: provisional. Spelled out under the `init` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md.
pub fn initialize(base: u64) {
    let mut g = IOMMU.lock();
    assert!(g.is_none(), "IOMMU initialized twice");

    let caps = r64(base, CAPS);
    assert!(
        caps & CAP_SV39 != 0,
        "the IOMMU does not support Sv39 first-stage (caps {caps:#x}); the seam depends on it"
    );
    // MSI_FLAT widens the device context to 64 bytes. Silicon without MSI may report 32.
    let msi_flat = caps & CAP_MSI_FLAT != 0;
    let dc_size_bytes = if msi_flat { 64 } else { 32 };
    let second_stage = (caps & CAP_SV39X4 != 0).then(build_second_stage);
    let remaps_messages = second_stage.is_some()
        && msi_flat
        && caps & CAP_MSI_MRIF != 0
        && crate::memory::advanced_interrupt_architecture().is_some();
    let interrupt_file = remaps_messages.then(|| {
        assert_msi_window_is_free();
        build_memory_resident_interrupt_file()
    });

    // Little-endian, wire-signaled interrupts off (we poll both queues).
    w32(base, FCTL, 0);

    let cq = zeroed_page_frame("command queue");
    w64(base, CQB, queue_base(cq, CQ_LOG2));
    queue_enable(base, CQCSR, "command");

    let fq = zeroed_page_frame("fault queue");
    w64(base, FQB, queue_base(fq, FQ_LOG2));
    queue_enable(base, FQCSR, "fault");

    // A root frame of invalid non-leaf entries. From this write on, an unattached device is
    // blocked with DDT_ENTRY_INVALID, at the root or, once its leaf exists, at its context.
    let ddt = zeroed_page_frame("device directory");
    w64(
        base,
        DDTP,
        DEVICE_DIRECTORY_MODE_TWO_LEVEL | ((ddt >> 12) << 10),
    );
    let mut spins = 0u32;
    while r64(base, DDTP) & DDTP_BUSY != 0 {
        spins += 1;
        assert!(spins < 1_000_000, "IOMMU ddtp write never completed");
    }

    *g = Some(Iommu {
        base,
        ddt,
        dc_size_bytes,
        msi_flat,
        second_stage,
        interrupt_file,
        cq,
        cq_tail: 0,
        fq,
        fq_head: 0,
    });
}

/// Print this machine's IOMMU line for the machine description, in this architecture's terms; a
/// machine with none says so.
// The machine description is the only caller, and test and bench boots do not print it.
#[cfg_attr(
    any(test, feature = "system_tests", feature = "bench"),
    allow(dead_code)
)]
pub(crate) fn print_summary() {
    match IOMMU.lock().as_ref() {
        Some(s) => crate::println!(
            "  iommu            : riscv-iommu at {:#018x}, two-level device directory of {} ids, \
             default-deny, translating, second stage {}, MSI page table {}",
            s.base,
            directory_limit(s.dc_size_bytes),
            if s.second_stage.is_some() {
                "Sv39x4 identity"
            } else {
                "bare"
            },
            match (s.interrupt_file.is_some(), s.msi_flat) {
                (true, _) => "per device (MRIF)",
                (false, true) => "offered and off",
                (false, false) => "absent",
            },
        ),
        None => crate::println!(
            "  iommu            : none (no riscv-iommu-pci function on this machine's bus)",
        ),
    }
}

/// Build a DMA domain over exactly `regions` in Sv39, the format `iosatp` walks, and return its
/// root.
pub(crate) fn build_domain(regions: &[page_tables::domain::DirectMemoryAccessRegion]) -> u64 {
    crate::iommu::build_identity::<page_tables::Sv39>(regions)
}

/// Whether the IOMMU is up, so the portable seam can attach.
pub fn is_active() -> bool {
    IOMMU.lock().is_some()
}

/// Whether requester `rid` is behind this IOMMU: the whole bus whenever it is up, since the
/// device tree's `iommu-map` is an identity over it.
pub(crate) fn scope_of(_rid: u32) -> crate::iommu::Scope {
    if is_active() {
        crate::iommu::Scope::WholeBus
    } else {
        crate::iommu::Scope::NoIommu
    }
}

/// Regions every domain must reach for requester `rid`, for [`crate::iommu::confine`]. Where the
/// unit remaps messages, the MSI window, so a confined function's MSI write reaches the MSI page
/// table check after its first stage: the window is not memory, and the device's own table says
/// which of its pages the device may write. Elsewhere, the AIA's supervisor interrupt files, where
/// the machine has them: with `msiptp` off an MSI is an ordinary write and translates through the
/// domain like any other.
///
/// A device-tree `reserved-memory` region with `iommu-addresses` would also belong here; this tree
/// reads none.
pub(crate) fn for_each_reserved_region(
    _rid: u32,
    each: &mut dyn FnMut(page_tables::domain::DirectMemoryAccessRegion),
) {
    if remaps_messages() {
        each(page_tables::domain::DirectMemoryAccessRegion {
            base: memory_address_kinds::PhysicalMemoryAddress::new(MSI_WINDOW_BASE),
            size: MSI_WINDOW_IDENTITIES << 12,
            writable: true,
        });
    } else if let Some(aia) = crate::memory::advanced_interrupt_architecture() {
        let files = aia.interrupt_files.region;
        each(page_tables::domain::DirectMemoryAccessRegion {
            base: memory_address_kinds::PhysicalMemoryAddress::new(files.start()),
            size: files.size_bytes(),
            writable: true,
        });
    }
}

/// Push one 16-byte command, `dword0` and `dword1`, and poll the head until the IOMMU consumes it.
fn cmd_push(s: &mut Iommu, dword0: u64, dword1: u64) {
    let entries = 1u32 << CQ_LOG2;
    let slot = phys_to_virt(PhysicalMemoryAddress::new(
        s.cq + u64::from(s.cq_tail) * CMD_BYTES,
    ))
    .get() as *mut u64;
    // SAFETY: the command queue frame is kernel-owned, and the tail is an index below `entries`.
    unsafe {
        core::ptr::write_volatile(slot, dword0);
        core::ptr::write_volatile(slot.add(1), dword1);
    }
    // The IOMMU reads the command from memory: publish the words before moving the tail.
    crate::arch::direct_memory_access_write_barrier();
    // `cqt` and `cqh` are indexes into the queue, below `entries` (IOMMU specification 1.0.1,
    // "Command-queue tail"); the bits above are read-only zero, so a tail counted to twice the
    // queue would read back truncated and the wait below would never end.
    s.cq_tail = (s.cq_tail + 1) % entries;
    w32(s.base, CQT, s.cq_tail);

    let mut spins = 0u32;
    while r32(s.base, CQH) != s.cq_tail {
        spins += 1;
        assert!(
            spins < 1_000_000,
            "IOMMU stopped consuming commands (cqcsr {:#x})",
            r32(s.base, CQCSR),
        );
    }
}

/// The leaf frame at root index `index`, allocating it and installing its non-leaf entry the first
/// time, or `None` with no frame free.
///
/// The root entry is the only record of a leaf: no array beside it, so building [`Iommu`] costs no
/// stack (script/stack-frame-check). Only this function, under the `IOMMU` lock, writes it.
fn leaf_at(s: &mut Iommu, index: usize) -> Option<u64> {
    let entry =
        phys_to_virt(PhysicalMemoryAddress::new(s.ddt + index as u64 * 8)).get() as *mut u64;
    // SAFETY: ddt is a kernel-owned frame of ROOT_ENTRIES entries and `index` is below that
    // (`directory_position`).
    let existing = unsafe { core::ptr::read_volatile(entry) };
    if existing & NON_LEAF_ENTRY_VALID != 0 {
        return Some(non_leaf_entry_leaf(existing));
    }
    let leaf = crate::memory::alloc_zeroed()?.physical_address().get();
    // The leaf's contexts are zero, so invalid: publish them before the entry that makes the IOMMU
    // walk them.
    crate::arch::direct_memory_access_write_barrier();
    // SAFETY: as above. One aligned 64-bit store, so the IOMMU never reads half a pointer.
    unsafe { core::ptr::write_volatile(entry, non_leaf_entry(leaf)) };
    Some(leaf)
}

/// Point device `rid` at the Sv39 domain at `root`, tagged `pscid`, then invalidate whatever the
/// IOMMU cached for its previous domain.
///
/// Refuses a requester id past the directory with [`AttachError::BeyondDeviceTable`], and a new
/// leaf with no frame free with [`AttachError::NoFrameForTable`]. A refused device keeps no valid
/// context, so it faults on every transaction.
///
/// Takes the `IOMMU` lock, and allocates a leaf's frame under it.
pub fn attach(rid: u32, root: PhysicalMemoryAddress, pscid: u16) -> Result<(), AttachError> {
    let mut g = IOMMU.lock();
    let s = g.as_mut().expect("IOMMU attach before initialize");
    let position =
        directory_position(rid, s.dc_size_bytes).ok_or(AttachError::BeyondDeviceTable {
            requester_id: rid,
            limit: directory_limit(s.dc_size_bytes) as u32,
        })?;
    let leaf = leaf_at(s, position.leaf).ok_or(AttachError::NoFrameForTable)?;
    let gscid = guest_soft_context_id(rid);
    let second = match s.second_stage {
        Some(second_stage) => Some(SecondStage {
            root: second_stage,
            gscid,
            msi_table: match s.interrupt_file {
                Some(_) => Some(msi_table_of(s, rid)?),
                None => None,
            },
        }),
        None => None,
    };
    let words = device_context(root.get(), pscid, second);

    // The valid bit last, after a barrier, so the IOMMU never sees a valid entry with a stale root.
    let dc = phys_to_virt(PhysicalMemoryAddress::new(leaf + position.offset)).get() as *mut u64;
    // SAFETY: the leaf is a kernel-owned frame; `directory_position` bounds the offset so the whole
    // `dc_size_bytes`-long entry lies inside it.
    unsafe {
        core::ptr::write_volatile(dc.add(1), words[1]); // iohgatp
        core::ptr::write_volatile(dc.add(2), words[2]); // ta
        core::ptr::write_volatile(dc.add(3), words[3]); // fsc = iosatp
        if s.dc_size_bytes == 64 {
            for (i, &w) in words.iter().enumerate().skip(4) {
                core::ptr::write_volatile(dc.add(i), w); // msiptp, mask, pattern, reserved
            }
        }
    }
    crate::arch::direct_memory_access_write_barrier();
    // SAFETY: as above.
    unsafe {
        core::ptr::write_volatile(dc, words[0]); // tc: valid, faults reported (DTF clear)
    }
    crate::arch::direct_memory_access_write_barrier();

    // IODIR drops the cached context and, with DV set, the non-leaf entries that locate it. With
    // no second stage, IOTINVAL.VMA drops every translation. With one, the translations are tagged
    // with this device's GSCID, and IOTINVAL.VMA and IOTINVAL.GVMA with GV set drop exactly its
    // first-stage, second-stage and MSI entries. IOFENCE.C orders them all before any later
    // transaction.
    cmd_push(s, iodir_inval_ddt(rid), 0);
    if s.second_stage.is_some() {
        let (dword0, dword1) = iotinval_gscid(false, gscid, None);
        cmd_push(s, dword0, dword1);
        let (dword0, dword1) = iotinval_gscid(true, gscid, None);
        cmd_push(s, dword0, dword1);
    } else {
        cmd_push(s, CMD_IOTINVAL_VMA, 0);
    }
    cmd_push(s, CMD_IOFENCE_C, 0);
    Ok(())
}

/// **Device `rid`'s context in the directory**, through the direct map, allocating its leaf the
/// first time.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn context_of(s: &mut Iommu, rid: u32) -> Result<*mut u64, AttachError> {
    let position =
        directory_position(rid, s.dc_size_bytes).ok_or(AttachError::BeyondDeviceTable {
            requester_id: rid,
            limit: directory_limit(s.dc_size_bytes) as u32,
        })?;
    let leaf = leaf_at(s, position.leaf).ok_or(AttachError::NoFrameForTable)?;
    Ok(phys_to_virt(PhysicalMemoryAddress::new(leaf + position.offset)).get() as *mut u64)
}

/// **Device `rid`'s MSI page table**, allocated the first time and recorded in its context's
/// `msiptp`, so a message granted before the device is attached and one granted after land in the
/// same table, and [`attach`] keeps it. Only on a unit that remaps messages, whose contexts are
/// 64 bytes.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn msi_table_of(s: &mut Iommu, rid: u32) -> Result<u64, AttachError> {
    let dc = context_of(s, rid)?;
    // SAFETY: `context_of` returns a context inside a kernel-owned leaf, 64 bytes long on a unit
    // that remaps messages, so word 4 is `msiptp`.
    let msiptp = unsafe { core::ptr::read_volatile(dc.add(4)) };
    if msiptp >> 60 == MSIPTP_MODE_FLAT >> 60 {
        return Ok((msiptp & ((1 << 44) - 1)) << 12);
    }
    let table = crate::memory::alloc_zeroed()
        .ok_or(AttachError::NoFrameForTable)?
        .physical_address()
        .get();
    // Every entry is invalid: publish them before the pointer. The context is not yet valid, or is
    // rewritten whole by `attach` before the IOMMU reads it again.
    crate::arch::direct_memory_access_write_barrier();
    // SAFETY: as above.
    unsafe { core::ptr::write_volatile(dc.add(4), MSIPTP_MODE_FLAT | (table >> 12)) };
    Ok(table)
}

/// **Let device `rid` raise `identity` on the interrupt file at `file`**: write the entry in its
/// MSI page table, invalidate what the IOMMU cached for that page under the device's GSCID, and
/// return the message the device must send, data `identity` to page `identity` of the MSI window.
/// `Ok(None)` where the unit does not remap messages, and the caller sends straight to `file`.
///
/// Takes the `IOMMU` lock, and may allocate the device's table under it.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
pub(crate) fn grant_message(
    rid: u32,
    identity: u32,
    file: u64,
) -> Result<Option<crate::pci::MsiTarget>, &'static str> {
    let mut g = IOMMU.lock();
    let Some(s) = g.as_mut() else {
        return Ok(None);
    };
    let Some(interrupt_file) = s.interrupt_file else {
        return Ok(None);
    };
    if u64::from(identity) >= MSI_WINDOW_IDENTITIES {
        return Err("the identity is past the MSI window");
    }
    let table = msi_table_of(s, rid).map_err(|why| match why {
        AttachError::BeyondDeviceTable { .. } => "the requester is past the device directory",
        _ => "no frame for the requester's MSI page table",
    })?;
    let entry = msi_entry(interrupt_file, identity, file);
    let at = phys_to_virt(PhysicalMemoryAddress::new(table + u64::from(identity) * 16)).get()
        as *mut u64;
    // SAFETY: the table is one kernel-owned frame of MSI_WINDOW_IDENTITIES 16-byte entries and
    // `identity` is below that. The valid half last, after a barrier, so the IOMMU never reads a
    // valid entry with a stale notice.
    unsafe {
        core::ptr::write_volatile(at.add(1), entry[1]);
        crate::arch::direct_memory_access_write_barrier();
        core::ptr::write_volatile(at, entry[0]);
    }
    crate::arch::direct_memory_access_write_barrier();
    invalidate_message(s, rid, identity);
    Ok(Some(crate::pci::MsiTarget {
        message_address: msi_window_page(identity),
        data: identity,
    }))
}

/// **Take `identity` back from device `rid`**: invalidate its entry, so a message to that page
/// faults (cause 262), and drop what the IOMMU cached for it. Nothing where the unit does not remap
/// messages or the device has no table.
///
/// Takes the `IOMMU` lock.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
pub(crate) fn revoke_message(rid: u32, identity: u32) {
    let mut g = IOMMU.lock();
    let Some(s) = g.as_mut() else {
        return;
    };
    if s.interrupt_file.is_none() || u64::from(identity) >= MSI_WINDOW_IDENTITIES {
        return;
    }
    let Ok(table) = msi_table_of(s, rid) else {
        return;
    };
    let at = phys_to_virt(PhysicalMemoryAddress::new(table + u64::from(identity) * 16)).get()
        as *mut u64;
    // SAFETY: as in `grant_message`. The valid half first.
    unsafe {
        core::ptr::write_volatile(at, 0);
        crate::arch::direct_memory_access_write_barrier();
        core::ptr::write_volatile(at.add(1), 0);
    }
    crate::arch::direct_memory_access_write_barrier();
    invalidate_message(s, rid, identity);
}

/// `IOTINVAL.GVMA` for device `rid`'s window page for `identity`, then `IOFENCE.C`: the
/// guidelines' sequence after an MSI page table entry changes.
fn invalidate_message(s: &mut Iommu, rid: u32, identity: u32) {
    let (dword0, dword1) = iotinval_gscid(
        true,
        guest_soft_context_id(rid),
        Some(msi_window_page(identity)),
    );
    cmd_push(s, dword0, dword1);
    cmd_push(s, CMD_IOFENCE_C, 0);
}

/// Whether this unit remaps messages: whether [`for_each_reserved_region`] maps the MSI window
/// rather than the interrupt files, and [`grant_message`] writes entries.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
pub(crate) fn remaps_messages() -> bool {
    IOMMU
        .lock()
        .as_ref()
        .is_some_and(|s| s.interrupt_file.is_some())
}

/// The interrupt file device `rid`'s entry for `identity` notifies, if the entry is valid, so a
/// test that re-aims the entry can put it back.
#[cfg(test)]
pub(crate) fn message_notice(rid: u32, identity: u32) -> Option<u64> {
    let mut g = IOMMU.lock();
    let s = g.as_mut()?;
    s.interrupt_file?;
    if u64::from(identity) >= MSI_WINDOW_IDENTITIES {
        return None;
    }
    let dc = context_of(s, rid).ok()?;
    // SAFETY: as in `msi_table_of`.
    let msiptp = unsafe { core::ptr::read_volatile(dc.add(4)) };
    if msiptp >> 60 != MSIPTP_MODE_FLAT >> 60 {
        return None;
    }
    let table = (msiptp & ((1 << 44) - 1)) << 12;
    let at = phys_to_virt(PhysicalMemoryAddress::new(table + u64::from(identity) * 16)).get()
        as *const u64;
    // SAFETY: as in `grant_message`.
    let (word0, word1) = unsafe {
        (
            core::ptr::read_volatile(at),
            core::ptr::read_volatile(at.add(1)),
        )
    };
    (word0 & 1 == 1).then_some(((word1 >> 10) & ((1 << 44) - 1)) << 12)
}

/// **The shared identity second stage**: [`SECOND_STAGE_LEAVES`] 1 GiB leaves over Sv39x4's
/// 41-bit input, built once. Every device's first stage gives the addresses it may reach, and this
/// stage changes none of them; it exists so that a context may name an MSI page table.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn build_second_stage() -> u64 {
    let root = crate::memory::alloc_contiguous_aligned_zeroed(
        SECOND_STAGE_ROOT_FRAMES,
        SECOND_STAGE_ROOT_FRAMES,
    )
    .expect("no 16 KiB-aligned frames for the IOMMU's second stage")
    .physical_address()
    .get();
    let table = phys_to_virt(PhysicalMemoryAddress::new(root)).get() as *mut u64;
    for index in 0..SECOND_STAGE_LEAVES {
        // SAFETY: four fresh contiguous frames owned by this module, 2048 eight-byte entries.
        unsafe { core::ptr::write_volatile(table.add(index as usize), second_stage_leaf(index)) };
    }
    crate::arch::direct_memory_access_write_barrier();
    root
}

/// **The shared memory-resident interrupt file**: 512 bytes, 512-byte aligned (a frame is), with
/// every enable bit set. A notice is sent only for an enabled identity (AIA 1.0, "Memory-resident
/// interrupt files"; QEMU checks the enable bit before it sends), and the kernel decides which
/// identities a device may raise in the MSI page table, not here.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn build_memory_resident_interrupt_file() -> u64 {
    let file = zeroed_page_frame("memory-resident interrupt file");
    let words = phys_to_virt(PhysicalMemoryAddress::new(file)).get() as *mut u64;
    // Thirty-two groups of 64 identities: eight bytes of pending bits, then eight of enable bits.
    for group in 0..32 {
        // SAFETY: a fresh frame owned by this module; 512 bytes are 64 words.
        unsafe { core::ptr::write_volatile(words.add(group * 2 + 1), u64::MAX) };
    }
    crate::arch::direct_memory_access_write_barrier();
    file
}

/// **Refuse to boot with the MSI window over anything real**: the machine's RAM, its PCI windows
/// or its interrupt files. A device's write there would be taken for a message.
///
/// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
fn assert_msi_window_is_free() {
    let window = MSI_WINDOW_BASE..MSI_WINDOW_BASE + (MSI_WINDOW_IDENTITIES << 12);
    let overlaps =
        |base: u64, size: u64| base < window.end && window.start < base.saturating_add(size);
    for (base, size) in crate::memory::ram_regions() {
        assert!(
            !overlaps(base, size),
            "the MSI window overlaps RAM at {base:#x}"
        );
    }
    if let Some(((ecam, ecam_size), (mmio, mmio_size))) = crate::memory::pci_regions() {
        assert!(
            !overlaps(ecam, ecam_size),
            "the MSI window overlaps the PCI configuration space"
        );
        assert!(
            !overlaps(mmio, mmio_size),
            "the MSI window overlaps the PCI memory window"
        );
    }
    if let Some(aia) = crate::memory::advanced_interrupt_architecture() {
        let files = aia.interrupt_files.region;
        assert!(
            !overlaps(files.start(), files.size_bytes()),
            "the MSI window overlaps the interrupt files"
        );
    }
}

/// Pop one fault from the fault queue, or `None`. The confinement test drains it to prove the
/// hardware stopped a DMA escape.
///
/// Takes the `IOMMU` lock.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn take_fault() -> Option<Fault> {
    let mut g = IOMMU.lock();
    let s = g.as_mut()?;
    let entries = 1u32 << FQ_LOG2;
    let tail = r32(s.base, FQT);
    if tail == s.fq_head {
        return None;
    }
    let idx = (s.fq_head % entries) as u64;
    let rec = phys_to_virt(PhysicalMemoryAddress::new(s.fq + idx * FQ_BYTES)).get() as *const u64;
    // SAFETY: the fault queue frame is kernel-owned; the IOMMU wrote this record before moving
    // the tail, and idx is masked to the queue.
    let (hdr, iotval) = unsafe {
        (
            core::ptr::read_volatile(rec),
            core::ptr::read_volatile(rec.add(2)),
        )
    };
    s.fq_head = (s.fq_head + 1) % (2 * entries);
    w32(s.base, FQH, s.fq_head);
    Some(Fault {
        rid: (hdr >> 40) as u32 & 0xff_ffff, // DID, bits [63:40]
        code: (hdr & 0xfff) as u32,          // CAUSE, bits [11:0]
        addr: Some(iotval),
    })
}

/// Proofs that a device context names exactly the domain the kernel built, and that no requester
/// id's entry or invalidation lands on another's.
///
/// They run on an aarch64 host, where `crate::arch` is aarch64's, so they prove only this file's
/// word arithmetic. See nifeos/record:notes/riscv-port/iommu.md and nifeos/record:notes/kernel-proofs.md, stub-list item 8.
#[cfg(kani)]
mod proofs {
    use super::*;

    /// A RISC-V physical address is at most 56 bits (a 44-bit PPN of 4 KiB pages), which is also
    /// the width of `iosatp`'s PPN field. Spelled once so the assumption and the field agree.
    const PA_BITS: u32 = 56;

    /// The IOMMU is handed exactly the domain the kernel built, and it is still translating.
    ///
    /// `iosatp.MODE` is Sv39 for every `root`, since MODE 0 is Bare; the PPN, PSCID and other words
    /// are exact for a page-frame root below 2^56. With a second stage, `iohgatp` names exactly the
    /// shared root under this device's GSCID, and `msiptp` exactly this device's table, with the
    /// window's mask and pattern; without one, both stay off. See
    /// nifeos/record:notes/riscv-port/iommu.md.
    ///
    /// Falsification: replayable `falsifications/arch.riscv64.iommu.proofs.the_iommu_is_handed_exactly_the_domain_the_kernel_built.patch`
    #[kani::proof]
    fn the_iommu_is_handed_exactly_the_domain_the_kernel_built() {
        let root: u64 = kani::any();
        let pscid: u16 = kani::any();
        let second_root: u64 = kani::any();
        let gscid: u16 = kani::any();
        let msi_table: u64 = kani::any();
        let has_second: bool = kani::any();
        let has_table: bool = kani::any();
        let second = has_second.then_some(SecondStage {
            root: second_root,
            gscid,
            msi_table: has_table.then_some(msi_table),
        });

        let dc = device_context(root, pscid, second);
        assert!(
            dc[3] >> 60 == 8,
            "iosatp.MODE is Sv39 for every root: no address bit can turn translation off"
        );

        // From `page_tables::domain`: a page frame in RAM.
        kani::assume(root % page_frames::FRAME_BYTES == 0);
        kani::assume(root < 1 << PA_BITS);

        // On the whole address, so the harness does not repeat the implementation's `>> 12`.
        assert!(
            (dc[3] & ((1 << 44) - 1)) << 12 == root,
            "iosatp.PPN is the table root entire"
        );
        assert!(
            (dc[3] >> 44) & 0xffff == 0,
            "iosatp's reserved bits [59:44] are zero: no address bit reached them"
        );
        assert!(
            (dc[2] >> 12) & 0xf_ffff == pscid as u64 && dc[2] & !(0xf_ffff << 12) == 0,
            "ta.PSCID is this domain's tag, and nothing else in ta is set"
        );
        assert!(
            dc[0] == 1,
            "tc.V is set and nothing else: DTF clear, so faults are reported"
        );
        assert!(dc[7] == 0, "the reserved word is zero");
        if !has_second {
            assert!(
                dc[1] == 0,
                "iohgatp is Bare: no second stage to translate through"
            );
            assert!(
                dc[4..].iter().all(|&w| w == 0),
                "the extended format's MSI words are zero, msiptp.MODE Off"
            );
            return;
        }

        // The second stage's root is 16 KiB aligned, and the table a frame, both in RAM.
        kani::assume(second_root % (4 * page_frames::FRAME_BYTES) == 0);
        kani::assume(second_root < 1 << PA_BITS);
        kani::assume(msi_table % page_frames::FRAME_BYTES == 0);
        kani::assume(msi_table < 1 << PA_BITS);
        assert!(dc[1] >> 60 == 8, "iohgatp.MODE is Sv39x4");
        assert!(
            (dc[1] >> 44) & 0xffff == gscid as u64,
            "iohgatp.GSCID is this device's own"
        );
        assert!(
            (dc[1] & ((1 << 44) - 1)) << 12 == second_root,
            "iohgatp.PPN is the shared second stage's root entire"
        );
        if !has_table {
            assert!(
                dc[4..].iter().all(|&w| w == 0),
                "with no MSI page table, msiptp.MODE is Off and the window is unset"
            );
            return;
        }
        assert!(dc[4] >> 60 == 1, "msiptp.MODE is Flat");
        assert!(
            (dc[4] >> 44) & 0xffff == 0,
            "msiptp's reserved bits [59:44] are zero: no address bit reached them"
        );
        assert!(
            (dc[4] & ((1 << 44) - 1)) << 12 == msi_table,
            "msiptp.PPN is this device's table entire"
        );
        assert!(
            dc[5] == 0xff,
            "msi_addr_mask picks exactly the window's 256 identities"
        );
        assert!(
            dc[6] << 12 == 0x3f_fff0_0000,
            "msi_addr_pattern is the window's page number"
        );
        assert!(
            dc[5] & dc[6] == 0,
            "the pattern has no bit the mask frees, so the window's first page is identity 0"
        );
    }

    /// A device raises only the identity its MSI entry names, on the hart the kernel chose.
    ///
    /// The entry is valid and in MRIF mode, never basic-translate mode (which would forward the
    /// device's own data as the identity); its notice id is the identity and its notice page the
    /// hart's file, exact; its memory-resident interrupt file is exact; and no reserved bit or
    /// `C` is set. See nifeos/record:notes/riscv-port/iommu.md.
    ///
    /// Falsification: replayable `falsifications/arch.riscv64.iommu.proofs.a_device_raises_only_the_identity_its_entry_names.patch`
    #[kani::proof]
    fn a_device_raises_only_the_identity_its_entry_names() {
        let interrupt_file: u64 = kani::any();
        let identity: u32 = kani::any();
        let notice: u64 = kani::any();
        // A frame in RAM, a hart's 4 KiB interrupt file, and an identity in the window.
        kani::assume(interrupt_file % page_frames::FRAME_BYTES == 0);
        kani::assume(interrupt_file < 1 << PA_BITS);
        kani::assume(notice % page_frames::FRAME_BYTES == 0);
        kani::assume(notice < 1 << PA_BITS);
        kani::assume(u64::from(identity) < MSI_WINDOW_IDENTITIES);

        let [word0, word1] = msi_entry(interrupt_file, identity, notice);
        assert!(word0 & 1 == 1, "the entry is valid");
        assert!(
            (word0 >> 1) & 0b11 == 1,
            "the entry is in MRIF mode, so the device's data never becomes the identity"
        );
        assert!(
            ((word0 >> 7) & ((1 << 47) - 1)) << 9 == interrupt_file,
            "the memory-resident interrupt file is the kernel's entire"
        );
        assert!(
            word0 & !(1 | 0b11 << 1 | ((1u64 << 47) - 1) << 7) == 0,
            "no reserved bit and no C is set in the first doubleword"
        );
        assert!(
            (word1 & 0x3ff) | ((word1 >> 60) & 1) << 10 == u64::from(identity),
            "the notice id is exactly the granted identity"
        );
        assert!(
            ((word1 >> 10) & ((1 << 44) - 1)) << 12 == notice,
            "the notice goes to exactly the hart's interrupt file"
        );
        assert!(
            word1 & !(0x3ff | ((1u64 << 44) - 1) << 10 | 1 << 60) == 0,
            "no reserved bit is set in the second doubleword"
        );
    }

    /// The shared second stage is the identity over Sv39x4's whole input, so it changes no address
    /// a device's own first stage grants, and grants nothing the first stage does not.
    ///
    /// Each of the 2048 leaves maps its own GiB to itself, readable and writable, user, accessed
    /// and dirty, not executable, with no reserved bit set.
    ///
    /// Falsification: replayable `falsifications/arch.riscv64.iommu.proofs.the_second_stage_is_the_identity.patch`
    #[kani::proof]
    fn the_second_stage_is_the_identity() {
        let index: u64 = kani::any();
        kani::assume(index < SECOND_STAGE_LEAVES);
        let leaf = second_stage_leaf(index);
        assert!(
            ((leaf >> 10) & ((1 << 44) - 1)) << 12 == index << 30,
            "leaf i maps guest physical GiB i to physical GiB i"
        );
        assert!(
            leaf & 0x3ff == 0b1101_0111,
            "valid, readable, writable, user, accessed and dirty; not executable, not global"
        );
        assert!(leaf >> 54 == 0, "no reserved, PBMT or N bit is set");
        assert!(
            SECOND_STAGE_LEAVES << 30 == 1 << 41,
            "the leaves cover Sv39x4's 41-bit input exactly"
        );
    }

    /// The invalidations name exactly this device's GSCID, and the window page when given.
    ///
    /// `IOTINVAL.GVMA` and `IOTINVAL.VMA` with `GV` set, `PSCV` clear (illegal with `GVMA`), and
    /// `AV` set exactly when an address is given, which lands in `ADDR[63:12]` at bits `[61:10]`.
    ///
    /// Falsification: replayable `falsifications/arch.riscv64.iommu.proofs.an_invalidation_names_exactly_this_device.patch`
    #[kani::proof]
    fn an_invalidation_names_exactly_this_device() {
        let gvma: bool = kani::any();
        let gscid: u16 = kani::any();
        let address: u64 = kani::any();
        let has_address: bool = kani::any();
        kani::assume(address % page_frames::FRAME_BYTES == 0);
        kani::assume(address < 1 << PA_BITS);

        let (dword0, dword1) = iotinval_gscid(gvma, gscid, has_address.then_some(address));
        assert!(dword0 & 0x7f == 1, "the opcode is IOTINVAL");
        assert!(
            (dword0 >> 7) & 0b111 == u64::from(gvma),
            "the function is GVMA when asked, VMA otherwise"
        );
        assert!((dword0 >> 33) & 1 == 1, "GV is set");
        assert!((dword0 >> 32) & 1 == 0, "PSCV is clear");
        assert!(
            (dword0 >> 44) & 0xffff == gscid as u64,
            "GSCID is exactly this device's"
        );
        assert!(
            (dword0 >> 10) & 1 == u64::from(has_address),
            "AV is set exactly when an address is given"
        );
        assert!(
            dword0 & !(0x7f | 0b111 << 7 | 1 << 10 | 1 << 33 | 0xffff << 44) == 0,
            "no other field is set"
        );
        if has_address {
            assert!(
                (dword1 >> 10) << 12 == address,
                "ADDR is the window page entire"
            );
        } else {
            assert!(dword1 == 0, "no address is named");
        }
    }

    /// No device can reach another device's context, or invalidate the wrong one, in either
    /// context format, and a device past the directory is refused.
    ///
    /// Over every `u32`, `directory_position` admits exactly the ids below the directory's limit,
    /// places each in one root entry and inside its leaf's frame, and no two share a byte; and
    /// `IODIR.INVAL_DDT` decodes to exactly this device with DV set. See nifeos/record:notes/riscv-port/iommu.md.
    ///
    /// Falsification: replayable `falsifications/arch.riscv64.iommu.proofs.no_device_can_reach_another_devices_context.patch`
    #[kani::proof]
    fn no_device_can_reach_another_devices_context() {
        let a: u32 = kani::any();
        let b: u32 = kani::any();
        let extended: bool = kani::any();
        let dc_size_bytes: u64 = if extended { 64 } else { 32 };

        let (pa, pb) = (
            directory_position(a, dc_size_bytes),
            directory_position(b, dc_size_bytes),
        );
        // Stated as the spec's device_id widths for a two-level directory, not as the function's
        // own expression: 15 bits extended, 16 base.
        let width = if extended { 15 } else { 16 };
        assert!(
            pa.is_some() == (a < 1 << width),
            "exactly the ids the spec's two-level directory holds are placed, and every other is refused"
        );

        if a <= u16::MAX as u32 {
            let cmd = iodir_inval_ddt(a);
            assert!(
                cmd & 0x7f == 3 && (cmd >> 7) & 0b111 == 0,
                "the command is IODIR.INVAL_DDT"
            );
            assert!(
                (cmd >> 33) & 1 == 1,
                "DV is set, so the DID field is honoured"
            );
            assert!(
                cmd >> 40 == a as u64,
                "the invalidation names exactly the device just attached"
            );
        }

        let (Some(pa), Some(pb)) = (pa, pb) else {
            return;
        };
        assert!(
            pa.leaf < ROOT_ENTRIES as usize,
            "every admitted device's leaf has an entry in the root frame"
        );
        assert!(
            pa.offset + dc_size_bytes <= page_frames::FRAME_BYTES,
            "every context the bound admits lies inside its leaf's single frame"
        );
        assert!(
            pa.offset % 8 == 0,
            "every context starts on the 8-byte boundary its 64-bit stores need"
        );
        assert!(
            a == b
                || pa.leaf != pb.leaf
                || pa.offset + dc_size_bytes <= pb.offset
                || pb.offset + dc_size_bytes <= pa.offset,
            "two different devices never share a byte of the directory"
        );
    }

    /// The root frame names exactly the leaf the kernel allocated, and nothing else.
    ///
    /// A lost PPN bit walks another frame as this device's contexts, and a set reserved bit makes
    /// the IOMMU refuse the whole leaf as misconfigured.
    ///
    /// Falsification: replayable `falsifications/arch.riscv64.iommu.proofs.the_root_entry_names_exactly_the_leaf.patch`
    #[kani::proof]
    fn the_root_entry_names_exactly_the_leaf() {
        let leaf: u64 = kani::any();
        // A leaf is a page frame in RAM.
        kani::assume(leaf % page_frames::FRAME_BYTES == 0);
        kani::assume(leaf < 1 << PA_BITS);

        let entry = non_leaf_entry(leaf);
        assert!(entry & 1 == 1, "the entry is valid");
        assert!(
            ((entry >> 10) & ((1 << 44) - 1)) << 12 == leaf,
            "the PPN is the leaf entire"
        );
        assert!(
            entry & !(((1u64 << 44) - 1) << 10 | 1) == 0,
            "no reserved bit is set: no address bit reached one"
        );
        assert!(
            non_leaf_entry_leaf(entry) == leaf,
            "reading the entry back gives the leaf it was written with"
        );
    }
}

#[cfg(test)]
mod tests {
    /// **The command queue goes round more than once**: more commands than the queue holds are
    /// each consumed, so the tail wraps where the IOMMU's does.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by milestone/1068-riscv-msi-page-table-forged.
    #[test_case]
    fn the_command_queue_goes_round_more_than_once() {
        let mut g = super::IOMMU.lock();
        let Some(s) = g.as_mut() else {
            crate::testing::skip!("no IOMMU on this machine");
        };
        for _ in 0..2 * (1u32 << super::CQ_LOG2) + 1 {
            super::cmd_push(s, super::CMD_IOFENCE_C, 0);
        }
    }
}
