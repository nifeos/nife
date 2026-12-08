//! The command descriptor blocks (CDBs): one function per command, each returning the block's
//! bytes.
//!
//! Each function returns an array of the command's own length (6, 10 or 16 bytes), ready for a
//! transport to carry. Every field a function does not take is zero: the `CONTROL` byte, the group
//! number, the protection and cache-control bits (`DPO`, `FUA`, `RDPROTECT`, `WRPROTECT`), and the
//! obsolete logical unit number in byte 1. Multi-byte fields are big-endian. The layouts are
//! `SPC-4`'s (the shared commands) and `SBC-3`'s (the block commands); the commands a USB stick
//! implements are the set the USB mass storage class's "SCSI transparent command set" names.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-scsi-commands.

use crate::sense::SenseFormat;

/// The operation codes, byte 0 of each command descriptor block, as `SPC-4` lists them.
///
/// Name: provisional.
#[doc(alias = "opcode")]
pub mod operation_code {
    /// `TEST UNIT READY`.
    ///
    /// Name: provisional.
    pub const TEST_UNIT_READY: u8 = 0x00;
    /// `REQUEST SENSE`.
    ///
    /// Name: provisional.
    pub const REQUEST_SENSE: u8 = 0x03;
    /// `INQUIRY`.
    ///
    /// Name: provisional.
    pub const INQUIRY: u8 = 0x12;
    /// `MODE SENSE (6)`.
    ///
    /// Name: provisional.
    pub const MODE_SENSE_6: u8 = 0x1A;
    /// `START STOP UNIT`.
    ///
    /// Name: provisional.
    pub const START_STOP_UNIT: u8 = 0x1B;
    /// `PREVENT ALLOW MEDIUM REMOVAL`.
    ///
    /// Name: provisional.
    pub const PREVENT_ALLOW_MEDIUM_REMOVAL: u8 = 0x1E;
    /// `READ CAPACITY (10)`.
    ///
    /// Name: provisional.
    pub const READ_CAPACITY_10: u8 = 0x25;
    /// `READ (10)`.
    ///
    /// Name: provisional.
    pub const READ_10: u8 = 0x28;
    /// `WRITE (10)`.
    ///
    /// Name: provisional.
    pub const WRITE_10: u8 = 0x2A;
    /// `SYNCHRONIZE CACHE (10)`.
    ///
    /// Name: provisional.
    pub const SYNCHRONIZE_CACHE_10: u8 = 0x35;
    /// `MODE SENSE (10)`.
    ///
    /// Name: provisional.
    pub const MODE_SENSE_10: u8 = 0x5A;
    /// `READ (16)`.
    ///
    /// Name: provisional.
    pub const READ_16: u8 = 0x88;
    /// `WRITE (16)`.
    ///
    /// Name: provisional.
    pub const WRITE_16: u8 = 0x8A;
    /// `SERVICE ACTION IN (16)`, whose service action `0x10` is `READ CAPACITY (16)`.
    ///
    /// Name: provisional.
    pub const SERVICE_ACTION_IN_16: u8 = 0x9E;
    /// The service action of `SERVICE ACTION IN (16)` that selects `READ CAPACITY (16)`.
    ///
    /// Name: provisional.
    pub const READ_CAPACITY_16_SERVICE_ACTION: u8 = 0x10;
}

/// `TEST UNIT READY`: ask whether the logical unit can take a medium-access command now.
///
/// No data moves. A device that is not ready answers `CHECK CONDITION`, and `REQUEST SENSE` says
/// why (`NOT READY` with `MEDIUM NOT PRESENT`, or `BECOMING READY`).
///
/// Name: provisional.
#[doc(alias = "TEST_UNIT_READY")]
#[must_use]
pub const fn test_unit_ready() -> [u8; 6] {
    [operation_code::TEST_UNIT_READY, 0, 0, 0, 0, 0]
}

/// `INQUIRY` for the standard `INQUIRY` data (the `EVPD` bit clear, page code zero).
///
/// `allocation_length` is the most bytes the device may return, in bytes 3 and 4 (big-endian). Ask
/// for 36, the length [`crate::StandardInquiryData`] reads: a value of 255 or less puts zero in
/// byte 3, which a device older than `SPC-3` reads as reserved, and some USB devices fail an
/// `INQUIRY` that asks for more than 36.
///
/// Name: provisional.
#[doc(alias = "INQUIRY")]
#[must_use]
pub const fn inquiry(allocation_length: u16) -> [u8; 6] {
    let length = allocation_length.to_be_bytes();
    [operation_code::INQUIRY, 0, 0, length[0], length[1], 0]
}

/// `REQUEST SENSE`: fetch the sense data that says why the last command failed.
///
/// `allocation_length` is the most bytes the device may return (18 holds fixed-format sense, 252
/// the most any format allows). `format` sets the `DESC` bit, asking for descriptor-format sense;
/// a device that does not support it may answer in fixed format anyway, and
/// [`crate::SenseData::parse`] reads either.
///
/// Name: provisional.
#[doc(alias = "REQUEST_SENSE")]
#[must_use]
pub const fn request_sense(allocation_length: u8, format: SenseFormat) -> [u8; 6] {
    let descriptor = match format {
        SenseFormat::Fixed => 0,
        SenseFormat::Descriptor => 1,
    };
    [
        operation_code::REQUEST_SENSE,
        descriptor,
        0,
        0,
        allocation_length,
        0,
    ]
}

/// `READ CAPACITY (10)`: ask the last logical block address and the logical block length.
///
/// The device returns 8 bytes; [`crate::ReadCapacity10Data::parse`] reads them. The logical block
/// address and `PMI` fields are zero, which `SBC-3` requires of a device asked for the whole
/// medium.
///
/// Name: provisional.
#[doc(alias = "READ_CAPACITY")]
#[must_use]
pub const fn read_capacity_10() -> [u8; 10] {
    [operation_code::READ_CAPACITY_10, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

/// `READ CAPACITY (16)`: the same question with a 64-bit address, as `SERVICE ACTION IN (16)`.
///
/// `allocation_length` is the most bytes the device may return, in bytes 10 to 13; `SBC-3` gives
/// the reply 32 bytes, and [`crate::Capacity::from_read_capacity_16`] reads the first 12.
///
/// Name: provisional.
#[doc(alias = "READ_CAPACITY_16")]
#[must_use]
pub const fn read_capacity_16(allocation_length: u32) -> [u8; 16] {
    let length = allocation_length.to_be_bytes();
    [
        operation_code::SERVICE_ACTION_IN_16,
        operation_code::READ_CAPACITY_16_SERVICE_ACTION,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        length[0],
        length[1],
        length[2],
        length[3],
        0,
        0,
    ]
}

/// A 10-byte block: operation code, a 32-bit address in bytes 2 to 5, a 16-bit count in 7 and 8.
const fn ten_byte_block(
    operation: u8,
    byte_1: u8,
    logical_block_address: u32,
    count: u16,
) -> [u8; 10] {
    let block = logical_block_address.to_be_bytes();
    let count = count.to_be_bytes();
    [
        operation, byte_1, block[0], block[1], block[2], block[3], 0, count[0], count[1], 0,
    ]
}

/// A 16-byte block: operation code, a 64-bit address in bytes 2 to 9, a 32-bit count in 10 to 13.
const fn sixteen_byte_block(operation: u8, logical_block_address: u64, count: u32) -> [u8; 16] {
    let a = logical_block_address.to_be_bytes();
    let c = count.to_be_bytes();
    [
        operation, 0, a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], c[0], c[1], c[2], c[3], 0, 0,
    ]
}

/// `READ (10)`: read `transfer_length` logical blocks starting at `logical_block_address`.
///
/// The data-in stage carries `transfer_length` times the logical block length. A transfer length
/// of zero moves no data and is not an error.
///
/// Name: provisional.
#[doc(alias = "READ_10")]
#[must_use]
pub const fn read_10(logical_block_address: u32, transfer_length: u16) -> [u8; 10] {
    ten_byte_block(
        operation_code::READ_10,
        0,
        logical_block_address,
        transfer_length,
    )
}

/// `READ (16)`: `READ (10)` with a 64-bit address and a 32-bit transfer length.
///
/// Name: provisional.
#[doc(alias = "READ_16")]
#[must_use]
pub const fn read_16(logical_block_address: u64, transfer_length: u32) -> [u8; 16] {
    sixteen_byte_block(
        operation_code::READ_16,
        logical_block_address,
        transfer_length,
    )
}

/// `WRITE (10)`: write `transfer_length` logical blocks starting at `logical_block_address`.
///
/// The data-out stage carries `transfer_length` times the logical block length. A transfer length
/// of zero moves no data and is not an error.
///
/// Name: provisional.
#[doc(alias = "WRITE_10")]
#[must_use]
pub const fn write_10(logical_block_address: u32, transfer_length: u16) -> [u8; 10] {
    ten_byte_block(
        operation_code::WRITE_10,
        0,
        logical_block_address,
        transfer_length,
    )
}

/// `WRITE (16)`: `WRITE (10)` with a 64-bit address and a 32-bit transfer length.
///
/// Name: provisional.
#[doc(alias = "WRITE_16")]
#[must_use]
pub const fn write_16(logical_block_address: u64, transfer_length: u32) -> [u8; 16] {
    sixteen_byte_block(
        operation_code::WRITE_16,
        logical_block_address,
        transfer_length,
    )
}

/// `SYNCHRONIZE CACHE (10)`: write the device's cached blocks to the medium.
///
/// `logical_block_address` and `number_of_logical_blocks` name the range; a count of zero means
/// from that address to the end of the medium, so `(0, 0)` flushes everything. `immediate` sets
/// the `IMMED` bit: the device answers before the write completes. Some USB devices refuse this
/// command with `ILLEGAL REQUEST` and need it skipped.
///
/// Name: provisional.
#[doc(alias = "SYNCHRONIZE_CACHE")]
#[must_use]
pub const fn synchronize_cache_10(
    logical_block_address: u32,
    number_of_logical_blocks: u16,
    immediate: bool,
) -> [u8; 10] {
    ten_byte_block(
        operation_code::SYNCHRONIZE_CACHE_10,
        if immediate { 0x02 } else { 0 },
        logical_block_address,
        number_of_logical_blocks,
    )
}

/// A `MODE SENSE` page code: six bits, `0x00` to `0x3F` (`SPC-4`, the mode parameters).
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "PAGE_CODE")]
pub struct PageCode(u8);

impl PageCode {
    /// Page `0x00`, vendor specific. Asking for it returns the header and no defined page, which is
    /// what a caller that wants only the write-protect bit needs, and what USB devices answer most
    /// reliably.
    ///
    /// Name: provisional.
    pub const VENDOR_SPECIFIC: Self = Self(0x00);
    /// Page `0x08`, the caching mode page (`SBC-3`).
    ///
    /// Name: provisional.
    pub const CACHING: Self = Self(0x08);
    /// Page `0x3F`: return all pages.
    ///
    /// Name: provisional.
    pub const ALL: Self = Self(0x3F);

    /// The page code `code`, or `None` when it does not fit in six bits.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn new(code: u8) -> Option<Self> {
        if code <= 0x3F { Some(Self(code)) } else { None }
    }

    /// The page code's value.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// Which values of a mode page `MODE SENSE` returns: the `PC` field of `MODE SENSE` (`SPC-4`).
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "PC")]
pub enum PageControl {
    /// The values in force now. The write-protect bit is in every answer, whichever is asked.
    ///
    /// Name: provisional.
    Current,
    /// A mask of the fields a `MODE SELECT` may change.
    ///
    /// Name: provisional.
    Changeable,
    /// The values the device starts with.
    ///
    /// Name: provisional.
    Default,
    /// The values the device saved.
    ///
    /// Name: provisional.
    Saved,
}

impl PageControl {
    const fn bits(self) -> u8 {
        (match self {
            Self::Current => 0,
            Self::Changeable => 1,
            Self::Default => 2,
            Self::Saved => 3,
        }) << 6
    }
}

/// `MODE SENSE (6)`: ask a mode page, with a four-byte header.
///
/// `page_control` and `page_code` choose the page, `subpage_code` its subpage (zero for none).
/// `allocation_length` is the most bytes the device may return; 4 is the header alone.
/// `disable_block_descriptors` sets the `DBD` bit, asking the device to leave the block descriptors
/// out. [`crate::ModeParameterHeader::from_mode_sense_6`] reads the header the device returns.
///
/// Name: provisional.
#[doc(alias = "MODE_SENSE")]
#[must_use]
pub const fn mode_sense_6(
    page_control: PageControl,
    page_code: PageCode,
    subpage_code: u8,
    allocation_length: u8,
    disable_block_descriptors: bool,
) -> [u8; 6] {
    [
        operation_code::MODE_SENSE_6,
        if disable_block_descriptors { 0x08 } else { 0 },
        page_control.bits() | page_code.0,
        subpage_code,
        allocation_length,
        0,
    ]
}

/// `MODE SENSE (10)`: `MODE SENSE (6)` with an eight-byte header and a 16-bit allocation length.
///
/// The arguments are those of [`mode_sense_6`]. The `LLBAA` bit is clear: the device returns
/// short block descriptors. [`crate::ModeParameterHeader::from_mode_sense_10`] reads the header.
///
/// Name: provisional.
#[doc(alias = "MODE_SENSE_10")]
#[must_use]
pub const fn mode_sense_10(
    page_control: PageControl,
    page_code: PageCode,
    subpage_code: u8,
    allocation_length: u16,
    disable_block_descriptors: bool,
) -> [u8; 10] {
    let length = allocation_length.to_be_bytes();
    [
        operation_code::MODE_SENSE_10,
        if disable_block_descriptors { 0x08 } else { 0 },
        page_control.bits() | page_code.0,
        subpage_code,
        0,
        0,
        0,
        length[0],
        length[1],
        0,
    ]
}

/// What `START STOP UNIT` asks: the `START` and `LOEJ` bits of byte 4 (`SBC-3`).
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StartStop {
    /// Stop the medium (`START` clear, `LOEJ` clear).
    ///
    /// Name: provisional.
    Stop,
    /// Make the medium ready for access (`START` set, `LOEJ` clear).
    ///
    /// Name: provisional.
    Start,
    /// Stop, then eject the medium (`START` clear, `LOEJ` set).
    ///
    /// Name: provisional.
    Eject,
    /// Load the medium, then make it ready (`START` set, `LOEJ` set).
    ///
    /// Name: provisional.
    Load,
}

/// `START STOP UNIT`: start, stop, load or eject the medium.
///
/// `action` sets `START` and `LOEJ`; the `POWER CONDITION` field is zero, so the bits govern.
/// `immediate` sets the `IMMED` bit: the device answers before the operation completes.
///
/// Name: provisional.
#[doc(alias = "START_STOP_UNIT")]
#[must_use]
pub const fn start_stop_unit(action: StartStop, immediate: bool) -> [u8; 6] {
    let bits = match action {
        StartStop::Stop => 0b00,
        StartStop::Start => 0b01,
        StartStop::Eject => 0b10,
        StartStop::Load => 0b11,
    };
    [
        operation_code::START_STOP_UNIT,
        if immediate { 0x01 } else { 0 },
        0,
        0,
        bits,
        0,
    ]
}

/// Whether the medium may be removed: the `PREVENT` field of `PREVENT ALLOW MEDIUM REMOVAL`.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediumRemoval {
    /// The medium may be removed (`PREVENT` `00b`).
    ///
    /// Name: provisional.
    Allow,
    /// The device refuses to release the medium (`PREVENT` `01b`), until allowed again.
    ///
    /// Name: provisional.
    Prevent,
}

/// `PREVENT ALLOW MEDIUM REMOVAL`: lock or unlock the medium in the device (`SPC-4`).
///
/// Many USB devices with fixed media refuse it with `ILLEGAL REQUEST`, which a caller may ignore.
///
/// Name: provisional.
#[doc(alias = "PREVENT_ALLOW_MEDIUM_REMOVAL")]
#[must_use]
pub const fn prevent_allow_medium_removal(removal: MediumRemoval) -> [u8; 6] {
    let prevent = match removal {
        MediumRemoval::Allow => 0,
        MediumRemoval::Prevent => 1,
    };
    [
        operation_code::PREVENT_ALLOW_MEDIUM_REMOVAL,
        0,
        0,
        0,
        prevent,
        0,
    ]
}
