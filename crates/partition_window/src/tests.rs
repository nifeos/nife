//! Host tests for the block range check and the data partition lookup.
//!
//! Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.

use super::*;

#[test]
fn a_blk_block_is_eight_sectors() {
    assert_eq!(SECTORS_PER_BLOCK, 8);
    let w = Window {
        first: 0,
        sectors: 16,
        writable: true,
    };
    assert_eq!(w.blocks(), 2);
    assert_eq!(w.translate(0, 0), None);
    assert_eq!(w.translate(u64::MAX, 2), None);
}
