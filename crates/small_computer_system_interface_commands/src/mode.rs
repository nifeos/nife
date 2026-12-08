//! The mode parameter header `MODE SENSE` returns, and the write-protect bit in it.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-scsi-commands.

use crate::ParseError;
use crate::reply::{big_endian_u16, require};

/// The mode parameter header of `MODE SENSE (6)` or (10).
///
/// `MODE SENSE (6)` returns a four-byte header: the `MODE DATA LENGTH`, the `MEDIUM TYPE`, the
/// `DEVICE-SPECIFIC PARAMETER` and the `BLOCK DESCRIPTOR LENGTH`, one byte each. `MODE SENSE (10)`
/// returns an eight-byte header with two-byte lengths and the `LONGLBA` bit (`SPC-4`). The block
/// descriptors and mode pages that follow are not read.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "MODE_PARAMETER_HEADER")]
pub struct ModeParameterHeader {
    mode_data_length_bytes: u16,
    medium_type: u8,
    device_specific_parameter: u8,
    long_logical_block_address: bool,
    block_descriptor_length_bytes: u16,
}

impl ModeParameterHeader {
    /// The header's length in a `MODE SENSE (6)` reply.
    ///
    /// Name: provisional.
    pub const MODE_SENSE_6_LENGTH_BYTES: usize = 4;
    /// The header's length in a `MODE SENSE (10)` reply.
    ///
    /// Name: provisional.
    pub const MODE_SENSE_10_LENGTH_BYTES: usize = 8;

    /// Parse the four-byte header of a `MODE SENSE (6)` reply.
    ///
    /// The `MODE DATA LENGTH` in byte 0 counts the bytes after itself, so it must be at least 3 to
    /// cover the header; a device that states less is refused rather than believed about the
    /// rest. Bytes after the header are ignored.
    ///
    /// # Errors
    ///
    /// [`ParseError::Truncated`] when `bytes` is shorter than 4, and
    /// [`ParseError::LengthFieldTooShort`] when the mode data length ends inside the header.
    ///
    /// Name: provisional.
    pub fn from_mode_sense_6(bytes: &[u8]) -> Result<Self, ParseError> {
        require(bytes, Self::MODE_SENSE_6_LENGTH_BYTES)?;
        let stated = usize::from(bytes[0]) + 1;
        if stated < Self::MODE_SENSE_6_LENGTH_BYTES {
            return Err(ParseError::LengthFieldTooShort {
                required: Self::MODE_SENSE_6_LENGTH_BYTES,
                stated,
            });
        }
        Ok(Self {
            mode_data_length_bytes: u16::from(bytes[0]),
            medium_type: bytes[1],
            device_specific_parameter: bytes[2],
            long_logical_block_address: false,
            block_descriptor_length_bytes: u16::from(bytes[3]),
        })
    }

    /// Parse the eight-byte header of a `MODE SENSE (10)` reply.
    ///
    /// The `MODE DATA LENGTH` in bytes 0 and 1 counts the bytes after itself, so it must be at
    /// least 6 to cover the header. Byte 2 is the medium type, byte 3 the device-specific
    /// parameter, bit 0 of byte 4 `LONGLBA`, and bytes 6 and 7 the block descriptor length.
    ///
    /// # Errors
    ///
    /// [`ParseError::Truncated`] when `bytes` is shorter than 8, and
    /// [`ParseError::LengthFieldTooShort`] when the mode data length ends inside the header.
    ///
    /// Name: provisional.
    pub fn from_mode_sense_10(bytes: &[u8]) -> Result<Self, ParseError> {
        require(bytes, Self::MODE_SENSE_10_LENGTH_BYTES)?;
        let mode_data_length_bytes = big_endian_u16(bytes, 0);
        let stated = usize::from(mode_data_length_bytes) + 2;
        if stated < Self::MODE_SENSE_10_LENGTH_BYTES {
            return Err(ParseError::LengthFieldTooShort {
                required: Self::MODE_SENSE_10_LENGTH_BYTES,
                stated,
            });
        }
        Ok(Self {
            mode_data_length_bytes,
            medium_type: bytes[2],
            device_specific_parameter: bytes[3],
            long_logical_block_address: bytes[4] & 0x01 != 0,
            block_descriptor_length_bytes: big_endian_u16(bytes, 6),
        })
    }

    /// The `WP` bit, bit 7 of the device-specific parameter: the medium is write protected.
    ///
    /// This is the direct-access block device's meaning (`SBC-3`); another device type defines the
    /// byte its own way, and a caller reads [`Self::device_specific_parameter`] for it.
    ///
    /// Name: provisional.
    #[doc(alias = "WP")]
    #[must_use]
    pub const fn is_write_protected(&self) -> bool {
        self.device_specific_parameter & 0x80 != 0
    }

    /// The `MODE DATA LENGTH`: the bytes of the reply after this field, as the device states it.
    ///
    /// Name: provisional.
    #[doc(alias = "MODE_DATA_LENGTH")]
    #[must_use]
    pub const fn mode_data_length_bytes(&self) -> u16 {
        self.mode_data_length_bytes
    }

    /// The `MEDIUM TYPE` byte.
    ///
    /// Name: provisional.
    #[doc(alias = "MEDIUM_TYPE")]
    #[must_use]
    pub const fn medium_type(&self) -> u8 {
        self.medium_type
    }

    /// The `DEVICE-SPECIFIC PARAMETER` byte, whole.
    ///
    /// Name: provisional.
    #[doc(alias = "DEVICE_SPECIFIC_PARAMETER")]
    #[must_use]
    pub const fn device_specific_parameter(&self) -> u8 {
        self.device_specific_parameter
    }

    /// The `LONGLBA` bit of a `MODE SENSE (10)` header: the block descriptors are 16 bytes. Always
    /// false for `MODE SENSE (6)`.
    ///
    /// Name: provisional.
    #[doc(alias = "LONGLBA")]
    #[must_use]
    pub const fn has_long_logical_block_addresses(&self) -> bool {
        self.long_logical_block_address
    }

    /// The `BLOCK DESCRIPTOR LENGTH`: the bytes of block descriptors that follow the header.
    ///
    /// Name: provisional.
    #[doc(alias = "BLOCK_DESCRIPTOR_LENGTH")]
    #[must_use]
    pub const fn block_descriptor_length_bytes(&self) -> u16 {
        self.block_descriptor_length_bytes
    }
}
