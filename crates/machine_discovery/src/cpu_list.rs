//! Which cores does this machine have? The `/cpus` node, decoded: a `cpu@` node per core with its
//! hardware id in `reg`, in the address cells `/cpus` declares (one or two; the Arm CPU binding
//! requires two once any `MPIDR_EL1.Aff3` is nonzero).
//!
//! What the id means is the architecture's, and the only thing done with it is handing it back to
//! the firmware call that starts the core. See `notes/machine-discovery.md` ("The core list").

//! # BUGS
//!
//! - A core past [`MAXIMUM_CPU_NODES`] is counted in [`CpuList::described`] and not recorded, and a
//!   caller cannot see which part it missed.
//! - `status`, `enable-method` and `supervisor` are recorded, not obeyed. [`Cpu::is_startable`] is
//!   the caller's decision as a predicate, applied by `smp::read_cpu_list`.
//! - `/cpus` is found by name, not by binding: the specification names the node, and it has no
//!   `compatible`.

use device_tree_blob::{DeviceTreeBlob, Error, Node};

/// The most `cpu@` nodes [`CpuList::from_device_tree`] will record.
///
/// Sixteen, matching [`crate::riscv64::MAXIMUM_HARTS`], which is twice the kernel's `MAXIMUM_CPUS`
/// and costs 24 bytes each. A machine with more is reported as truncated ([`CpuList::described`]
/// keeps counting) rather than silently half-read.
///
/// Name: ratified 2026-10-27 (#2797).
pub const MAXIMUM_CPU_NODES: usize = 16;

/// How firmware says a core is started, from `enable-method`.
///
/// Recorded rather than acted on: see the module BUGS. The variants are the two the ARM CPU binding
/// defines plus the two ways a tree can decline to answer.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum EnableMethod {
    /// No `enable-method` property. Normal on RISC-V, where SBI HSM is the only mechanism and the
    /// binding does not ask; on aarch64 it means the tree did not say.
    #[default]
    Unstated,
    /// `"psci"`: a firmware call. What QEMU `virt` states and what this kernel speaks.
    Psci,
    /// `"spin-table"`: the core is already running, spinning on a mailbox address the node's
    /// `cpu-release-addr` names. A different bring-up mechanism entirely, and one this kernel does
    /// not implement.
    SpinTable,
    /// Something else, which for aarch64 means a per-SoC method (`"brcm,bcm2836-smp"` and friends).
    Other,
}

impl EnableMethod {
    /// Decode an `enable-method` value. The property is a string, so the value carries its NUL.
    pub fn from_property(value: &[u8]) -> EnableMethod {
        match value.split(|&b| b == 0).next().unwrap_or(b"") {
            b"psci" => EnableMethod::Psci,
            b"spin-table" => EnableMethod::SpinTable,
            _ => EnableMethod::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            EnableMethod::Unstated => "unstated",
            EnableMethod::Psci => "psci",
            EnableMethod::SpinTable => "spin-table",
            EnableMethod::Other => "other",
        }
    }
}

/// One core, as the tree describes it.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub struct Cpu {
    /// The `reg` value: the id firmware knows this core by, and the id a bring-up call must name.
    /// An `MPIDR_EL1[39:0]` affinity value on aarch64, a hart id on RISC-V.
    pub hwid: u64,
    /// `status` is absent or says `"okay"`. A `"disabled"` core is one firmware is telling us not to
    /// use, and starting it is at best wasted and at worst a core running code we did not plan for.
    pub usable: bool,
    /// Can this core enter supervisor mode, as far as its own `riscv,isa` says? `false` only on
    /// positive evidence: the string spells privilege modes and omits `s` (see
    /// [`crate::riscv64::supervisor_mode_claim`]). A node with no such string, or one silent about
    /// privilege modes, is `true`; every aarch64 tree and every modern RISC-V spelling lands there,
    /// because silence is not evidence of absence.
    ///
    /// This field exists because `status` can lie where the ISA string does not: the VisionFive 2's
    /// vendor tree marks its M/U-only S7 monitor core `"okay"` with `mmu-type = "riscv,sv39"`, both
    /// false (bench, 2026-08-14), and starting it crashed the firmware. An S-mode kernel cannot run
    /// on a core without S-mode, whatever the rest of the node claims.
    pub supervisor: bool,
    /// What `enable-method` said, if anything.
    pub enable_method: EnableMethod,
}

impl Cpu {
    /// Would this kernel start this core? Firmware calls it usable, its own ISA string does not
    /// disclaim supervisor mode, and its `enable-method` is PSCI or unstated (the RISC-V binding
    /// has none; SBI HSM is the only mechanism).
    ///
    /// `smp::read_cpu_list` applies this; it lives here so the board fixtures can hold it.
    pub fn is_startable(&self) -> bool {
        self.usable
            && self.supervisor
            && matches!(
                self.enable_method,
                EnableMethod::Psci | EnableMethod::Unstated
            )
    }
}

/// **The machine's cores**, in the order the tree lists them.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct CpuList {
    /// The cores that fit, `[..len]` of them.
    pub cpus: [Cpu; MAXIMUM_CPU_NODES],
    /// How many entries of [`cpus`](CpuList::cpus) are written.
    pub len: usize,
    /// How many `cpu@` nodes the tree has. Greater than `len` exactly when the machine has more
    /// cores than [`MAXIMUM_CPU_NODES`], which is the case a caller must be able to see.
    pub described: usize,
    /// How many address cells `/cpus` declared, kept for the boot line: a two-cell tree is worth
    /// seeing, because it means the machine has affinity beyond `Aff2`.
    pub address_cells: u32,
    /// `/cpus/timebase-frequency`, the rate of RISC-V's `time` CSR, in Hz.
    ///
    /// It lives here rather than in [`crate::riscv64::Isa`] because it is a property of the `/cpus`
    /// node, and because the RISC-V timer needs it *before* the ISA record exists:
    /// `timer::initialize` runs several steps ahead of `isa::initialize` in that boot. `None` on
    /// aarch64, whose counter frequency is architected in `CNTFRQ_EL0` and needs no tree.
    pub timebase_hertz: Option<u64>,
}

impl Default for CpuList {
    fn default() -> Self {
        Self {
            cpus: [Cpu::default(); MAXIMUM_CPU_NODES],
            len: 0,
            described: 0,
            address_cells: 1,
            timebase_hertz: None,
        }
    }
}

impl CpuList {
    /// The cores that fit, as a slice.
    pub fn cpus(&self) -> &[Cpu] {
        &self.cpus[..self.len]
    }

    /// Did the tree describe more cores than this record holds?
    pub fn is_truncated(&self) -> bool {
        self.described > self.len
    }

    /// **Read `/cpus`.**
    ///
    /// A tree with no `cpu@` nodes is not an error: it is a machine that declined to describe its
    /// cores, and the answer is an empty list ([`len`](CpuList::len) of zero) rather than a failure,
    /// because the kernel asking the question is demonstrably running on one of them. An `Err` here
    /// means the blob itself is malformed, which is a different thing entirely.
    pub fn from_device_tree(tree: &DeviceTreeBlob<'_>) -> Result<CpuList, Error> {
        let mut list = CpuList {
            address_cells: cpus_address_cells(tree)?,
            ..CpuList::default()
        };

        for (i, cpu) in cpu_nodes(tree).enumerate() {
            list.described = i + 1;
            let Some(slot) = list.cpus.get_mut(i) else {
                continue;
            };
            *slot = Cpu {
                // A `cpu@` node with no `reg` is malformed, and there is no id to invent. Zero is
                // wrong in the least dangerous direction: it collides with the boot core, which
                // every caller skips, rather than naming some other core to start.
                hwid: cpu
                    .property(b"reg")
                    .and_then(|bytes| hwid_from_reg(bytes, list.address_cells))
                    .unwrap_or(0),
                usable: cpu.property(b"status").is_none_or(is_okay),
                supervisor: cpu
                    .property(b"riscv,isa")
                    .is_none_or(|s| crate::riscv64::supervisor_mode_claim(s) != Some(false)),
                enable_method: cpu
                    .property(b"enable-method")
                    .map_or(EnableMethod::Unstated, EnableMethod::from_property),
            };
        }
        list.len = list.described.min(MAXIMUM_CPU_NODES);

        list.timebase_hertz = timebase_hertz(tree)?;
        Ok(list)
    }
}

/// The `#address-cells` `/cpus` declares for its children.
///
/// Defaults to 1 when absent. The device tree specification's own default for a node that says
/// nothing is 2, and using it here would be following the letter into the wrong answer: the CPU
/// bindings *require* `/cpus` to declare this, so an absent property is a malformed tree, and the
/// overwhelmingly common shape (every tree QEMU emits, on both architectures) is one cell.
fn cpus_address_cells(tree: &DeviceTreeBlob<'_>) -> Result<u32, Error> {
    match tree.node_property(b"cpus", b"#address-cells")? {
        Some(bytes) if bytes.len() >= 4 => {
            Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
        _ => Ok(1),
    }
}

/// Decode a `cpu@` node's `reg` as one address in `cells` cells.
///
/// `None` for a width no CPU binding defines, rather than a guess: three cells is not "two and a
/// bit", it is a tree we have misread.
fn hwid_from_reg(bytes: &[u8], cells: u32) -> Option<u64> {
    match cells {
        1 if bytes.len() >= 4 => {
            Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64)
        }
        2 if bytes.len() >= 8 => Some(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])),
        _ => None,
    }
}

/// Is a `status` property one of the two spellings that mean "use this", `"okay"` or the deprecated
/// `"ok"`? Every other value, recognized or not, reads as unusable: a core not started is a smaller
/// machine, and a reserved core started is one running in someone else's memory.
///
/// Shared with [`crate::riscv64::Isa::from_device_tree`], so the two walks agree on "disabled".
pub(crate) fn is_okay(value: &[u8]) -> bool {
    matches!(
        value.split(|&b| b == 0).next().unwrap_or(b""),
        b"okay" | b"ok"
    )
}

/// `/cpus/timebase-frequency`, falling back to the first `cpu@` node's own.
///
/// The RISC-V binding permits it in either place and requires it in one of them. QEMU puts it on
/// `/cpus`; the JH7110 trees put it there too, but the binding's per-hart form exists for a
/// machine whose harts genuinely differ, so reading only the first is a simplification and not a
/// correct general answer. The kernel treats the counter as machine-wide either way, so the honest
/// place to record that limitation is here rather than at the call site.
fn timebase_hertz(tree: &DeviceTreeBlob<'_>) -> Result<Option<u64>, Error> {
    if let Some(bytes) = tree.node_property(b"cpus", b"timebase-frequency")? {
        return Ok(cells_to_u64(bytes));
    }
    Ok(cpu_nodes(tree)
        .next()
        .and_then(|cpu| cpu.property(b"timebase-frequency"))
        .and_then(cells_to_u64))
}

/// Every `cpu` node of the tree, in tree order: a node named `cpu` or `cpu@<unit address>`, which
/// is how the CPU bindings name each core. Shared with [`crate::riscv64::Isa::from_device_tree`], so
/// the two walks count the same cores. An iterator rather than a lookup into a slice, because a
/// machine may describe more cores than any record here holds, and the count past the record is
/// itself an answer ([`CpuList::described`]).
pub(crate) fn cpu_nodes<'a>(tree: &DeviceTreeBlob<'a>) -> impl Iterator<Item = Node<'a>> {
    tree.nodes()
        .filter(|node| node.name() == b"cpu" || node.name().starts_with(b"cpu@"))
}

/// A one- or two-cell unsigned value. Both widths appear in the wild for `timebase-frequency`.
fn cells_to_u64(bytes: &[u8]) -> Option<u64> {
    match bytes.len() {
        4 => Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64),
        8 => Some(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])),
        _ => None,
    }
}
