//! The standard `INQUIRY` data: what the device is, who made it, and which standard it claims.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-scsi-commands.

use crate::ParseError;
use crate::reply::require;

/// The `PERIPHERAL DEVICE TYPE`, bits 4 to 0 of byte 0: what kind of device the logical unit is.
///
/// The constants are the types a USB mass storage device reports; any five-bit value can arrive.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "PERIPHERAL_DEVICE_TYPE")]
pub struct PeripheralDeviceType(u8);

impl PeripheralDeviceType {
    /// `0x00`, a direct-access block device (`SBC`): a disk, a USB stick, a card reader.
    ///
    /// Name: provisional.
    pub const DIRECT_ACCESS_BLOCK: Self = Self(0x00);
    /// `0x05`, a `CD` or `DVD` device (`MMC`).
    ///
    /// Name: provisional.
    pub const CD_DVD: Self = Self(0x05);
    /// `0x07`, an optical memory device.
    ///
    /// Name: provisional.
    pub const OPTICAL_MEMORY: Self = Self(0x07);
    /// `0x0E`, a simplified direct-access device (`RBC`).
    ///
    /// Name: provisional.
    pub const SIMPLIFIED_DIRECT_ACCESS: Self = Self(0x0E);
    /// `0x1F`, an unknown device type, or no device.
    ///
    /// Name: provisional.
    pub const UNKNOWN_OR_NONE: Self = Self(0x1F);

    /// The five-bit value.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// The `PERIPHERAL QUALIFIER`, bits 7 to 5 of byte 0: whether a device is attached at this logical
/// unit.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "PERIPHERAL_QUALIFIER")]
pub struct PeripheralQualifier(u8);

impl PeripheralQualifier {
    /// `000b`: a device of the reported type is connected to this logical unit.
    ///
    /// Name: provisional.
    pub const CONNECTED: Self = Self(0b000);
    /// `001b`: the logical unit supports the type, and no device is connected now.
    ///
    /// Name: provisional.
    pub const NOT_CONNECTED: Self = Self(0b001);
    /// `011b`: the device server cannot serve a device at this logical unit.
    ///
    /// Name: provisional.
    pub const NOT_SUPPORTED: Self = Self(0b011);

    /// The three-bit value.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// The `VERSION` byte, byte 2: the standard the device claims to follow.
///
/// Only the values below are current; `SPC-4` marks the rest obsolete or reserved, and devices
/// still send them. A device's claim is often wrong in both directions, so a caller that picks a
/// command by it (OpenBSD's `sd` asks `READ CAPACITY (16)` first only above `SPC-2`) also keeps the
/// fallback.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[doc(alias = "VERSION")]
pub struct Version(u8);

impl Version {
    /// `0x00`: the device claims no standard.
    ///
    /// Name: provisional.
    pub const NONE: Self = Self(0x00);
    /// `0x03`: SCSI Primary Commands (`SPC`), `ANSI INCITS` 301-1997.
    ///
    /// Name: provisional.
    #[doc(alias = "SPC")]
    pub const PRIMARY_COMMANDS: Self = Self(0x03);
    /// `0x04`: SCSI Primary Commands - 2 (`SPC-2`).
    ///
    /// Name: provisional.
    #[doc(alias = "SPC-2")]
    pub const PRIMARY_COMMANDS_2: Self = Self(0x04);
    /// `0x05`: SCSI Primary Commands - 3 (`SPC-3`).
    ///
    /// Name: provisional.
    #[doc(alias = "SPC-3")]
    pub const PRIMARY_COMMANDS_3: Self = Self(0x05);
    /// `0x06`: SCSI Primary Commands - 4 (`SPC-4`).
    ///
    /// Name: provisional.
    #[doc(alias = "SPC-4")]
    pub const PRIMARY_COMMANDS_4: Self = Self(0x06);
    /// `0x07`: SCSI Primary Commands - 5 (`SPC-5`).
    ///
    /// Name: provisional.
    #[doc(alias = "SPC-5")]
    pub const PRIMARY_COMMANDS_5: Self = Self(0x07);

    /// The byte's value.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// The standard `INQUIRY` data: the first 36 bytes of the reply to [`crate::command::inquiry`].
///
/// The layout is `SPC-4`'s: byte 0 is the qualifier and type, bit 7 of byte 1 the `RMB` (removable
/// medium) bit, byte 2 the version, bits 3 to 0 of byte 3 the response data format, byte 4 the
/// additional length, bytes 8 to 15 the T10 vendor identification, 16 to 31 the product
/// identification and 32 to 35 the product revision level. The three identification fields are
/// `ASCII` padded with spaces, kept as the device sent them.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[doc(alias = "INQUIRY")]
pub struct StandardInquiryData {
    peripheral_qualifier: PeripheralQualifier,
    peripheral_device_type: PeripheralDeviceType,
    removable: bool,
    version: Version,
    response_data_format: u8,
    additional_length_bytes: u8,
    vendor_identification: [u8; 8],
    product_identification: [u8; 16],
    product_revision_level: [u8; 4],
}

impl StandardInquiryData {
    /// The bytes [`Self::parse`] reads: the standard data through the product revision level.
    ///
    /// Name: provisional.
    pub const LENGTH_BYTES: usize = 36;

    /// Parse the standard `INQUIRY` data the device sent.
    ///
    /// `bytes` is what the device returned (the transfer less its residue); bytes past
    /// [`Self::LENGTH_BYTES`] are ignored. Refuses with [`ParseError::Truncated`] when fewer than
    /// 36 arrived. It does not check the `ADDITIONAL LENGTH` field against the bytes, because USB
    /// devices often get it wrong while sending all 36; the field is returned for a caller that
    /// wants it.
    ///
    /// # Errors
    ///
    /// [`ParseError::Truncated`] when `bytes` is shorter than [`Self::LENGTH_BYTES`].
    ///
    /// Name: provisional.
    pub fn parse(bytes: &[u8]) -> Result<Self, ParseError> {
        require(bytes, Self::LENGTH_BYTES)?;
        let mut vendor_identification = [0u8; 8];
        vendor_identification.copy_from_slice(&bytes[8..16]);
        let mut product_identification = [0u8; 16];
        product_identification.copy_from_slice(&bytes[16..32]);
        let mut product_revision_level = [0u8; 4];
        product_revision_level.copy_from_slice(&bytes[32..36]);
        Ok(Self {
            peripheral_qualifier: PeripheralQualifier(bytes[0] >> 5),
            peripheral_device_type: PeripheralDeviceType(bytes[0] & 0x1F),
            removable: bytes[1] & 0x80 != 0,
            version: Version(bytes[2]),
            response_data_format: bytes[3] & 0x0F,
            additional_length_bytes: bytes[4],
            vendor_identification,
            product_identification,
            product_revision_level,
        })
    }

    /// Whether a device is attached at this logical unit, bits 7 to 5 of byte 0.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn peripheral_qualifier(&self) -> PeripheralQualifier {
        self.peripheral_qualifier
    }

    /// The kind of device, bits 4 to 0 of byte 0.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn peripheral_device_type(&self) -> PeripheralDeviceType {
        self.peripheral_device_type
    }

    /// The `RMB` bit: the medium is removable (a card reader, an optical drive, and many USB sticks
    /// that claim it of fixed flash).
    ///
    /// Name: provisional.
    #[doc(alias = "RMB")]
    #[must_use]
    pub const fn is_removable(&self) -> bool {
        self.removable
    }

    /// The standard the device claims, byte 2.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    /// The `RESPONSE DATA FORMAT`, bits 3 to 0 of byte 3: 2 for the `SPC` layout, and often 0 or 1
    /// on a USB device that sends the same layout anyway.
    ///
    /// Name: provisional.
    #[doc(alias = "RESPONSE_DATA_FORMAT")]
    #[must_use]
    pub const fn response_data_format(&self) -> u8 {
        self.response_data_format
    }

    /// The `ADDITIONAL LENGTH`, byte 4: the bytes that follow byte 4, as the device states it.
    ///
    /// Name: provisional.
    #[doc(alias = "ADDITIONAL_LENGTH")]
    #[must_use]
    pub const fn additional_length_bytes(&self) -> u8 {
        self.additional_length_bytes
    }

    /// The T10 `VENDOR IDENTIFICATION`, bytes 8 to 15, space padded.
    ///
    /// Name: provisional.
    #[doc(alias = "T10_VENDOR_IDENTIFICATION")]
    #[must_use]
    pub const fn vendor_identification(&self) -> &[u8; 8] {
        &self.vendor_identification
    }

    /// The `PRODUCT IDENTIFICATION`, bytes 16 to 31, space padded.
    ///
    /// Name: provisional.
    #[doc(alias = "PRODUCT_IDENTIFICATION")]
    #[must_use]
    pub const fn product_identification(&self) -> &[u8; 16] {
        &self.product_identification
    }

    /// The `PRODUCT REVISION LEVEL`, bytes 32 to 35, space padded.
    ///
    /// Name: provisional.
    #[doc(alias = "PRODUCT_REVISION_LEVEL")]
    #[must_use]
    pub const fn product_revision_level(&self) -> &[u8; 4] {
        &self.product_revision_level
    }
}
