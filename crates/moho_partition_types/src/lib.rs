//! **A name for every partition type a Moho system meets**: its own two and the well-known ones.
//!
//! An entry in a disk's partition table names the kind of partition with a type Globally Unique
//! Identifier (GUID). The two that belong to the Moho system, the data partition and the boot slot,
//! are [`moho_abi::partition_type`]'s, because every program that writes or reads them compiles them
//! in. The well-known types (the Extensible Firmware Interface (EFI) system partition, Linux
//! filesystem and the rest) are in [`globally_unique_id_partition_table::guid::types`]. [`name`]
//! answers for both sets, for the host tools that print a table.
//!
//! Name: ratified 2026-12-01 (UTC): the partitions belong to the Moho system, not to the kernel.

#![no_std]
#![forbid(unsafe_code)]

use globally_unique_id_partition_table::guid::types;
use uuid::Uuid;

/// A short name for a partition type, or `None` for one neither [`moho_abi::partition_type`] nor
/// [`types::name`] holds.
///
/// Answers for the two Moho types, and for every other GUID asks [`types::name`]. It returns
/// `None` rather than a placeholder: a partition tool should print the raw GUID for an unknown
/// type, because that is the string a person can look up.
///
/// Name: provisional.
pub fn name(type_id: Uuid) -> Option<&'static str> {
    match type_id.as_u128() {
        moho_abi::partition_type::MOHO_DATA => Some("Moho data"),
        moho_abi::partition_type::MOHO_BOOT => Some("Moho boot slot"),
        _ => types::name(type_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOHO_DATA: Uuid = Uuid::from_u128(moho_abi::partition_type::MOHO_DATA);
    const MOHO_BOOT: Uuid = Uuid::from_u128(moho_abi::partition_type::MOHO_BOOT);

    /// The values are on every installed disk, so the printed form is pinned here too, where the
    /// `u128` becomes the type a partition table holds.
    #[test]
    fn printing_a_type_constant_gives_its_registered_string() {
        assert_eq!(
            &*MOHO_DATA
                .hyphenated()
                .encode_upper(&mut Uuid::encode_buffer()),
            "EC5CC08B-D749-4434-AC38-A274C50385BA"
        );
        assert_eq!(
            &*MOHO_BOOT
                .hyphenated()
                .encode_upper(&mut Uuid::encode_buffer()),
            "11631EE3-E18F-4AFC-9D7F-171572635629"
        );
    }

    /// Both Moho types say their names, a well-known type still says its own, and an unknown
    /// one says nothing. A deleted arm would hand a person a raw GUID for a partition this system
    /// wrote.
    #[test]
    fn every_known_type_has_its_name() {
        assert_eq!(name(MOHO_DATA), Some("Moho data"));
        assert_eq!(name(MOHO_BOOT), Some("Moho boot slot"));
        assert_eq!(name(types::EFI_SYSTEM), Some("EFI system"));
        assert_eq!(name(Uuid::from_bytes([0xab; 16])), None);
    }

    /// The two types differ from each other and from every well-known type, since a collision would
    /// make a foreign partition look like ours.
    #[test]
    fn the_two_types_collide_with_nothing_named() {
        assert_ne!(MOHO_DATA, MOHO_BOOT);
        for known in [
            types::EFI_SYSTEM,
            types::MICROSOFT_BASIC_DATA,
            types::LINUX_FILESYSTEM,
            types::APPLE_HFS_PLUS,
            types::APPLE_APFS,
        ] {
            assert_ne!(MOHO_DATA, known);
            assert_ne!(MOHO_BOOT, known);
        }
    }
}
