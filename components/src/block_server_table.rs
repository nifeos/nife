//! **The virtio block server's partition table reads**: the private `.bss` buffer the table is read
//! into through page 0, the bring-up signature read that answers whether the disk has a partition
//! table, and the lazy, cached lookup of the Moho data partition a marked request is bounded by.
//!
//! Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.

use driver_process_contract::block::DATA_PARTITION_BADGE;
use moho_abi::block;
use moho_abi::service_error::Code;
use partition_window::{TABLE_BLOCKS, Window};

use crate::block_driver_roles::{
    BLOCK_REQUEST_READ, DATA_BUFFER_BYTES, DATA_OFFSET_BYTES, SECTOR_BYTES,
    complete_block_server_request, direct_memory_access_read, submit_block_request,
};
use crate::block_server_window::{
    data_partition_window, disk_has_partition_table, window_for_badge,
};

/// The partition table buffer, in `.bss`.
static mut TABLE: [u8; TABLE_BLOCKS * block::BLOCK_BYTES] = [0; TABLE_BLOCKS * block::BLOCK_BYTES];

/// The partition table buffer.
///
/// # Safety
/// This program has one thread and cannot be given a second, so there is no second reference.
/// Taking the raw pointer first is what `static_mut_refs` asks for.
fn table() -> &'static mut [u8] {
    let p = &raw mut TABLE;
    // SAFETY: see above.
    unsafe { &mut *p }
}

/// How many 512-byte sectors hold the table's [`TABLE_BLOCKS`] filesystem blocks.
const TABLE_SECTORS: usize = TABLE_BLOCKS * block::BLOCK_BYTES / SECTOR_BYTES as usize;

/// Read one 512-byte sector into the page-0 data buffer, through the same block request the server
/// uses for its clients. `true` if the device reported success.
fn read_table_sector(direct_memory_access_physical_address: u64, sector: u64) -> bool {
    let used_before = submit_block_request(
        direct_memory_access_physical_address,
        BLOCK_REQUEST_READ,
        sector,
        Some((DATA_OFFSET_BYTES, DATA_BUFFER_BYTES as u32)),
    )
    .expect("the kernel refused a block-server table read, a server bug");
    complete_block_server_request(used_before)
}

/// Copy `dst.len()` bytes from `offset` in the page-0 DMA buffer. The accessor asserts the access
/// stays inside page 0, which is where the table reads land.
fn copy_from_direct_memory_access(offset: u64, dst: &mut [u8]) {
    for (i, byte) in dst.iter_mut().enumerate() {
        *byte = direct_memory_access_read::<u8>(offset + i as u64);
    }
}

/// **The window of the Moho data partition**, read into the private table buffer the first time a
/// client asks and kept once found. A refusal is never kept, so the next request reads the table
/// again. `None` when a read fails or the table has no unique data partition.
fn data_partition(
    direct_memory_access_physical_address: u64,
    capacity_sectors: u64,
    logical_block_size: usize,
    cached: &mut Option<Window>,
) -> Option<Window> {
    if let Some(window) = *cached {
        return Some(window);
    }
    for sector in 0..TABLE_SECTORS {
        if !read_table_sector(direct_memory_access_physical_address, sector as u64) {
            return None;
        }
        let start = sector * SECTOR_BYTES as usize;
        copy_from_direct_memory_access(
            DATA_OFFSET_BYTES,
            &mut table()[start..start + SECTOR_BYTES as usize],
        );
    }
    let whole = Window {
        first: 0,
        sectors: capacity_sectors,
        writable: true,
    };
    let window = data_partition_window(
        &table()[..TABLE_BLOCKS * block::BLOCK_BYTES],
        logical_block_size,
        capacity_sectors.saturating_mul(SECTOR_BYTES),
        whole,
    )?;
    *cached = Some(window);
    Some(window)
}

/// **The window a request's badge selects** for the virtio block server: the whole disk for badge
/// 0, the cached Moho data partition for `DATA_PARTITION_BADGE` (read on first ask, refused
/// `BadState` when the disk has no unique data partition), and `InvalidInput` for any other badge.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub(crate) fn request_window(
    badge: u64,
    direct_memory_access_physical_address: u64,
    capacity_sectors: u64,
    logical_block_size: usize,
    cached: &mut Option<Window>,
) -> Result<Window, Code> {
    let data = if badge == DATA_PARTITION_BADGE {
        data_partition(
            direct_memory_access_physical_address,
            capacity_sectors,
            logical_block_size,
            cached,
        )
    } else {
        None
    };
    let whole = Window {
        first: 0,
        sectors: capacity_sectors,
        writable: true,
    };
    window_for_badge(badge, whole, data)
}

/// **Whether the disk has a partition table**, read from the first sectors at bring-up so the ready
/// word can say so. A failed read reports one, never a raw disk, so the marked endpoint refuses it
/// until a lookup succeeds rather than serving the whole disk.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub(crate) fn bring_up_has_partition_table(
    direct_memory_access_physical_address: u64,
    capacity_sectors: u64,
    logical_block_size: usize,
) -> bool {
    const SIGNATURE_BYTES: usize = block::BLOCK_BYTES + 8;
    let signature_sectors =
        (SIGNATURE_BYTES.div_ceil(SECTOR_BYTES as usize) as u64).min(capacity_sectors);
    let signature_len = signature_sectors as usize * SECTOR_BYTES as usize;
    table()[..signature_len].fill(0);
    let mut all_reads_succeeded = true;
    let mut read_bytes = 0;
    for sector in 0..signature_sectors {
        if !read_table_sector(direct_memory_access_physical_address, sector) {
            all_reads_succeeded = false;
            break;
        }
        let start = sector as usize * SECTOR_BYTES as usize;
        copy_from_direct_memory_access(
            DATA_OFFSET_BYTES,
            &mut table()[start..start + SECTOR_BYTES as usize],
        );
        read_bytes = start + SECTOR_BYTES as usize;
    }
    disk_has_partition_table(
        all_reads_succeeded,
        &table()[..read_bytes],
        logical_block_size,
    )
}
