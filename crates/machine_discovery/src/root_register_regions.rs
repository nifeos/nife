//! **A node's registers where the processor finds them.** A node's `reg` is an address on the bus
//! the node sits on, and `device_tree_blob` hands it out as a `BusRegion` so that it cannot pass
//! for a physical address. Every caller here maps or programs the hardware, so each one wants the
//! address after every `ranges` above the node has translated it, in the root's address space.
//! These read the `reg` and translate each entry, and refuse a node that cannot be translated
//! (`ErrorKind::Untranslatable`) rather than hand back the bus address.
//!
//! The three lookups are the three ways a caller names a node: the node itself, its first
//! `compatible` entry in document order, or its name as `DeviceTreeBlob::node_register_regions`
//! matches one (`serial` matches `serial@10000000`).
//!
//! # BUGS
//!
//! At most `out.len()` entries are read from one node. Later entries are ignored, malformed or not, so a caller with a one-slot buffer takes the first entry of a wider node.
//!
//! Name: provisional (`root_register_regions` for the module, `of_node`, `of_compatible` and
//! `of_named` for its lookups). Considered: `translated_registers`, which says how and not where
//! the result lives.

use device_tree_blob::{DeviceTreeBlob, Error, Node, Region};

/// **`node`'s `reg`, translated to the root's address space**, written into `out`. It writes at most
/// `out.len()` regions and returns the count written: zero for a node with no `reg`, for the root,
/// and when `out` is empty.
///
/// # Errors
///
/// What `Node::register_regions` and `Node::translate_to_root` refuse, among them
/// `ErrorKind::Untranslatable` for a node behind a bus with no `ranges`, or a register no window
/// holds.
///
/// Name: provisional, see the module.
pub fn of_node(node: &Node<'_>, out: &mut [Region]) -> Result<usize, Error> {
    let mut written = 0;
    for (slot, region) in out.iter_mut().zip(node.register_regions()) {
        *slot = node.translate_to_root(region?)?;
        written += 1;
    }
    Ok(written)
}

/// **The first node listing `compatible`, in document order, and its translated `reg`.** `None`
/// when no node lists it.
///
/// # Errors
///
/// As [`of_node`].
///
/// Name: provisional, see the module.
pub fn of_compatible<'a>(
    tree: &DeviceTreeBlob<'a>,
    compatible: &[u8],
    out: &mut [Region],
) -> Result<Option<(Node<'a>, usize)>, Error> {
    let Some(node) = tree.find_compatible(compatible) else {
        return Ok(None);
    };
    let found = of_node(&node, out)?;
    Ok(Some((node, found)))
}

/// **The first node below the root named `name`, and its translated `reg`.** A name without a unit
/// address matches any unit address, as `DeviceTreeBlob::node_register_regions` matches one.
/// `None` when no node has the name.
///
/// # Errors
///
/// As [`of_node`].
///
/// Name: provisional, see the module.
pub fn of_named<'a>(
    tree: &DeviceTreeBlob<'a>,
    name: &[u8],
    out: &mut [Region],
) -> Result<Option<(Node<'a>, usize)>, Error> {
    let Some(node) = tree.nodes().find(|node| names(name, node.name())) else {
        return Ok(None);
    };
    let found = of_node(&node, out)?;
    Ok(Some((node, found)))
}

/// Does `wanted` name `name`? Exactly, or as `name` without its unit address.
fn names(wanted: &[u8], name: &[u8]) -> bool {
    !wanted.is_empty()
        && (name == wanted
            || (!wanted.contains(&b'@')
                && name
                    .strip_prefix(wanted)
                    .is_some_and(|rest| rest.first() == Some(&b'@'))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_tree::{cells, tree_with_node};

    /// **A node wider than `out` fills `out` and stops**, and a malformed entry past `out` is not
    /// read, as the module's BUGS states.
    #[test]
    fn a_node_wider_than_the_output_fills_it_and_stops() {
        let wide = cells(&[0, 0x1000, 0, 0x100, 0, 0x2000, 0, 0x200]);
        let overflowing = cells(&[0, 0x1000, 0, 0x100, u32::MAX, u32::MAX, 0, 2]);
        for entries in [&wide, &overflowing] {
            let blob = tree_with_node(b"device@1000", &[(b"reg", entries)]);
            let tree = DeviceTreeBlob::from_bytes(&blob).unwrap();
            let node = tree.find_node(b"/device").unwrap();
            let mut one = [Region::new(0, 0); 1];
            assert_eq!(of_node(&node, &mut one), Ok(1));
            assert_eq!(one, [Region::new(0x1000, 0x100)]);
            assert_eq!(of_node(&node, &mut []), Ok(0));
        }
    }
}
