//! **Finding the one Moho data partition in a table nobody has judged.** The driver reads the
//! device's first [`TABLE_BLOCKS`] filesystem blocks into memory no client maps, and this module
//! parses them as a Globally Unique Identifier (GUID) partition table and answers the window
//! of the Moho data partition.
//! Every refusal means "serve nothing", never "serve the whole disk".
//!
//! Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.

use globally_unique_id_partition_table::{
    ENTRY_ARRAY_BYTES, Header, MAXIMUM_BLOCK_BYTES, PRIMARY_HEADER_LOGICAL_BLOCK_ADDRESS,
    PartitionTable, is_block_size_ok,
};
use moho_abi::block;
use moho_abi::partition_type::MOHO_DATA;

use crate::{SECTOR_BYTES, SECTORS_PER_BLOCK, Window};

/// **How many filesystem blocks of the device hold the primary table**: the master boot record and
/// primary header at either logical block size, then the 16 KiB entry array. Six filesystem blocks.
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
pub const TABLE_BLOCKS: usize =
    (MAXIMUM_BLOCK_BYTES + MAXIMUM_BLOCK_BYTES + ENTRY_ARRAY_BYTES).div_ceil(block::BLOCK_BYTES);

/// **Why a table yields no window**: every answer other than a window is a refusal, and the driver
/// serves nothing for it.
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LookupError {
    /// The bytes are no table: a bad logical block size, a header or entry array that does not
    /// parse, or a partition whose block count is malformed.
    UnreadableTable,
    /// The table is readable and holds no partition of type `MOHO_DATA`.
    NoDataPartition,
    /// The table is readable and holds more than one partition of type `MOHO_DATA`.
    SeveralDataPartitions,
    /// The data partition starts or ends off a filesystem block boundary.
    PartialBlock,
    /// The data partition runs past the end of the device the caller reported.
    PastDeviceEnd,
}

/// **The window of the table's one Moho data partition**, or why it has none.
///
/// `table` is the device's first [`TABLE_BLOCKS`] filesystem blocks, in memory nobody else can
/// write; every refusal means "serve nothing", never "serve the whole disk". `table` may be
/// shorter than the whole of it, as long as it holds the header block and the entry array the
/// header names. `logical_block_size_bytes` and `device_size_bytes` are the device's geometry, as
/// the driver read it.
///
/// # Errors
///
/// [`LookupError`] names the refusal; none of them is a window to serve.
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
pub fn find_data_partition(
    table: &[u8],
    logical_block_size_bytes: usize,
    device_size_bytes: u64,
) -> Result<Window, LookupError> {
    let table = read_table(table, logical_block_size_bytes).ok_or(LookupError::UnreadableTable)?;
    let mut found = None;
    for (_, partition) in table.partitions() {
        if partition.type_guid.as_u128() == MOHO_DATA && found.replace(partition).is_some() {
            return Err(LookupError::SeveralDataPartitions);
        }
    }
    let partition = found.ok_or(LookupError::NoDataPartition)?;
    let blocks = partition.blocks().ok_or(LookupError::UnreadableTable)?;
    window(
        partition.first_logical_block_address,
        blocks,
        logical_block_size_bytes as u64 / SECTOR_BYTES,
        device_size_bytes / SECTOR_BYTES,
    )
}

/// **Whether the disk's first sectors carry a partition table**: a master boot record (MBR)
/// signature (`0x55 0xAA` at bytes 510..512) or a guid partition table (GPT) header signature
/// (`EFI PART` at byte `logical_block_size_bytes`).
/// `table` is the disk's first sectors as read by the driver; a slice too short for the signature
/// it would check has no signature there. A corrupt table whose signature is present counts as a
/// table, so the marked endpoint refuses it rather than serving the whole disk.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.
pub fn has_partition_table(table: &[u8], logical_block_size_bytes: usize) -> bool {
    let has_boot_record_signature = table.get(510..512) == Some([0x55, 0xaa].as_slice());
    let has_table_header_signature = is_block_size_ok(logical_block_size_bytes)
        && table.get(logical_block_size_bytes..logical_block_size_bytes + 8)
            == Some(b"EFI PART".as_slice());
    has_boot_record_signature || has_table_header_signature
}

/// The primary table in `table`, or `None` when the size, header or array is not usable.
fn read_table(table: &[u8], logical_block_size_bytes: usize) -> Option<PartitionTable<'_>> {
    if !is_block_size_ok(logical_block_size_bytes) {
        return None;
    }
    let at = |logical_block: u64| {
        usize::try_from(logical_block)
            .ok()?
            .checked_mul(logical_block_size_bytes)
    };
    let header_at = at(PRIMARY_HEADER_LOGICAL_BLOCK_ADDRESS)?;
    let header_block = table.get(header_at..header_at.checked_add(logical_block_size_bytes)?)?;
    let header = Header::decode(header_block).ok()?;
    let entries = table.get(at(header.entry_array_logical_block_address)?..)?;
    PartitionTable::parse(header_block, entries).ok()
}

/// The window `blocks` logical blocks from `first` cover on a device of `device_sectors` sectors.
pub(crate) fn window(
    first: u64,
    blocks: u64,
    sectors_per_logical_block: u64,
    device_sectors: u64,
) -> Result<Window, LookupError> {
    let past = LookupError::PastDeviceEnd;
    let first = first.checked_mul(sectors_per_logical_block).ok_or(past)?;
    let sectors = blocks.checked_mul(sectors_per_logical_block).ok_or(past)?;
    if first.checked_add(sectors).ok_or(past)? > device_sectors {
        return Err(past);
    }
    if !first.is_multiple_of(SECTORS_PER_BLOCK) || !sectors.is_multiple_of(SECTORS_PER_BLOCK) {
        return Err(LookupError::PartialBlock);
    }
    Ok(Window {
        first,
        sectors,
        writable: true,
    })
}
