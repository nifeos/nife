//! Host tests: each command block and each reply laid out by hand from the `SPC-4` and `SBC-3`
//! tables.

use crate::command::{self, MediumRemoval, PageCode, PageControl, StartStop};
use crate::*;

#[test]
fn six_byte_commands_match_their_tables() {
    assert_eq!(command::test_unit_ready(), [0x00, 0, 0, 0, 0, 0]);
    assert_eq!(command::inquiry(36), [0x12, 0, 0, 0x00, 36, 0]);
    assert_eq!(command::inquiry(0x0102), [0x12, 0, 0, 0x01, 0x02, 0]);
    assert_eq!(
        command::request_sense(18, SenseFormat::Fixed),
        [0x03, 0, 0, 0, 18, 0]
    );
    assert_eq!(
        command::request_sense(252, SenseFormat::Descriptor),
        [0x03, 1, 0, 0, 252, 0]
    );
    assert_eq!(
        command::start_stop_unit(StartStop::Stop, false),
        [0x1B, 0, 0, 0, 0b00, 0]
    );
    assert_eq!(
        command::start_stop_unit(StartStop::Start, true),
        [0x1B, 1, 0, 0, 0b01, 0]
    );
    assert_eq!(
        command::start_stop_unit(StartStop::Eject, false),
        [0x1B, 0, 0, 0, 0b10, 0]
    );
    assert_eq!(
        command::start_stop_unit(StartStop::Load, false),
        [0x1B, 0, 0, 0, 0b11, 0]
    );
    assert_eq!(
        command::prevent_allow_medium_removal(MediumRemoval::Allow),
        [0x1E, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        command::prevent_allow_medium_removal(MediumRemoval::Prevent),
        [0x1E, 0, 0, 0, 1, 0]
    );
}

#[test]
fn mode_sense_places_page_control_page_and_disable_block_descriptors() {
    // Byte 1 bit 3 is DBD; byte 2 is PC in bits 7-6 and the page code in bits 5-0.
    assert_eq!(
        command::mode_sense_6(
            PageControl::Current,
            PageCode::VENDOR_SPECIFIC,
            0,
            192,
            false
        ),
        [0x1A, 0x00, 0x00, 0x00, 192, 0]
    );
    assert_eq!(
        command::mode_sense_6(PageControl::Saved, PageCode::ALL, 0xFF, 4, true),
        [0x1A, 0x08, 0xFF, 0xFF, 4, 0]
    );
    assert_eq!(
        command::mode_sense_10(PageControl::Changeable, PageCode::CACHING, 0, 0x0120, true),
        [0x5A, 0x08, 0x48, 0x00, 0, 0, 0, 0x01, 0x20, 0]
    );
    assert_eq!(
        command::mode_sense_10(PageControl::Default, PageCode::ALL, 0, 8, false)[2],
        0xBF
    );
    assert_eq!(PageCode::new(0x3F), Some(PageCode::ALL));
    assert_eq!(PageCode::new(0x40), None);
}

#[test]
fn ten_byte_commands_carry_the_big_endian_block_and_count() {
    assert_eq!(
        command::read_capacity_10(),
        [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        command::read_10(0x0102_0304, 0x0506),
        [0x28, 0, 0x01, 0x02, 0x03, 0x04, 0, 0x05, 0x06, 0]
    );
    assert_eq!(
        command::write_10(0xFFFF_FFFE, 1),
        [0x2A, 0, 0xFF, 0xFF, 0xFF, 0xFE, 0, 0x00, 0x01, 0]
    );
    assert_eq!(
        command::synchronize_cache_10(0, 0, false),
        [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        command::synchronize_cache_10(0x10, 0x20, true),
        [0x35, 0x02, 0, 0, 0, 0x10, 0, 0, 0x20, 0]
    );
}

#[test]
fn sixteen_byte_commands_carry_the_big_endian_block_and_count() {
    assert_eq!(
        command::read_16(0x0102_0304_0506_0708, 0x090A_0B0C),
        [0x88, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 0]
    );
    assert_eq!(
        command::write_16(u64::MAX - 1, 8),
        [
            0x8A, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE, 0, 0, 0, 8, 0, 0
        ]
    );
    assert_eq!(
        command::read_capacity_16(32),
        [0x9E, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0]
    );
}

/// The standard `INQUIRY` data of a removable direct-access device claiming `SPC-4`.
fn inquiry_reply() -> [u8; 36] {
    let mut data = [0u8; 36];
    data[0] = 0x00; // connected, direct access
    data[1] = 0x80; // RMB
    data[2] = 0x06; // SPC-4
    data[3] = 0x02; // response data format 2
    data[4] = 31; // additional length: 36 - 5
    data[8..16].copy_from_slice(b"Generic ");
    data[16..32].copy_from_slice(b"Flash Disk      ");
    data[32..36].copy_from_slice(b"8.07");
    data
}

#[test]
fn inquiry_reads_each_field_from_its_offset() {
    let parsed = StandardInquiryData::parse(&inquiry_reply()).unwrap();
    assert_eq!(
        parsed.peripheral_qualifier(),
        PeripheralQualifier::CONNECTED
    );
    assert_eq!(
        parsed.peripheral_device_type(),
        PeripheralDeviceType::DIRECT_ACCESS_BLOCK
    );
    assert!(parsed.is_removable());
    assert_eq!(parsed.version(), Version::PRIMARY_COMMANDS_4);
    assert_eq!(parsed.response_data_format(), 2);
    assert_eq!(parsed.additional_length_bytes(), 31);
    assert_eq!(parsed.vendor_identification(), b"Generic ");
    assert_eq!(parsed.product_identification(), b"Flash Disk      ");
    assert_eq!(parsed.product_revision_level(), b"8.07");
}

#[test]
fn inquiry_splits_qualifier_from_type() {
    let mut data = inquiry_reply();
    data[0] = 0x7F; // qualifier 011b, type 1Fh: no device at this logical unit
    data[1] = 0x00;
    let parsed = StandardInquiryData::parse(&data).unwrap();
    assert_eq!(
        parsed.peripheral_qualifier(),
        PeripheralQualifier::NOT_SUPPORTED
    );
    assert_eq!(
        parsed.peripheral_device_type(),
        PeripheralDeviceType::UNKNOWN_OR_NONE
    );
    assert!(!parsed.is_removable());
}

#[test]
fn inquiry_refuses_a_short_reply_and_ignores_extra_bytes() {
    let data = inquiry_reply();
    assert_eq!(
        StandardInquiryData::parse(&data[..35]),
        Err(ParseError::Truncated {
            required: 36,
            received: 35
        })
    );
    assert_eq!(
        StandardInquiryData::parse(&[]),
        Err(ParseError::Truncated {
            required: 36,
            received: 0
        })
    );
    let mut long = [0xAAu8; 96];
    long[..36].copy_from_slice(&data);
    assert_eq!(
        StandardInquiryData::parse(&long),
        StandardInquiryData::parse(&data)
    );
}

#[test]
fn read_capacity_10_reads_a_sixteen_gigabyte_stick() {
    // 30_310_400 blocks of 512 bytes: last address 30_310_399 = 0x01CE_7FFF.
    let reply = [0x01, 0xCE, 0x7F, 0xFF, 0x00, 0x00, 0x02, 0x00];
    let ReadCapacity10Data::Capacity(capacity) = ReadCapacity10Data::parse(&reply).unwrap() else {
        panic!("a 32-bit capacity");
    };
    assert_eq!(capacity.last_logical_block_address(), 30_310_399);
    assert_eq!(capacity.logical_block_count(), 30_310_400);
    assert_eq!(capacity.logical_block_length_bytes(), 512);
}

#[test]
fn read_capacity_10_sends_a_large_medium_to_read_capacity_16() {
    let reply = [0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x10, 0x00];
    assert_eq!(
        ReadCapacity10Data::parse(&reply),
        Ok(ReadCapacity10Data::NeedsReadCapacity16)
    );
    // 0xFFFF_FFFE is still a capacity: 2^32 - 1 blocks.
    let reply = [0xFF, 0xFF, 0xFF, 0xFE, 0x00, 0x00, 0x02, 0x00];
    assert!(
        matches!(ReadCapacity10Data::parse(&reply), Ok(ReadCapacity10Data::Capacity(c))
        if c.logical_block_count() == 0xFFFF_FFFF)
    );
}

#[test]
fn read_capacity_10_refuses_short_and_zero_length_replies() {
    assert_eq!(
        ReadCapacity10Data::parse(&[0; 7]),
        Err(ParseError::Truncated {
            required: 8,
            received: 7
        })
    );
    assert_eq!(
        ReadCapacity10Data::parse(&[0, 0, 0, 1, 0, 0, 0, 0]),
        Err(ParseError::ZeroLogicalBlockLength)
    );
    assert_eq!(
        ReadCapacity10Data::parse(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]),
        Err(ParseError::ZeroLogicalBlockLength)
    );
}

#[test]
fn read_capacity_16_reads_its_first_twelve_bytes() {
    let mut reply = [0u8; 32];
    reply[..8].copy_from_slice(&0x0000_0001_D1C0_BEAFu64.to_be_bytes());
    reply[8..12].copy_from_slice(&4096u32.to_be_bytes());
    reply[13] = 0x03; // logical blocks per physical block exponent: not read
    let capacity = Capacity::from_read_capacity_16(&reply).unwrap();
    assert_eq!(capacity.last_logical_block_address(), 0x0000_0001_D1C0_BEAF);
    assert_eq!(capacity.logical_block_count(), 0x0000_0001_D1C0_BEB0);
    assert_eq!(capacity.logical_block_length_bytes(), 4096);
    assert_eq!(Capacity::from_read_capacity_16(&reply[..12]), Ok(capacity));
}

#[test]
fn read_capacity_16_refuses_what_has_no_block_count() {
    assert_eq!(
        Capacity::from_read_capacity_16(&[0; 11]),
        Err(ParseError::Truncated {
            required: 12,
            received: 11
        })
    );
    let mut reply = [0xFFu8; 12];
    assert_eq!(
        Capacity::from_read_capacity_16(&reply),
        Err(ParseError::LastLogicalBlockAddressTooLarge)
    );
    reply[8..12].fill(0);
    assert_eq!(
        Capacity::from_read_capacity_16(&reply),
        Err(ParseError::ZeroLogicalBlockLength)
    );
}

/// Fixed-format sense data, 18 bytes: `NOT READY`, `MEDIUM NOT PRESENT`.
fn fixed_sense() -> [u8; 18] {
    let mut data = [0u8; 18];
    data[0] = 0xF0; // VALID, current, fixed
    data[2] = 0x02; // NOT READY
    data[7] = 10; // additional sense length: 18 - 8
    data[12] = 0x3A;
    data[13] = 0x00;
    data
}

#[test]
fn fixed_sense_reads_key_and_additional_sense() {
    let sense = SenseData::parse(&fixed_sense()).unwrap();
    assert_eq!(sense.format(), SenseFormat::Fixed);
    assert!(!sense.is_deferred());
    assert_eq!(sense.sense_key(), SenseKey::NOT_READY);
    assert_eq!(
        sense.additional_sense(),
        AdditionalSense::MEDIUM_NOT_PRESENT
    );

    let mut deferred = fixed_sense();
    deferred[0] = 0x71;
    deferred[2] = 0xE3; // FILEMARK, EOM, ILI set above a MEDIUM ERROR
    deferred[12] = 0x11;
    let sense = SenseData::parse(&deferred).unwrap();
    assert!(sense.is_deferred());
    assert_eq!(sense.sense_key(), SenseKey::MEDIUM_ERROR);
    assert_eq!(
        sense.additional_sense(),
        AdditionalSense::UNRECOVERED_READ_ERROR
    );
}

#[test]
fn fixed_sense_refuses_what_ends_before_byte_13() {
    let data = fixed_sense();
    assert_eq!(
        SenseData::parse(&data[..13]),
        Err(ParseError::Truncated {
            required: 14,
            received: 13
        })
    );
    let mut short = fixed_sense();
    short[7] = 5;
    assert_eq!(
        SenseData::parse(&short),
        Err(ParseError::LengthFieldTooShort {
            required: 14,
            stated: 13
        })
    );
    short[7] = 6;
    assert!(SenseData::parse(&short[..14]).is_ok());
}

#[test]
fn descriptor_sense_reads_its_header() {
    // UNIT ATTENTION, POWER ON OR RESET, no descriptors.
    let data = [0x72, 0x06, 0x29, 0x00, 0, 0, 0, 0];
    let sense = SenseData::parse(&data).unwrap();
    assert_eq!(sense.format(), SenseFormat::Descriptor);
    assert!(!sense.is_deferred());
    assert_eq!(sense.sense_key(), SenseKey::UNIT_ATTENTION);
    assert_eq!(sense.additional_sense(), AdditionalSense::POWER_ON_OR_RESET);
    assert_eq!(sense.additional_sense().code(), 0x29);

    let deferred = [0x73, 0xF7, 0x27, 0x00, 0, 0, 0, 0];
    let sense = SenseData::parse(&deferred).unwrap();
    assert!(sense.is_deferred());
    assert_eq!(sense.sense_key(), SenseKey::DATA_PROTECT);
    assert_eq!(sense.additional_sense(), AdditionalSense::WRITE_PROTECTED);
    assert_eq!(
        SenseData::parse(&data[..7]),
        Err(ParseError::Truncated {
            required: 8,
            received: 7
        })
    );
}

#[test]
fn sense_refuses_other_response_codes_and_nothing() {
    assert_eq!(
        SenseData::parse(&[]),
        Err(ParseError::Truncated {
            required: 8,
            received: 0
        })
    );
    assert_eq!(
        SenseData::parse(&[0x7F; 18]),
        Err(ParseError::UnsupportedResponseCode(0x7F))
    );
    assert_eq!(
        SenseData::parse(&[0x00; 18]),
        Err(ParseError::UnsupportedResponseCode(0x00))
    );
    // Bit 7 is VALID in fixed format, not part of the response code.
    assert_eq!(
        SenseData::parse(&[0xF4; 18]),
        Err(ParseError::UnsupportedResponseCode(0x74))
    );
}

#[test]
fn mode_sense_6_header_reads_write_protect() {
    let header = ModeParameterHeader::from_mode_sense_6(&[0x03, 0x00, 0x80, 0x00]).unwrap();
    assert!(header.is_write_protected());
    assert_eq!(header.mode_data_length_bytes(), 3);
    assert_eq!(header.device_specific_parameter(), 0x80);
    assert_eq!(header.block_descriptor_length_bytes(), 0);
    assert!(!header.has_long_logical_block_addresses());

    let header =
        ModeParameterHeader::from_mode_sense_6(&[0x0B, 0x05, 0x10, 0x08, 0xAA, 0xAA]).unwrap();
    assert!(!header.is_write_protected());
    assert_eq!(header.medium_type(), 0x05);
    assert_eq!(header.block_descriptor_length_bytes(), 8);
}

#[test]
fn mode_sense_6_header_refuses_short_replies_and_lengths() {
    assert_eq!(
        ModeParameterHeader::from_mode_sense_6(&[0x03, 0, 0x80]),
        Err(ParseError::Truncated {
            required: 4,
            received: 3
        })
    );
    assert_eq!(
        ModeParameterHeader::from_mode_sense_6(&[0x02, 0, 0x80, 0]),
        Err(ParseError::LengthFieldTooShort {
            required: 4,
            stated: 3
        })
    );
}

#[test]
fn mode_sense_10_header_reads_write_protect() {
    let reply = [0x00, 0x0E, 0x00, 0x80, 0x01, 0x00, 0x00, 0x10];
    let header = ModeParameterHeader::from_mode_sense_10(&reply).unwrap();
    assert!(header.is_write_protected());
    assert!(header.has_long_logical_block_addresses());
    assert_eq!(header.mode_data_length_bytes(), 14);
    assert_eq!(header.block_descriptor_length_bytes(), 16);
    assert_eq!(
        ModeParameterHeader::from_mode_sense_10(&reply[..7]),
        Err(ParseError::Truncated {
            required: 8,
            received: 7
        })
    );
    assert_eq!(
        ModeParameterHeader::from_mode_sense_10(&[0, 5, 0, 0x80, 0, 0, 0, 0]),
        Err(ParseError::LengthFieldTooShort {
            required: 8,
            stated: 7
        })
    );
}

#[test]
fn errors_display_what_was_wrong() {
    extern crate std;
    use std::string::ToString;
    assert_eq!(
        ParseError::Truncated {
            required: 36,
            received: 4
        }
        .to_string(),
        "reply truncated: needed 36 bytes, received 4"
    );
    assert_eq!(
        ParseError::LengthFieldTooShort {
            required: 14,
            stated: 10
        }
        .to_string(),
        "reply's length field gives 10 valid bytes, and 14 are needed"
    );
    assert_eq!(
        ParseError::UnsupportedResponseCode(0x7F).to_string(),
        "unsupported sense data response code 0x7f"
    );
    assert_eq!(
        ParseError::ZeroLogicalBlockLength.to_string(),
        "logical block length of zero bytes"
    );
    assert_eq!(
        ParseError::LastLogicalBlockAddressTooLarge.to_string(),
        "last logical block address of 2^64 - 1 has no block count"
    );
}

#[test]
fn each_code_answers_the_value_it_was_built_from() {
    assert_eq!(PeripheralQualifier::NOT_SUPPORTED.value(), 0b011);
    assert_eq!(PeripheralDeviceType::UNKNOWN_OR_NONE.value(), 0x1F);
    assert_eq!(Version::PRIMARY_COMMANDS_4.value(), 0x06);
    assert_eq!(SenseKey::NOT_READY.value(), 0x2);
    let sense = AdditionalSense::new(0x3A, 0x02);
    assert_eq!((sense.code(), sense.qualifier()), (0x3A, 0x02));
    assert_eq!(PageCode::ALL.value(), 0x3F);
    assert_eq!(PageCode::new(0x3F), Some(PageCode::ALL));
    assert_eq!(PageCode::new(0x40), None);
}

#[test]
fn mode_sense_10_header_accepts_the_shortest_length_and_a_clear_long_address_bit() {
    // A mode data length of 6 covers exactly the eight-byte header.
    let header =
        ModeParameterHeader::from_mode_sense_10(&[0, 6, 0x00, 0x00, 0xFE, 0, 0, 0]).unwrap();
    assert_eq!(header.mode_data_length_bytes(), 6);
    assert!(!header.has_long_logical_block_addresses());
    assert!(!header.is_write_protected());
}
