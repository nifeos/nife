//! Reading a reply: the length check every parser makes first, and the big-endian fields after it.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-scsi-commands.

use crate::ParseError;

/// Read a big-endian `u16` at `at`. The caller has checked that `bytes` holds `at + 2` bytes.
pub(crate) fn big_endian_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

/// Read a big-endian `u32` at `at`. The caller has checked that `bytes` holds `at + 4` bytes.
pub(crate) fn big_endian_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Read a big-endian `u64` at `at`. The caller has checked that `bytes` holds `at + 8` bytes.
pub(crate) fn big_endian_u64(bytes: &[u8], at: usize) -> u64 {
    let mut word = [0u8; 8];
    word.copy_from_slice(&bytes[at..at + 8]);
    u64::from_be_bytes(word)
}

/// Refuse `bytes` when it holds fewer than `required` bytes.
pub(crate) fn require(bytes: &[u8], required: usize) -> Result<(), ParseError> {
    if bytes.len() < required {
        return Err(ParseError::Truncated {
            required,
            received: bytes.len(),
        });
    }
    Ok(())
}
