//! A flattened device tree with one node under the root, for the unit tests that need a tree QEMU
//! will not emit. Written out by hand because the crate has no tree writer.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane lane/pci-host-bridge-ranges-from-device-tree-blob.

extern crate std;
use std::vec::Vec;

/// Big-endian cells, as a property value holds them.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane lane/pci-host-bridge-ranges-from-device-tree-blob.
pub fn cells(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_be_bytes()).collect()
}

/// A blob whose root declares two address and two size cells, as `jh7110.dtsi` does, and holds
/// one node named `name` with `properties`.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane lane/pci-host-bridge-ranges-from-device-tree-blob.
pub fn tree_with_node(name: &[u8], properties: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut strings = Vec::new();
    let mut structure = Vec::new();
    let push = |v: &mut Vec<u8>, w: u32| v.extend_from_slice(&w.to_be_bytes());
    let pad = |v: &mut Vec<u8>| v.resize(v.len().next_multiple_of(4), 0);
    let mut property = |st: &mut Vec<u8>, key: &[u8], value: &[u8]| {
        let offset = u32::try_from(strings.len()).unwrap();
        strings.extend_from_slice(key);
        strings.push(0);
        push(st, 3);
        push(st, u32::try_from(value.len()).unwrap());
        push(st, offset);
        st.extend_from_slice(value);
        pad(st);
    };
    push(&mut structure, 1);
    push(&mut structure, 0);
    property(&mut structure, b"#address-cells", &cells(&[2]));
    property(&mut structure, b"#size-cells", &cells(&[2]));
    push(&mut structure, 1);
    structure.extend_from_slice(name);
    structure.push(0);
    pad(&mut structure);
    for (key, value) in properties {
        property(&mut structure, key, value);
    }
    for token in [2, 2, 9] {
        push(&mut structure, token);
    }
    let structure_offset = 40 + 16;
    let strings_offset = structure_offset + structure.len();
    let total = strings_offset + strings.len();
    let mut out = Vec::new();
    for word in [
        0xd00d_feed,
        total,
        structure_offset,
        strings_offset,
        40,
        17,
        16,
        0,
        strings.len(),
        structure.len(),
    ] {
        push(&mut out, u32::try_from(word).unwrap());
    }
    out.extend_from_slice(&[0; 16]);
    out.extend_from_slice(&structure);
    out.extend_from_slice(&strings);
    out
}

/// A PCI host bridge node `bridge` whose `ranges` is `ranges`, with the properties
/// `Node::pci_host_bridge_ranges` requires.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane lane/pci-host-bridge-ranges-from-device-tree-blob.
pub fn bridge_with_ranges(ranges: &[u8]) -> Vec<u8> {
    tree_with_node(
        b"pci@0",
        &[
            (b"device_type", b"pci\0"),
            (b"#address-cells", &cells(&[3])),
            (b"#size-cells", &cells(&[2])),
            (b"ranges", ranges),
        ],
    )
}
