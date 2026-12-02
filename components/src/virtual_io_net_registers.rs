//! The virtio-net server's device handshake and the register, status, feature, queue and ring values
//! it uses, as a library module so a host test can run it over a recording device
//! (`virtio_specification` in this crate's tests). The `net_stack` program's transport
//! (`virtual_io_net_transport.rs`) holds the live device and the DMA page; it calls
//! [`bring_up_device`] and reads these values. The configuration registers past `Status` are here
//! too, for the block driver and the direct transport, which share them.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.

use moho_abi::virtual_io::{
    AVAILABLE_RING_OFFSET_BYTES, DESCRIPTOR_TABLE_OFFSET_BYTES, RING_BLOCK_BYTES,
    USED_RING_OFFSET_BYTES,
};

/// The offset of `MagicValue` (virtio 1.2 section 4.2.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const MAGIC_VALUE_REGISTER: u64 = 0x000;

/// The offset of `DeviceFeatures` (section 4.2.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DEVICE_FEATURES_REGISTER: u64 = 0x010;

/// The offset of `DeviceFeaturesSel` (section 4.2.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DEVICE_FEATURES_SELECT_REGISTER: u64 = 0x014;

/// The offset of `DriverFeatures` (section 4.2.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DRIVER_FEATURES_REGISTER: u64 = 0x020;

/// The offset of `DriverFeaturesSel` (section 4.2.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DRIVER_FEATURES_SELECT_REGISTER: u64 = 0x024;

/// The offset of `InterruptStatus` (section 4.2.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const INTERRUPT_STATUS_REGISTER: u64 = 0x060;

/// The offset of `InterruptACK` (section 4.2.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const INTERRUPT_ACKNOWLEDGE_REGISTER: u64 = 0x064;

/// The offset of `Status` (section 4.2.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const STATUS_REGISTER: u64 = 0x070;

/// (`ConfigGeneration`, virtio 1.2 section 4.2.2) The configuration generation: the device changes
/// it whenever the device-specific configuration changes, so a multi-word configuration read is
/// consistent when it reads the same value before and after.
///
/// BUGS: the kernel's mediated Peripheral Component Interconnect (PCI) transport answers 0 for
/// this offset (`kernel/src/virtual_io.rs`), so on that grant the bracket in the block driver's `capacity_sectors`
/// always holds and checks nothing. The mmio transport and the direct grant
/// (`virtual_io_direct_transport`) read the device's real generation.
///
/// Name: provisional.
#[doc(alias = "ConfigGeneration")]
pub const CONFIGURATION_GENERATION_REGISTER: u64 = 0x0fc;

/// (`Config`) The virtio-mmio device configuration window; virtio-blk's capacity (u64, in 512-byte
/// sectors) is at its start. Reads are DMA-safe, so the kernel's `READ_REGISTER` permits this
/// offset.
///
/// Name: provisional, minted 2026-11-22 (UTC) by lane 1113-finish-review.
#[doc(alias = "Config")]
pub const DEVICE_CONFIGURATION_REGISTER: u64 = 0x100;

/// The device status bit `ACKNOWLEDGE` (virtio 1.2 section 2.1).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DEVICE_STATUS_ACKNOWLEDGE: u32 = 1;

/// The device status bit `DRIVER` (virtio 1.2 section 2.1).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DEVICE_STATUS_DRIVER: u32 = 2;

/// The device status bit `DRIVER_OK` (virtio 1.2 section 2.1).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DEVICE_STATUS_DRIVER_OK: u32 = 4;

/// The device status bit `FEATURES_OK` (virtio 1.2 section 2.1).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DEVICE_STATUS_FEATURES_OK: u32 = 8;

/// `VIRTIO_F_VERSION_1`, feature bit 32, as a bit of the high feature word (virtio 1.2 section 6).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const FEATURE_VERSION_1_HIGH_WORD: u32 = 1;

/// `VIRTIO_F_ACCESS_PLATFORM`, feature bit 33, as a bit of the high feature word (virtio 1.2 section 6); a device behind an IOMMU offers it.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const FEATURE_ACCESS_PLATFORM_HIGH_WORD: u32 = 1 << 1;

/// `VIRTQ_DESC_F_WRITE`, the descriptor flag for a device-writable buffer (virtio 1.2 section 2.7.5).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const DESCRIPTOR_FLAG_DEVICE_WRITES: u16 = 2;

/// The queue size, which is the kernel's contract.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const QUEUE_ENTRIES: u16 = moho_abi::virtual_io::QUEUE_ENTRIES;

/// The receive queue, `receiveq1` (virtio 1.2 section 5.1.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const RECEIVE_QUEUE_NUMBER: u64 = 0;

/// The transmit queue, `transmitq1` (virtio 1.2 section 5.1.2).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const TRANSMIT_QUEUE_NUMBER: u64 = 1;

/// The modern virtio-net header in front of every frame, 12 bytes once `VIRTIO_F_VERSION_1` is negotiated (virtio 1.2 section 5.1.6).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const NET_HEADER_BYTES: u64 = 12;

/// The receive queue's descriptor table in the DMA page, in the ring block the kernel gives the queue.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const RECEIVE_DESCRIPTOR_TABLE_OFFSET_BYTES: u64 =
    RECEIVE_QUEUE_NUMBER * RING_BLOCK_BYTES + DESCRIPTOR_TABLE_OFFSET_BYTES;

/// The receive queue's available ring in the DMA page, in the ring block the kernel gives the queue.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const RECEIVE_AVAILABLE_RING_OFFSET_BYTES: u64 =
    RECEIVE_QUEUE_NUMBER * RING_BLOCK_BYTES + AVAILABLE_RING_OFFSET_BYTES;

/// The receive queue's used ring in the DMA page, in the ring block the kernel gives the queue.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const RECEIVE_USED_RING_OFFSET_BYTES: u64 =
    RECEIVE_QUEUE_NUMBER * RING_BLOCK_BYTES + USED_RING_OFFSET_BYTES;

/// The transmit queue's descriptor table in the DMA page, in the ring block the kernel gives the queue.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const TRANSMIT_DESCRIPTOR_TABLE_OFFSET_BYTES: u64 =
    TRANSMIT_QUEUE_NUMBER * RING_BLOCK_BYTES + DESCRIPTOR_TABLE_OFFSET_BYTES;

/// The transmit queue's available ring in the DMA page, in the ring block the kernel gives the queue.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const TRANSMIT_AVAILABLE_RING_OFFSET_BYTES: u64 =
    TRANSMIT_QUEUE_NUMBER * RING_BLOCK_BYTES + AVAILABLE_RING_OFFSET_BYTES;

/// The transmit queue's used ring in the DMA page, in the ring block the kernel gives the queue.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub const TRANSMIT_USED_RING_OFFSET_BYTES: u64 =
    TRANSMIT_QUEUE_NUMBER * RING_BLOCK_BYTES + USED_RING_OFFSET_BYTES;

/// The device registers and queue setup the handshake uses: the live grant, or in a host test a
/// recorder that logs each access in order.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub trait VirtualIoRegisters {
    /// Read the register at `offset`.
    fn read(&mut self, offset: u64) -> u32;
    /// Write the register at `offset`.
    fn write(&mut self, offset: u64, value: u32);
    /// Set up `queue` with `entries` entries; 0 on success.
    fn setup_queue(&mut self, entries: u64, queue: u64) -> i64;
}

/// How many times the driver reads `Status` after a reset before it gives up. The specification
/// has the driver wait for the device to answer 0, with no bound of its own; a device that never
/// does is not one this driver can initialize, and a bounded wait turns that into a stop.
const RESET_POLLS: u32 = 1_000_000;

/// Write 0 to the device's status, which resets it, and read `Status` back until it is 0, giving up
/// after `RESET_POLLS` reads. Returns whether the device reported the reset complete. `write` and
/// `read` are the status register's two accesses, so the loop can be tested without a device.
///
/// The specification has the driver read `Status` back as 0 before it reinitializes (virtio 1.2
/// section 2.4.2, and section 3.1.1 step 1): a device may take time to reset, and a driver that
/// writes `ACKNOWLEDGE` first races the reset, which can then clear it.
fn reset_until_zero(mut write: impl FnMut(u32), mut read: impl FnMut() -> u32) -> bool {
    write(0);
    (0..RESET_POLLS).any(|_| read() == 0)
}

/// Reset the device and wait for it to say so. Stops the driver when it never does, as the other
/// handshake checks do. The block and net handshakes both start here.
pub(crate) fn reset_device(device: &mut impl VirtualIoRegisters) {
    let device = core::cell::RefCell::new(device);
    assert!(
        reset_until_zero(
            |value| device.borrow_mut().write(STATUS_REGISTER, value),
            || device.borrow_mut().read(STATUS_REGISTER)
        ),
        "the device never read back Status 0 after a reset"
    );
}

/// The modern handshake and both queues' setup, ending with `DRIVER_OK`.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
pub fn bring_up_device(device: &mut impl VirtualIoRegisters) {
    assert_eq!(
        device.read(MAGIC_VALUE_REGISTER),
        0x7472_6976,
        "not a virtio device"
    );

    reset_device(device);
    device.write(STATUS_REGISTER, DEVICE_STATUS_ACKNOWLEDGE);
    device.write(
        STATUS_REGISTER,
        DEVICE_STATUS_ACKNOWLEDGE | DEVICE_STATUS_DRIVER,
    );

    device.write(DRIVER_FEATURES_SELECT_REGISTER, 0);
    device.write(DRIVER_FEATURES_REGISTER, 0); // no low-word net features (no MRG_RXBUF, no offloads)

    device.write(DEVICE_FEATURES_SELECT_REGISTER, 1);
    let device_high = device.read(DEVICE_FEATURES_REGISTER);
    let mut acknowledged_high = FEATURE_VERSION_1_HIGH_WORD;
    if device_high & FEATURE_ACCESS_PLATFORM_HIGH_WORD != 0 {
        acknowledged_high |= FEATURE_ACCESS_PLATFORM_HIGH_WORD; // behind an IOMMU
    }
    device.write(DRIVER_FEATURES_SELECT_REGISTER, 1);
    device.write(DRIVER_FEATURES_REGISTER, acknowledged_high);

    device.write(
        STATUS_REGISTER,
        DEVICE_STATUS_ACKNOWLEDGE | DEVICE_STATUS_DRIVER | DEVICE_STATUS_FEATURES_OK,
    );
    assert!(
        device.read(STATUS_REGISTER) & DEVICE_STATUS_FEATURES_OK != 0,
        "FEATURES_OK stuck off"
    );

    // Set up both queues through the kernel; it programs each queue's ring addresses.
    assert_eq!(
        device.setup_queue(QUEUE_ENTRIES as u64, RECEIVE_QUEUE_NUMBER),
        0
    );
    assert_eq!(
        device.setup_queue(QUEUE_ENTRIES as u64, TRANSMIT_QUEUE_NUMBER),
        0
    );

    device.write(
        STATUS_REGISTER,
        DEVICE_STATUS_ACKNOWLEDGE
            | DEVICE_STATUS_DRIVER
            | DEVICE_STATUS_FEATURES_OK
            | DEVICE_STATUS_DRIVER_OK,
    );
}

#[cfg(all(test, not(target_os = "none")))]
mod tests;
