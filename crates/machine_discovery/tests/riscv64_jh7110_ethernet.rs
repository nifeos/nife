//! The JH7110's first Ethernet port and its AON syscon, found in both of the chip's device trees
//! and absent from QEMU's.
//!
//! `machine_discovery::jh7110::designware_ethernet` names both spellings, decodes the properties
//! and walks the tree. These pin the walk against the board-shaped fixtures and the tree every CI
//! boot uses.

use designware_ethernet_quality_of_service::motorcomm_physical_layer_device::SettingsSource;
use machine_discovery::jh7110::designware_ethernet::{
    COMPATIBLE_MAINLINE, COMPATIBLE_VENDOR, GMAC0_REGISTERS_PHYSICAL_ADDRESS,
    GMAC1_REGISTERS_PHYSICAL_ADDRESS, PORT_0_FALLBACK_SETTINGS, PORT_1_FALLBACK_SETTINGS, PORTS,
    discover, discover_aon_syscon, discover_port,
};

const VENDOR: &[u8] = include_bytes!("fixtures/jh7110-gmac-vendor.dtb");
const MAINLINE: &[u8] = include_bytes!("fixtures/jh7110-gmac-mainline.dtb");
const ONE_DELAY: &[u8] = include_bytes!("fixtures/jh7110-gmac-one-delay.dtb");
const VENDOR_ADDRESSED: &[u8] = include_bytes!("fixtures/jh7110-gmac-vendor-addressed.dtb");
const QEMU_RISCV64_VIRT: &[u8] = include_bytes!("fixtures/qemu-riscv64-virt.dtb");

fn tree(bytes: &[u8]) -> device_tree_blob::DeviceTreeBlob<'_> {
    device_tree_blob::DeviceTreeBlob::from_bytes(bytes).expect("fixture parses")
}

#[test]
fn radons_vendor_tree_gives_gmac0_its_physical_layer_device_settings_and_its_address() {
    let tree = tree(VENDOR);
    let d = discover(&tree).unwrap().unwrap();
    assert_eq!(
        (d.registers_physical_address, d.registers_size_bytes),
        (GMAC0_REGISTERS_PHYSICAL_ADDRESS, 0x1_0000)
    );
    assert_eq!(d.compatible, COMPATIBLE_VENDOR);
    assert_eq!(d.interrupt, Some(7));
    assert!(d.status_okay && d.reduced_gigabit_media_independent_interface);
    assert_eq!(
        d.station_mac_address,
        Some([0x6c, 0xcf, 0x39, 0x00, 0x47, 0x2c])
    );
    assert_eq!(d.physical_layer_device_bus_address, 0);
    assert_eq!(d.physical_layer_device.source, SettingsSource::VendorTree);
    let mut vendor = d.physical_layer_device;
    vendor.source = SettingsSource::Fallback;
    assert_eq!(
        vendor, PORT_0_FALLBACK_SETTINGS,
        "the vendor's gmac0 values are the fallback's, field for field"
    );
}

#[test]
fn mainlines_tree_reaches_the_same_registers_through_phy_handle() {
    let tree = tree(MAINLINE);
    let d = discover(&tree).unwrap().unwrap();
    assert_eq!(
        d.registers_physical_address,
        GMAC0_REGISTERS_PHYSICAL_ADDRESS
    );
    assert_eq!(d.compatible, COMPATIBLE_MAINLINE);
    assert_eq!(d.station_mac_address, None);
    assert_eq!(d.physical_layer_device.source, SettingsSource::MainlineTree);
    assert_eq!(d.physical_layer_device.receive_delay, 0xa);
    assert_eq!(d.physical_layer_device.transmit_delay, 0xa);
    assert!(!d.physical_layer_device.receive_fixed_delay);
    assert_eq!(
        d.physical_layer_device.transmit_clock_inverted,
        [false, true, true]
    );
}

#[test]
fn qemu_virt_has_no_port_and_the_syscon_falls_back_and_says_so() {
    let tree = tree(QEMU_RISCV64_VIRT);
    assert_eq!(discover(&tree).unwrap(), None);
    let s = discover_aon_syscon(&tree).unwrap();
    assert_eq!(s.base_physical_address, 0x1701_0000);
    assert!(!s.from_tree);
}

#[test]
fn both_trees_name_the_aon_syscon() {
    for blob in [VENDOR, MAINLINE] {
        let tree = tree(blob);
        let s = discover_aon_syscon(&tree).unwrap();
        assert_eq!(
            (s.base_physical_address, s.size_bytes),
            (0x1701_0000, 0x1000)
        );
        assert!(s.from_tree);
    }
}

/// **One delay is enough to read a mainline PHY node**: the receive delay given is used, the
/// transmit delay takes OpenBSD's 1950 ps (select 13), and the MDIO address is the node's
/// `reg`. The fixture is synthetic; radon's trees give both delays at address 0.
#[test]
fn a_mainline_physical_layer_device_with_one_delay_is_read_not_replaced_by_the_fallback() {
    let one_delay = tree(ONE_DELAY);
    let d = discover(&one_delay).unwrap().unwrap();
    assert_eq!(d.physical_layer_device.source, SettingsSource::MainlineTree);
    assert_eq!(
        (
            d.physical_layer_device.receive_delay,
            d.physical_layer_device.transmit_delay
        ),
        (10, 13)
    );
    assert_eq!(d.physical_layer_device_bus_address, 3);
    let mainline = tree(MAINLINE);
    assert_eq!(
        discover(&mainline)
            .unwrap()
            .unwrap()
            .physical_layer_device_bus_address,
        0
    );
}

/// A vendor PHY node that states its address in `reg` is believed. radon's does not, and
/// reads as 0.
#[test]
fn a_vendor_physical_layer_device_reg_is_its_mdio_address() {
    let tree = tree(VENDOR_ADDRESSED);
    let d = discover(&tree).unwrap().unwrap();
    assert_eq!(d.physical_layer_device.source, SettingsSource::VendorTree);
    assert_eq!(d.physical_layer_device_bus_address, 3);
}

/// **`gmac1` is found at its own address and reads its own PHY node**, in both spellings. Both of
/// radon's trees give it receive delay select 2, transmit 0 and no transmit clock inversion at
/// 1000 Mbit/s (mainline's 300 ps and 0 ps convert to the same selects), and the vendor's lookup
/// must not fall onto `gmac0`'s `ethernet-phy@0`, whose delays are 10 and 10.
#[test]
fn gmac1_is_found_in_both_trees_with_its_own_physical_layer_device_settings() {
    for (blob, source) in [
        (VENDOR, SettingsSource::VendorTree),
        (MAINLINE, SettingsSource::MainlineTree),
    ] {
        let tree = tree(blob);
        let d = discover_port(&tree, &PORTS[1]).unwrap().unwrap();
        assert_eq!(
            (d.registers_physical_address, d.registers_size_bytes),
            (GMAC1_REGISTERS_PHYSICAL_ADDRESS, 0x1_0000)
        );
        assert_eq!(d.interrupt, Some(78));
        assert_eq!(d.physical_layer_device.source, source);
        assert_eq!(d.physical_layer_device.receive_delay, 0x2);
        assert_eq!(d.physical_layer_device.transmit_delay, 0x0);
        assert!(!d.physical_layer_device.transmit_clock_inverted[2]);
        assert_eq!(d.physical_layer_device_bus_address, 0);
        // And gmac0 is still gmac0, not whichever node the compatible names first.
        let zero = discover_port(&tree, &PORTS[0]).unwrap().unwrap();
        assert_eq!(
            zero.registers_physical_address,
            GMAC0_REGISTERS_PHYSICAL_ADDRESS
        );
        assert_eq!(zero.physical_layer_device.receive_delay, 0xa);
    }
}

/// The vendor tree's `gmac1` values are the fallback's, field for field, as `gmac0`'s are its
/// own: a tree that says nothing still gets the board it is on.
#[test]
fn the_vendor_trees_gmac1_values_are_the_port_1_fallback() {
    let tree = tree(VENDOR);
    let mut settings = discover_port(&tree, &PORTS[1])
        .unwrap()
        .unwrap()
        .physical_layer_device;
    settings.source = SettingsSource::Fallback;
    assert_eq!(settings, PORT_1_FALLBACK_SETTINGS);
    assert_ne!(PORT_0_FALLBACK_SETTINGS, PORT_1_FALLBACK_SETTINGS);
}

/// A tree with no `gmac1` (the fixtures that describe one port, and QEMU's) answers `None` for it
/// rather than `gmac0`'s node.
#[test]
fn a_tree_without_gmac1_has_no_second_port() {
    assert_eq!(
        discover_port(&tree(QEMU_RISCV64_VIRT), &PORTS[1]).unwrap(),
        None
    );
}
