//! **The window policy the block servers share for the data partition badge**: which window a
//! request's badge selects, the containment check that keeps a partition inside the server's
//! bound, the size answer, the lookup bounded by that bound, and whether the disk's first sectors
//! say it has a partition table.
//!
//! Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.

use driver_process_contract::block::DATA_PARTITION_BADGE;
use moho_abi::service_error::Code;
use partition_window::{Window, find_data_partition, has_partition_table};

/// The window a request's badge selects: badge 0 is the server's whole bound; `DATA_PARTITION_BADGE`
/// is the data window, or `BadState` when the disk has no unique Moho data partition; any other
/// nonzero badge is `InvalidInput`. Unknown badges are never treated as the whole bound.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub fn window_for_badge(
    badge: u64,
    bound: Window,
    data_window: Option<Window>,
) -> Result<Window, Code> {
    if badge == 0 {
        Ok(bound)
    } else if badge == DATA_PARTITION_BADGE {
        data_window.ok_or(Code::BadState)
    } else {
        Err(Code::InvalidInput)
    }
}

/// `window` when every sector of it lies inside `bound`, with `bound`'s `writable` flag; `None`
/// otherwise (checked arithmetic, so a window ending past `u64::MAX` is refused).
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub fn window_within(bound: Window, window: Window) -> Option<Window> {
    let end = window.first.checked_add(window.sectors)?;
    let bound_end = bound.first.checked_add(bound.sectors)?;
    if window.first < bound.first || end > bound_end {
        return None;
    }
    Some(Window {
        first: window.first,
        sectors: window.sectors,
        writable: bound.writable,
    })
}

/// A window's size in bytes for `GET_SIZE_BYTES`: saturating at `i64::MAX`, never negative.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub fn window_size_bytes_i64(window: Window) -> i64 {
    window.size_bytes().min(i64::MAX as u64) as i64
}

/// **The window of the one Moho data partition, bounded by `bound`**, or `None` when the table
/// has no unique data partition, does not parse, runs past the device, is not whole blocks, or
/// leaves `bound`. `bound.writable` carries into the returned window.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub fn data_partition_window(
    table: &[u8],
    logical_block_size_bytes: usize,
    device_size_bytes: u64,
    bound: Window,
) -> Option<Window> {
    let found = find_data_partition(table, logical_block_size_bytes, device_size_bytes).ok()?;
    window_within(bound, found)
}

/// **Whether the disk has a partition table**, given whether every read of its first sectors
/// succeeded and the bytes read: true when any read failed, or when `has_partition_table` finds a
/// signature in the bytes. Only a disk whose first sectors were read and carry no signature has no
/// table, so a failed read makes the marked endpoint refuse `BadState` rather than serve the whole
/// disk.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub fn disk_has_partition_table(
    all_reads_succeeded: bool,
    table: &[u8],
    logical_block_size_bytes: usize,
) -> bool {
    !all_reads_succeeded || has_partition_table(table, logical_block_size_bytes)
}

#[cfg(all(test, not(target_os = "none")))]
mod tests;
