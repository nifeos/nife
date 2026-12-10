//! Where are the RISC-V Advanced Interrupt Architecture (AIA)'s supervisor-level parts? Read from
//! the device tree: each hart's interrupt file, and the domain that forwards wired sources to them.
//!
//! The AIA (version 1.0) has two parts a supervisor drives. The **Incoming Message-Signaled
//! Interrupt Controller (IMSIC)** gives each hart an interrupt file: a 4 KiB page a device writes
//! an identity into, and a set of pending and enable bits the hart reaches through `siselect` and
//! `sireg`. The **Advanced Platform-Level Interrupt Controller (APLIC)** takes wired sources and,
//! in Message-Signaled Interrupt (MSI) delivery mode, makes each a write to one of those pages.
//! A machine usually has two of each, machine level and supervisor level; this module answers only
//! for the supervisor level, which is the one a kernel in S-mode owns.
//!
//! The bindings followed are `riscv,imsics.yaml` and `riscv,aplic.yaml` in the device tree
//! bindings, and QEMU `virt`'s `aia=aplic-imsic` tree is the fixture. The supervisor-level IMSIC is
//! the one whose `interrupts-extended` raises interrupt 9 (supervisor external) in each hart's
//! `riscv,cpu-intc`; entry *k* of that list is the hart whose interrupt file has index *k*. The
//! supervisor-level APLIC is the one whose `msi-parent` names that IMSIC.
//!
//! Prior art: OpenBSD's `imsic_attach` (`sys/arch/riscv64/dev/imsic.c`) and FreeBSD's
//! `imsic_parse_fdt_msi_config` (`sys/riscv/riscv/imsic.c`) read the same properties. Both assume
//! a hart's file index is its hart id; this module reads the index from `interrupts-extended`
//! instead, which is what the binding defines.
//!
//! # BUGS
//!
//! - One interrupt-file group only: a tree whose IMSIC has more than one `reg` region (several
//!   groups, as a multi-socket machine would) is refused with [`Refusal::SeveralGroups`].
//! - Guest interrupt files are counted in the stride (`riscv,guest-index-bits`) but never offered.
//! - A hart id at or above [`MAXIMUM_HARTS`] is not recorded, and so has no file.
//! - A source named only by a nexus node's `interrupt-map` (a PCI host's wired lines) is taken as
//!   level high, whatever the map says: nothing routes those lines under the AIA.
//! - Each node's `reg` is read again by its name, the first match at any depth, so a tree with two
//!   IMSIC or APLIC nodes of one name under different parents may give the wrong region.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia:
//! `advanced_interrupt_architecture` for the module (alias `aia`, the specification's and both
//! BSDs' word), `AdvancedInterruptArchitecture`, `InterruptFiles` and
//! `AdvancedPlatformInterruptController` for the records, `Refusal` for the error.

use device_tree_blob::{DeviceTreeBlob, Error, Node, Region};

use crate::plic::SUPERVISOR_EXTERNAL_INTERRUPT;
use crate::root_register_regions;

/// The most harts whose interrupt file this module records, indexed by hart id; matches
/// [`crate::riscv64::MAXIMUM_HARTS`].
///
/// Name: provisional (this module's block).
pub const MAXIMUM_HARTS: usize = crate::riscv64::MAXIMUM_HARTS;

/// The `compatible` an IMSIC carries. QEMU writes `qemu,imsics` before it.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
pub const INTERRUPT_FILES_COMPATIBLE: &[u8] = b"riscv,imsics";

/// The `compatible` an APLIC carries. QEMU writes `qemu,aplic` before it.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
pub const PLATFORM_CONTROLLER_COMPATIBLE: &[u8] = b"riscv,aplic";

/// One interrupt file is one 4 KiB page (AIA specification, chapter 3, "Interrupt files").
const FILE_SHIFT: u32 = 12;

/// **The supervisor-level IMSIC**: where each hart's interrupt file is, and how many identities a
/// file holds.
///
/// Name: provisional (this module's block).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct InterruptFiles {
    /// The physical address of interrupt file index 0, and the length of the whole group.
    pub region: Region,
    /// `riscv,num-ids`: the highest identity a file implements. Identity 0 is never an interrupt,
    /// so a file takes identities 1 to this inclusive.
    pub identities: u32,
    /// `riscv,guest-index-bits`: how many guest files sit beside each hart's supervisor file,
    /// as a power of two. It widens the stride between harts' files.
    pub guest_index_bits: u32,
    /// The IMSIC node's `phandle`, which an APLIC's `msi-parent` names.
    pub phandle: u32,
    /// `index[hart]`: the hart's interrupt file index, or `None` where the tree gave none.
    index: [Option<u16>; MAXIMUM_HARTS],
}

impl InterruptFiles {
    /// Hart `hart`'s interrupt file index, or `None` when the tree did not list it.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
    pub fn hart_index(&self, hart: usize) -> Option<usize> {
        self.index.get(hart).copied().flatten().map(usize::from)
    }

    /// **Where a message to hart `hart`'s supervisor file is written**: the file's physical
    /// address, `base + index << (12 + guest_index_bits)` (AIA specification, chapter 3, "Interrupt
    /// files and their memory-mapped registers"; OpenBSD's `imsic_msi_addr`, FreeBSD's
    /// `imsic_msi_map_msi`). The device writes the identity, little-endian, to its first word,
    /// `seteipnum_le`. `None` for a hart with no file, or a file that would lie outside the region.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
    pub fn message_physical_address(&self, hart: usize) -> Option<u64> {
        let index = self.hart_index(hart)? as u64;
        let offset = index.checked_shl(FILE_SHIFT + self.guest_index_bits)?;
        let end = offset.checked_add(1 << FILE_SHIFT)?;
        if end > self.region.size_bytes() {
            return None;
        }
        self.region.start().checked_add(offset)
    }

    /// How many harts have a file recorded.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
    pub fn len(&self) -> usize {
        self.index.iter().filter(|i| i.is_some()).count()
    }

    /// Whether no hart has a file recorded.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// **The supervisor-level APLIC domain**, which forwards wired sources to [`InterruptFiles`] by
/// message.
///
/// Name: provisional (this module's block).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct AdvancedPlatformInterruptController {
    /// The domain's register block.
    pub region: Region,
    /// `riscv,num-sources`: the highest source number. Sources are 1 to this inclusive.
    pub sources: u32,
    /// The sources some node's `interrupts` wires as anything but level high, one bit each.
    other_than_level_high: SourceSet,
}

/// One bit for each source an APLIC can have, 0 to 1023.
type SourceSet = [u32; 32];

impl AdvancedPlatformInterruptController {
    /// **Is `source` wired level high?** `true` unless a node of the tree says otherwise, so a
    /// source no node names is taken as level high, and so is a number no APLIC has.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
    pub fn is_level_high(&self, source: u32) -> bool {
        let word = self.other_than_level_high.get(source as usize / 32);
        word.is_none_or(|word| word & (1 << (source % 32)) == 0)
    }
}

/// **The highest wired source that keeps its own number as its identity**, so that message vectors
/// have the identities above it. Where the sources leave at least a quarter of the identities
/// free, every one of them; otherwise three quarters of the identities.
///
/// `identities` is the highest identity the caller can route. An APLIC may have more sources than
/// that (the `K3` states 512 sources and 511 identities), and one that took them all would
/// leave no PCI function a vector.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
pub fn highest_wired_identity(sources: u32, identities: u32) -> u32 {
    sources.min(identities - identities / 4)
}

/// **The supervisor-level AIA**: its interrupt files, and the APLIC domain that feeds them, where
/// the tree names one.
///
/// Name: provisional (this module's block).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct AdvancedInterruptArchitecture {
    pub interrupt_files: InterruptFiles,
    pub platform_controller: Option<AdvancedPlatformInterruptController>,
}

/// **Why a tree's AIA is not one this module will describe.**
///
/// Name: provisional (this module's block).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The tree itself could not be read.
    Tree(Error),
    /// The supervisor IMSIC lists more than one register region: several groups. See BUGS.
    SeveralGroups,
    /// The IMSIC has no `reg`, no `phandle`, or no `riscv,num-ids`; or the APLIC that feeds it has
    /// no `reg`, or more than one, or no `riscv,num-sources`.
    Incomplete,
    /// `riscv,num-ids` is outside the specification's 63 to 2047, or one less than a multiple of 64
    /// it is not (AIA specification, chapter 3, "Interrupt identities").
    Identities(u32),
    /// `riscv,guest-index-bits` above 6, the width of the guest index an APLIC's `target` register
    /// holds (AIA specification, chapter 4, "Interrupt targets"). The binding allows 7.
    GuestIndexBits(u32),
    /// A listed hart's file lies outside the IMSIC's region.
    FileOutsideRegion { hart: usize },
    /// The APLIC's `riscv,num-sources` is outside the specification's 1 to 1023.
    Sources(u32),
    /// The APLIC's register block is shorter than the 16 KiB its registers span, up to `target`
    /// for source 1023.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
    RegisterBlockTooSmall { size_bytes: u64 },
}

/// The bytes an APLIC domain's registers span: `target[1023]` ends at 0x4000.
const PLATFORM_CONTROLLER_REGISTER_BYTES: u64 = 0x4000;

/// A level-sensitive, active-high source, in the second cell of an interrupt specifier
/// (the APLIC's devicetree binding, which takes the values of `interrupt-controller/irq.h`).
const LEVEL_HIGH: u32 = 4;

/// The deepest node [`mark_other_than_level_high`] reads, so a malformed tree cannot spend the
/// stack. The trees read so far are five deep.
const DEEPEST_NODE: usize = 16;

/// Record one `(source, kind)` specifier in `out`.
fn mark(specifier: &[u8], out: &mut SourceSet) {
    if let (Some(source), Some(kind)) = (cell(specifier), specifier.get(4..).and_then(cell))
        && kind != LEVEL_HIGH
        && let Some(word) = out.get_mut(source as usize / 32)
    {
        *word |= 1 << (source % 32);
    }
}

/// Set a bit in `out` for every source of `controller` (a phandle) that `node` or a node below it
/// wires as anything but level high. `parent` is the interrupt parent `node` inherits (Devicetree
/// Specification 0.4, "Interrupts and Interrupt Mapping"; an APLIC's specifier is two cells). A node
/// with `#interrupt-cells` is itself the parent of what is below it, whatever its own parent is.
#[inline(never)] // it recurses, so its frame is kept to its own locals
fn mark_other_than_level_high(
    device_tree: &DeviceTreeBlob<'_>,
    node: &Node<'_>,
    parent: Option<u32>,
    controller: u32,
    depth: usize,
    out: &mut SourceSet,
) {
    let parent = node.property(b"interrupt-parent").and_then(cell).or(parent);
    if let Some(extended) = node.property(b"interrupts-extended") {
        // Each entry is a controller's phandle, then as many cells as that controller asks for.
        // `interrupts-extended` is read instead of `interrupts` where a node has both.
        let mut rest = extended;
        while let Some(phandle) = cell(rest) {
            let Some(cells) = device_tree
                .nodes()
                .find(|n| n.property(b"phandle").and_then(cell) == Some(phandle))
                .and_then(|n| n.property(b"#interrupt-cells").and_then(cell))
            else {
                break;
            };
            let Some((specifier, after)) = rest
                .get(4..)
                .and_then(|r| r.split_at_checked(cells as usize * 4))
            else {
                break;
            };
            if phandle == controller {
                mark(specifier, out);
            }
            rest = after;
        }
    } else if parent == Some(controller)
        && let Some(interrupts) = node.property(b"interrupts")
    {
        for specifier in interrupts.as_chunks::<8>().0 {
            mark(specifier, out);
        }
    }
    if depth < DEEPEST_NODE {
        let inherited = if node.property(b"#interrupt-cells").is_some() {
            node.property(b"phandle").and_then(cell)
        } else {
            parent
        };
        for child in node.children() {
            mark_other_than_level_high(device_tree, &child, inherited, controller, depth + 1, out);
        }
    }
}

/// The largest hart index an APLIC's `target` register holds, bits 31:18 (AIA specification,
/// chapter 4, "Interrupt targets").
const HART_INDEX_MAXIMUM: usize = (1 << 14) - 1;

impl From<Error> for Refusal {
    fn from(e: Error) -> Self {
        Refusal::Tree(e)
    }
}

/// One big-endian cell, or `None` for a value too short to hold one.
fn cell(value: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(value.get(..4)?.try_into().ok()?))
}

/// Does a `compatible` value list `wanted` among its zero-separated strings?
fn lists(value: &[u8], wanted: &[u8]) -> bool {
    value.split(|&b| b == 0).any(|s| s == wanted)
}

/// `(phandle of each hart's `riscv,cpu-intc` controller, that hart's id)`, read from `/cpus`: the
/// controller is a child of its `cpu@` node, so the pair is read from the nesting rather than from
/// tree order.
fn hart_controllers(device_tree: &DeviceTreeBlob<'_>) -> [Option<(u32, u64)>; MAXIMUM_HARTS] {
    let mut out = [None; MAXIMUM_HARTS];
    let Some(cpus) = device_tree.find_node(b"/cpus") else {
        return out;
    };
    let hart_id_cells = cpus.property(b"#address-cells").and_then(cell).unwrap_or(1);
    let mut n = 0;
    for cpu in cpus.children() {
        if !cpu.name().starts_with(b"cpu@") {
            continue;
        }
        let Some(register) = cpu.property(b"reg") else {
            continue;
        };
        let hart = match hart_id_cells {
            1 => cell(register).map(u64::from),
            2 => register.first_chunk().map(|id| u64::from_be_bytes(*id)),
            _ => None,
        };
        let Some(hart) = hart else {
            continue;
        };
        for controller in cpu.children() {
            let is_hart_controller = controller
                .property(b"compatible")
                .is_some_and(|c| lists(c, b"riscv,cpu-intc"));
            if let (true, Some(phandle), Some(slot)) = (
                is_hart_controller,
                controller.property(b"phandle").and_then(cell),
                out.get_mut(n),
            ) {
                *slot = Some((phandle, hart));
                n += 1;
            }
        }
    }
    out
}

/// The supervisor APLIC: the one whose messages go to the IMSIC `files` (a phandle). `None` where
/// the tree names none.
///
/// Out of line so that its locals are not in [`discover`]'s frame, which a kernel stack's guard
/// page bounds.
#[inline(never)]
fn read_platform_controller(
    device_tree: &DeviceTreeBlob<'_>,
    files: u32,
) -> Result<Option<AdvancedPlatformInterruptController>, Refusal> {
    let Some(node) = device_tree.nodes().find(|node| {
        node.property(b"compatible")
            .is_some_and(|c| lists(c, PLATFORM_CONTROLLER_COMPATIBLE))
            && node.property(b"msi-parent").and_then(cell) == Some(files)
    }) else {
        return Ok(None);
    };
    let mut region = [Region::new(0, 0); 2];
    let sources = node.property(b"riscv,num-sources").and_then(cell);
    let found = root_register_regions::of_node(&node, &mut region)?;
    let (1, Some(sources)) = (found, sources) else {
        return Err(Refusal::Incomplete);
    };
    if !(1..=1023).contains(&sources) {
        return Err(Refusal::Sources(sources));
    }
    if region[0].size_bytes() < PLATFORM_CONTROLLER_REGISTER_BYTES {
        return Err(Refusal::RegisterBlockTooSmall {
            size_bytes: region[0].size_bytes(),
        });
    }
    let mut other_than_level_high = [0; 32];
    if let Some(controller) = node.property(b"phandle").and_then(cell) {
        mark_other_than_level_high(
            device_tree,
            &device_tree.root(),
            None,
            controller,
            0,
            &mut other_than_level_high,
        );
    }
    Ok(Some(AdvancedPlatformInterruptController {
        region: region[0],
        sources,
        other_than_level_high,
    }))
}

/// **Read the supervisor-level AIA.** `Ok(None)` for a tree with no supervisor IMSIC (a
/// Platform-Level Interrupt Controller (PLIC) machine, or aarch64), so the caller falls back to
/// whatever else the tree names.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1065-riscv64-aia.
pub fn discover(
    device_tree: &DeviceTreeBlob<'_>,
) -> Result<Option<AdvancedInterruptArchitecture>, Refusal> {
    let controllers = hart_controllers(device_tree);

    // The supervisor IMSIC: the first whose `interrupts-extended` raises supervisor external
    // interrupts. Its entries are two cells, the hart controller's phandle and the interrupt
    // number.
    let Some(files_node) = device_tree.nodes().find(|node| {
        node.property(b"compatible")
            .is_some_and(|c| lists(c, INTERRUPT_FILES_COMPATIBLE))
            && node
                .property(b"interrupts-extended")
                .and_then(|e| e.get(4..8))
                .and_then(cell)
                == Some(SUPERVISOR_EXTERNAL_INTERRUPT)
    }) else {
        return Ok(None);
    };

    let mut regions = [Region::new(0, 0); 2];
    let found = root_register_regions::of_node(&files_node, &mut regions)?;
    if found > 1 {
        return Err(Refusal::SeveralGroups);
    }
    let (Some(phandle), Some(identities), 1) = (
        files_node.property(b"phandle").and_then(cell),
        files_node.property(b"riscv,num-ids").and_then(cell),
        found,
    ) else {
        return Err(Refusal::Incomplete);
    };
    if !(63..=2047).contains(&identities) || (identities + 1) % 64 != 0 {
        return Err(Refusal::Identities(identities));
    }
    let guest_index_bits = files_node
        .property(b"riscv,guest-index-bits")
        .and_then(cell)
        .unwrap_or(0);
    if guest_index_bits > 6 {
        return Err(Refusal::GuestIndexBits(guest_index_bits));
    }

    let mut files = InterruptFiles {
        region: regions[0],
        identities,
        guest_index_bits,
        phandle,
        index: [None; MAXIMUM_HARTS],
    };
    let entries = files_node.property(b"interrupts-extended").unwrap_or(&[]);
    for (index, entry) in entries.as_chunks::<8>().0.iter().enumerate() {
        let (Some(hart_controller), Some(interrupt)) = (cell(&entry[..4]), cell(&entry[4..]))
        else {
            continue;
        };
        if interrupt != SUPERVISOR_EXTERNAL_INTERRUPT || index > HART_INDEX_MAXIMUM {
            continue;
        }
        let hart = controllers
            .iter()
            .flatten()
            .find(|(phandle, _)| *phandle == hart_controller)
            .and_then(|&(_, hart)| usize::try_from(hart).ok());
        if let Some(hart) = hart
            && let Some(slot) = files.index.get_mut(hart)
        {
            *slot = Some(index as u16);
            if files.message_physical_address(hart).is_none() {
                return Err(Refusal::FileOutsideRegion { hart });
            }
        }
    }

    let platform_controller = read_platform_controller(device_tree, phandle)?;
    Ok(Some(AdvancedInterruptArchitecture {
        interrupt_files: files,
        platform_controller,
    }))
}
