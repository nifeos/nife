//! The replies to READ CAPACITY (10) and (16): how many logical blocks, and how long each is.

use crate::{ParseError, big_endian_u32, big_endian_u64, require};

/// A medium's size: its last logical block address and its logical block length.
///
/// The parsers refuse a zero block length and a last address of `u64::MAX`, so the block count
/// always fits in a `u64`. A last address of zero is one block; some devices report it when no
/// medium is present, and a caller may treat it as no medium.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Capacity {
    last_logical_block_address: u64,
    logical_block_length_bytes: u32,
}

/// The reply to READ CAPACITY (10): a capacity, or the sign that only READ CAPACITY (16) can say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReadCapacity10Data {
    /// The medium's capacity fits in 32 bits of address.
    Capacity(Capacity),
    /// The RETURNED LOGICAL BLOCK ADDRESS was `0xFFFF_FFFF`: the medium has more blocks than 32
    /// bits can address, and the caller asks [`crate::command::read_capacity_16`].
    NeedsReadCapacity16,
}

impl ReadCapacity10Data {
    /// The bytes READ CAPACITY (10) returns.
    pub const LENGTH: usize = 8;

    /// Parse the reply to READ CAPACITY (10).
    ///
    /// Bytes 0 to 3 are the last logical block address and 4 to 7 the logical block length in
    /// bytes, both big-endian (SBC-3). A last address of `0xFFFF_FFFF` answers
    /// [`ReadCapacity10Data::NeedsReadCapacity16`]. Bytes past 8 are ignored.
    ///
    /// # Errors
    ///
    /// [`ParseError::Truncated`] when `bytes` is shorter than 8, and
    /// [`ParseError::ZeroLogicalBlockLength`] when the block length is zero.
    pub fn parse(bytes: &[u8]) -> Result<Self, ParseError> {
        require(bytes, Self::LENGTH)?;
        let last = big_endian_u32(bytes, 0);
        let length = big_endian_u32(bytes, 4);
        if length == 0 {
            return Err(ParseError::ZeroLogicalBlockLength);
        }
        if last == u32::MAX {
            return Ok(Self::NeedsReadCapacity16);
        }
        Ok(Self::Capacity(Capacity {
            last_logical_block_address: u64::from(last),
            logical_block_length_bytes: length,
        }))
    }
}

impl Capacity {
    /// The bytes of the READ CAPACITY (16) reply that [`Self::from_read_capacity_16`] reads.
    pub const READ_CAPACITY_16_LENGTH: usize = 12;

    /// Parse the reply to READ CAPACITY (16).
    ///
    /// Bytes 0 to 7 are the last logical block address and 8 to 11 the logical block length in
    /// bytes, both big-endian (SBC-3). The protection and provisioning fields after byte 11 are
    /// not read, and need not have arrived.
    ///
    /// # Errors
    ///
    /// [`ParseError::Truncated`] when `bytes` is shorter than 12,
    /// [`ParseError::ZeroLogicalBlockLength`] when the block length is zero, and
    /// [`ParseError::LastLogicalBlockAddressTooLarge`] when the last address is `u64::MAX`.
    pub fn from_read_capacity_16(bytes: &[u8]) -> Result<Self, ParseError> {
        require(bytes, Self::READ_CAPACITY_16_LENGTH)?;
        let last = big_endian_u64(bytes, 0);
        let length = big_endian_u32(bytes, 8);
        if length == 0 {
            return Err(ParseError::ZeroLogicalBlockLength);
        }
        if last == u64::MAX {
            return Err(ParseError::LastLogicalBlockAddressTooLarge);
        }
        Ok(Self {
            last_logical_block_address: last,
            logical_block_length_bytes: length,
        })
    }

    /// The address of the medium's last logical block: the RETURNED LOGICAL BLOCK ADDRESS.
    #[doc(alias = "RETURNED_LOGICAL_BLOCK_ADDRESS")]
    #[must_use]
    pub const fn last_logical_block_address(&self) -> u64 {
        self.last_logical_block_address
    }

    /// The number of logical blocks: the last address plus one.
    #[must_use]
    pub const fn logical_block_count(&self) -> u64 {
        self.last_logical_block_address + 1
    }

    /// The length of one logical block in bytes, never zero: the LOGICAL BLOCK LENGTH IN BYTES.
    #[doc(alias = "LOGICAL_BLOCK_LENGTH_IN_BYTES")]
    #[must_use]
    pub const fn logical_block_length_bytes(&self) -> u32 {
        self.logical_block_length_bytes
    }
}
