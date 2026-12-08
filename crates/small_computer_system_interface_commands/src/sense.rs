//! Sense data: why a command ended in `CHECK CONDITION`, in fixed or descriptor format.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-scsi-commands.

use crate::ParseError;
use crate::reply::require;

/// The two sense data layouts `SPC-4` defines.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SenseFormat {
    /// Fixed format, response codes `0x70` and `0x71`: 18 bytes or more, the sense key in byte 2
    /// and the additional sense code and qualifier in bytes 12 and 13.
    ///
    /// Name: provisional.
    Fixed,
    /// Descriptor format, response codes `0x72` and `0x73`: an 8-byte header holding the sense key
    /// and the additional sense code and qualifier, then descriptors.
    ///
    /// Name: provisional.
    Descriptor,
}

/// The `SENSE KEY`, four bits: the class of the condition.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "SENSE_KEY")]
pub struct SenseKey(u8);

impl SenseKey {
    /// `0x0`: nothing to report.
    ///
    /// Name: provisional.
    pub const NO_SENSE: Self = Self(0x0);
    /// `0x1`: the command succeeded after the device recovered from an error.
    ///
    /// Name: provisional.
    pub const RECOVERED_ERROR: Self = Self(0x1);
    /// `0x2`: the logical unit cannot be accessed now (no medium, spinning up).
    ///
    /// Name: provisional.
    pub const NOT_READY: Self = Self(0x2);
    /// `0x3`: the medium has a flaw, or its data cannot be recovered.
    ///
    /// Name: provisional.
    pub const MEDIUM_ERROR: Self = Self(0x3);
    /// `0x4`: the device failed.
    ///
    /// Name: provisional.
    pub const HARDWARE_ERROR: Self = Self(0x4);
    /// `0x5`: the command or one of its fields is not supported or not valid.
    ///
    /// Name: provisional.
    pub const ILLEGAL_REQUEST: Self = Self(0x5);
    /// `0x6`: the device reports an event (a reset, a medium change); retry the command.
    ///
    /// Name: provisional.
    pub const UNIT_ATTENTION: Self = Self(0x6);
    /// `0x7`: the medium is protected against the access (write protected).
    ///
    /// Name: provisional.
    pub const DATA_PROTECT: Self = Self(0x7);
    /// `0x8`: a write-once medium met blank or written data.
    ///
    /// Name: provisional.
    pub const BLANK_CHECK: Self = Self(0x8);
    /// `0x9`: vendor specific.
    ///
    /// Name: provisional.
    pub const VENDOR_SPECIFIC: Self = Self(0x9);
    /// `0xA`: a copy command was aborted.
    ///
    /// Name: provisional.
    pub const COPY_ABORTED: Self = Self(0xA);
    /// `0xB`: the device aborted the command; retrying may succeed.
    ///
    /// Name: provisional.
    pub const ABORTED_COMMAND: Self = Self(0xB);
    /// `0xD`: a buffered device reached the end of its partition with data left.
    ///
    /// Name: provisional.
    pub const VOLUME_OVERFLOW: Self = Self(0xD);
    /// `0xE`: source data did not match data read from the medium.
    ///
    /// Name: provisional.
    pub const MISCOMPARE: Self = Self(0xE);
    /// `0xF`: a command completed with its sense data reported.
    ///
    /// Name: provisional.
    pub const COMPLETED: Self = Self(0xF);

    /// The four-bit value.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// The `ADDITIONAL SENSE CODE` and `ADDITIONAL SENSE CODE QUALIFIER`: the condition itself.
///
/// The constants are those a USB mass storage driver acts on; `SPC-4`'s table of additional sense
/// codes holds the rest.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "ASC")]
#[doc(alias = "ASCQ")]
pub struct AdditionalSense {
    code: u8,
    qualifier: u8,
}

impl AdditionalSense {
    /// `00h/00h`: no additional sense information.
    ///
    /// Name: provisional.
    pub const NONE: Self = Self::new(0x00, 0x00);
    /// `04h/01h`: `LOGICAL UNIT IS IN PROCESS OF BECOMING READY`.
    ///
    /// Name: provisional.
    pub const BECOMING_READY: Self = Self::new(0x04, 0x01);
    /// `11h/00h`: `UNRECOVERED READ ERROR`.
    ///
    /// Name: provisional.
    pub const UNRECOVERED_READ_ERROR: Self = Self::new(0x11, 0x00);
    /// `20h/00h`: `INVALID COMMAND OPERATION CODE`.
    ///
    /// Name: provisional.
    pub const INVALID_COMMAND_OPERATION_CODE: Self = Self::new(0x20, 0x00);
    /// `21h/00h`: `LOGICAL BLOCK ADDRESS OUT OF RANGE`.
    ///
    /// Name: provisional.
    pub const LOGICAL_BLOCK_ADDRESS_OUT_OF_RANGE: Self = Self::new(0x21, 0x00);
    /// `24h/00h`: `INVALID FIELD IN CDB`.
    ///
    /// Name: provisional.
    #[doc(alias = "INVALID_FIELD_IN_CDB")]
    pub const INVALID_FIELD_IN_COMMAND_DESCRIPTOR_BLOCK: Self = Self::new(0x24, 0x00);
    /// `27h/00h`: `WRITE PROTECTED`.
    ///
    /// Name: provisional.
    pub const WRITE_PROTECTED: Self = Self::new(0x27, 0x00);
    /// `28h/00h`: `NOT READY TO READY CHANGE`, `MEDIUM MAY HAVE CHANGED`.
    ///
    /// Name: provisional.
    pub const MEDIUM_MAY_HAVE_CHANGED: Self = Self::new(0x28, 0x00);
    /// `29h/00h`: `POWER ON, RESET, OR BUS DEVICE RESET OCCURRED`.
    ///
    /// Name: provisional.
    pub const POWER_ON_OR_RESET: Self = Self::new(0x29, 0x00);
    /// `3Ah/00h`: `MEDIUM NOT PRESENT`. Qualifiers 01h to 04h add the tray's state.
    ///
    /// Name: provisional.
    pub const MEDIUM_NOT_PRESENT: Self = Self::new(0x3A, 0x00);

    /// The pair `code`, `qualifier`.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn new(code: u8, qualifier: u8) -> Self {
        Self { code, qualifier }
    }

    /// The `ADDITIONAL SENSE CODE`.
    ///
    /// Name: provisional.
    #[doc(alias = "ADDITIONAL_SENSE_CODE")]
    #[must_use]
    pub const fn code(self) -> u8 {
        self.code
    }

    /// The `ADDITIONAL SENSE CODE QUALIFIER`.
    ///
    /// Name: provisional.
    #[doc(alias = "ADDITIONAL_SENSE_CODE_QUALIFIER")]
    #[must_use]
    pub const fn qualifier(self) -> u8 {
        self.qualifier
    }
}

/// Sense data: the format, whether it is deferred, the sense key and the additional sense.
///
/// Parsed from the reply to [`crate::command::request_sense`], or from the sense bytes a
/// transport returns with a failed command.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "SENSE_DATA")]
pub struct SenseData {
    format: SenseFormat,
    deferred: bool,
    sense_key: SenseKey,
    additional_sense: AdditionalSense,
}

impl SenseData {
    /// The bytes fixed-format sense data must hold for [`Self::parse`]: through the additional
    /// sense code qualifier, byte 13.
    ///
    /// Name: provisional.
    pub const FIXED_LENGTH_BYTES: usize = 14;
    /// The bytes descriptor-format sense data must hold for [`Self::parse`]: its header.
    ///
    /// Name: provisional.
    pub const DESCRIPTOR_HEADER_LENGTH_BYTES: usize = 8;

    /// Parse sense data in either format.
    ///
    /// Bits 6 to 0 of byte 0 are the `RESPONSE CODE`: `0x70` (current) or `0x71` (deferred) for
    /// fixed format, `0x72` or `0x73` for descriptor format. Fixed format reads the sense key from
    /// bits 3 to 0 of byte 2 and the additional sense from bytes 12 and 13, and checks that the
    /// `ADDITIONAL SENSE LENGTH` in byte 7 covers them. Descriptor format reads the sense key from
    /// bits 3 to 0 of byte 1 and the additional sense from bytes 2 and 3; its descriptors are not
    /// read.
    ///
    /// # Errors
    ///
    /// [`ParseError::Truncated`] when `bytes` ends before the fields the format needs (an empty
    /// `bytes` asks for the descriptor header's 8), [`ParseError::LengthFieldTooShort`] when the
    /// fixed format's additional sense length ends before byte 13, and
    /// [`ParseError::UnsupportedResponseCode`] for any other response code, `0x7F` included.
    ///
    /// Name: provisional.
    pub fn parse(bytes: &[u8]) -> Result<Self, ParseError> {
        require(bytes, 1).map_err(|_| ParseError::Truncated {
            required: Self::DESCRIPTOR_HEADER_LENGTH_BYTES,
            received: 0,
        })?;
        let response_code = bytes[0] & 0x7F;
        let (format, deferred) = match response_code {
            0x70 => (SenseFormat::Fixed, false),
            0x71 => (SenseFormat::Fixed, true),
            0x72 => (SenseFormat::Descriptor, false),
            0x73 => (SenseFormat::Descriptor, true),
            other => return Err(ParseError::UnsupportedResponseCode(other)),
        };
        let (sense_key, code, qualifier) = match format {
            SenseFormat::Fixed => {
                require(bytes, Self::FIXED_LENGTH_BYTES)?;
                let stated = 8 + usize::from(bytes[7]);
                if stated < Self::FIXED_LENGTH_BYTES {
                    return Err(ParseError::LengthFieldTooShort {
                        required: Self::FIXED_LENGTH_BYTES,
                        stated,
                    });
                }
                (bytes[2] & 0x0F, bytes[12], bytes[13])
            }
            SenseFormat::Descriptor => {
                require(bytes, Self::DESCRIPTOR_HEADER_LENGTH_BYTES)?;
                (bytes[1] & 0x0F, bytes[2], bytes[3])
            }
        };
        Ok(Self {
            format,
            deferred,
            sense_key: SenseKey(sense_key),
            additional_sense: AdditionalSense::new(code, qualifier),
        })
    }

    /// The layout the device used.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn format(&self) -> SenseFormat {
        self.format
    }

    /// Whether the sense data reports a deferred error (an earlier command's, such as a cached
    /// write that failed later), not the command it arrived with.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn is_deferred(&self) -> bool {
        self.deferred
    }

    /// The sense key.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn sense_key(&self) -> SenseKey {
        self.sense_key
    }

    /// The additional sense code and qualifier.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn additional_sense(&self) -> AdditionalSense {
        self.additional_sense
    }
}
