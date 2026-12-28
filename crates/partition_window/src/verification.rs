//! The block server's window, proved.
//!
//! Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone-cuts, when the device-tree
//! walk and the process layout left the driver crates.

use crate::{SECTORS_PER_BLOCK, Window};

/// No block request the server translates reaches a sector outside its window.
///
/// Falsification: replayable `falsifications/verification.a_served_block_never_leaves_its_window.patch`
#[kani::proof]
fn a_served_block_never_leaves_its_window() {
    let w = Window {
        first: kani::any(),
        sectors: kani::any(),
        writable: kani::any(),
    };
    kani::assume(w.first.checked_add(w.sectors).is_some());
    let block: u64 = kani::any();
    let count: u64 = kani::any();
    if let Some(logical_block_address) = w.translate(block, count) {
        assert!(logical_block_address >= w.first);
        let span = count * SECTORS_PER_BLOCK;
        assert!(logical_block_address + span <= w.first + w.sectors);
    }
}

/// A block of the data partition stays in it and on the device: a window the lookup makes ends on
/// the device, and a block translated inside it stays inside the window.
///
/// Falsification: replayable `falsifications/verification.a_block_of_the_data_partition_stays_in_it_and_on_the_device.patch`
#[cfg(feature = "lookup")]
#[kani::proof]
fn a_block_of_the_data_partition_stays_in_it_and_on_the_device() {
    let first: u64 = kani::any();
    let blocks: u64 = kani::any();
    let device_sectors: u64 = kani::any();
    let shift: u32 = kani::any();
    kani::assume(shift <= 3); // logical blocks of 512 to 4096 bytes
    let per = 1u64 << shift;
    let Ok(w) = super::lookup::window(first, blocks, per, device_sectors) else {
        return;
    };
    assert!(w.first == first * per && w.sectors == blocks * per);
    assert!(w.first + w.sectors <= device_sectors);
    let block: u64 = kani::any();
    let count: u64 = kani::any();
    let answer = w.translate_to_block(block, count);
    let inside = count != 0
        && block
            .checked_add(count)
            .is_some_and(|end| end <= w.blocks());
    assert!(answer.is_some() == inside);
    if let Some(at) = answer {
        assert!(at * SECTORS_PER_BLOCK == w.first + block * SECTORS_PER_BLOCK);
        assert!((at + count) * SECTORS_PER_BLOCK <= w.first + w.sectors);
    }
}
