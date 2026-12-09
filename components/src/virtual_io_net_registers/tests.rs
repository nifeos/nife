//! Host tests of the net server's virtio handshake and register map against the virtio 1.2 tables
//! in `crate::virtual_io_specification`, through the recording device that logs each access.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.

extern crate std;

use super::*;
use crate::virtual_io_specification::{
    Access, RecordingDevice, check_initialization, feature, mmio, net, split_virtqueue, status,
};

/// Every register offset, status bit and feature bit this transport names is the specification's
/// (virtio 1.2 sections 4.2.2, 2.1 and 6).
#[test]
fn the_register_map_is_the_one_in_the_specification() {
    assert_eq!(MAGIC_VALUE_REGISTER, mmio::MAGIC_VALUE);
    assert_eq!(DEVICE_FEATURES_REGISTER, mmio::DEVICE_FEATURES);
    assert_eq!(DEVICE_FEATURES_SELECT_REGISTER, mmio::DEVICE_FEATURES_SEL);
    assert_eq!(DRIVER_FEATURES_REGISTER, mmio::DRIVER_FEATURES);
    assert_eq!(DRIVER_FEATURES_SELECT_REGISTER, mmio::DRIVER_FEATURES_SEL);
    assert_eq!(INTERRUPT_STATUS_REGISTER, mmio::INTERRUPT_STATUS);
    assert_eq!(INTERRUPT_ACKNOWLEDGE_REGISTER, mmio::INTERRUPT_ACK);
    assert_eq!(STATUS_REGISTER, mmio::STATUS);
    assert_eq!(DEVICE_STATUS_ACKNOWLEDGE, status::ACKNOWLEDGE);
    assert_eq!(DEVICE_STATUS_DRIVER, status::DRIVER);
    assert_eq!(DEVICE_STATUS_DRIVER_OK, status::DRIVER_OK);
    assert_eq!(DEVICE_STATUS_FEATURES_OK, status::FEATURES_OK);
    assert_eq!(feature::word(feature::VERSION_1_BIT), 1);
    assert_eq!(
        FEATURE_VERSION_1_HIGH_WORD,
        feature::mask(feature::VERSION_1_BIT)
    );
    assert_eq!(feature::word(feature::ACCESS_PLATFORM_BIT), 1);
    assert_eq!(
        FEATURE_ACCESS_PLATFORM_HIGH_WORD,
        feature::mask(feature::ACCESS_PLATFORM_BIT)
    );
}

/// The queue numbers (section 5.1.2), the header length (section 5.1.6) and the descriptor flag
/// (section 2.7.5).
#[test]
fn the_net_values_are_the_ones_in_the_specification() {
    assert_eq!(RECEIVE_QUEUE_NUMBER, net::RECEIVE_QUEUE);
    assert_eq!(TRANSMIT_QUEUE_NUMBER, net::TRANSMIT_QUEUE);
    assert_eq!(NET_HEADER_BYTES, net::HEADER_BYTES);
    assert_eq!(
        DESCRIPTOR_FLAG_DEVICE_WRITES,
        split_virtqueue::DESCRIPTOR_FLAG_WRITE
    );
}

/// The ring offsets restate `moho_abi::virtual_io`'s layout; this holds each queue's three parts
/// aligned (section 2.7), inside one ring block, and the two blocks apart.
#[test]
fn the_ring_offsets_are_aligned_and_inside_their_blocks() {
    for (block, descriptor_table, available, used) in [
        (
            RECEIVE_QUEUE_NUMBER,
            RECEIVE_DESCRIPTOR_TABLE_OFFSET_BYTES,
            RECEIVE_AVAILABLE_RING_OFFSET_BYTES,
            RECEIVE_USED_RING_OFFSET_BYTES,
        ),
        (
            TRANSMIT_QUEUE_NUMBER,
            TRANSMIT_DESCRIPTOR_TABLE_OFFSET_BYTES,
            TRANSMIT_AVAILABLE_RING_OFFSET_BYTES,
            TRANSMIT_USED_RING_OFFSET_BYTES,
        ),
    ] {
        let start = block * RING_BLOCK_BYTES;
        assert_eq!(
            descriptor_table % split_virtqueue::DESCRIPTOR_TABLE_ALIGNMENT,
            0
        );
        assert_eq!(available % split_virtqueue::AVAILABLE_RING_ALIGNMENT, 0);
        assert_eq!(used % split_virtqueue::USED_RING_ALIGNMENT, 0);
        assert_eq!(descriptor_table, start + DESCRIPTOR_TABLE_OFFSET_BYTES);
        assert_eq!(available, start + AVAILABLE_RING_OFFSET_BYTES);
        assert_eq!(used, start + USED_RING_OFFSET_BYTES);
        let n = u64::from(QUEUE_ENTRIES);
        assert!(descriptor_table + split_virtqueue::descriptor_table_size_bytes(n) <= available);
        assert!(available + split_virtqueue::available_ring_size_bytes(n) <= used);
        assert!(used + split_virtqueue::used_ring_size_bytes(n) <= start + RING_BLOCK_BYTES);
    }
}

/// The handshake, access by access: the reset is read back before the first bit is set (section
/// 3.1.1 step 1 with section 2.4.2).
#[test]
fn the_handshake_makes_the_accesses_the_specification_orders() {
    let mut device =
        RecordingDevice::new((1 << feature::VERSION_1_BIT) | (1 << feature::ACCESS_PLATFORM_BIT));
    bring_up_device(&mut device);

    let (a, d, f, k) = (
        status::ACKNOWLEDGE,
        status::DRIVER,
        status::FEATURES_OK,
        status::DRIVER_OK,
    );
    assert_eq!(
        device.log,
        [
            Access::Read(mmio::MAGIC_VALUE),
            Access::Write(mmio::STATUS, 0),
            Access::Read(mmio::STATUS),
            Access::Write(mmio::STATUS, a),
            Access::Write(mmio::STATUS, a | d),
            Access::Write(mmio::DRIVER_FEATURES_SEL, 0),
            Access::Write(mmio::DRIVER_FEATURES, 0),
            Access::Write(mmio::DEVICE_FEATURES_SEL, 1),
            Access::Read(mmio::DEVICE_FEATURES),
            Access::Write(mmio::DRIVER_FEATURES_SEL, 1),
            Access::Write(
                mmio::DRIVER_FEATURES,
                feature::mask(feature::VERSION_1_BIT) | feature::mask(feature::ACCESS_PLATFORM_BIT)
            ),
            Access::Write(mmio::STATUS, a | d | f),
            Access::Read(mmio::STATUS),
            Access::SetupQueue {
                entries: u64::from(QUEUE_ENTRIES),
                queue: net::RECEIVE_QUEUE
            },
            Access::SetupQueue {
                entries: u64::from(QUEUE_ENTRIES),
                queue: net::TRANSMIT_QUEUE
            },
            Access::Write(mmio::STATUS, a | d | f | k),
        ]
    );
}

/// A device that does not offer `ACCESS_PLATFORM` is not answered with it (section 3.1.1 step 4: only
/// features the device offered).
#[test]
fn the_handshake_accepts_only_what_the_device_offered() {
    let mut device = RecordingDevice::new(1 << feature::VERSION_1_BIT);
    bring_up_device(&mut device);
    assert_eq!(device.accepted_features, 1 << feature::VERSION_1_BIT);
}

/// The handshake meets the specification's reset rule (section 2.4.2: consider a reset complete
/// when `Status` reads 0) and the rest of section 3.1.1's sequence.
#[test]
fn the_handshake_waits_for_the_reset_to_complete() {
    let mut device = RecordingDevice::new(1 << feature::VERSION_1_BIT);
    bring_up_device(&mut device);
    check_initialization(&device, &[net::RECEIVE_QUEUE, net::TRANSMIT_QUEUE]);
}

/// A reset the device takes time over is waited out: the next write comes only after `Status` reads
/// 0 (section 2.4.2), however many reads that takes.
#[test]
fn the_handshake_waits_out_a_slow_reset() {
    let mut device = RecordingDevice::new(1 << feature::VERSION_1_BIT);
    device.reset_delay_reads = 3;
    bring_up_device(&mut device);
    let reads_before_acknowledge = device
        .log
        .iter()
        .skip_while(|access| **access != Access::Write(mmio::STATUS, 0))
        .take_while(|access| **access != Access::Write(mmio::STATUS, status::ACKNOWLEDGE))
        .filter(|access| **access == Access::Read(mmio::STATUS))
        .count();
    assert_eq!(reads_before_acknowledge, 4);
    check_initialization(&device, &[net::RECEIVE_QUEUE, net::TRANSMIT_QUEUE]);
}

/// A reset is complete when `Status` reads back as 0, and not when the write returns. A device that
/// takes a few reads to answer is waited for, one that answers at once is not read more than once,
/// and one that never answers is given up on after the bound rather than waited for forever.
#[test]
fn a_reset_waits_for_status_to_read_back_as_zero() {
    use core::cell::Cell;

    // Answers 0 only on the fourth read.
    let reads = Cell::new(0u32);
    let written = Cell::new(None);
    let slow = reset_until_zero(
        |value| written.set(Some(value)),
        || {
            reads.set(reads.get() + 1);
            if reads.get() >= 4 { 0 } else { 0x3 }
        },
    );
    assert!(slow);
    assert_eq!(written.get(), Some(0), "the reset is a write of 0");
    assert_eq!(reads.get(), 4, "it stops at the first 0 it reads");

    // Already 0: one read.
    let reads = Cell::new(0u32);
    assert!(reset_until_zero(
        |_| {},
        || {
            reads.set(reads.get() + 1);
            0
        }
    ));
    assert_eq!(reads.get(), 1);

    // Never 0: the bound, and a false answer.
    let reads = Cell::new(0u32);
    assert!(!reset_until_zero(
        |_| {},
        || {
            reads.set(reads.get() + 1);
            0x3
        }
    ));
    assert_eq!(reads.get(), RESET_POLLS);
}
