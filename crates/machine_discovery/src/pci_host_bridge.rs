//! **What a device tree says about a generic PCI host bridge**: the window the bridge forwards for
//! 32-bit memory BARs, and the legacy interrupt line a function's pin reaches on a bridge that
//! rotates pins by device number.
//!
//! Neither reads configuration space, so neither belongs to `pci_configuration_space`, which reads
//! nothing else. Both are the kernel's reading of a host bridge's own description.
//!
//! Name: provisional. Considered: keeping both in the kernel's `pci` module; they read the device
//! tree, which this crate reads, and the host tests that hold them to the fixture trees live here.

use device_tree_blob::{BusRegion, DeviceTreeBlob, Error, Node, PciAddressSpace, PciRange, Region};
use pci_configuration_space::{BusDeviceFunction, InterruptPin};

/// **The first node whose `compatible` names the generic ECAM host bridge**
/// (`pci-host-ecam-generic`), as QEMU's `virt` boards describe theirs; `None` when the tree has
/// none. Its `reg` is the configuration window and its `ranges` is [`memory_window_32_bit_of`]'s
/// input.
///
/// Name: provisional. Considered: `find_pci_host_ecam_generic`, which the abbreviation gate refused; the lookup is by the binding's own
/// string, which the function name should carry.
#[must_use]
pub fn find_generic_host_bridge<'a>(tree: &DeviceTreeBlob<'a>) -> Option<Node<'a>> {
    tree.nodes().find(|node| {
        node.property(b"compatible").is_some_and(|list| {
            list.split(|&b| b == 0)
                .any(|entry| entry == b"pci-host-ecam-generic")
        })
    })
}

/// **The 32-bit non-prefetchable memory window of a host bridge's `ranges`**, as
/// `(cpu_physical_address, size_bytes)`, or `None`.
///
/// `device_tree_blob` decodes the property ([`Node::pci_host_bridge_ranges`]); this chooses among
/// its entries. The first 32-bit memory entry that is not prefetchable, has a nonzero size and
/// whose PCI address equals the processor's physical address for it is the window a caller assigns
/// BAR registers from. The processor's address is the entry's parent bus address translated
/// through every `ranges` above the bridge ([`Node::translate_to_root`]). A prefetchable 32-bit
/// entry is not taken. An entry whose PCI and processor addresses differ is skipped: a caller that
/// writes one number into both a BAR and its page tables needs an identity window, and both QEMU
/// `virt` boards state identity windows.
///
/// # Errors
///
/// Propagates the first refusal [`Node::pci_host_bridge_ranges`] gives: a node that is not a PCI
/// bridge, a `ranges` that is empty, ragged or too wide, or an entry that does not decode. A
/// candidate entry the tree does not translate to a processor address is
/// [`ErrorKind::Untranslatable`](device_tree_blob::ErrorKind::Untranslatable). A refusal before
/// the chosen entry is reached is an error, not a skip.
///
/// Name: provisional. Considered: `pci_memory_window`; the 32-bit qualifier says which of a
/// bridge's windows it is, and a caller needing the 64-bit one gets a sibling.
pub fn memory_window_32_bit_of(node: &Node<'_>) -> Result<Option<(u64, u64)>, Error> {
    let Some(ranges) = node.pci_host_bridge_ranges()? else {
        return Ok(None);
    };
    for range in ranges {
        let range = range?;
        let high = range.pci_bus_address_high_cell();
        if high.space() != PciAddressSpace::Memory32Bit
            || high.is_prefetchable()
            || range.size_bytes() == 0
        {
            continue;
        }
        if let Some(window) = identity_window(node, &range)? {
            return Ok(Some((window.start(), window.size_bytes())));
        }
    }
    Ok(None)
}

/// `range`'s window in the processor's physical address space, when that address is also the
/// range's PCI address; `None` when the two differ.
///
/// The parent bus address is translated through the bridge's ancestors rather than compared as
/// it stands, because on a board whose host bridge sits behind a bus with a non-identity `ranges`
/// the parent bus address is not the address the processor uses.
///
/// # Errors
///
/// [`ErrorKind::Untranslatable`](device_tree_blob::ErrorKind::Untranslatable) when a bus above the
/// bridge does not map the window, and the other refusals of [`Node::translate_to_root`].
pub(crate) fn identity_window(node: &Node<'_>, range: &PciRange) -> Result<Option<Region>, Error> {
    let window = node.translate_to_root(BusRegion::new(
        range.parent_bus_address(),
        range.size_bytes(),
    ))?;
    Ok((window.start() == range.pci_bus_address()).then_some(window))
}

/// **The interrupt line `pin` of `function` reaches**, on a host bridge that rotates the four pins
/// across four consecutive lines from `base` by device number, as both QEMU `virt` boards do: the
/// pin [`InterruptPin::swizzle`] gives, counted from `base`. A function that uses no pin has no
/// line, which the [`InterruptPin`] type already says.
///
/// The rotation is the root bus's; a function behind a bridge is swizzled at each bridge on the
/// way up first, which this does not do.
///
/// Name: provisional. Considered: `legacy_interrupt_line`; INTx is the PCI specification's own
/// name for these pins, and the word `interrupt_number` matches the kernel's other line numbers.
#[must_use]
pub const fn intx_interrupt_number(
    base: u32,
    function: BusDeviceFunction,
    pin: InterruptPin,
) -> u32 {
    base.saturating_add(pin.swizzle(function) as u32 - 1)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use device_tree_blob::{DeviceTreeBlob, ErrorKind};

    use super::*;
    use crate::test_tree::{bridge_with_ranges, tree_with_node};

    /// One `ranges` entry: `phys.hi`, the PCI address, the CPU address and the size.
    fn entry(hi: u32, pci: u64, cpu: u64, size: u64) -> Vec<u8> {
        let cells = [
            hi,
            (pci >> 32) as u32,
            pci as u32,
            (cpu >> 32) as u32,
            cpu as u32,
            (size >> 32) as u32,
            size as u32,
        ];
        cells.iter().flat_map(|c| c.to_be_bytes()).collect()
    }

    const MEMORY_32_BIT: u32 = 0b10 << 24;
    const PREFETCH_BIT: u32 = 1 << 30;

    /// The window chosen from a bridge whose `ranges` is `ranges`.
    fn window(ranges: &[u8]) -> Result<Option<(u64, u64)>, Error> {
        let blob = bridge_with_ranges(ranges);
        let tree = DeviceTreeBlob::from_bytes(&blob).unwrap();
        let bridge = tree.find_node(b"/pci@0").unwrap();
        memory_window_32_bit_of(&bridge)
    }

    #[test]
    fn the_first_identity_32_bit_window_is_taken_and_the_rest_are_skipped() {
        let mut ranges = entry(0b01 << 24, 0, 0x3000_0000, 0x1_0000); // I/O
        ranges.extend(entry(MEMORY_32_BIT | PREFETCH_BIT, 0x1000, 0x1000, 0x1000));
        ranges.extend(entry(MEMORY_32_BIT, 0x2000, 0x9000, 0x1000)); // translated
        ranges.extend(entry(MEMORY_32_BIT, 0x4000_0000, 0x4000_0000, 0)); // empty
        ranges.extend(entry(MEMORY_32_BIT, 0x4000_0000, 0x4000_0000, 0x4000_0000));
        assert_eq!(window(&ranges), Ok(Some((0x4000_0000, 0x4000_0000))));
    }

    #[test]
    fn a_bridge_with_no_32_bit_identity_window_names_none() {
        let ranges = entry(MEMORY_32_BIT, 0x2000, 0x9000, 0x1000);
        assert_eq!(window(&ranges), Ok(None));
        let blob = tree_with_node(b"pci@0", &[]);
        let tree = DeviceTreeBlob::from_bytes(&blob).unwrap();
        let bridge = tree.find_node(b"/pci@0").unwrap();
        assert_eq!(memory_window_32_bit_of(&bridge), Ok(None));
    }

    #[test]
    fn a_ragged_or_empty_property_is_refused_not_guessed() {
        let ranges = entry(MEMORY_32_BIT, 0x4000_0000, 0x4000_0000, 0x1000);
        for bad in [&ranges[..27], &[][..]] {
            let error = window(bad).unwrap_err();
            assert!(matches!(error.kind(), ErrorKind::BadValue));
        }
    }

    #[test]
    fn a_whole_entry_followed_by_a_ragged_tail_is_refused() {
        let mut ranges = entry(MEMORY_32_BIT, 0x4000_0000, 0x4000_0000, 0x1000);
        ranges.extend([0; 4]);
        assert!(window(&ranges).is_err());
    }

    #[test]
    fn each_base_and_length_joins_its_two_cells() {
        let ranges = entry(MEMORY_32_BIT, 0x1_4000_0000, 0x1_4000_0000, 0x2_0000_1000);
        assert_eq!(window(&ranges), Ok(Some((0x1_4000_0000, 0x2_0000_1000))));
    }

    #[test]
    fn four_devices_on_one_pin_land_on_four_lines_and_the_fifth_wraps() {
        let line = |device| {
            intx_interrupt_number(
                32,
                BusDeviceFunction::new(0, device, 0).unwrap(),
                InterruptPin::A,
            )
        };
        assert_eq!(
            [line(0), line(1), line(2), line(3), line(4)],
            [32, 33, 34, 35, 32]
        );
        assert_eq!(
            intx_interrupt_number(
                u32::MAX,
                BusDeviceFunction::new(0, 0, 0).unwrap(),
                InterruptPin::D
            ),
            u32::MAX
        );
    }
}
