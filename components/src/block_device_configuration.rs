//! **The block device's configuration, read whole**: the generation bracket every multi-word
//! read goes through, the capacity, `blk_size`, and the answers the block server builds from them
//! for `block::Operation::GET_SIZE_BYTES` and `block::Operation::GET_LOGICAL_BLOCK_BYTES`. Split from `block_driver_roles`
//! along this seam, since each function here reads the configuration or turns it into a reply.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/190-logical-block-size.

use moho_abi::block;
use moho_abi::service_error::Code;

use crate::block_driver_roles::*;

/// How many times [`consistent_read`] reads the configuration before it gives up on a device whose
/// generation never holds still. A device changes its configuration rarely (a resize), so a second
/// attempt nearly always succeeds; the rest bound a device that misbehaves.
pub(crate) const CONFIGURATION_READ_ATTEMPTS: u32 = 16;

/// Read a multi-word configuration value with `read`, bracketed by `generation`, until the
/// generation is the same before and after (virtio 1.2 section 2.5.1). `None` after
/// [`CONFIGURATION_READ_ATTEMPTS`] attempts that each saw it change. Takes closures so the
/// bracket can be tested without a device.
pub(crate) fn consistent_read(
    mut generation: impl FnMut() -> u32,
    mut read: impl FnMut() -> u64,
) -> Option<u64> {
    (0..CONFIGURATION_READ_ATTEMPTS).find_map(|_| {
        let before = generation();
        let value = read();
        (generation() == before).then_some(value)
    })
}

/// The disk's capacity in 512-byte sectors, from virtio-blk's 64-bit capacity field, read as two
/// 32-bit halves inside one configuration generation so a resize between them cannot pair one
/// capacity's low half with another's high half.
pub(crate) fn capacity_sectors() -> u64 {
    consistent_read(
        || read_device_register(CONFIGURATION_GENERATION_REGISTER),
        || {
            read_device_register(DEVICE_CONFIGURATION_REGISTER) as u64
                | ((read_device_register(DEVICE_CONFIGURATION_REGISTER + 4) as u64) << 32)
        },
    )
    .expect("the disk's configuration generation never held still across a capacity read")
}

/// The device's `blk_size`, read inside one configuration generation.
pub(crate) fn read_block_size() -> u32 {
    let size = consistent_read(
        || read_device_register(CONFIGURATION_GENERATION_REGISTER),
        || {
            u64::from(read_device_register(
                DEVICE_CONFIGURATION_REGISTER + BLOCK_SIZE_CONFIGURATION_OFFSET_BYTES,
            ))
        },
    )
    .expect("the disk's configuration generation never held still across a block size read");
    // The read is one 32-bit register, so the value always fits.
    size as u32
}

/// The answer to `block::Operation::GET_LOGICAL_BLOCK_BYTES`, from the device's `blk_size` when
/// `VIRTIO_BLK_F_BLK_SIZE` was negotiated (`reported`), or 512 when it was not offered, since
/// virtio then counts the device in 512-byte sectors. A reported size the contract cannot carry
/// (not a power of two from 512 to `block::BLOCK_BYTES`) answers `EINVAL`, the answer of a server
/// that does not know: a writer then refuses to write rather than trust it.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/190-logical-block-size.
pub(crate) fn logical_block_size_bytes(reported: Option<u32>) -> i64 {
    match reported {
        None => block::LOGICAL_BLOCK_BYTES as i64,
        Some(bytes)
            if bytes.is_power_of_two()
                && (block::LOGICAL_BLOCK_BYTES..=block::BLOCK_BYTES as u64)
                    .contains(&u64::from(bytes)) =>
        {
            i64::from(bytes)
        }
        Some(_) => Code::InvalidInput.word(), // EINVAL
    }
}

/// The disk's size in bytes (sectors * 512), for `block::Operation::GET_SIZE_BYTES`. RedoxFS asks for this once, at open,
/// to size its allocator; the value is the whole extent the image lives in. A capacity too large to
/// state in a non-negative `i64` answers `i64::MAX` rather than overflow or turn negative, which a
/// client would read as an error.
pub(crate) fn disk_size_bytes(capacity_sectors: u64) -> i64 {
    capacity_sectors
        .saturating_mul(SECTOR_BYTES)
        .min(i64::MAX as u64) as i64
}
