//! Host tests for the block servers' shared window policy.
//!
//! Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.

use globally_unique_id_partition_table::uuid::Uuid;
use globally_unique_id_partition_table::{Entry, PartitionTable};
use moho_abi::block;
use moho_abi::partition_type::{MOHO_BOOT, MOHO_DATA};
use partition_window::{TABLE_BLOCKS, Window};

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

fn data_partition() -> Entry {
    entry(MOHO_DATA, 0x11, 2048, 4095)
}

fn bound() -> Window {
    Window {
        first: 0,
        sectors: DISK_BYTES / 512,
        writable: true,
    }
}

fn the_data_partition_window() -> Window {
    Window {
        first: 2048,
        sectors: 2048,
        writable: true,
    }
}

#[test]
fn badge_zero_selects_the_bound_and_the_data_badge_selects_the_partition_or_refuses() {
    let bound = bound();
    let data = the_data_partition_window();
    assert_eq!(window_for_badge(0, bound, None), Ok(bound));
    assert_eq!(window_for_badge(0, bound, Some(data)), Ok(bound));
    assert_eq!(
        window_for_badge(DATA_PARTITION_BADGE, bound, Some(data)),
        Ok(data)
    );
    assert_eq!(
        window_for_badge(DATA_PARTITION_BADGE, bound, None),
        Err(Code::BadState)
    );
}

#[test]
fn any_other_nonzero_badge_is_refused_as_invalid_input() {
    let bound = bound();
    let data = the_data_partition_window();
    for badge in [1, 2, u64::MAX] {
        assert_eq!(
            window_for_badge(badge, bound, Some(data)),
            Err(Code::InvalidInput),
            "badge {badge}"
        );
    }
}

#[test]
fn window_within_accepts_contained_windows_and_copies_the_bounds_write_flag() {
    for writable in [false, true] {
        let bound = Window {
            first: 100,
            sectors: 200,
            writable,
        };
        let inside = Window {
            first: 150,
            sectors: 100,
            writable: !writable,
        };
        assert_eq!(
            window_within(bound, inside),
            Some(Window {
                first: 150,
                sectors: 100,
                writable,
            })
        );
    }
}

#[test]
fn window_within_refuses_a_window_before_or_past_the_bound_or_with_an_overflowing_end() {
    let bound = Window {
        first: 100,
        sectors: 200,
        writable: true,
    };
    let cases = [
        Window {
            first: 99,
            sectors: 100,
            writable: true,
        },
        Window {
            first: 250,
            sectors: 51,
            writable: true,
        },
        Window {
            first: 0,
            sectors: u64::MAX,
            writable: true,
        },
    ];
    for window in cases {
        assert_eq!(window_within(bound, window), None, "window {window:?}");
    }
}

#[test]
fn data_partition_window_finds_one_data_partition_at_either_block_size() {
    let bytes = table(
        LOGICAL_BLOCK_BYTES,
        DISK_BYTES,
        &[entry(MOHO_BOOT, 0x10, 4096, 8191), data_partition()],
    );
    assert_eq!(
        data_partition_window(&bytes, LOGICAL_BLOCK_BYTES, DISK_BYTES, bound()),
        Some(the_data_partition_window())
    );

    let bytes = table(4096, DISK_BYTES, &[entry(MOHO_DATA, 0x11, 256, 511)]);
    assert_eq!(
        data_partition_window(&bytes, 4096, DISK_BYTES, bound()),
        Some(the_data_partition_window())
    );
}

#[test]
fn data_partition_window_refuses_a_disk_without_one_unique_data_partition() {
    let empty = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[]);
    assert_eq!(
        data_partition_window(&empty, LOGICAL_BLOCK_BYTES, DISK_BYTES, bound()),
        None
    );
    let boot_only = table(
        LOGICAL_BLOCK_BYTES,
        DISK_BYTES,
        &[entry(MOHO_BOOT, 0x10, 4096, 8191)],
    );
    assert_eq!(
        data_partition_window(&boot_only, LOGICAL_BLOCK_BYTES, DISK_BYTES, bound()),
        None
    );
    let two = table(
        LOGICAL_BLOCK_BYTES,
        DISK_BYTES,
        &[data_partition(), entry(MOHO_DATA, 0x12, 8192, 10239)],
    );
    assert_eq!(
        data_partition_window(&two, LOGICAL_BLOCK_BYTES, DISK_BYTES, bound()),
        None
    );
}

#[test]
fn data_partition_window_refuses_a_partition_past_the_device_or_outside_the_bound() {
    let bytes = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[data_partition()]);
    assert_eq!(
        data_partition_window(&bytes, LOGICAL_BLOCK_BYTES, 4096 * 512 - 1, bound()),
        None
    );
    let narrower = Window {
        first: 0,
        sectors: 2048,
        writable: true,
    };
    assert_eq!(
        data_partition_window(&bytes, LOGICAL_BLOCK_BYTES, DISK_BYTES, narrower),
        None
    );
}

#[test]
fn a_read_only_bound_yields_a_read_only_data_window() {
    let bytes = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[data_partition()]);
    let read_only = Window {
        writable: false,
        ..bound()
    };
    assert_eq!(
        data_partition_window(&bytes, LOGICAL_BLOCK_BYTES, DISK_BYTES, read_only),
        Some(Window {
            writable: false,
            ..the_data_partition_window()
        })
    );
}

#[test]
fn the_data_partition_window_translates_its_own_blocks_and_refuses_past_them() {
    let bytes = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[data_partition()]);
    let window = data_partition_window(&bytes, LOGICAL_BLOCK_BYTES, DISK_BYTES, bound())
        .expect("one data partition");
    assert_eq!(window.translate(0, 1), Some(2048));
    assert_eq!(window.translate(255, 1), Some(4088));
    assert_eq!(window.translate(256, 1), None);
    assert_eq!(window.translate(255, 2), None);
}

#[test]
fn window_size_bytes_i64_answers_sectors_times_512_capped_at_i64_max() {
    let window = |sectors| Window {
        first: 0,
        sectors,
        writable: true,
    };
    assert_eq!(window_size_bytes_i64(window(0)), 0);
    assert_eq!(window_size_bytes_i64(window(8)), 4096);
    assert_eq!(window_size_bytes_i64(window(u64::MAX / 512)), i64::MAX);
    assert_eq!(window_size_bytes_i64(window(u64::MAX)), i64::MAX);
}

#[test]
fn a_failed_read_or_a_staged_signature_says_the_disk_has_a_partition_table() {
    assert!(disk_has_partition_table(false, &[], 512));
    assert!(disk_has_partition_table(false, &[0; 4096], 512));
    assert!(!disk_has_partition_table(true, &[0; 4096], 512));
    let bytes = table(LOGICAL_BLOCK_BYTES, DISK_BYTES, &[data_partition()]);
    assert!(disk_has_partition_table(true, &bytes, LOGICAL_BLOCK_BYTES));
}
