//! **What every block server's badge and readiness words agree on**: the badge on the endpoint
//! that limits a client to the Moho data partition, and how a starter reads a virtio block
//! server's readiness word to choose the file server's badge.
//!
//! Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.

use crate::virtual_io::BLOCK_READY_HAS_PARTITION_TABLE;

/// **The badge on the endpoint that means "the Moho data partition only"**. A client that calls
/// the data plane with it sees the Moho data partition as the whole device, or is refused; the
/// lookup is staged in
/// [`PRIVATE_PAGE`](crate::non_volatile_memory_express::PRIVATE_PAGE) and a request stages in
/// [`FILESYSTEM_WINDOW`](crate::non_volatile_memory_express::FILESYSTEM_WINDOW). It is no window
/// number, so a window added later cannot take its value, and it fits a tree plan's badge field
/// (`u32`).
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
pub const DATA_PARTITION_BADGE: u64 = 1 << 8;

/// **The badge a starter gives the file server's block endpoint**, from word 1 of the virtio
/// block server's readiness message: `None` refuses the file service. A raw disk (`0`) keeps the
/// unbadged endpoint; a disk with a partition table ([`BLOCK_READY_HAS_PARTITION_TABLE`]) gets
/// [`DATA_PARTITION_BADGE`], so the file server sees only the Moho data partition. Any other
/// value is not a table answer and refuses the service rather than guessing a badge.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub fn file_server_badge(ready_word_1: u64) -> Option<u64> {
    if ready_word_1 == 0 {
        Some(0)
    } else if ready_word_1 == BLOCK_READY_HAS_PARTITION_TABLE {
        Some(DATA_PARTITION_BADGE)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_answer_picks_the_data_partition_badge_and_anything_else_refuses() {
        assert_eq!(file_server_badge(0), Some(0));
        assert_eq!(
            file_server_badge(BLOCK_READY_HAS_PARTITION_TABLE),
            Some(DATA_PARTITION_BADGE)
        );
        for word in [2, u64::MAX] {
            assert_eq!(file_server_badge(word), None, "word {word}");
        }
    }
}
