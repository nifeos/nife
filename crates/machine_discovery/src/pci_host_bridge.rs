//! **What a device tree says about a generic PCI host bridge**: the window the bridge forwards for
//! 32-bit memory BARs, and the legacy interrupt line a function's pin reaches on a bridge that
//! rotates pins by device number.
//!
//! Neither reads configuration space, so neither belongs to `pci_configuration_space`, which reads
//! nothing else. Both are the kernel's reading of a host bridge's own description.
//!
//! Name: provisional. Considered: keeping both in the kernel's `pci` module; they read the device
//! tree, which this crate reads, and the host tests that hold them to the fixture trees live here.

use pci_configuration_space::{BusDeviceFunction, InterruptPin};

/// **The 32-bit non-prefetchable memory window of a host bridge's `ranges` property**, as
/// `(cpu_physical_address, size_bytes)`, or `None`.
///
/// `ranges` is big-endian cells, seven per entry (child `#address-cells = 3`, parent 2,
/// `#size-cells = 2`; Devicetree Specification, section 2.3.8, with the PCI binding's
/// `phys.hi` encoding from the "PCI Bus Binding to Open Firmware", section 2.2.1). `phys.hi`
/// carries the space code at bits 25:24 (0b01 I/O, 0b10 32-bit memory, 0b11 64-bit memory) and
/// prefetchability at bit 30; then come the 64-bit PCI address, CPU address and size. The first
/// 32-bit non-prefetchable entry is the window a caller assigns BAR registers from, and a
/// prefetchable 32-bit entry is not taken. An entry whose PCI and CPU addresses differ is skipped,
/// not translated: a caller that writes one number into both a BAR and its page tables needs an
/// identity window, and both QEMU `virt` boards state identity windows. A ragged length returns
/// `None` rather than a guess.
///
/// Name: provisional. Considered: `pci_memory_window`; the 32-bit qualifier says which of a
/// bridge's windows it is, and a caller needing the 64-bit one gets a sibling.
#[must_use]
pub fn memory_window_32_bit(ranges: &[u8]) -> Option<(u64, u64)> {
    const ENTRY: usize = 7 * 4;
    if ranges.is_empty() || !ranges.len().is_multiple_of(ENTRY) {
        return None;
    }
    for entry in ranges.as_chunks::<ENTRY>().0 {
        let cell = |i: usize| -> u64 {
            u64::from(u32::from_be_bytes(
                entry[i * 4..i * 4 + 4].try_into().unwrap(),
            ))
        };
        let hi = cell(0);
        let space = (hi >> 24) & 0b11;
        let prefetch = hi & (1 << 30) != 0;
        if space != 0b10 || prefetch {
            continue;
        }
        let pci_physical_address = (cell(1) << 32) | cell(2);
        let cpu_physical_address = (cell(3) << 32) | cell(4);
        let size = (cell(5) << 32) | cell(6);
        if pci_physical_address != cpu_physical_address || size == 0 {
            continue;
        }
        return Some((cpu_physical_address, size));
    }
    None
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

#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::*;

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

    #[test]
    fn the_first_identity_32_bit_window_is_taken_and_the_rest_are_skipped() {
        let mut ranges = entry(0b01 << 24, 0, 0x3000_0000, 0x1_0000); // I/O
        ranges.extend(entry(MEMORY_32_BIT | PREFETCH_BIT, 0x1000, 0x1000, 0x1000));
        ranges.extend(entry(MEMORY_32_BIT, 0x2000, 0x9000, 0x1000)); // translated
        ranges.extend(entry(MEMORY_32_BIT, 0x4000_0000, 0x4000_0000, 0)); // empty
        ranges.extend(entry(MEMORY_32_BIT, 0x4000_0000, 0x4000_0000, 0x4000_0000));
        assert_eq!(
            memory_window_32_bit(&ranges),
            Some((0x4000_0000, 0x4000_0000))
        );
    }

    #[test]
    fn a_ragged_or_empty_property_names_no_window() {
        let ranges = entry(MEMORY_32_BIT, 0x4000_0000, 0x4000_0000, 0x1000);
        assert_eq!(memory_window_32_bit(&ranges[..27]), None);
        assert_eq!(memory_window_32_bit(&[]), None);
    }

    #[test]
    fn a_whole_entry_followed_by_a_ragged_tail_names_no_window() {
        let mut ranges = entry(MEMORY_32_BIT, 0x4000_0000, 0x4000_0000, 0x1000);
        ranges.extend([0; 4]);
        assert_eq!(memory_window_32_bit(&ranges), None);
    }

    #[test]
    fn each_address_and_size_joins_its_two_cells() {
        let ranges = entry(MEMORY_32_BIT, 0x1_4000_0000, 0x1_4000_0000, 0x2_0000_1000);
        assert_eq!(
            memory_window_32_bit(&ranges),
            Some((0x1_4000_0000, 0x2_0000_1000))
        );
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
