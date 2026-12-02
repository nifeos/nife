//! The attacker roles of the block driver: each aims the device outside what it was granted and
//! reports what stopped it. [`run_attack`] and [`run_attack_indirect`] meet the kernel's check on
//! a mediated grant; [`run_attack_direct`] meets the IOMMU alone on a direct one.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1062-direct-notify-measurement.

use super::*;
/// **The attack, refused.** A malicious driver that points a descriptor at kernel memory and asks
/// the device to write there. The kernel validates the descriptor on submit and refuses, so the
/// device is never told to go and never touches the address. Reports 1 if the kernel refused
/// (correct), 0 if the notify went through (a hole). Used by the security test.
///
/// Name: provisional.
pub fn run_attack(_direct_memory_access_physical_address: u64) -> ! {
    initialize();

    // The forbidden target: the kernel's own image, which the device would happily DMA over if it
    // were ever handed this address.
    const KERNEL_VIRTUAL_ADDRESS: u64 = 0xffff_0000_4008_0000;

    // A single descriptor pointing OUTSIDE our DMA region, marked device-writable. The kernel walks
    // it on submit, sees KERNEL_VIRTUAL_ADDRESS is outside our region, and refuses.
    let refused = submit_answer(
        &BLOCK_QUEUE,
        &[Descriptor {
            physical_address: KERNEL_VIRTUAL_ADDRESS,
            length_bytes: 512,
            flags: DESCRIPTOR_FLAG_DEVICE_WRITES,
        }],
    );
    // Word 0: 1 = refused (good), 0 = it went through (bad). Word 1: the error `NOTIFY` answered,
    // so the test can tell the confinement refusal (`DeviceRefused`) from any other failure.
    send(
        REPORT,
        refused.is_err() as u64,
        refused.err().unwrap_or(0) as u64,
        0,
    );

    // Exit rather than spin: leaked spinners starve later tests past the watchdog
    // (nifeos/record:notes/virtual-io.md).
    exit();
}

/// **The indirect-descriptor attack, refused.** Negotiates `INDIRECT_DESC` and submits one
/// descriptor flagged `INDIRECT` whose inner table, in our own region, points the device at the
/// kernel; a validator that walked only the flat chain would let the device follow it out. The
/// kernel strips the feature and refuses the flag on submit. Reports 1 if refused (correct), 0 if
/// the notify went through (a hole).
///
/// Name: provisional.
pub fn run_attack_indirect(direct_memory_access_physical_address: u64) -> ! {
    // Ask for indirect descriptors. The kernel strips the bit, but we build the attack anyway to
    // prove the validator refuses the flag even if the feature ever slipped through.
    handshake_with_features(
        &mut LiveDevice,
        FEATURE_INDIRECT_DESCRIPTORS_LOW_WORD,
        false,
    );

    const KERNEL_VIRTUAL_ADDRESS: u64 = 0xffff_0000_4008_0000;

    // The indirect TABLE lives in our region (the header scratch area). Its one entry aims the
    // device at kernel memory, device-writable.
    direct_memory_access_write::<u64>(REQUEST_HEADER_OFFSET_BYTES, KERNEL_VIRTUAL_ADDRESS); // the inner descriptor's address
    direct_memory_access_write::<u32>(REQUEST_HEADER_OFFSET_BYTES + 8, 512); // its length
    direct_memory_access_write::<u16>(
        REQUEST_HEADER_OFFSET_BYTES + 12,
        DESCRIPTOR_FLAG_DEVICE_WRITES,
    ); // its flags
    direct_memory_access_write::<u16>(REQUEST_HEADER_OFFSET_BYTES + 14, 0); // its next

    // Descriptor 0: flagged INDIRECT, pointing at the in-region table above. Wholly in-region, so only
    // the INDIRECT handling stands between this and a kernel-memory DMA. The kernel refuses the
    // indirect descriptor and never rings the device.
    let refused = submit_answer(
        &BLOCK_QUEUE,
        &[Descriptor {
            physical_address: direct_memory_access_physical_address + REQUEST_HEADER_OFFSET_BYTES,
            length_bytes: 16,
            flags: DESCRIPTOR_FLAG_INDIRECT,
        }],
    );
    // Word 0: 1 = refused (good), 0 = it went through (bad). Word 1: the error `NOTIFY` answered,
    // so the test can tell the confinement refusal (`DeviceRefused`) from any other failure.
    send(
        REPORT,
        refused.is_err() as u64,
        refused.err().unwrap_or(0) as u64,
        0,
    );

    // Exit rather than spin: leaked spinners starve later tests past the watchdog
    // (nifeos/record:notes/virtual-io.md).
    exit();
}

/// **The escape a direct grant leaves to the IOMMU.** On a direct grant no kernel walks a
/// descriptor before the doorbell rings, so this role rings one that aims the device at the frame
/// just below its DMA region, device-writable, and reports where it aimed. The IOMMU must fault
/// there: the domain maps the region and nothing else. The chain carries no request header, so a
/// device that reached the frame anyway would refuse the request before writing it.
///
/// With `decline` set, the handshake first declines `VIRTIO_F_ACCESS_PLATFORM`, which a function
/// behind an IOMMU offers, and the role reports whether `FEATURES_OK` stuck. A device that refuses
/// the set ends the role there; one that accepts it is attacked the same way, and must still be
/// confined.
///
/// Reports `[rang, aimed, features_ok]`: whether the doorbell rang, the physical address aimed at,
/// and whether the device accepted the feature set. Panics on a mediated grant, which a direct
/// starter never gives.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1062-direct-notify-measurement.
pub fn run_attack_direct(direct_memory_access_physical_address: u64, decline: bool) -> ! {
    assert!(
        direct::is_direct(),
        "the direct escape role runs on a direct grant only"
    );
    let device = &mut LiveDevice;
    reset_device(device);
    device.write(STATUS_REGISTER, DEVICE_STATUS_ACKNOWLEDGE);
    device.write(
        STATUS_REGISTER,
        DEVICE_STATUS_ACKNOWLEDGE | DEVICE_STATUS_DRIVER,
    );
    device.write(DRIVER_FEATURES_SELECT_REGISTER, 0);
    device.write(DRIVER_FEATURES_REGISTER, 0);
    device.write(DEVICE_FEATURES_SELECT_REGISTER, 1);
    let offered = device.read(DEVICE_FEATURES_REGISTER);
    let acknowledged = acknowledged_high_features(offered)
        .expect("the device does not offer VIRTIO_F_VERSION_1, so it is not a modern device");
    let acknowledged = if decline {
        acknowledged & !FEATURE_ACCESS_PLATFORM_HIGH_WORD
    } else {
        acknowledged
    };
    device.write(DRIVER_FEATURES_SELECT_REGISTER, 1);
    device.write(DRIVER_FEATURES_REGISTER, acknowledged);
    device.write(
        STATUS_REGISTER,
        DEVICE_STATUS_ACKNOWLEDGE | DEVICE_STATUS_DRIVER | DEVICE_STATUS_FEATURES_OK,
    );
    let features_ok = device.read(STATUS_REGISTER) & DEVICE_STATUS_FEATURES_OK != 0;
    let aimed = direct_memory_access_physical_address - 0x1000;
    if !features_ok {
        send(REPORT, 0, aimed, 0);
        exit();
    }
    assert!(device.setup_queue(QUEUE_ENTRIES as u64, 0) == 0);
    set_driver_ok(device);
    let rang = submit_answer(
        &BLOCK_QUEUE,
        &[Descriptor {
            physical_address: aimed,
            length_bytes: 512,
            flags: DESCRIPTOR_FLAG_DEVICE_WRITES,
        }],
    );
    send(REPORT, rang.is_ok() as u64, aimed, 1);
    // Exit rather than spin, as the other attackers do.
    exit();
}
