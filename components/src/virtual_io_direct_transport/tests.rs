//! Host tests of the direct grant's transport: the common configuration offsets it writes, and
//! where it reads a device configuration word.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.

use super::*;
use crate::virtual_io_specification::common_configuration as pci;

/// The common configuration offsets of the direct (virtio-pci) grant, with the width each field has
/// in section 4.1.4.3, which fixes the access size the driver must use.
#[test]
fn the_pci_common_configuration_offsets_are_the_ones_in_the_specification() {
    assert_eq!(COMMON_DEVICE_FEATURE_SELECT, pci::DEVICE_FEATURE_SELECT.0);
    assert_eq!(COMMON_DEVICE_FEATURE, pci::DEVICE_FEATURE.0);
    assert_eq!(COMMON_DRIVER_FEATURE_SELECT, pci::DRIVER_FEATURE_SELECT.0);
    assert_eq!(COMMON_DRIVER_FEATURE, pci::DRIVER_FEATURE.0);
    assert_eq!(
        COMMON_CONFIGURATION_INTERRUPT_VECTOR,
        pci::CONFIG_MSIX_VECTOR.0
    );
    assert_eq!(COMMON_DEVICE_STATUS, pci::DEVICE_STATUS.0);
    assert_eq!(COMMON_CONFIGURATION_GENERATION, pci::CONFIG_GENERATION.0);
    assert_eq!(COMMON_QUEUE_SELECT, pci::QUEUE_SELECT.0);
    assert_eq!(COMMON_QUEUE_ENTRIES_REGISTER, pci::QUEUE_SIZE.0);
    assert_eq!(COMMON_QUEUE_INTERRUPT_VECTOR, pci::QUEUE_MSIX_VECTOR.0);
    assert_eq!(COMMON_QUEUE_ENABLE, pci::QUEUE_ENABLE.0);
    assert_eq!(COMMON_QUEUE_NOTIFY_OFF, pci::QUEUE_NOTIFY_OFF.0);
    assert_eq!(COMMON_QUEUE_DESCRIPTOR, pci::QUEUE_DESC.0);
    assert_eq!(COMMON_QUEUE_DRIVER, pci::QUEUE_DRIVER.0);
    assert_eq!(COMMON_QUEUE_DEVICE, pci::QUEUE_DEVICE.0);
    // Each field sits at its natural alignment, which the widths make a check of the offsets.
    for (offset, width) in [
        pci::DEVICE_FEATURE_SELECT,
        pci::DEVICE_FEATURE,
        pci::DRIVER_FEATURE_SELECT,
        pci::DRIVER_FEATURE,
        pci::CONFIG_MSIX_VECTOR,
        pci::DEVICE_STATUS,
        pci::CONFIG_GENERATION,
        pci::QUEUE_SELECT,
        pci::QUEUE_SIZE,
        pci::QUEUE_MSIX_VECTOR,
        pci::QUEUE_ENABLE,
        pci::QUEUE_NOTIFY_OFF,
        pci::QUEUE_DESC,
        pci::QUEUE_DRIVER,
        pci::QUEUE_DEVICE,
    ] {
        assert_eq!(offset % width, 0);
    }
}

/// A device configuration word is the structure's offset plus the field's, whole and inside the
/// window: the capacity's two halves, `blk_size` past them, and nothing past the window's end.
#[test]
fn a_device_configuration_word_lies_inside_the_window() {
    let at = |device, field| {
        device_configuration_word(device, DEVICE_CONFIGURATION_REGISTER + field, 0x3000)
    };
    assert_eq!(at(Some(0x2000), 0), Some(0x2000));
    assert_eq!(at(Some(0x2000), 4), Some(0x2004));
    assert_eq!(at(Some(0x2000), 20), Some(0x2014));
    assert_eq!(at(Some(0x2ffc), 0), Some(0x2ffc));
    assert_eq!(at(Some(0x2ffc), 4), None);
    assert_eq!(at(Some(0x2000), 0x1000), None);
    assert_eq!(at(Some(0x2000), 2), None);
    assert_eq!(
        at(Some(0x2000), u64::MAX - DEVICE_CONFIGURATION_REGISTER),
        None
    );
    assert_eq!(at(None, 0), None);
    assert_eq!(
        device_configuration_word(Some(0), DEVICE_CONFIGURATION_REGISTER - 4, 0x3000),
        None
    );
}
