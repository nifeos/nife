//! Host tests for the block range check and the data partition lookup.
//!
//! Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.

use globally_unique_id_partition_table::uuid::Uuid;
use globally_unique_id_partition_table::{Entry, PartitionTable};
use moho_abi::partition_type::{MOHO_BOOT, MOHO_DATA};

use super::*;

const DISK_BYTES: u64 = 64 * 1024 * 1024;
const LOGICAL_BLOCK_BYTES: usize = 512;

fn entry(kind: u128, unique: u128, first: u64, last: u64) -> Entry {
    Entry::new(Uuid::from_u128(kind), Uuid::from_u128(unique), first, last)
}

/// A device's first `TABLE_BLOCKS` filesystem blocks holding the primary table `entries` make at
/// logical block size `block_size`, for a device of `device_bytes`.
fn table(
    block_size: usize,
    device_bytes: u64,
    entries: &[Entry],
) -> [u8; TABLE_BLOCKS * block::BLOCK_BYTES] {
    let disk_blocks = device_bytes / block_size as u64;
    let mut array = [0u8; 512];
    let built = PartitionTable::create(
        Uuid::from_u128(0x1111_2222_3333_4444),
        block_size,
        disk_blocks,
        entries,
        &mut array,
    )
    .expect("fixture table");
    let mut bytes = [0u8; TABLE_BLOCKS * block::BLOCK_BYTES];
    built
        .write_primary_header(&mut bytes[block_size..2 * block_size])
        .expect("header fits");
    let array_bytes = built.entry_array();
    bytes[2 * block_size..2 * block_size + array_bytes.len()].copy_from_slice(array_bytes);
    bytes
}

fn boot_slot() -> Entry {
    entry(MOHO_BOOT, 0x10, 4096, 8191)
}

fn data_partition() -> Entry {
    entry(MOHO_DATA, 0x11, 2048, 4095)
}

fn the_data_partition_window() -> Window {
    Window {
        first: 2048,
        sectors: 2048,
        writable: true,
    }
}

#[test]
fn a_block_is_eight_sectors() {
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

#[test]
fn the_table_of_a_sixty_four_mebibyte_device_yields_its_data_partition() {
    let bytes = table(
        LOGICAL_BLOCK_BYTES,
        DISK_BYTES,
        &[boot_slot(), data_partition()],
    );
    assert_eq!(
        find_data_partition(&bytes, LOGICAL_BLOCK_BYTES, DISK_BYTES),
        Ok(the_data_partition_window())
    );
    assert_eq!(
        find_data_partition(&bytes, 4096, DISK_BYTES),
        Err(LookupError::UnreadableTable)
    );
    assert_eq!(
        find_data_partition(&bytes, LOGICAL_BLOCK_BYTES, 4096 * 512),
        Ok(the_data_partition_window())
    );
    assert_eq!(
        find_data_partition(&bytes, LOGICAL_BLOCK_BYTES, 4096 * 512 - 1),
        Err(LookupError::PastDeviceEnd)
    );
    // Four entries end at byte 1536, so the first filesystem block holds the header and all of them.
    assert_eq!(
        find_data_partition(&bytes[..4096], LOGICAL_BLOCK_BYTES, DISK_BYTES),
        Ok(the_data_partition_window())
    );
}

#[test]
fn a_table_with_4096_byte_logical_blocks_yields_the_same_window() {
    let bytes = table(4096, DISK_BYTES, &[entry(MOHO_DATA, 0x11, 256, 511)]);
    assert_eq!(
        find_data_partition(&bytes, 4096, DISK_BYTES),
        Ok(the_data_partition_window())
    );
}

#[test]
fn a_table_without_one_data_partition_is_refused() {
    let empty = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[]);
    assert_eq!(
        find_data_partition(&empty, LOGICAL_BLOCK_BYTES, DISK_BYTES),
        Err(LookupError::NoDataPartition)
    );

    let bytes = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[boot_slot()]);
    assert_eq!(
        find_data_partition(&bytes, LOGICAL_BLOCK_BYTES, DISK_BYTES),
        Err(LookupError::NoDataPartition)
    );

    let two = table(
        LOGICAL_BLOCK_BYTES,
        DISK_BYTES,
        &[data_partition(), entry(MOHO_DATA, 0x12, 8192, 10239)],
    );
    assert_eq!(
        find_data_partition(&two, LOGICAL_BLOCK_BYTES, DISK_BYTES),
        Err(LookupError::SeveralDataPartitions)
    );
}

#[test]
fn a_data_partition_off_a_block_boundary_is_refused() {
    for (first, last) in [(2049, 4096), (2048, 4094)] {
        let bytes = table(
            LOGICAL_BLOCK_BYTES,
            DISK_BYTES,
            &[entry(MOHO_DATA, 0x11, first, last)],
        );
        assert_eq!(
            find_data_partition(&bytes, LOGICAL_BLOCK_BYTES, DISK_BYTES),
            Err(LookupError::PartialBlock),
            "partition {first}..={last}"
        );
    }
}

#[test]
fn an_unreadable_table_is_refused() {
    let zeros = [0u8; TABLE_BLOCKS * block::BLOCK_BYTES];
    assert_eq!(
        find_data_partition(&zeros, LOGICAL_BLOCK_BYTES, DISK_BYTES),
        Err(LookupError::UnreadableTable)
    );
    assert_eq!(
        find_data_partition(&[], LOGICAL_BLOCK_BYTES, DISK_BYTES),
        Err(LookupError::UnreadableTable)
    );
    let mut bytes = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[data_partition()]);
    bytes[2 * LOGICAL_BLOCK_BYTES] ^= 1;
    assert_eq!(
        find_data_partition(&bytes, LOGICAL_BLOCK_BYTES, DISK_BYTES),
        Err(LookupError::UnreadableTable)
    );
}

#[test]
fn a_table_asked_for_with_a_bad_logical_block_size_is_refused() {
    let bytes = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[data_partition()]);
    for block_size in [0, 513] {
        assert_eq!(
            find_data_partition(&bytes, block_size, DISK_BYTES),
            Err(LookupError::UnreadableTable),
            "logical block size {block_size}"
        );
    }
}

#[test]
fn a_disk_with_no_signature_has_no_partition_table() {
    assert!(!has_partition_table(&[], LOGICAL_BLOCK_BYTES));
    assert!(!has_partition_table(
        &[0u8; TABLE_BLOCKS * block::BLOCK_BYTES],
        LOGICAL_BLOCK_BYTES
    ));
}

#[test]
fn a_boot_record_signature_is_a_partition_table_at_either_block_size() {
    let mut bytes = [0u8; TABLE_BLOCKS * block::BLOCK_BYTES];
    bytes[510..512].copy_from_slice(&[0x55, 0xaa]);
    assert!(has_partition_table(&bytes, 512));
    assert!(has_partition_table(&bytes, 4096));
}

#[test]
fn a_table_header_signature_is_a_partition_table_only_at_its_own_block_size() {
    let mut at_512 = [0u8; TABLE_BLOCKS * block::BLOCK_BYTES];
    at_512[512..520].copy_from_slice(b"EFI PART");
    assert!(has_partition_table(&at_512, 512));
    assert!(!has_partition_table(&at_512, 4096));

    let mut at_4096 = [0u8; TABLE_BLOCKS * block::BLOCK_BYTES];
    at_4096[4096..4104].copy_from_slice(b"EFI PART");
    assert!(has_partition_table(&at_4096, 4096));
    assert!(!has_partition_table(&at_4096, 512));
}

#[test]
fn an_invalid_block_size_still_checks_only_the_boot_record_signature() {
    let mut with_boot_record = [0u8; TABLE_BLOCKS * block::BLOCK_BYTES];
    with_boot_record[510..512].copy_from_slice(&[0x55, 0xaa]);
    let mut with_header = [0u8; TABLE_BLOCKS * block::BLOCK_BYTES];
    with_header[512..520].copy_from_slice(b"EFI PART");
    for block_size in [0, 256, 8192] {
        assert!(
            has_partition_table(&with_boot_record, block_size),
            "block size {block_size}"
        );
        assert!(
            !has_partition_table(&with_header, block_size),
            "block size {block_size}"
        );
    }
}

#[test]
fn the_staged_table_carries_its_header_signature_at_its_block_size() {
    let bytes = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[data_partition()]);
    assert!(has_partition_table(&bytes, LOGICAL_BLOCK_BYTES));
    assert!(!has_partition_table(&bytes, 4096));

    let bytes = table(4096, DISK_BYTES, &[entry(MOHO_DATA, 0x11, 256, 511)]);
    assert!(has_partition_table(&bytes, 4096));
    assert!(!has_partition_table(&bytes, LOGICAL_BLOCK_BYTES));
}

#[test]
fn the_window_arithmetic_matches_its_blocks() {
    assert_eq!(TABLE_BLOCKS, 6);
    let w = Window {
        first: 2048,
        sectors: 2048,
        writable: true,
    };
    assert_eq!(w.size_bytes(), 1 << 20);
    assert_eq!(w.translate_to_block(0, 1), Some(256));
    assert_eq!(w.translate_to_block(255, 1), Some(511));
    assert_eq!(w.translate_to_block(254, 2), Some(510));
    assert_eq!(w.translate_to_block(255, 2), None);
    let off_boundary = Window { first: 2049, ..w };
    assert_eq!(off_boundary.translate_to_block(0, 1), None);
}
