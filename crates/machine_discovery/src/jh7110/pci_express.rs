//! Where the JH7110's two PCI Express root ports are, as the tree describes them, for
//! `jh7110_pci_express`.
//!
//! The mainline device tree is the upstream device tree sources, which FreeBSD carries in
//! `sys/contrib/device-tree` (`freebsd/freebsd-src` at `f5f924ebd309`). Its
//! `src/riscv/starfive/jh7110.dtsi` has `pcie0: pcie@940000000` and `pcie1: pcie@9c0000000`, each
//! `compatible = "starfive,jh7110-pcie"`, with two `reg` entries named by `reg-names = "cfg", "apb"`
//! (the configuration window and the bridge's registers, in that order). Each node's `ranges`
//! holds a 32-bit and a 64-bit prefetchable memory range, and its `linux,pci-domain` is 0 or 1.
//! `jh7110-common.dtsi` gives each a `perst-gpios` naming the fundamental reset pin in the SYS
//! general-purpose input/output (GPIO) controller. The chip's tree leaves both `disabled`, and
//! `jh7110-starfive-visionfive-2.dtsi` marks both `okay`. OpenBSD's `sys/dev/fdt/stfpcie.c`
//! (revision 1.4) attaches to that `compatible` and finds both entries by `reg-names`.
//!
//! [`discover`] finds the node named for a port in [`NODE_NAMES`] and hands [`RootPort::from_node`]
//! its `reg` and its properties.
//!
//! # BUGS
//!
//! - Only mainline's node shape is read. Whether the vendor U-Boot tree a `VisionFive` 2's
//!   firmware hands over carries these nodes under these names and `reg-names` is a board step in
//!   `nifeos/record:notes/jh7110-pci-express-bench.md`; a tree without them reads as no port.
//!
//! Name: provisional, minted 2026-11-19 (UTC) by lane lane/163-jh7110-pcie-kernel-wiring, after
//! the crate it serves. calef has not named it.

use device_tree_blob::{DeviceTreeBlob, Error, Node, PciAddressSpace, Region};
use jh7110_pci_express::{Port, PortNumber, Window};

/// Mainline's `compatible`.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane lane/163-jh7110-pcie-kernel-wiring.
pub const COMPATIBLE: &[u8] = b"starfive,jh7110-pcie";

/// The node name of each port, indexed by port number.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane lane/163-jh7110-pcie-kernel-wiring.
pub const NODE_NAMES: [&[u8]; 2] = [b"pcie@940000000", b"pcie@9c0000000"];

/// One root port as the tree describes it.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane lane/163-jh7110-pcie-kernel-wiring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootPort {
    /// The windows and the reset pin, ready for `jh7110_pci_express::bring_up`.
    pub port: Port,
    /// `status` is `okay` or absent.
    pub status_okay: bool,
}

fn cell(bytes: &[u8], index: usize) -> Option<u32> {
    let start = index.checked_mul(4)?;
    Some(u32::from_be_bytes(
        bytes.get(start..start.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// The 64-bit prefetchable memory range in a PCI host bridge's `ranges`, when its PCI address and
/// its processor physical address agree; `None` when the node has no such entry.
///
/// # Errors
///
/// Propagates the first refusal [`Node::pci_host_bridge_ranges`] gives, and
/// `ErrorKind::Untranslatable` for a candidate entry no bus above the bridge maps.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane lane/163-jh7110-pcie-kernel-wiring, beside
/// [`crate::pci_host_bridge::memory_window_32_bit_of`].
pub fn prefetch_window(node: &Node<'_>) -> Result<Option<Window>, Error> {
    let Some(ranges) = node.pci_host_bridge_ranges()? else {
        return Ok(None);
    };
    for range in ranges {
        let range = range?;
        let high = range.pci_bus_address_high_cell();
        if high.space() == PciAddressSpace::Memory64Bit
            && high.is_prefetchable()
            && range.size_bytes() != 0
            && let Some(window) = crate::pci_host_bridge::identity_window(node, &range)?
        {
            return Ok(Some(Window {
                physical_address: window.start(),
                size_bytes: window.size_bytes(),
            }));
        }
    }
    Ok(None)
}

impl RootPort {
    /// **Port `number`, from the node named for it**: `regions` is its decoded `reg`, already
    /// translated to processor physical addresses, and `node` is the node.
    ///
    /// `None` when the `compatible` is not [`COMPATIBLE`], when `linux,pci-domain` names the other
    /// port, when `reg-names` does not name both `apb` and `cfg`, or when `ranges` is absent or
    /// holds no 32-bit memory range. Without those the bring-up has nowhere to write, and a guess at a window is how
    /// a write lands on the wrong device. The `perst-gpios` pin is its second cell, the specifier's
    /// pin number; an absent property leaves the pin `None`.
    ///
    /// # Errors
    ///
    /// Propagates the refusal [`Node::pci_host_bridge_ranges`] gives for a node whose `compatible`,
    /// domain and register names say it is the port but whose `ranges` is not a PCI host bridge's.
    ///
    /// Name: provisional, minted 2026-11-19 (UTC) by lane lane/163-jh7110-pcie-kernel-wiring.
    pub fn from_node(
        number: PortNumber,
        regions: &[Region],
        node: &Node<'_>,
    ) -> Result<Option<RootPort>, Error> {
        let property = |name: &[u8]| node.property(name);
        let Some(compatible) = property(b"compatible") else {
            return Ok(None);
        };
        if !compatible.split(|&b| b == 0).any(|s| s == COMPATIBLE) {
            return Ok(None);
        }
        let domain = property(b"linux,pci-domain").and_then(|v| cell(v, 0));
        if domain.is_some_and(|d| PortNumber::from_domain(d) != Some(number)) {
            return Ok(None);
        }
        let names = property(b"reg-names").unwrap_or_default();
        let named = |wanted: &[u8]| {
            names
                .split(|&b| b == 0)
                .position(|n| n == wanted)
                .and_then(|i| regions.get(i))
                .map(|r| Window {
                    physical_address: r.start(),
                    size_bytes: r.size_bytes(),
                })
        };
        let (Some(bridge), Some(configuration)) = (named(b"apb"), named(b"cfg")) else {
            return Ok(None);
        };
        let Some((memory_physical_address, memory_size)) =
            crate::pci_host_bridge::memory_window_32_bit_of(node)?
        else {
            return Ok(None);
        };
        let status_okay =
            property(b"status").is_none_or(|v| matches!(v, b"okay\0" | b"okay" | b"ok\0" | b"ok"));
        let reset_pin = property(b"perst-gpios").and_then(|v| cell(v, 1));
        Ok(Some(RootPort {
            port: Port {
                number,
                bridge,
                configuration,
                memory_32_bit: Window {
                    physical_address: memory_physical_address,
                    size_bytes: memory_size,
                },
                prefetch_memory: prefetch_window(node)?,
                reset_pin,
            },
            status_okay,
        }))
    }
}

/// **Find port `number` in `tree`**, or `None` when the tree has no node under its name or the
/// node does not describe the port (see [`RootPort::from_node`]).
///
/// No constant fallback, unlike the clock and reset windows: QEMU's tree and any board without the
/// node must not see the JH7110's windows written.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane lane/163-jh7110-pcie-kernel-wiring.
pub fn discover(tree: &DeviceTreeBlob<'_>, number: PortNumber) -> Result<Option<RootPort>, Error> {
    let name = NODE_NAMES[match number {
        PortNumber::Zero => 0,
        PortNumber::One => 1,
    }];
    let mut regions = [Region::new(0, 0); 2];
    let Some((node, found @ 1..)) =
        crate::root_register_regions::of_named(tree, name, &mut regions)?
    else {
        return Ok(None);
    };
    RootPort::from_node(number, &regions[..found], &node)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::test_tree::{cells, tree_with_node};

    /// `RootPort::from_node` over a node holding `properties` plus the three a PCI host bridge
    /// states (`device_type`, `#address-cells`, `#size-cells`), as `jh7110.dtsi` gives each port.
    fn read(regions: &[Region], properties: &[(&[u8], &[u8])]) -> Result<Option<RootPort>, Error> {
        let three = cells(&[3]);
        let two = cells(&[2]);
        let mut all: Vec<(&[u8], &[u8])> = vec![
            (b"device_type", b"pci\0"),
            (b"#address-cells", &three),
            (b"#size-cells", &two),
        ];
        all.extend_from_slice(properties);
        let blob = tree_with_node(b"pcie@9c0000000", &all);
        let tree = DeviceTreeBlob::from_bytes(&blob).unwrap();
        let node = tree.find_node(b"/pcie@9c0000000").unwrap();
        RootPort::from_node(PortNumber::One, regions, &node)
    }

    /// Mainline's `pcie1`, as `jh7110.dtsi` and `jh7110-common.dtsi` give it: `cfg` first, and
    /// `perst-gpios = <&sysgpio 28 GPIO_ACTIVE_LOW>`.
    #[allow(clippy::type_complexity)]
    fn mainline_port_1() -> (Vec<Region>, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let regions = vec![
            Region::new(0x9_c000_0000, 0x100_0000),
            Region::new(0x2c00_0000, 0x10_0000),
        ];
        let ranges = cells(&[
            0x8200_0000,
            0,
            0x3800_0000,
            0,
            0x3800_0000,
            0,
            0x0800_0000,
            0xc300_0000,
            9,
            0x8000_0000,
            9,
            0x8000_0000,
            0,
            0x4000_0000,
        ]);
        (
            regions,
            ranges,
            cells(&[1]),
            cells(&[0x55, 28, 1]),
            b"cfg\0apb\0".to_vec(),
        )
    }

    #[test]
    fn mainline_port_one_reads_as_the_crate_s_own_description_of_it() {
        let (regions, ranges, domain, reset_specifier, names) = mainline_port_1();
        let found = read(
            &regions,
            &[
                (b"compatible", b"starfive,jh7110-pcie\0"),
                (b"reg-names", &names),
                (b"ranges", &ranges),
                (b"linux,pci-domain", &domain),
                (b"perst-gpios", &reset_specifier),
                (b"status", b"okay\0"),
            ],
        )
        .unwrap()
        .unwrap();
        assert!(found.status_okay);
        assert_eq!(found.port, PortNumber::One.mainline());
    }

    #[test]
    fn register_names_order_the_windows() {
        let (mut regions, ranges, _, _, _) = mainline_port_1();
        regions.reverse();
        let found = read(
            &regions,
            &[
                (b"compatible", b"starfive,jh7110-pcie\0"),
                (b"reg-names", b"apb\0cfg\0"),
                (b"ranges", &ranges),
            ],
        )
        .unwrap()
        .unwrap();
        assert_eq!(found.port.bridge.physical_address, 0x2c00_0000);
        assert_eq!(found.port.configuration.physical_address, 0x9_c000_0000);
        assert_eq!(found.port.reset_pin, None);
    }

    #[test]
    fn a_node_that_does_not_describe_the_port_reads_as_none() {
        let (regions, ranges, _, _, names) = mainline_port_1();
        let other_domain = cells(&[0]);
        let cases: [&[(&[u8], &[u8])]; 5] = [
            &[],
            &[(b"compatible", b"vendor,other\0")],
            &[
                (b"compatible", b"starfive,jh7110-pcie\0"),
                (b"reg-names", &names),
                (b"ranges", &ranges),
                (b"linux,pci-domain", &other_domain),
            ],
            &[
                (b"compatible", b"starfive,jh7110-pcie\0"),
                (b"reg-names", b"reg\0config\0"),
                (b"ranges", &ranges),
            ],
            &[
                (b"compatible", b"starfive,jh7110-pcie\0"),
                (b"reg-names", &names),
            ],
        ];
        for properties in cases {
            assert_eq!(read(&regions, properties).unwrap(), None);
        }
    }

    #[test]
    fn a_ranges_that_is_not_a_whole_number_of_entries_is_refused() {
        let (regions, ranges, _, _, names) = mainline_port_1();
        let result = read(
            &regions,
            &[
                (b"compatible", b"starfive,jh7110-pcie\0"),
                (b"reg-names", &names),
                (b"ranges", &ranges[..27]),
            ],
        );
        assert!(result.is_err());
    }

    #[test]
    fn a_disabled_node_still_reads_but_says_so() {
        let (regions, ranges, _, _, names) = mainline_port_1();
        let found = read(
            &regions,
            &[
                (b"compatible", b"starfive,jh7110-pcie\0"),
                (b"reg-names", &names),
                (b"ranges", &ranges),
                (b"status", b"disabled\0"),
            ],
        )
        .unwrap()
        .unwrap();
        assert!(!found.status_okay);
    }

    /// `prefetch_window` over a bridge whose `ranges` is `ranges`.
    fn prefetch(ranges: &[u8]) -> Result<Option<Window>, Error> {
        let blob = crate::test_tree::bridge_with_ranges(ranges);
        let tree = DeviceTreeBlob::from_bytes(&blob).unwrap();
        prefetch_window(&tree.find_node(b"/pci@0").unwrap())
    }

    #[test]
    fn prefetch_window_skips_ranges_that_are_not_64_bit_prefetch_memory() {
        assert!(prefetch(&[]).is_err());
        assert!(prefetch(&[0; 27]).is_err());
        let not_prefetch = cells(&[0x8300_0000, 0, 0, 0, 0, 0, 0x1000]);
        assert_eq!(prefetch(&not_prefetch), Ok(None));
        let translated = cells(&[0xc300_0000, 0, 0, 9, 0, 0, 0x1000]);
        assert_eq!(prefetch(&translated), Ok(None));
    }

    #[test]
    fn discover_finds_mainline_port_one_under_its_own_name_and_not_port_zero() {
        let (_, ranges, domain, reset_specifier, names) = mainline_port_1();
        let reg = cells(&[9, 0xc000_0000, 0, 0x100_0000, 0, 0x2c00_0000, 0, 0x10_0000]);
        let three = cells(&[3]);
        let two = cells(&[2]);
        let blob = tree_with_node(
            NODE_NAMES[1],
            &[
                (b"compatible", b"starfive,jh7110-pcie\0"),
                (b"device_type", b"pci\0"),
                (b"#address-cells", &three),
                (b"#size-cells", &two),
                (b"reg", &reg),
                (b"reg-names", &names),
                (b"ranges", &ranges),
                (b"linux,pci-domain", &domain),
                (b"perst-gpios", &reset_specifier),
            ],
        );
        let tree = DeviceTreeBlob::from_bytes(&blob).unwrap();
        let found = discover(&tree, PortNumber::One).unwrap().unwrap();
        assert_eq!(found.port, PortNumber::One.mainline());
        assert!(found.status_okay);
        assert_eq!(discover(&tree, PortNumber::Zero).unwrap(), None);
    }

    #[test]
    fn a_node_complete_but_for_its_compatible_reads_as_none() {
        let (regions, ranges, _, _, names) = mainline_port_1();
        assert_eq!(
            read(
                &regions,
                &[
                    (b"compatible", b"vendor,other\0"),
                    (b"reg-names", &names),
                    (b"ranges", &ranges),
                ],
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn a_prefetch_window_of_four_gibibytes_or_more_keeps_its_size_s_high_word() {
        let large = cells(&[0xc300_0000, 9, 0, 9, 0, 1, 0]);
        assert_eq!(
            prefetch(&large),
            Ok(Some(Window {
                physical_address: 0x9_0000_0000,
                size_bytes: 0x1_0000_0000,
            }))
        );
    }

    #[test]
    fn qemu_s_tree_has_no_port() {
        let blob = include_bytes!("../../tests/fixtures/qemu-riscv64-virt.dtb");
        let tree = DeviceTreeBlob::from_bytes(blob).unwrap();
        for number in [PortNumber::Zero, PortNumber::One] {
            assert_eq!(discover(&tree, number).unwrap(), None);
        }
    }
}
