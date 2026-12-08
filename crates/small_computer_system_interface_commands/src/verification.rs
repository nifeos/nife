//! The proofs: every parser is total over any reply up to a bound, accepts exactly the replies its
//! layout allows, and reads each field from that field's own bytes.
//!
//! Each harness states the layout directly (offsets, masks, big-endian words), not through the
//! parser's helpers, so a proof is not the code compared with itself. The bounds run a few bytes
//! past each parser's longest read, so the bytes it must ignore are arbitrary too.

use super::*;

/// An arbitrary reply of up to `N` bytes: the length and every byte are the solver's.
fn reply<const N: usize>() -> ([u8; N], usize) {
    let bytes: [u8; N] = kani::any();
    let length: usize = kani::any();
    kani::assume(length <= N);
    (bytes, length)
}

/// Falsification: replayable `crates/small_computer_system_interface_commands/falsifications/verification.inquiry_parse_is_total_and_reads_each_field_from_its_offset.patch`
/// The standard `INQUIRY` parse never panics on any reply up to 40 bytes, accepts exactly the
/// replies of 36 bytes or more, and reads the qualifier, type, `RMB` bit, version, response data
/// format, additional length and the three identification strings from their `SPC-4` offsets.
#[kani::proof]
#[kani::unwind(41)]
fn inquiry_parse_is_total_and_reads_each_field_from_its_offset() {
    let (bytes, length) = reply::<40>();
    let data = &bytes[..length];
    match StandardInquiryData::parse(data) {
        Err(error) => {
            assert!(length < 36);
            assert!(
                error
                    == ParseError::Truncated {
                        required: 36,
                        received: length
                    }
            );
        }
        Ok(parsed) => {
            assert!(length >= 36);
            assert!(parsed.peripheral_qualifier().value() == bytes[0] >> 5);
            assert!(parsed.peripheral_device_type().value() == bytes[0] & 0x1F);
            assert!(parsed.is_removable() == (bytes[1] & 0x80 != 0));
            assert!(parsed.version().value() == bytes[2]);
            assert!(parsed.response_data_format() == bytes[3] & 0x0F);
            assert!(parsed.additional_length_bytes() == bytes[4]);
            assert!(parsed.vendor_identification()[..] == bytes[8..16]);
            assert!(parsed.product_identification()[..] == bytes[16..32]);
            assert!(parsed.product_revision_level()[..] == bytes[32..36]);
        }
    }
}

/// Falsification: replayable `crates/small_computer_system_interface_commands/falsifications/verification.read_capacity_10_parse_is_total_and_sends_the_sentinel_to_read_capacity_16.patch`
/// The `READ CAPACITY (10)` parse never panics on any reply up to 10 bytes. It accepts exactly the
/// replies of 8 bytes or more whose block length (bytes 4 to 7) is not zero. A last address
/// (bytes 0 to 3) of `0xFFFF_FFFF` answers `NeedsReadCapacity16`, and any other is the capacity,
/// read big-endian.
#[kani::proof]
#[kani::unwind(11)]
fn read_capacity_10_parse_is_total_and_sends_the_sentinel_to_read_capacity_16() {
    let (bytes, length) = reply::<10>();
    let result = ReadCapacity10Data::parse(&bytes[..length]);
    if length < 8 {
        assert!(
            result
                == Err(ParseError::Truncated {
                    required: 8,
                    received: length
                })
        );
        return;
    }
    let last = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let block = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    match result {
        Err(error) => {
            assert!(block == 0);
            assert!(error == ParseError::ZeroLogicalBlockLength);
        }
        Ok(ReadCapacity10Data::NeedsReadCapacity16) => {
            assert!(block != 0);
            assert!(last == u32::MAX);
        }
        Ok(ReadCapacity10Data::Capacity(capacity)) => {
            assert!(block != 0 && last != u32::MAX);
            assert!(capacity.last_logical_block_address() == u64::from(last));
            assert!(capacity.logical_block_count() == u64::from(last) + 1);
            assert!(capacity.logical_block_length_bytes() == block);
        }
    }
}

/// Falsification: replayable `crates/small_computer_system_interface_commands/falsifications/verification.read_capacity_16_parse_is_total_and_its_block_count_never_overflows.patch`
/// The `READ CAPACITY (16)` parse never panics on any reply up to 16 bytes. It accepts exactly the
/// replies of 12 bytes or more whose block length (bytes 8 to 11) is not zero and whose last
/// address (bytes 0 to 7) is not `u64::MAX`, reads both big-endian, and its block count is the
/// last address plus one, which then cannot overflow.
#[kani::proof]
#[kani::unwind(17)]
fn read_capacity_16_parse_is_total_and_its_block_count_never_overflows() {
    let (bytes, length) = reply::<16>();
    let result = Capacity::from_read_capacity_16(&bytes[..length]);
    if length < 12 {
        assert!(
            result
                == Err(ParseError::Truncated {
                    required: 12,
                    received: length
                })
        );
        return;
    }
    let last = u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    let block = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    match result {
        Err(ParseError::ZeroLogicalBlockLength) => assert!(block == 0),
        Err(ParseError::LastLogicalBlockAddressTooLarge) => {
            assert!(block != 0 && last == u64::MAX);
        }
        Err(_) => panic!("no other refusal"),
        Ok(capacity) => {
            assert!(block != 0 && last != u64::MAX);
            assert!(capacity.last_logical_block_address() == last);
            assert!(capacity.logical_block_count() == last + 1);
            assert!(capacity.logical_block_length_bytes() == block);
        }
    }
}

/// Falsification: replayable `crates/small_computer_system_interface_commands/falsifications/verification.sense_parse_is_total_and_reads_each_format_from_its_own_offsets.patch`
/// The sense data parse never panics on any reply up to 20 bytes. It accepts only response codes
/// `0x70` to `0x73` (bits 6 to 0 of byte 0). Fixed format is accepted exactly when 14 bytes
/// arrived and the additional sense length (byte 7) covers byte 13, and reads the key from byte 2
/// and the additional sense from bytes 12 and 13. Descriptor format is accepted exactly when 8
/// bytes arrived, and reads the key from byte 1 and the additional sense from bytes 2 and 3.
#[kani::proof]
#[kani::unwind(21)]
fn sense_parse_is_total_and_reads_each_format_from_its_own_offsets() {
    let (bytes, length) = reply::<20>();
    let result = SenseData::parse(&bytes[..length]);
    if length == 0 {
        assert!(
            result
                == Err(ParseError::Truncated {
                    required: 8,
                    received: 0
                })
        );
        return;
    }
    let code = bytes[0] & 0x7F;
    if !(0x70..=0x73).contains(&code) {
        assert!(result == Err(ParseError::UnsupportedResponseCode(code)));
        return;
    }
    let fixed = code <= 0x71;
    let accepted = if fixed {
        length >= 14 && usize::from(bytes[7]) >= 6
    } else {
        length >= 8
    };
    assert!(result.is_ok() == accepted);
    if let Ok(sense) = result {
        assert!(sense.is_deferred() == (code & 1 == 1));
        if fixed {
            assert!(sense.format() == SenseFormat::Fixed);
            assert!(sense.sense_key().value() == bytes[2] & 0x0F);
            assert!(sense.additional_sense() == AdditionalSense::new(bytes[12], bytes[13]));
        } else {
            assert!(sense.format() == SenseFormat::Descriptor);
            assert!(sense.sense_key().value() == bytes[1] & 0x0F);
            assert!(sense.additional_sense() == AdditionalSense::new(bytes[2], bytes[3]));
        }
    }
}

/// Falsification: replayable `crates/small_computer_system_interface_commands/falsifications/verification.mode_parameter_headers_are_total_and_read_write_protect_from_the_device_specific_byte.patch`
/// Both mode parameter header parses never panic on any reply up to 10 bytes. `MODE SENSE (6)`'s
/// accepts exactly 4 bytes or more with a mode data length (byte 0) of at least 3, and reads
/// write protect from bit 7 of byte 2. `MODE SENSE (10)`'s accepts exactly 8 bytes or more with a
/// mode data length (bytes 0 and 1) of at least 6, and reads write protect from bit 7 of byte 3.
#[kani::proof]
#[kani::unwind(11)]
fn mode_parameter_headers_are_total_and_read_write_protect_from_the_device_specific_byte() {
    let (bytes, length) = reply::<10>();
    let data = &bytes[..length];

    let short = ModeParameterHeader::from_mode_sense_6(data);
    assert!(short.is_ok() == (length >= 4 && bytes[0] >= 3));
    if let Ok(header) = short {
        assert!(header.is_write_protected() == (bytes[2] & 0x80 != 0));
        assert!(header.medium_type() == bytes[1]);
        assert!(header.block_descriptor_length_bytes() == u16::from(bytes[3]));
    }

    let long = ModeParameterHeader::from_mode_sense_10(data);
    let stated = u16::from_be_bytes([bytes[0], bytes[1]]);
    assert!(long.is_ok() == (length >= 8 && stated >= 6));
    if let Ok(header) = long {
        assert!(header.is_write_protected() == (bytes[3] & 0x80 != 0));
        assert!(header.medium_type() == bytes[2]);
        assert!(header.has_long_logical_block_addresses() == (bytes[4] & 1 != 0));
        assert!(header.block_descriptor_length_bytes() == u16::from_be_bytes([bytes[6], bytes[7]]));
    }
}
