//! The JH7110's clock-and-reset windows and its PMIC's bus, found in both of the chip's device
//! trees and absent from QEMU's.
//!
//! `jh7110_clock_and_reset` names every spelling and decodes the properties;
//! `machine_discovery::jh7110::clock_and_reset` walks the tree. These pin the walk against the
//! board-shaped fixtures and the tree every CI boot uses.

use jh7110_clock_and_reset::{
    ALWAYS_ON_WINDOW, COMPATIBLE_SYSTEM_CLOCK_AND_RESET_GENERATOR,
    COMPATIBLE_SYSTEM_TOP_GROUP_CLOCK_AND_RESET_GENERATOR, COMPATIBLE_VENDOR_CLOCK_GENERATOR,
    ClockId, GMAC0_TRANSMIT_PARENT_REDUCED_MEDIA_INDEPENDENT_INTERFACE_RTX, ResetId,
    SYSTEM_TOP_GROUP_WINDOW, SYSTEM_WINDOW, Step, System,
};
use machine_discovery::jh7110::clock_and_reset::{
    COMPATIBLE_POWER_MANAGEMENT_CHIP_MAINLINE, COMPATIBLE_POWER_MANAGEMENT_CHIP_VENDOR, discover,
    discover_aon, discover_sys, first_ethernet_port_transmit_parent, pmic_bus,
};

const STGCRG_MAINLINE: &[u8] = include_bytes!("fixtures/jh7110-stgcrg-mainline.dtb");
const CLKGEN_VENDOR: &[u8] = include_bytes!("fixtures/jh7110-clkgen-vendor.dtb");
const CLKGEN_VENDOR_UNNAMED: &[u8] = include_bytes!("fixtures/jh7110-clkgen-vendor-unnamed.dtb");
const CLKGEN_VENDOR_MISMATCHED: &[u8] =
    include_bytes!("fixtures/jh7110-clkgen-vendor-mismatched-names.dtb");
/// The blob the `device_tree_blob` package's own tests boot-verify against, so a change to QEMU's
/// `virt` board is caught here rather than surfacing as a mystery at the bench.
const QEMU_RISCV64_VIRT: &[u8] = include_bytes!("fixtures/qemu-riscv64-virt.dtb");

const PMIC_BUS_RADON: &[u8] = include_bytes!("fixtures/jh7110-pmic-bus-radon.dtb");
const PMIC_BUS_MAINLINE: &[u8] = include_bytes!("fixtures/jh7110-pmic-bus-mainline.dtb");
const PMIC_BUS_FOREIGN: &[u8] = include_bytes!("fixtures/jh7110-pmic-bus-foreign.dtb");
const PMIC_BUS_TWO_CELL: &[u8] = include_bytes!("fixtures/jh7110-pmic-bus-two-cell.dtb");
const PMIC_BUS_OVERFULL: &[u8] = include_bytes!("fixtures/jh7110-pmic-bus-overfull.dtb");

/// The Ethernet ports as mainline's v1.3B tree describes them, and as the vendor tree radon serves.
const GMAC_MAINLINE: &[u8] = include_bytes!("fixtures/jh7110-gmac-mainline.dtb");
const GMAC_VENDOR: &[u8] = include_bytes!("fixtures/jh7110-gmac-vendor.dtb");

/// The plan a tree that names nothing usable gets: I2C5's one gate, then its one reset.
const CONSTANT_PLAN: &[Step<System>] = &[
    Step::EnableClock(ClockId::new(143)),
    Step::DeassertReset(ResetId::new(81)),
];

fn tree(bytes: &[u8]) -> device_tree_blob::DeviceTreeBlob<'_> {
    device_tree_blob::DeviceTreeBlob::from_bytes(bytes).expect("fixture parses")
}

#[test]
fn radons_pmic_bus_is_one_real_gate_and_one_reset_and_the_virtual_clock_is_skipped() {
    // The fixture is radon's own U-Boot tree. Its bus names clock 298 first, which is a
    // divide-by-one child of 143 with no register: writing "word 298" would be a store to
    // 0x4a8 of the SYS window, past every clock and reset word. It must be skipped, counted,
    // and the plan must still be the tree's own.
    let tree = tree(PMIC_BUS_RADON);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(
        bus.plan().steps(),
        &[
            Step::EnableClock(ClockId::new(143)),
            Step::DeassertReset(ResetId::new(81))
        ]
    );
    assert!(bus.from_tree);
    assert_eq!(
        bus.power_management_chip,
        Some(COMPATIBLE_POWER_MANAGEMENT_CHIP_VENDOR)
    );
    assert_eq!(bus.skipped, 1, "clock 298, and nothing else");
    assert!(!bus.truncated);
}

#[test]
fn radons_sys_window_is_the_vendor_nodes_first_entry_found_by_name() {
    let tree = tree(PMIC_BUS_RADON);
    let found = discover_sys(&tree).unwrap();
    assert_eq!(
        (found.base_physical_address(), found.size_bytes()),
        (
            SYSTEM_WINDOW.base_physical_address(),
            SYSTEM_WINDOW.size_bytes()
        )
    );
    assert!(found.is_from_tree());
    assert_eq!(found.compatible(), Some(COMPATIBLE_VENDOR_CLOCK_GENERATOR));
    // And STG, from the same node, is still its second window.
    assert_eq!(
        discover(&tree).unwrap().base_physical_address(),
        SYSTEM_TOP_GROUP_WINDOW.base_physical_address()
    );
}

#[test]
fn mainlines_pmic_bus_gives_the_same_plan_through_syscrg() {
    // Two trees that spell everything differently converge on 143 and 81, which is the
    // agreement that lets the constant fallback exist at all.
    let tree = tree(PMIC_BUS_MAINLINE);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(bus.plan().steps(), CONSTANT_PLAN);
    assert!(bus.from_tree);
    assert_eq!(
        bus.power_management_chip,
        Some(COMPATIBLE_POWER_MANAGEMENT_CHIP_MAINLINE)
    );
    assert_eq!(bus.skipped, 0);
    let found = discover_sys(&tree).unwrap();
    assert_eq!(
        found.base_physical_address(),
        SYSTEM_WINDOW.base_physical_address()
    );
    assert_eq!(
        found.compatible(),
        Some(COMPATIBLE_SYSTEM_CLOCK_AND_RESET_GENERATOR)
    );
}

#[test]
fn a_bus_naming_only_foreign_specifiers_falls_back_and_says_so() {
    // Each specifier is whole and has a one-cell provider: the wrong domain, a clock past the last
    // one and a reset past the last one. None is a step, so the constant plan is used, and
    // `from_tree` says it was.
    let tree = tree(PMIC_BUS_FOREIGN);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(bus.plan().steps(), CONSTANT_PLAN);
    assert!(!bus.from_tree);
    assert_eq!(
        bus.power_management_chip,
        Some(COMPATIBLE_POWER_MANAGEMENT_CHIP_MAINLINE)
    );
    assert_eq!(bus.skipped, 2 + 1);
}

#[test]
fn a_two_cell_provider_leaves_the_whole_list_untrusted() {
    // Both lists are whole strides, and the first and last specifiers are the real gate. A JH7110
    // provider of two cells fits no binding, so the crate refuses the lists, and the constant plan
    // is used.
    let tree = tree(PMIC_BUS_TWO_CELL);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(bus.plan().steps(), CONSTANT_PLAN);
    assert!(!bus.from_tree);
    // 40 bytes of `clocks` as five eight-byte strides, then the one reset.
    assert_eq!(bus.skipped, 5 + 1);
    assert_eq!(
        bus.controller_physical_window,
        Some((0x1205_0000, 0x1_0000))
    );
}

#[test]
fn another_chips_two_cell_provider_is_stepped_over_and_the_rest_is_used() {
    // The same tree with the two-cell provider's `compatible` made another chip's.
    let mut bytes = PMIC_BUS_TWO_CELL.to_vec();
    let ours = b"starfive,jh7110-syscrg";
    let at = bytes
        .windows(ours.len())
        .rposition(|window| window == ours)
        .expect("the two-cell provider is the last node");
    bytes[at..at + ours.len()].copy_from_slice(b"othermake,any-clockgen");
    let bus = pmic_bus(&tree(&bytes)).unwrap();
    let gate = Step::EnableClock(ClockId::new(143));
    assert_eq!(
        bus.plan().steps(),
        &[gate, gate, Step::DeassertReset(ResetId::new(81))]
    );
    assert!(bus.from_tree);
    assert_eq!(bus.skipped, 2);
}

#[test]
fn a_bus_with_more_gates_than_the_plan_holds_keeps_the_first_and_says_so() {
    let tree = tree(PMIC_BUS_OVERFULL);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(
        bus.plan().steps(),
        &[
            Step::EnableClock(ClockId::new(140)),
            Step::EnableClock(ClockId::new(141)),
            Step::EnableClock(ClockId::new(142)),
            Step::EnableClock(ClockId::new(143))
        ]
    );
    assert_eq!(bus.plan().steps().len(), 4);
    assert!(bus.truncated);
    assert!(bus.from_tree);
    assert_eq!(bus.skipped, 0);
}

#[test]
fn qemus_virt_board_has_no_pmic_and_gets_the_constant_plan_unclaimed() {
    let tree = tree(QEMU_RISCV64_VIRT);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(bus.plan().steps(), CONSTANT_PLAN);
    assert!(!bus.from_tree);
    assert_eq!(bus.power_management_chip, None);
    assert!(!discover_sys(&tree).unwrap().is_from_tree());
}

#[test]
fn mainline_stgcrg_is_read_from_its_single_reg() {
    let tree = tree(STGCRG_MAINLINE);
    let found = discover(&tree).unwrap();
    assert_eq!(found.base_physical_address(), 0x1023_0000);
    assert_eq!(found.size_bytes(), 0x1_0000);
    assert!(found.is_from_tree());
    assert_eq!(
        found.compatible(),
        Some(COMPATIBLE_SYSTEM_TOP_GROUP_CLOCK_AND_RESET_GENERATOR)
    );
}

#[test]
fn the_vendor_clkgens_stg_window_is_found_by_name() {
    // The whole point of the vendor arm: `reg[0]` is the SYS domain at 0x13020000, and a
    // driver that took it would enable clock 15 of the wrong controller.
    let tree = tree(CLKGEN_VENDOR);
    let found = discover(&tree).unwrap();
    assert_eq!(
        found.base_physical_address(),
        SYSTEM_TOP_GROUP_WINDOW.base_physical_address(),
        "the second window, not the first"
    );
    assert_eq!(found.size_bytes(), 0x1_0000);
    assert!(found.is_from_tree());
    assert_eq!(found.compatible(), Some(COMPATIBLE_VENDOR_CLOCK_GENERATOR));
}

#[test]
fn a_multi_window_node_without_reg_names_falls_back_rather_than_guessing() {
    let tree = tree(CLKGEN_VENDOR_UNNAMED);
    let found = discover(&tree).unwrap();
    assert_eq!(
        found.base_physical_address(),
        SYSTEM_TOP_GROUP_WINDOW.base_physical_address()
    );
    assert!(
        !found.is_from_tree(),
        "the address is right and nothing in the tree said so; the transcript must say which"
    );
    assert_eq!(found.compatible(), None);
}

#[test]
fn qemus_virt_board_has_no_clock_controller_at_all() {
    // This is the path every machine this repository's CI boots takes, and it is why this
    // milestone cannot be gated in an emulator: `virt` has no clock or reset controller to
    // program, so what runs here is the fallback and the arithmetic, never a device.
    let tree = tree(QEMU_RISCV64_VIRT);
    let found = discover(&tree).unwrap();
    assert!(!found.is_from_tree());
    assert_eq!(found.compatible(), None);
    assert_eq!(
        found.base_physical_address(),
        SYSTEM_TOP_GROUP_WINDOW.base_physical_address()
    );
}

#[test]
fn a_reg_names_entry_past_the_end_of_reg_is_refused_rather_than_read() {
    // `reg-names` lists three names but `reg` has only two windows, with "stg" at index 2: an index
    // `regions` was never filled at. `RegisterWindow::locate`'s `i < regions.len()` guard exists for
    // exactly this: a tree this malformed must fall back to the corroborated constant rather than
    // read the zeroed slot an off-by-one would land on. Kills the `i < n -> true` and `< -> <=`
    // mutants, neither of which any other fixture reaches.
    let tree = tree(CLKGEN_VENDOR_MISMATCHED);
    let found = discover(&tree).unwrap();
    assert!(
        !found.is_from_tree(),
        "the named window does not exist; this must not be trusted"
    );
    assert_eq!(
        found.base_physical_address(),
        SYSTEM_TOP_GROUP_WINDOW.base_physical_address()
    );
    assert_eq!(found.compatible(), None);
}

#[test]
fn radons_aon_window_is_the_vendor_nodes_third_entry_found_by_name() {
    let tree = tree(CLKGEN_VENDOR);
    let found = discover_aon(&tree).unwrap();
    assert_eq!(
        (found.base_physical_address(), found.size_bytes()),
        (
            ALWAYS_ON_WINDOW.base_physical_address(),
            ALWAYS_ON_WINDOW.size_bytes()
        )
    );
    assert!(found.is_from_tree());
    assert_eq!(found.compatible(), Some(COMPATIBLE_VENDOR_CLOCK_GENERATOR));
}

#[test]
fn a_tree_naming_no_aon_controller_gets_the_constant_and_says_so() {
    let tree = tree(STGCRG_MAINLINE);
    let found = discover_aon(&tree).unwrap();
    assert_eq!(
        found.base_physical_address(),
        ALWAYS_ON_WINDOW.base_physical_address()
    );
    assert!(!found.is_from_tree());
}

#[test]
fn radons_pmic_bus_also_names_the_controller_window_and_the_pmic_address() {
    let tree = tree(PMIC_BUS_RADON);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(
        bus.controller_physical_window,
        Some((0x1205_0000, 0x1_0000))
    );
    assert_eq!(bus.power_management_chip_bus_address, Some(0x36));
}

#[test]
fn the_mainline_tree_names_the_same_controller_and_address() {
    let tree = tree(PMIC_BUS_MAINLINE);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(
        bus.controller_physical_window,
        Some((0x1205_0000, 0x1_0000))
    );
    assert_eq!(bus.power_management_chip_bus_address, Some(0x36));
}

#[test]
fn the_foreign_tree_keeps_the_locations_it_states_while_the_plan_falls_back() {
    // The bus and the chip state their `reg`, which describes the bus and not the plan, so the
    // constant plan keeps both.
    let tree = tree(PMIC_BUS_FOREIGN);
    let bus = pmic_bus(&tree).unwrap();
    assert_eq!(
        bus.controller_physical_window,
        Some((0x1205_0000, 0x1_0000))
    );
    assert_eq!(bus.power_management_chip_bus_address, Some(0x36));
}

#[test]
fn mainlines_v1_3b_tree_feeds_gmac0s_transmit_clock_from_its_rmii_clock() {
    assert_eq!(
        first_ethernet_port_transmit_parent(&tree(GMAC_MAINLINE)),
        Ok(Ok(Some(
            GMAC0_TRANSMIT_PARENT_REDUCED_MEDIA_INDEPENDENT_INTERFACE_RTX
        )))
    );
}

#[test]
fn a_tree_that_assigns_no_transmit_parent_gives_no_parent_step() {
    // The vendor tree's gmac0 has no assigned-clock-parents, and QEMU's has no gmac0 at all.
    assert_eq!(
        first_ethernet_port_transmit_parent(&tree(GMAC_VENDOR)),
        Ok(Ok(None))
    );
    assert_eq!(
        first_ethernet_port_transmit_parent(&tree(QEMU_RISCV64_VIRT)),
        Ok(Ok(None))
    );
}
