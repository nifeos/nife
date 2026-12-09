//! The virtio 1.2 tables nife's drivers depend on, written out from the OASIS specification text
//! (https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html), and a recording stand-in for
//! the device that logs each access, so a host test can check the register map and the
//! initialization sequence against the specification and not against the code that is under test.
//!
//! Every value carries the section it was read from. None comes from memory or from a driver's
//! source: a constant here that disagrees with the specification is a mistake in this file, and one
//! that disagrees with the code is a finding about the code.
//!
//! The recorder follows the shape of virtio-drivers' `src/transport/fake.rs` (a transport that logs
//! each access and answers from a small model of a device), written here without the dependency
//! because nife's drivers reach the device through the kernel (`VirtualIoRegisters`) and not through
//! that crate's `Transport` trait.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.

extern crate std;

use std::vec::Vec;

/// The memory-mapped register map, virtio 1.2 section 4.2.2, Table 4.1. Every register is 32 bits
/// wide and accessed as one 32-bit word (section 4.2.2: "all register values are organized as
/// Little Endian").
// The table is the reference: a value no test of this crate reads is still the specification's.
#[allow(dead_code)]
pub(crate) mod mmio {
    /// `MagicValue`, offset 0x000, read-only.
    pub(crate) const MAGIC_VALUE: u64 = 0x000;
    /// `MagicValue` reads 0x74726976, "virt" in little-endian order (section 4.2.2, same table).
    pub(crate) const MAGIC_VALUE_CONTENT: u32 = 0x7472_6976;
    /// `Version`, offset 0x004, read-only. 0x2 is the non-legacy interface.
    pub(crate) const VERSION: u64 = 0x004;
    /// `DeviceID`, offset 0x008, read-only.
    pub(crate) const DEVICE_ID: u64 = 0x008;
    /// `DeviceFeatures`, offset 0x010, read-only, the word `DeviceFeaturesSel` selects.
    pub(crate) const DEVICE_FEATURES: u64 = 0x010;
    /// `DeviceFeaturesSel`, offset 0x014, write-only.
    pub(crate) const DEVICE_FEATURES_SEL: u64 = 0x014;
    /// `DriverFeatures`, offset 0x020, write-only, the word `DriverFeaturesSel` selects.
    pub(crate) const DRIVER_FEATURES: u64 = 0x020;
    /// `DriverFeaturesSel`, offset 0x024, write-only.
    pub(crate) const DRIVER_FEATURES_SEL: u64 = 0x024;
    /// `QueueSel`, offset 0x030, write-only.
    pub(crate) const QUEUE_SEL: u64 = 0x030;
    /// `QueueNumMax`, offset 0x034, read-only.
    pub(crate) const QUEUE_NUM_MAX: u64 = 0x034;
    /// `QueueNum`, offset 0x038, write-only.
    pub(crate) const QUEUE_NUM: u64 = 0x038;
    /// `QueueReady`, offset 0x044, read-write.
    pub(crate) const QUEUE_READY: u64 = 0x044;
    /// `QueueNotify`, offset 0x050, write-only.
    pub(crate) const QUEUE_NOTIFY: u64 = 0x050;
    /// `InterruptStatus`, offset 0x060, read-only.
    pub(crate) const INTERRUPT_STATUS: u64 = 0x060;
    /// `InterruptACK`, offset 0x064, write-only.
    pub(crate) const INTERRUPT_ACK: u64 = 0x064;
    /// `Status`, offset 0x070, read-write. Writing 0 resets the device.
    pub(crate) const STATUS: u64 = 0x070;
    /// `QueueDescLow`, offset 0x080, write-only.
    pub(crate) const QUEUE_DESC_LOW: u64 = 0x080;
    /// `QueueDescHigh`, offset 0x084, write-only.
    pub(crate) const QUEUE_DESC_HIGH: u64 = 0x084;
    /// `QueueDriverLow`, offset 0x090, write-only.
    pub(crate) const QUEUE_DRIVER_LOW: u64 = 0x090;
    /// `QueueDriverHigh`, offset 0x094, write-only.
    pub(crate) const QUEUE_DRIVER_HIGH: u64 = 0x094;
    /// `QueueDeviceLow`, offset 0x0a0, write-only.
    pub(crate) const QUEUE_DEVICE_LOW: u64 = 0x0a0;
    /// `QueueDeviceHigh`, offset 0x0a4, write-only.
    pub(crate) const QUEUE_DEVICE_HIGH: u64 = 0x0a4;
    /// `ConfigGeneration`, offset 0x0fc, read-only.
    pub(crate) const CONFIG_GENERATION: u64 = 0x0fc;
    /// `Config`, offset 0x100: the device-specific configuration space, byte-accessible.
    pub(crate) const CONFIG: u64 = 0x100;
}

/// The device status bits, virtio 1.2 section 2.1.
pub(crate) mod status {
    /// `ACKNOWLEDGE` (1): the guest OS has noticed the device.
    pub(crate) const ACKNOWLEDGE: u32 = 1;
    /// `DRIVER` (2): the guest OS knows how to drive the device.
    pub(crate) const DRIVER: u32 = 2;
    /// `DRIVER_OK` (4): the driver is set up and ready.
    pub(crate) const DRIVER_OK: u32 = 4;
    /// `FEATURES_OK` (8): the driver has acknowledged the features it understands.
    pub(crate) const FEATURES_OK: u32 = 8;
}

/// Feature bits, virtio 1.2 section 6 (reserved feature bits) and the device sections named on each.
/// A bit number is the position in the 64-bit feature set; the registers carry it as two words
/// selected by `DeviceFeaturesSel` and `DriverFeaturesSel` (section 4.2.2), so the word is `bit / 32`
/// and the mask within the word is `1 << (bit % 32)`.
pub(crate) mod feature {
    /// `VIRTIO_F_INDIRECT_DESC`, bit 28 (section 6; section 2.7.5.3 for what it enables). The
    /// specification calls it `VIRTIO_F_INDIRECT_DESC`; the drivers' documentation says
    /// `VIRTIO_RING_F_INDIRECT_DESC`, the name of virtio 1.0.
    pub(crate) const INDIRECT_DESC_BIT: u32 = 28;
    /// `VIRTIO_F_VERSION_1`, bit 32 (section 6).
    pub(crate) const VERSION_1_BIT: u32 = 32;
    /// `VIRTIO_F_ACCESS_PLATFORM`, bit 33 (section 6).
    pub(crate) const ACCESS_PLATFORM_BIT: u32 = 33;
    /// `VIRTIO_F_RING_PACKED`, bit 34 (section 6).
    #[allow(dead_code)] // The packed ring is not used by nife; the bit is the specification's.
    pub(crate) const RING_PACKED_BIT: u32 = 34;
    /// `VIRTIO_BLK_F_BLK_SIZE`, bit 6 (section 5.2.3).
    pub(crate) const BLOCK_BLK_SIZE_BIT: u32 = 6;
    /// `VIRTIO_BLK_F_FLUSH`, bit 9 (section 5.2.3).
    pub(crate) const BLOCK_FLUSH_BIT: u32 = 9;

    /// The mask of `bit` within its 32-bit feature word.
    pub(crate) const fn mask(bit: u32) -> u32 {
        1 << (bit % 32)
    }

    /// The feature word (0 or 1) that carries `bit`.
    pub(crate) const fn word(bit: u32) -> u32 {
        bit / 32
    }
}

/// The split virtqueue, virtio 1.2 section 2.7.
// The table is the reference: a value no test of this crate reads is still the specification's.
#[allow(dead_code)]
pub(crate) mod split_virtqueue {
    /// A descriptor is 16 bytes (section 2.7.5): `le64 addr; le32 len; le16 flags; le16 next`.
    pub(crate) const DESCRIPTOR_BYTES: u64 = 16;
    /// The descriptor table is aligned to 16 bytes (section 2.7, Table 2.1 "Virtqueue Part").
    pub(crate) const DESCRIPTOR_TABLE_ALIGNMENT: u64 = 16;
    /// The available ring is aligned to 2 bytes (section 2.7, Table 2.1).
    pub(crate) const AVAILABLE_RING_ALIGNMENT: u64 = 2;
    /// The used ring is aligned to 4 bytes (section 2.7, Table 2.1).
    pub(crate) const USED_RING_ALIGNMENT: u64 = 4;
    /// `VIRTQ_DESC_F_NEXT` (section 2.7.5): the buffer continues in the descriptor `next` names.
    pub(crate) const DESCRIPTOR_FLAG_NEXT: u16 = 1;
    /// `VIRTQ_DESC_F_WRITE` (section 2.7.5): the buffer is device write-only.
    pub(crate) const DESCRIPTOR_FLAG_WRITE: u16 = 2;
    /// `VIRTQ_DESC_F_INDIRECT` (section 2.7.5): the buffer holds a table of descriptors.
    pub(crate) const DESCRIPTOR_FLAG_INDIRECT: u16 = 4;
    /// The descriptor table's size for `queue_size` entries (section 2.7.5, "Queue Size").
    pub(crate) const fn descriptor_table_size_bytes(queue_size: u64) -> u64 {
        DESCRIPTOR_BYTES * queue_size
    }
    /// The available ring's size (section 2.7.6): `le16 flags; le16 idx; le16 ring[N]; le16
    /// used_event`.
    pub(crate) const fn available_ring_size_bytes(queue_size: u64) -> u64 {
        6 + 2 * queue_size
    }
    /// The used ring's size (section 2.7.8): `le16 flags; le16 idx; { le32 id; le32 len } ring[N];
    /// le16 avail_event`.
    pub(crate) const fn used_ring_size_bytes(queue_size: u64) -> u64 {
        6 + 8 * queue_size
    }
    /// Where the available ring's `idx` sits (section 2.7.6): after the 2-byte `flags`.
    pub(crate) const AVAILABLE_RING_INDEX_OFFSET: u64 = 2;
    /// Where the available ring's first `ring` entry sits (section 2.7.6).
    pub(crate) const AVAILABLE_RING_ENTRIES_OFFSET: u64 = 4;
    /// Where the used ring's `idx` sits (section 2.7.8).
    pub(crate) const USED_RING_INDEX_OFFSET: u64 = 2;
}

/// The Peripheral Component Interconnect (PCI) transport's common configuration structure, virtio
/// 1.2 section 4.1.4.3. Each value is `(offset, width in bytes)`.
pub(crate) mod common_configuration {
    /// `device_feature_select`, `le32` at 0x00.
    pub(crate) const DEVICE_FEATURE_SELECT: (u64, u64) = (0x00, 4);
    /// `device_feature`, `le32` at 0x04.
    pub(crate) const DEVICE_FEATURE: (u64, u64) = (0x04, 4);
    /// `driver_feature_select`, `le32` at 0x08.
    pub(crate) const DRIVER_FEATURE_SELECT: (u64, u64) = (0x08, 4);
    /// `driver_feature`, `le32` at 0x0c.
    pub(crate) const DRIVER_FEATURE: (u64, u64) = (0x0c, 4);
    /// `config_msix_vector`, `le16` at 0x10.
    pub(crate) const CONFIG_MSIX_VECTOR: (u64, u64) = (0x10, 2);
    /// `device_status`, `u8` at 0x14.
    pub(crate) const DEVICE_STATUS: (u64, u64) = (0x14, 1);
    /// `config_generation`, `u8` at 0x15.
    pub(crate) const CONFIG_GENERATION: (u64, u64) = (0x15, 1);
    /// `queue_select`, `le16` at 0x16.
    pub(crate) const QUEUE_SELECT: (u64, u64) = (0x16, 2);
    /// `queue_size`, `le16` at 0x18.
    pub(crate) const QUEUE_SIZE: (u64, u64) = (0x18, 2);
    /// `queue_msix_vector`, `le16` at 0x1a.
    pub(crate) const QUEUE_MSIX_VECTOR: (u64, u64) = (0x1a, 2);
    /// `queue_enable`, `le16` at 0x1c.
    pub(crate) const QUEUE_ENABLE: (u64, u64) = (0x1c, 2);
    /// `queue_notify_off`, `le16` at 0x1e.
    pub(crate) const QUEUE_NOTIFY_OFF: (u64, u64) = (0x1e, 2);
    /// `queue_desc`, `le64` at 0x20.
    pub(crate) const QUEUE_DESC: (u64, u64) = (0x20, 8);
    /// `queue_driver`, `le64` at 0x28.
    pub(crate) const QUEUE_DRIVER: (u64, u64) = (0x28, 8);
    /// `queue_device`, `le64` at 0x30.
    pub(crate) const QUEUE_DEVICE: (u64, u64) = (0x30, 8);
}

/// The block device, virtio 1.2 section 5.2.
// The table is the reference: a value no test of this crate reads is still the specification's.
#[allow(dead_code)]
pub(crate) mod block {
    /// The device ID of a block device (section 5, Table 5.1: 2).
    pub(crate) const DEVICE_ID: u32 = 2;
    /// `capacity`, `le64` at configuration offset 0, in 512-byte sectors (section 5.2.4).
    pub(crate) const CONFIGURATION_CAPACITY_OFFSET: u64 = 0;
    /// `blk_size`, `le32` at configuration offset 20 (section 5.2.4: `capacity` 0, `size_max` 8,
    /// `seg_max` 12, `geometry` 16 to 19, then `blk_size`).
    pub(crate) const CONFIGURATION_BLK_SIZE_OFFSET: u64 = 20;
    /// A request's header is 16 bytes (section 5.2.6): `le32 type; le32 reserved; le64 sector`.
    pub(crate) const REQUEST_HEADER_BYTES: u64 = 16;
    /// `VIRTIO_BLK_T_IN`, a read (section 5.2.6).
    pub(crate) const REQUEST_TYPE_IN: u32 = 0;
    /// `VIRTIO_BLK_T_OUT`, a write (section 5.2.6).
    pub(crate) const REQUEST_TYPE_OUT: u32 = 1;
    /// `VIRTIO_BLK_T_FLUSH` (section 5.2.6).
    pub(crate) const REQUEST_TYPE_FLUSH: u32 = 4;
    /// A request's trailing status is one byte (section 5.2.6).
    pub(crate) const REQUEST_STATUS_BYTES: u64 = 1;
    /// The sector size every block device addresses in (section 5.2.6: "sector", 512 bytes).
    pub(crate) const SECTOR_BYTES: u64 = 512;
    /// The first request virtqueue (section 5.2.2: `requestq1` is queue 0).
    pub(crate) const REQUEST_QUEUE: u64 = 0;
}

/// The network device, virtio 1.2 section 5.1.
// The table is the reference: a value no test of this crate reads is still the specification's.
#[allow(dead_code)]
pub(crate) mod net {
    /// The device ID of a network card (section 5, Table 5.1: 1).
    pub(crate) const DEVICE_ID: u32 = 1;
    /// `receiveq1` is queue 0 (section 5.1.2).
    pub(crate) const RECEIVE_QUEUE: u64 = 0;
    /// `transmitq1` is queue 1 (section 5.1.2).
    pub(crate) const TRANSMIT_QUEUE: u64 = 1;
    /// `struct virtio_net_hdr` is 12 bytes once `VIRTIO_F_VERSION_1` is negotiated, which makes
    /// `num_buffers` present (section 5.1.6): `u8 flags; u8 gso_type; le16 hdr_len; le16 gso_size;
    /// le16 csum_start; le16 csum_offset; le16 num_buffers`.
    pub(crate) const HEADER_BYTES: u64 = 12;
}

/// One access to the device, as the driver made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Access {
    /// A register read at `offset`.
    Read(u64),
    /// A register write of `value` at `offset`.
    Write(u64, u32),
    /// A queue setup through the kernel: `entries` entries for queue `queue`.
    SetupQueue { entries: u64, queue: u64 },
}

/// A model of a modern virtio-mmio device that logs every access. It answers the way the
/// specification says a device does: `MagicValue` reads "virt", `Status` reads back what was
/// written (clearing at once on a reset, and dropping `FEATURES_OK` when the driver accepts a
/// feature the device did not offer), and `DeviceFeatures` answers the word `DeviceFeaturesSel`
/// selects.
pub(crate) struct RecordingDevice {
    /// Every access, in order.
    pub(crate) log: Vec<Access>,
    /// The 64-bit feature set the device offers.
    pub(crate) offered_features: u64,
    /// The status the device holds.
    pub(crate) device_status: u32,
    /// The word `DeviceFeaturesSel` last selected.
    device_features_select: u32,
    /// The word `DriverFeaturesSel` last selected.
    driver_features_select: u32,
    /// What the driver wrote to `DriverFeatures`, as one 64-bit set.
    pub(crate) accepted_features: u64,
    /// Reads of `Status` that answer non-zero after a reset before one answers 0.
    pub(crate) reset_delay_reads: u32,
    /// Reset reads still owed.
    reset_reads_pending: u32,
}

impl RecordingDevice {
    /// A device offering `offered_features`.
    pub(crate) fn new(offered_features: u64) -> Self {
        Self {
            log: Vec::new(),
            offered_features,
            device_status: 0,
            device_features_select: 0,
            driver_features_select: 0,
            accepted_features: 0,
            reset_delay_reads: 0,
            reset_reads_pending: 0,
        }
    }

    /// A register read.
    pub(crate) fn read(&mut self, offset: u64) -> u32 {
        self.log.push(Access::Read(offset));
        match offset {
            mmio::MAGIC_VALUE => mmio::MAGIC_VALUE_CONTENT,
            mmio::DEVICE_FEATURES => {
                (self.offered_features >> (32 * u64::from(self.device_features_select))) as u32
            }
            mmio::STATUS => {
                if self.reset_reads_pending > 0 {
                    self.reset_reads_pending -= 1;
                    return self.device_status | status::DRIVER_OK;
                }
                self.device_status
            }
            _ => panic!("the handshake read register {offset:#x}, which no step of it reads"),
        }
    }

    /// A register write.
    pub(crate) fn write(&mut self, offset: u64, value: u32) {
        self.log.push(Access::Write(offset, value));
        match offset {
            mmio::DEVICE_FEATURES_SEL => self.device_features_select = value,
            mmio::DRIVER_FEATURES_SEL => self.driver_features_select = value,
            mmio::DRIVER_FEATURES => {
                self.accepted_features |= u64::from(value) << (32 * self.driver_features_select);
            }
            mmio::STATUS => {
                if value == 0 {
                    self.accepted_features = 0;
                    self.reset_reads_pending = self.reset_delay_reads;
                }
                self.device_status = value;
                // Section 3.1.1 step 5: a device that does not support the driver's subset leaves
                // FEATURES_OK clear.
                if value & status::FEATURES_OK != 0
                    && self.accepted_features & !self.offered_features != 0
                {
                    self.device_status &= !status::FEATURES_OK;
                }
            }
            _ => panic!("the handshake wrote register {offset:#x}, which no step of it writes"),
        }
    }

    /// A queue setup through the kernel, which succeeds.
    pub(crate) fn setup_queue(&mut self, entries: u64, queue: u64) -> i64 {
        self.log.push(Access::SetupQueue { entries, queue });
        0
    }
}

/// Check a log of a modern driver's initialization against virtio 1.2 section 3.1.1, whichever
/// device it was, and return the status writes in order. `queues` is how many queues the driver
/// must set up. The checks hold the specification's sequence and not nife's particular one:
///
/// 1. the device is reset first (step 1), and `Status` is read back before the next write (section
///    2.4.2);
/// 2. `ACKNOWLEDGE`, `DRIVER`, `FEATURES_OK`, `DRIVER_OK` are set in that order, each write keeping
///    the bits already set (steps 2, 3, 5, 8);
/// 3. both feature words are written before `FEATURES_OK`, none after it (step 5: "MUST NOT accept
///    new feature bits after this step"), and the driver accepts `VIRTIO_F_VERSION_1` and nothing
///    the device did not offer (step 4);
/// 4. `Status` is read back after `FEATURES_OK` and before any queue is set up (step 6);
/// 5. every queue is set up before `DRIVER_OK` (step 7, and "MUST NOT send any buffer available
///    notifications before setting DRIVER_OK").
pub(crate) fn check_initialization(device: &RecordingDevice, queues: &[u64]) -> Vec<u32> {
    let log = &device.log;
    let status_writes: Vec<(usize, u32)> = log
        .iter()
        .enumerate()
        .filter_map(|(at, access)| match access {
            Access::Write(mmio::STATUS, value) => Some((at, *value)),
            _ => None,
        })
        .collect();
    let values: Vec<u32> = status_writes.iter().map(|&(_, value)| value).collect();

    // Step 1 and section 2.4.2.
    assert_eq!(
        values.first(),
        Some(&0),
        "step 1: the first status write resets"
    );
    let (reset_at, _) = status_writes[0];
    assert!(
        log[reset_at + 1..status_writes[1].0]
            .iter()
            .any(|access| *access == Access::Read(mmio::STATUS)),
        "section 2.4.2: Status is read back before the next write"
    );

    // Steps 2, 3, 5, 8, each keeping the bits already set.
    assert_eq!(
        values[1..],
        [
            status::ACKNOWLEDGE,
            status::ACKNOWLEDGE | status::DRIVER,
            status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK,
            status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK,
        ],
        "steps 2, 3, 5 and 8 set the status bits in order, keeping the earlier ones"
    );
    let features_ok_at = status_writes[3].0;
    let driver_ok_at = status_writes[4].0;

    // Steps 4 and 5: features accepted before FEATURES_OK, none after.
    let feature_writes: Vec<usize> = log
        .iter()
        .enumerate()
        .filter_map(|(at, access)| match access {
            Access::Write(mmio::DRIVER_FEATURES, _) => Some(at),
            _ => None,
        })
        .collect();
    assert!(
        !feature_writes.is_empty(),
        "step 4: the driver writes its features"
    );
    assert!(
        feature_writes.iter().all(|&at| at < features_ok_at),
        "step 5: no feature is accepted after FEATURES_OK"
    );
    assert_ne!(
        device.accepted_features & (1 << feature::VERSION_1_BIT),
        0,
        "section 6: VIRTIO_F_VERSION_1 is accepted"
    );
    assert_eq!(
        device.accepted_features & !device.offered_features,
        0,
        "step 4: only features the device offered are accepted"
    );

    // Step 6: Status read back after FEATURES_OK, before any queue is set up.
    let reread = log[features_ok_at + 1..]
        .iter()
        .position(|access| *access == Access::Read(mmio::STATUS))
        .map(|at| at + features_ok_at + 1)
        .expect("step 6: Status is read back after FEATURES_OK");

    // Step 7 and the DRIVER_OK rule: every queue before DRIVER_OK, after the re-read.
    for &queue in queues {
        let at = log
            .iter()
            .position(|access| matches!(access, Access::SetupQueue { queue: q, .. } if *q == queue))
            .unwrap_or_else(|| panic!("step 7: queue {queue} is set up"));
        assert!(
            reread < at && at < driver_ok_at,
            "step 7: queue {queue} is set up after the FEATURES_OK re-read and before DRIVER_OK"
        );
    }
    assert_eq!(
        log.iter()
            .filter(|access| matches!(access, Access::SetupQueue { .. }))
            .count(),
        queues.len(),
        "no queue is set up twice and none is set up that the device does not use"
    );
    values
}

/// The recorder is a device the handshake can drive.
impl crate::virtual_io_net_registers::VirtualIoRegisters for RecordingDevice {
    fn read(&mut self, offset: u64) -> u32 {
        RecordingDevice::read(self, offset)
    }
    fn write(&mut self, offset: u64, value: u32) {
        RecordingDevice::write(self, offset, value);
    }
    fn setup_queue(&mut self, entries: u64, queue: u64) -> i64 {
        RecordingDevice::setup_queue(self, entries, queue)
    }
}
