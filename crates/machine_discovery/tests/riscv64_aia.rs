//! The RISC-V AIA's supervisor-level interrupt files and APLIC, read from QEMU `virt`'s trees on
//! the host.
//!
//! The AIA fixture is `qemu-system-riscv64 -machine virt,aia=aplic-imsic,dumpdtb=... -smp 4`,
//! the machine `NIFE_AIA=1` boots. It has two IMSICs and two APLICs, machine and supervisor level,
//! and these tests hold that the supervisor pair is the one found.

use machine_discovery::advanced_interrupt_architecture::{
    self, AdvancedInterruptArchitecture, AdvancedPlatformInterruptController, MAXIMUM_HARTS,
    Refusal, highest_wired_identity,
};

const QEMU_VIRT_AIA_SMP4: &[u8] = include_bytes!("fixtures/qemu-riscv64-virt-aia-smp4.dtb");
const QEMU_VIRT_SMP4: &[u8] = include_bytes!("fixtures/qemu-riscv64-virt-smp4.dtb");

fn tree(bytes: &[u8]) -> device_tree_blob::DeviceTreeBlob<'_> {
    device_tree_blob::DeviceTreeBlob::from_bytes(bytes).expect("fixture is a valid device tree")
}

fn qemu_aia() -> AdvancedInterruptArchitecture {
    advanced_interrupt_architecture::discover(&tree(QEMU_VIRT_AIA_SMP4))
        .expect("the AIA parses")
        .expect("the AIA machine has a supervisor IMSIC")
}

/// **The supervisor files, not the machine ones.** QEMU puts the machine-level IMSIC at
/// `0x2400_0000` and the supervisor-level one at `0x2800_0000`; a lookup by `compatible` alone
/// finds whichever comes first in the tree.
#[test]
fn the_supervisor_interrupt_files_are_found() {
    let files = qemu_aia().interrupt_files;
    assert_eq!(
        files.region.start(),
        0x2800_0000,
        "the supervisor IMSIC's base"
    );
    assert_eq!(
        files.region.size_bytes(),
        0x4000,
        "four harts, one page each"
    );
    assert_eq!(files.identities, 255, "QEMU's riscv,num-ids");
    assert_eq!(files.guest_index_bits, 0);
    assert_eq!(files.len(), 4);
}

/// **Hart h's file is page h here**, and the message address is that page.
#[test]
fn each_harts_message_goes_to_its_own_page() {
    let files = qemu_aia().interrupt_files;
    for hart in 0..4 {
        assert_eq!(
            files.hart_index(hart),
            Some(hart),
            "hart {hart}'s file index"
        );
        assert_eq!(
            files.message_physical_address(hart),
            Some(0x2800_0000 + 0x1000 * hart as u64),
            "hart {hart}'s message address"
        );
    }
    assert_eq!(
        files.message_physical_address(4),
        None,
        "no fifth hart, no fifth file"
    );
}

/// **The supervisor APLIC is the one that feeds the supervisor files**: QEMU's root (machine)
/// domain at `0x0c00_0000` delegates every source to the child at `0x0d00_0000`.
#[test]
fn the_supervisor_aplic_is_the_child_domain() {
    let aplic = qemu_aia()
        .platform_controller
        .expect("the AIA machine has an APLIC");
    assert_eq!(aplic.region.start(), 0x0d00_0000);
    assert_eq!(aplic.region.size_bytes(), 0x8000);
    assert_eq!(aplic.sources, 96, "QEMU's riscv,num-sources");
}

/// **A PLIC machine has no AIA**, which is an absence and not a refusal: the kernel falls back to
/// the PLIC.
#[test]
fn a_plic_machine_answers_none() {
    assert_eq!(
        advanced_interrupt_architecture::discover(&tree(QEMU_VIRT_SMP4)),
        Ok(None)
    );
}

/// A device tree written by hand, for the trees QEMU does not make.
#[derive(Default)]
struct TreeWriter {
    structure: Vec<u8>,
    names: Vec<u8>,
}

impl TreeWriter {
    fn token(&mut self, token: u32) {
        self.structure.extend(token.to_be_bytes());
    }

    fn pad(&mut self) {
        while !self.structure.len().is_multiple_of(4) {
            self.structure.push(0);
        }
    }

    fn node(&mut self, name: &str, contents: impl FnOnce(&mut Self)) {
        self.token(1);
        self.structure.extend(name.as_bytes());
        self.structure.push(0);
        self.pad();
        contents(self);
        self.token(2);
    }

    fn property(&mut self, name: &str, value: &[u8]) {
        self.token(3);
        self.token(value.len() as u32);
        self.token(self.names.len() as u32);
        self.names.extend(name.as_bytes());
        self.names.push(0);
        self.structure.extend(value);
        self.pad();
    }

    fn cells(&mut self, name: &str, cells: &[u32]) {
        let value: Vec<u8> = cells.iter().flat_map(|c| c.to_be_bytes()).collect();
        self.property(name, &value);
    }

    fn finish(mut self) -> Vec<u8> {
        self.token(9);
        let structure_at = 40 + 16;
        let names_at = structure_at + self.structure.len();
        let header = [
            0xd00d_feed,
            names_at + self.names.len(),
            structure_at,
            names_at,
            40,
            17,
            16,
            0,
            self.names.len(),
            self.structure.len(),
        ];
        let mut out: Vec<u8> = header
            .iter()
            .flat_map(|&word| (word as u32).to_be_bytes())
            .collect();
        out.extend([0; 16]);
        out.extend(self.structure);
        out.extend(self.names);
        out
    }
}

const FILES: u32 = 100;
const OTHER_FILES: u32 = 101;
const CONTROLLER: u32 = 102;
const OTHER_CONTROLLER: u32 = 103;

/// A machine that [`discover`](advanced_interrupt_architecture::discover) accepts, with each part a
/// test changes: two harts, ids 0 and 1, whose controllers are phandles 10 and 11.
struct Machine {
    hart_id_cells: u32,
    /// Each hart's `reg` and its controllers' phandles.
    harts: Vec<(Vec<u32>, Vec<u32>)>,
    files_region: Vec<u32>,
    identities: Option<u32>,
    guest_index_bits: Option<u32>,
    entries: Vec<u32>,
    sources: Option<u32>,
    controller_size: u32,
    /// The wired devices, beside everything else.
    wires: fn(&mut TreeWriter),
}

impl Default for Machine {
    fn default() -> Self {
        Machine {
            hart_id_cells: 1,
            harts: vec![(vec![0], vec![10]), (vec![1], vec![11])],
            files_region: vec![0x2800_0000, 0x4000],
            identities: Some(255),
            guest_index_bits: None,
            entries: vec![10, 9, 11, 9],
            sources: Some(96),
            controller_size: 0x4000,
            wires: |_| {},
        }
    }
}

impl Machine {
    fn discover(self) -> Result<Option<AdvancedInterruptArchitecture>, Refusal> {
        let mut t = TreeWriter::default();
        t.node("", |t| {
            t.cells("#address-cells", &[1]);
            t.cells("#size-cells", &[1]);
            t.node("cpus", |t| {
                t.cells("#address-cells", &[self.hart_id_cells]);
                t.cells("#size-cells", &[0]);
                // Not a hart, so its controller must not stand in for hart 1's.
                t.node("cluster@7", |t| {
                    t.cells("reg", &vec![7; self.hart_id_cells as usize]);
                    t.node("interrupt-controller", |t| {
                        t.property("compatible", b"riscv,cpu-intc\0");
                        t.cells("phandle", &[11]);
                    });
                });
                for (n, (id, controllers)) in self.harts.iter().enumerate() {
                    t.node(&format!("cpu@{n}"), |t| {
                        t.cells("reg", id);
                        // Not the hart's controller, though it has a phandle.
                        t.node("cache", |t| {
                            t.property("compatible", b"cache\0");
                            t.cells("phandle", &[10]);
                        });
                        for (k, phandle) in controllers.iter().enumerate() {
                            t.node(&format!("interrupt-controller@{k}"), |t| {
                                t.property("compatible", b"vendor,intc\0riscv,cpu-intc\0");
                                t.cells("phandle", &[*phandle]);
                            });
                        }
                    });
                }
            });
            // A PLIC raises supervisor external interrupts too, and is no IMSIC.
            t.node("plic@c000000", |t| {
                t.property("compatible", b"riscv,plic0\0");
                t.cells("interrupts-extended", &[10, 9]);
                t.cells("phandle", &[FILES + 50]);
            });
            // The machine-level files.
            t.node("imsics@24000000", |t| {
                t.property("compatible", b"riscv,imsics\0");
                t.cells("interrupts-extended", &[10, 11, 11, 11]);
                t.cells("phandle", &[OTHER_FILES]);
            });
            t.node("imsics@28000000", |t| {
                t.property("compatible", b"qemu,imsics\0riscv,imsics\0");
                if !self.files_region.is_empty() {
                    t.cells("reg", &self.files_region);
                }
                t.cells("interrupts-extended", &self.entries);
                t.cells("phandle", &[FILES]);
                if let Some(identities) = self.identities {
                    t.cells("riscv,num-ids", &[identities]);
                }
                if let Some(bits) = self.guest_index_bits {
                    t.cells("riscv,guest-index-bits", &[bits]);
                }
            });
            // A function that sends its messages to the same files, and is no APLIC.
            t.node("pci@30000000", |t| {
                t.property("compatible", b"pci-host-ecam-generic\0");
                t.cells("msi-parent", &[FILES]);
                t.cells("reg", &[0x3000_0000, 0x1000_0000]);
                t.cells("riscv,num-sources", &[5]);
            });
            // The machine-level domain.
            t.node("aplic@c000000", |t| {
                t.property("compatible", b"riscv,aplic\0");
                t.cells("msi-parent", &[OTHER_FILES]);
                t.cells("reg", &[0x0c00_0000, 0x8000]);
                t.cells("riscv,num-sources", &[6]);
            });
            t.node("aplic@d000000", |t| {
                t.property("compatible", b"riscv,aplic\0");
                t.cells("msi-parent", &[FILES]);
                t.cells("reg", &[0x0d00_0000, self.controller_size]);
                t.cells("phandle", &[CONTROLLER]);
                t.cells("#interrupt-cells", &[2]);
                if let Some(sources) = self.sources {
                    t.cells("riscv,num-sources", &[sources]);
                }
            });
            t.node("controller@e000000", |t| {
                t.cells("phandle", &[OTHER_CONTROLLER]);
                t.cells("#interrupt-cells", &[1]);
            });
            (self.wires)(t);
        });
        let bytes = t.finish();
        advanced_interrupt_architecture::discover(&tree(&bytes))
    }

    fn accepted(self) -> AdvancedInterruptArchitecture {
        self.discover()
            .expect("the machine is described")
            .expect("the machine has an AIA")
    }

    fn refused(self) -> Refusal {
        self.discover().expect_err("the machine is refused")
    }
}

/// **The supervisor parts are told from their neighbors** when every neighbor comes first: a PLIC
/// raising the same interrupt, the machine-level IMSIC and APLIC, and a PCI host whose messages go
/// to the same files.
#[test]
fn the_supervisor_parts_are_told_from_their_neighbors() {
    let aia = Machine::default().accepted();
    assert_eq!(aia.interrupt_files.region.start(), 0x2800_0000);
    assert_eq!(aia.interrupt_files.phandle, FILES);
    assert_eq!(aia.interrupt_files.hart_index(0), Some(0));
    assert_eq!(aia.interrupt_files.hart_index(1), Some(1));
    assert_eq!(
        aia.interrupt_files.hart_index(7),
        None,
        "a cluster is no hart"
    );
    let aplic = aia.platform_controller.expect("an APLIC");
    assert_eq!((aplic.region.start(), aplic.sources), (0x0d00_0000, 96));
}

/// A file's index is its place in `interrupts-extended`, not its hart's id, and a machine-level
/// entry in the list takes an index and gives no hart one.
#[test]
fn a_files_index_is_its_place_in_the_list() {
    let files = Machine {
        entries: vec![11, 9, 10, 11, 10, 9],
        ..Machine::default()
    }
    .accepted()
    .interrupt_files;
    assert_eq!(
        (files.hart_index(0), files.hart_index(1)),
        (Some(2), Some(0))
    );
    assert_eq!(files.len(), 2);
    assert!(!files.is_empty());
}

/// Entries naming no hart record nothing, and the IMSIC is still described.
#[test]
fn a_list_naming_no_hart_records_no_file() {
    let files = Machine {
        entries: vec![77, 9],
        ..Machine::default()
    }
    .accepted()
    .interrupt_files;
    assert!(files.is_empty());
}

/// A hart id is one cell or two; a two-cell `cpus` with a one-cell `reg` names no hart, and
/// neither does a count this module does not read.
#[test]
fn hart_ids_are_one_cell_or_two() {
    let index_of_hart_1 = |hart_id_cells, id: Vec<u32>| {
        Machine {
            hart_id_cells,
            harts: vec![(id, vec![10])],
            entries: vec![10, 9],
            ..Machine::default()
        }
        .accepted()
        .interrupt_files
        .hart_index(1)
    };
    assert_eq!(index_of_hart_1(1, vec![1]), Some(0));
    assert_eq!(index_of_hart_1(2, vec![0, 1]), Some(0));
    assert_eq!(
        index_of_hart_1(2, vec![1, 1]),
        None,
        "the high cell was dropped"
    );
    assert_eq!(index_of_hart_1(2, vec![1]), None);
    assert_eq!(index_of_hart_1(3, vec![0, 0, 1]), None);
}

/// More harts, or more controllers under one hart, than this module records are ignored, and so is
/// a hart whose id is past the table.
#[test]
fn harts_past_the_tables_are_ignored() {
    let most = MAXIMUM_HARTS as u32;
    let files = Machine {
        harts: vec![((vec![0]), (0..most + 1).map(|k| 1000 + k).collect())],
        entries: vec![1000 + most, 9, 1000, 9],
        ..Machine::default()
    }
    .accepted()
    .interrupt_files;
    assert_eq!(files.hart_index(0), Some(1));

    let files = Machine {
        harts: vec![(vec![most], vec![10]), (vec![most - 1], vec![11])],
        ..Machine::default()
    }
    .accepted()
    .interrupt_files;
    assert_eq!(files.len(), 1);
    assert_eq!(files.hart_index(MAXIMUM_HARTS - 1), Some(1));
}

/// The stride doubles with each guest index bit, and 6 bits is the most an APLIC can name.
#[test]
fn guest_files_widen_the_stride() {
    let files = Machine {
        guest_index_bits: Some(1),
        ..Machine::default()
    }
    .accepted()
    .interrupt_files;
    assert_eq!(files.message_physical_address(1), Some(0x2800_2000));
    let machine = |bits| Machine {
        guest_index_bits: Some(bits),
        files_region: vec![0x2800_0000, 0x10_0000],
        ..Machine::default()
    };
    assert_eq!(machine(6).accepted().interrupt_files.guest_index_bits, 6);
    assert_eq!(machine(7).refused(), Refusal::GuestIndexBits(7));
}

/// A file must lie whole inside the region.
#[test]
fn a_file_outside_the_region_is_refused() {
    let machine = |size| Machine {
        files_region: vec![0x2800_0000, size],
        ..Machine::default()
    };
    assert_eq!(machine(0x2000).accepted().interrupt_files.len(), 2);
    assert_eq!(
        machine(0x1fff).refused(),
        Refusal::FileOutsideRegion { hart: 1 }
    );
    assert_eq!(
        machine(0xfff).refused(),
        Refusal::FileOutsideRegion { hart: 0 }
    );
}

/// An index past the 14 bits of an APLIC's `target` names no file.
#[test]
fn an_index_past_the_targets_field_is_ignored() {
    let hart_0 = |index: usize| {
        let mut entries = [99, 9].repeat(index);
        entries.extend([10, 9]);
        Machine {
            entries,
            files_region: vec![0x2800_0000, 0x1000_0000],
            ..Machine::default()
        }
        .accepted()
        .interrupt_files
        .hart_index(0)
    };
    assert_eq!(hart_0(0x3fff), Some(0x3fff));
    assert_eq!(hart_0(0x4000), None);
    assert_eq!(hart_0(0x4001), None);
}

/// Each number outside the specification's range is refused by name.
#[test]
fn numbers_outside_the_specification_are_refused() {
    let identities = |n| Machine {
        identities: Some(n),
        ..Machine::default()
    };
    for n in [63, 2047] {
        assert_eq!(identities(n).accepted().interrupt_files.identities, n);
    }
    for n in [0, 62, 100, 2111] {
        assert_eq!(identities(n).refused(), Refusal::Identities(n));
    }
    let sources = |n| Machine {
        sources: Some(n),
        ..Machine::default()
    };
    for n in [0, 1024] {
        assert_eq!(sources(n).refused(), Refusal::Sources(n));
    }
    let controller = |controller_size| Machine {
        controller_size,
        ..Machine::default()
    };
    assert_eq!(
        controller(0x3fff).refused(),
        Refusal::RegisterBlockTooSmall { size_bytes: 0x3fff }
    );
    assert!(controller(0x8000).accepted().platform_controller.is_some());
}

/// What is missing or doubled: the IMSIC is refused, and an APLIC without its source count is one
/// the machine does not have.
#[test]
fn missing_and_doubled_properties() {
    let region = |files_region| Machine {
        files_region,
        ..Machine::default()
    };
    assert_eq!(region(vec![]).refused(), Refusal::Incomplete);
    assert_eq!(
        region(vec![0x2800_0000, 0x4000, 0x2900_0000, 0x4000]).refused(),
        Refusal::SeveralGroups
    );
    // A `reg` that is not whole pairs is the tree's error.
    assert!(matches!(
        region(vec![0x2800_0000]).refused(),
        Refusal::Tree(_)
    ));
    let no_identities = Machine {
        identities: None,
        ..Machine::default()
    };
    assert_eq!(no_identities.refused(), Refusal::Incomplete);
    let no_sources = Machine {
        sources: None,
        ..Machine::default()
    };
    assert_eq!(no_sources.refused(), Refusal::Incomplete);
}

/// The sources of a machine with these `wires` that are not level high.
fn other_than_level_high(wires: fn(&mut TreeWriter)) -> Vec<u32> {
    let controller = Machine {
        wires,
        ..Machine::default()
    }
    .accepted()
    .platform_controller
    .expect("an APLIC");
    sources_other_than_level_high(controller)
}

fn sources_other_than_level_high(controller: AdvancedPlatformInterruptController) -> Vec<u32> {
    (0..1024)
        .filter(|&source| !controller.is_level_high(source))
        .collect()
}

/// QEMU wires every source level high, and a source no APLIC has is taken as level high too.
#[test]
fn qemus_sources_are_level_high() {
    let controller = qemu_aia().platform_controller.expect("an APLIC");
    assert_eq!(sources_other_than_level_high(controller), []);
    assert!(controller.is_level_high(1024));
    assert!(controller.is_level_high(u32::MAX));
}

/// Every kind but level high is recorded, for each specifier of a node, whether the controller is
/// the node's own interrupt parent or one it inherits; another controller's sources are not.
#[test]
fn a_source_wired_otherwise_is_recorded() {
    let found = other_than_level_high(|t| {
        t.node("soc", |t| {
            t.cells("interrupt-parent", &[CONTROLLER]);
            t.node("a", |t| t.cells("interrupts", &[33, 1, 34, 4, 35, 2]));
            t.node("bus", |t| {
                t.node("b", |t| t.cells("interrupts", &[36, 8, 1023, 1]));
                t.node("c", |t| {
                    t.cells("interrupt-parent", &[OTHER_CONTROLLER]);
                    t.cells("interrupts", &[37, 1]);
                });
            });
            // A controller's children are its own, even where it is wired to the APLIC.
            t.node("gpio", |t| {
                t.cells("#interrupt-cells", &[2]);
                t.cells("interrupts", &[46, 1]);
                t.node("button", |t| t.cells("interrupts", &[47, 2]));
                t.node("bus", |t| {
                    t.cells("interrupt-parent", &[CONTROLLER]);
                    t.node("h", |t| t.cells("interrupts", &[48, 1]));
                });
            });
            // Outside the APLIC's numbers.
            t.node("d", |t| t.cells("interrupts", &[1024, 1]));
            // Half a specifier.
            t.node("e", |t| t.cells("interrupts", &[38]));
        });
        t.node("f", |t| t.cells("interrupts", &[39, 1]));
        t.node("g", |t| {
            t.cells("interrupt-parent", &[CONTROLLER]);
            t.cells("interrupts", &[40, 0]);
        });
    });
    assert_eq!(found, [33, 35, 36, 40, 46, 48, 1023]);
}

/// `interrupts-extended` names the controller in each entry, replaces `interrupts`, and is read as
/// far as each entry's controller says how long it is.
#[test]
fn an_extended_list_is_read_by_its_controllers() {
    let found = other_than_level_high(|t| {
        t.node("soc", |t| {
            t.cells("interrupt-parent", &[CONTROLLER]);
            t.node("a", |t| {
                t.cells("interrupts", &[40, 1]);
                t.cells(
                    "interrupts-extended",
                    &[OTHER_CONTROLLER, 1, CONTROLLER, 41, 1, CONTROLLER, 42, 4],
                );
            });
            t.node("b", |t| {
                // No node has phandle 900, so what follows it cannot be read.
                t.cells(
                    "interrupts-extended",
                    &[CONTROLLER, 43, 1, 900, CONTROLLER, 44, 1],
                );
            });
            // An entry cut short.
            t.node("c", |t| t.cells("interrupts-extended", &[CONTROLLER, 45]));
        });
    });
    assert_eq!(found, [41, 43]);
}

/// A node sixteen levels below the root is read and one below it is not.
#[test]
fn the_search_stops_at_the_deepest_node() {
    fn nest(t: &mut TreeWriter, left: u32) {
        t.cells("interrupts", &[60 - left, 1]);
        if left > 0 {
            t.node("n", |t| nest(t, left - 1));
        }
    }
    let found = other_than_level_high(|t| {
        t.node("soc", |t| {
            t.cells("interrupt-parent", &[CONTROLLER]);
            nest(t, 20);
        });
    });
    // `soc` is one level below the root.
    assert_eq!(found, (40..=55).collect::<Vec<_>>());
}

/// Every source keeps its number where a quarter of the identities stay free for messages, and
/// the sources end at three quarters where they do not.
#[test]
fn a_quarter_of_the_identities_is_left_for_messages() {
    // QEMU `virt`, and SpacemiT's K3 with a route table of 256.
    assert_eq!(highest_wired_identity(96, 255), 96);
    assert_eq!(highest_wired_identity(512, 255), 192);
    assert_eq!(highest_wired_identity(192, 255), 192);
    assert_eq!(highest_wired_identity(193, 255), 192);
    assert_eq!(highest_wired_identity(96, 63), 48);
    assert_eq!(highest_wired_identity(0, 255), 0);
}
