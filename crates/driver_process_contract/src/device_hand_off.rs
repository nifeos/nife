//! **The device handoff record**: what a starter tells a virtio driver granted direct that neither
//! a window nor the three spawn words carry. The starter writes it on a page of its own, which it
//! maps read-only and lists on the startup page as [`crate::virtual_io::DEVICE_HAND_OFF_KIND`]; the driver
//! only reads it. It carries the virtio device type, which a driver checks before it touches the
//! device, and a block of role arguments, each role's own (the network server's port grant is the
//! first word of its block).
//!
//! The record is not in the DMA region because the device can write that region. Ruled
//! 2026-12-02 (UTC), option A of the handoff channel question in
//! nifeos/record:design/roadmap/1202-direct-transports-for-the-other-four-virtual-io-drivers.md.
//!
//! # Layout
//!
//! Little-endian, [`RECORD_BYTES`] long, at the page's start:
//!
//! | bytes | field |
//! |---|---|
//! | 0..4 | [`VERSION`] |
//! | 4..8 | the virtio device type (virtio 1.2 section 5: 1 network, 2 block, 4 entropy, 16 graphics processing unit (GPU), 18 input) |
//! | 8..16 | reserved, zero |
//! | 16..48 | [`ROLE_ARGUMENT_WORDS`] role arguments |
//!
//! A reader refuses a version it does not know and a reserved bit that is set, so a later format
//! cannot be misread as this one.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.

/// The record layout's version. A reader refuses every other.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
pub const VERSION: u32 = 1;

/// How many role arguments the record carries.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
pub const ROLE_ARGUMENT_WORDS: usize = 4;

const VERSION_OFFSET_BYTES: usize = 0;
const DEVICE_TYPE_OFFSET_BYTES: usize = 4;
const RESERVED_OFFSET_BYTES: usize = 8;
const ROLE_ARGUMENTS_OFFSET_BYTES: usize = 16;

/// The record's length in bytes.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
pub const RECORD_BYTES: usize = ROLE_ARGUMENTS_OFFSET_BYTES + ROLE_ARGUMENT_WORDS * 8;

/// **One device handoff record**, as the starter writes it and the driver reads it.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceHandOff {
    /// The virtio device type the function reports (virtio 1.2 section 5).
    pub device_type: u32,
    /// The role's arguments, in the role's own meaning; zero where the role reads none.
    pub role_arguments: [u64; ROLE_ARGUMENT_WORDS],
}

/// **Why a driver refused a record.**
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Fewer than [`RECORD_BYTES`] bytes.
    TooShort,
    /// A version this reader does not know.
    UnknownVersion(u32),
    /// A reserved bit is set.
    ReservedBitsSet,
    /// The function is not the device the driver drives.
    WrongDeviceType {
        /// The type the driver drives.
        expected: u32,
        /// The type the record names.
        found: u32,
    },
}

fn word<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[at..at + N]);
    out
}

impl DeviceHandOff {
    /// **Write the record onto the first [`RECORD_BYTES`] of `page`**, which the starter then maps
    /// read-only. Panics on a page shorter than the record, which no starter passes.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub fn write(&self, page: &mut [u8]) {
        page[VERSION_OFFSET_BYTES..DEVICE_TYPE_OFFSET_BYTES]
            .copy_from_slice(&VERSION.to_le_bytes());
        page[DEVICE_TYPE_OFFSET_BYTES..RESERVED_OFFSET_BYTES]
            .copy_from_slice(&self.device_type.to_le_bytes());
        page[RESERVED_OFFSET_BYTES..ROLE_ARGUMENTS_OFFSET_BYTES].fill(0);
        for (n, argument) in self.role_arguments.iter().enumerate() {
            let at = ROLE_ARGUMENTS_OFFSET_BYTES + n * 8;
            page[at..at + 8].copy_from_slice(&argument.to_le_bytes());
        }
    }

    /// **Read a record**, refusing one too short, of an unknown version or with a reserved bit set.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub fn parse(bytes: &[u8]) -> Result<DeviceHandOff, Refusal> {
        if bytes.len() < RECORD_BYTES {
            return Err(Refusal::TooShort);
        }
        let version = u32::from_le_bytes(word(bytes, VERSION_OFFSET_BYTES));
        if version != VERSION {
            return Err(Refusal::UnknownVersion(version));
        }
        if u64::from_le_bytes(word(bytes, RESERVED_OFFSET_BYTES)) != 0 {
            return Err(Refusal::ReservedBitsSet);
        }
        Ok(DeviceHandOff {
            device_type: u32::from_le_bytes(word(bytes, DEVICE_TYPE_OFFSET_BYTES)),
            role_arguments: core::array::from_fn(|n| {
                u64::from_le_bytes(word(bytes, ROLE_ARGUMENTS_OFFSET_BYTES + n * 8))
            }),
        })
    }

    /// **Read a record for a driver of `device_type`**: [`Self::parse`], then refuse a record that
    /// names another type. A driver calls this before it touches the device.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub fn parse_for(bytes: &[u8], device_type: u32) -> Result<DeviceHandOff, Refusal> {
        let record = DeviceHandOff::parse(bytes)?;
        if record.device_type != device_type {
            return Err(Refusal::WrongDeviceType {
                expected: device_type,
                found: record.device_type,
            });
        }
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETWORK: u32 = 1;
    const ENTROPY: u32 = 4;

    fn written(record: &DeviceHandOff) -> [u8; RECORD_BYTES] {
        let mut page = [0xa5u8; RECORD_BYTES];
        record.write(&mut page);
        page
    }

    fn network_server() -> DeviceHandOff {
        DeviceHandOff {
            device_type: NETWORK,
            role_arguments: [0x0001_0050_0000_1f90, 0, 0, 7],
        }
    }

    /// **What a starter writes, a driver reads back**, every field, over any bytes the page held.
    #[test]
    fn a_written_record_reads_back_whole() {
        let record = network_server();
        assert_eq!(DeviceHandOff::parse(&written(&record)), Ok(record));
        assert_eq!(
            DeviceHandOff::parse_for(&written(&record), NETWORK),
            Ok(record)
        );
    }

    /// **A driver refuses a function of another type** before it touches it.
    #[test]
    fn a_record_of_another_device_type_is_refused() {
        assert_eq!(
            DeviceHandOff::parse_for(&written(&network_server()), ENTROPY),
            Err(Refusal::WrongDeviceType {
                expected: ENTROPY,
                found: NETWORK
            })
        );
    }

    /// **Every version but this one is refused**, so a later layout is never misread.
    #[test]
    fn an_unknown_version_is_refused() {
        for version in [0, 2, u32::MAX] {
            let mut page = written(&network_server());
            page[..4].copy_from_slice(&u32::to_le_bytes(version));
            assert_eq!(
                DeviceHandOff::parse(&page),
                Err(Refusal::UnknownVersion(version))
            );
        }
    }

    /// **Each reserved bit, set alone, is refused.**
    #[test]
    fn a_set_reserved_bit_is_refused() {
        for bit in 0..64 {
            let mut page = written(&network_server());
            page[RESERVED_OFFSET_BYTES..ROLE_ARGUMENTS_OFFSET_BYTES]
                .copy_from_slice(&(1u64 << bit).to_le_bytes());
            assert_eq!(DeviceHandOff::parse(&page), Err(Refusal::ReservedBitsSet));
        }
    }

    /// **A buffer shorter than the record is refused**, not read past.
    #[test]
    fn a_short_buffer_is_refused() {
        let page = written(&network_server());
        assert_eq!(
            DeviceHandOff::parse(&page[..RECORD_BYTES - 1]),
            Err(Refusal::TooShort)
        );
    }
}
