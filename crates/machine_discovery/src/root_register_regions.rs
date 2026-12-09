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
//! - At most [`MAXIMUM_REGISTER_REGIONS`] entries are read from one node, whatever `out` holds; a
//!   node with more is `ErrorKind::BufferTooSmall`.
//!
//! Name: provisional (`root_register_regions` for the module, `of_node`, `of_compatible` and
//! `of_named` for its lookups, `MAXIMUM_REGISTER_REGIONS` for the bound). Considered:
//! `translated_registers`, which says how and not where the result lives.

use device_tree_blob::{BusRegion, DeviceTreeBlob, Error, Node, Region};

/// The most `reg` entries one lookup reads. The widest node any caller here reads, a JH7110
/// clock-and-reset window, has fewer.
///
/// Name: provisional, see the module.
pub const MAXIMUM_REGISTER_REGIONS: usize = 8;

/// **`node`'s `reg`, translated to the root's address space**, written into `out`. The count read;
/// zero for a node with no `reg`, and for the root.
///
/// # Errors
///
/// What `Node::register_regions` and `Node::translate_to_root` refuse, among them
/// `ErrorKind::Untranslatable` for a node behind a bus with no `ranges`, or a register no window
/// holds.
///
/// Name: provisional, see the module.
pub fn of_node(node: &Node<'_>, out: &mut [Region]) -> Result<usize, Error> {
    let mut bus = [BusRegion::default(); MAXIMUM_REGISTER_REGIONS];
    let room = out.len().min(MAXIMUM_REGISTER_REGIONS);
    let found = node.register_regions(&mut bus[..room])?;
    for (slot, region) in out.iter_mut().zip(&bus[..found]) {
        *slot = node.translate_to_root(*region)?;
    }
    Ok(found)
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
