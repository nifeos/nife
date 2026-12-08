//! What a parser answers when the device's reply cannot be read as the layout it claims.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-scsi-commands.

use core::fmt;

/// Why a reply was refused. Each variant names the part of the reply that was wrong.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    /// The device sent `received` bytes, and the field the parser needs ends at byte `required`.
    ///
    /// Name: provisional.
    Truncated {
        /// The bytes the parser needs.
        required: usize,
        /// The bytes the caller passed: what the device sent.
        received: usize,
    },
    /// A length field inside the reply says only `stated` bytes are valid, and the field the parser
    /// needs ends at byte `required`. The device sent the bytes, but said they were not data.
    ///
    /// Name: provisional.
    LengthFieldTooShort {
        /// The bytes the parser needs.
        required: usize,
        /// The total length the reply's own length field gives.
        stated: usize,
    },
    /// Sense data whose `RESPONSE CODE` is neither fixed (`0x70`, `0x71`) nor descriptor format
    /// (`0x72`, `0x73`). `0x7F` is the vendor-specific format, whose layout no standard gives.
    ///
    /// Name: provisional.
    #[doc(alias = "RESPONSE_CODE")]
    UnsupportedResponseCode(u8),
    /// `READ CAPACITY` gave a logical block length of zero bytes, which no medium has.
    ///
    /// Name: provisional.
    #[doc(alias = "LOGICAL_BLOCK_LENGTH_IN_BYTES")]
    ZeroLogicalBlockLength,
    /// `READ CAPACITY (16)` gave `0xFFFF_FFFF_FFFF_FFFF` as the last logical block address, a
    /// medium of 2^64 blocks whose count no `u64` holds.
    ///
    /// Name: provisional.
    #[doc(alias = "RETURNED_LOGICAL_BLOCK_ADDRESS")]
    LastLogicalBlockAddressTooLarge,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Truncated { required, received } => {
                write!(
                    f,
                    "reply truncated: needed {required} bytes, received {received}"
                )
            }
            Self::LengthFieldTooShort { required, stated } => write!(
                f,
                "reply's length field gives {stated} valid bytes, and {required} are needed"
            ),
            Self::UnsupportedResponseCode(code) => {
                write!(f, "unsupported sense data response code {code:#04x}")
            }
            Self::ZeroLogicalBlockLength => f.write_str("logical block length of zero bytes"),
            Self::LastLogicalBlockAddressTooLarge => {
                f.write_str("last logical block address of 2^64 - 1 has no block count")
            }
        }
    }
}

impl core::error::Error for ParseError {}
