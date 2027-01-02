//! **Replace the installed chooser before the first version 2 slot is written** (milestone 1006
//! (what an OS update writes into a boot slot), part 4; ruled 2026-11-01 (UTC) in
//! `nifeos/record:design/roadmap/1006-what-an-os-update-writes-into-a-slot.md`, question 4).
//!
//! An installed disk holds the chooser at `EFI/BOOT/BOOTX64.EFI`. An old chooser reads only
//! version 1 slot headers, so the first version 2 slot must not be left where it can read it.
//! [`ensure_reads_version_2`] replaces that file with a chooser whose bytes carry
//! [`boot_slot::members::CHOOSER_VERSION_2_LINE`], and leaves an installed chooser that already
//! reads version 2 alone after cleaning up any leftover copy.
//!
//! # The replacement steps
//!
//! 1. Stream-read the installed chooser and check for the version 2 line. A missing chooser is
//!    [`Error::NoChooser`].
//! 2. If it already names version 2, clean up any `BOOTX64.NEW` or `BOOTX64.OLD` leftovers and
//!    return [`Outcome::AlreadyReadsVersion2`].
//! 3. Refuse a new chooser without the line as [`Error::NewChooserReadsVersionOne`].
//! 4. Write the new chooser to `EFI/BOOT/BOOTX64.NEW` and verify its SHA-256 digest.
//! 5. Flush the new data, create `BOOTX64.OLD` as a second name on the old chain, and commit by
//!    rewriting the `BOOTX64.EFI` short entry to the new file's cluster and size in one directory
//!    sector write. Flush again, free the `BOOTX64.NEW` slot, and remove `BOOTX64.OLD` so its
//!    chain and slot are freed.
//! 6. Hash `BOOTX64.EFI` again and return [`Outcome::Replaced`].

//! # The crash model and the three open questions
//!
//! - **Room.** The Extensible Firmware Interface (EFI) system partition holds only the chooser. The new copy is written before the
//!   old chain is freed, and a full volume is refused with `WriteError::VolumeFull` through
//!   [`Error::Write`] before the commit, leaving the old chooser in place.
//! - **File Allocation Table (FAT) rename atomicity.** The commit is one 512-byte directory sector write that rewrites the
//!   old `BOOTX64.EFI` short entry to the new file's first cluster and size. A failure before it
//!   leaves the old chooser at the old name, a failure after it leaves the new chooser at the old
//!   name, and a torn sector write during the commit itself is not survivable, since FAT has no
//!   journal. The device is flushed after the new data is verified and before the commit, and
//!   after the commit before the old chain is freed.
//! - **Unattended machines.** The replacement runs on the updater path with no console and no
//!   person; an error refuses the update before the slot is written, so the old chooser and the
//!   running slot stay.

//! # BUGS
//!
//! - A cut during a replacement leaves the volume's dirty bit set, and may leave clusters
//!   allocated to no file. `file_allocation_table` leaves a volume found dirty as dirty, so no
//!   retry can clear the bit, and a freed chain's table entries may outlive its directory entry.
//! - A power cut that tears the commit's sector write can leave `BOOTX64.EFI` unreadable as
//!   either chooser.
//! - The marker check finds a string in the chooser's bytes and does not prove what code reads; a
//!   chooser that carried the line as data without reading version 2 would pass it. The crate
//!   stores the line masked, so only a chooser built from a program that prints it can
//!   pass in practice, but the check is still a byte search. `core::hint::black_box` is a hint to
//!   the compiler and not a guarantee, and nothing checks a built program for the plain line.
//! - A device that loses or reorders unflushed writes at a power cut can make one retry fail with
//!   a broken chain (`Error::Write`), before the commit or after it. The next retry succeeds, and
//!   clusters may stay allocated. The old or the new chooser stays readable.
//!
//! Name: provisional. The crate, [`CHOOSER_PATH`], [`SECOND_PATH`], [`OLD_COPY_PATH`], [`Outcome`]
//! and its variants, [`Error`] and its variants, [`FlushableSectorDevice`],
//! [`ensure_reads_version_2`] and [`read_chooser`] are all unratified.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::vec::Vec;

use file_allocation_table::{
    BootSector, ChainError, Cluster, DirectoryEntry, LookupError, NoClock, OpenError, ReadError,
    SLOT_BYTES, SectorDevice, SectorSize, Slot, Volume, WritableSectorDevice, WritableVolume,
    WriteError,
};

/// The installed chooser's path on the EFI system partition.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5443-installed-chooser-replacement.
pub const CHOOSER_PATH: &str = "EFI/BOOT/BOOTX64.EFI";

/// The new chooser's temporary path: an 8.3 name, so the directory holds one short entry and no
/// long-name pieces.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5443-installed-chooser-replacement.
pub const SECOND_PATH: &str = "EFI/BOOT/BOOTX64.NEW";

/// The old chooser's second name, an 8.3 name like [`SECOND_PATH`], used so the old chain has a
/// name to remove after the commit.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5443-installed-chooser-replacement.
pub const OLD_COPY_PATH: &str = "EFI/BOOT/BOOTX64.OLD";

/// What [`ensure_reads_version_2`] did.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5443-installed-chooser-replacement.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The installed chooser already named version 2 slot headers and was left alone.
    AlreadyReadsVersion2,
    /// The installed chooser was replaced with the new chooser.
    Replaced,
}

/// Why [`ensure_reads_version_2`] or [`read_chooser`] refused.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5443-installed-chooser-replacement.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error<E> {
    /// The volume could not be opened.
    Open(ReadError<E>),
    /// A file reader or writer was refused.
    OpenFile(OpenError<E>),
    /// A path lookup failed.
    Lookup(LookupError<E>),
    /// A cluster chain could not be followed.
    Chain(ChainError<E>),
    /// A write was refused.
    Write(WriteError<E>),
    /// A file read was refused.
    Read(file_allocation_table::FileReadError<E>),
    /// A write accepted no byte.
    ShortWrite,
    /// A raw sector read, write or flush failed.
    Device(E),
    /// `EFI/BOOT/BOOTX64.EFI` is not on the volume.
    NoChooser,
    /// `EFI/BOOT` is not a directory.
    NotADirectory,
    /// The installed chooser has long-name pieces, not the installer's 8.3 entry.
    ChooserIsALongName,
    /// The new chooser lacks [`boot_slot::members::CHOOSER_VERSION_2_LINE`].
    NewChooserReadsVersionOne,
    /// The new chooser's length does not fit a FAT file, above `u32::MAX`.
    NewChooserTooLarge,
    /// The bytes read back do not hash to the new chooser's SHA-256.
    DigestMismatch,
    /// The `EFI/BOOT` directory chain has no free or end slot for the old copy.
    NoFreeSlot,
    /// The directory scan did not find a short entry the FAT lookup found.
    EntryMissing,
    /// `EFI/BOOT/BOOTX64.NEW` shares the installed chooser's first cluster, so removing it would
    /// free the chooser's chain.
    SecondSharesChooserChain,
}

impl<E> core::fmt::Display for Error<E> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Error::Open(_) => "the volume could not be opened",
            Error::OpenFile(_) => "the file could not be opened",
            Error::Lookup(_) => "a path could not be looked up",
            Error::Chain(_) => "a cluster chain could not be followed",
            Error::Write(_) => "a write was refused",
            Error::Read(_) => "a file read was refused",
            Error::ShortWrite => "a write accepted no byte",
            Error::Device(_) => "the device refused a read, write or flush",
            Error::NoChooser => "the installed chooser is not on the volume",
            Error::NotADirectory => "EFI/BOOT is not a directory",
            Error::ChooserIsALongName => "the installed chooser has a long name",
            Error::NewChooserReadsVersionOne => {
                "the new chooser does not name version 2 slot headers"
            }
            Error::NewChooserTooLarge => "the new chooser is too large for a FAT file",
            Error::DigestMismatch => "the bytes read back do not hash to the new chooser",
            Error::NoFreeSlot => "the EFI/BOOT directory has no free slot for the old copy",
            Error::EntryMissing => "the directory scan did not find a short entry the lookup found",
            Error::SecondSharesChooserChain => {
                "BOOTX64.NEW shares the installed chooser's first cluster"
            }
        })
    }
}

impl<E: core::error::Error + 'static> core::error::Error for Error<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Error::Open(error) => Some(error),
            Error::OpenFile(error) => Some(error),
            Error::Lookup(error) => Some(error),
            Error::Chain(error) => Some(error),
            Error::Write(error) => Some(error),
            Error::Read(error) => Some(error),
            Error::Device(error) => Some(error),
            _ => None,
        }
    }
}

/// **A device whose writes can be forced to the medium.** Every write accepted before
/// [`FlushableSectorDevice::flush`] returns is on the medium when it returns.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5443-installed-chooser-replacement.
pub trait FlushableSectorDevice: WritableSectorDevice {
    /// Flush every write accepted so far to the medium.
    ///
    /// # Errors
    ///
    /// The device's own error when the flush cannot complete.
    fn flush(&mut self) -> Result<(), Self::Error>;
}

/// The key the version 2 marker is stored masked with.
const KEY: u8 = 0xA5;

/// The version 2 marker, each byte combined with [`KEY`] by exclusive or.
const MASKED: [u8; boot_slot::members::CHOOSER_VERSION_2_LINE.len()] = {
    const LINE: &[u8] = boot_slot::members::CHOOSER_VERSION_2_LINE.as_bytes();
    let mut out = [0u8; LINE.len()];
    let mut i = 0;
    while i < LINE.len() {
        out[i] = LINE[i] ^ KEY;
        i += 1;
    }
    out
};

/// Bytes kept between streaming chunks so a marker split across chunks is found.
const CARRY_BYTES: usize = MASKED.len() - 1;

/// Bytes read from a file in one call.
const CHUNK_BYTES: usize = 512;

/// Whether `bytes` holds a window matching the masked marker under `key`.
fn contains_masked(bytes: &[u8], key: u8) -> bool {
    let m = MASKED.len();
    if bytes.len() < m {
        return false;
    }
    bytes.windows(m).any(|window| {
        window
            .iter()
            .zip(MASKED.iter())
            .all(|(&byte, &masked)| byte ^ key == masked)
    })
}

/// Whether `bytes` contains the masked marker, reading the key through `black_box` once.
fn contains_marker(bytes: &[u8]) -> bool {
    contains_masked(bytes, core::hint::black_box(KEY))
}

/// A streaming search for the masked marker, keeping the last `CARRY_BYTES` bytes between chunks.
struct MarkerScan {
    key: u8,
    carry: [u8; CARRY_BYTES],
    carry_bytes: usize,
    found: bool,
}

impl MarkerScan {
    /// Start a scan with the key read through `black_box` once.
    fn new() -> MarkerScan {
        MarkerScan {
            key: core::hint::black_box(KEY),
            carry: [0u8; CARRY_BYTES],
            carry_bytes: 0,
            found: false,
        }
    }

    /// Feed one chunk and record whether the marker has appeared.
    fn feed(&mut self, chunk: &[u8]) {
        if self.found {
            return;
        }
        let take = chunk.len().min(MASKED.len() - 1);
        let mut cross = [0u8; 2 * MASKED.len()];
        cross[..self.carry_bytes].copy_from_slice(&self.carry[..self.carry_bytes]);
        cross[self.carry_bytes..self.carry_bytes + take].copy_from_slice(&chunk[..take]);
        if contains_masked(&cross[..self.carry_bytes + take], self.key) {
            self.found = true;
            return;
        }
        if contains_masked(chunk, self.key) {
            self.found = true;
            return;
        }
        let total = self.carry_bytes + chunk.len();
        let new_len = total.min(CARRY_BYTES);
        if chunk.len() >= new_len {
            self.carry[..new_len].copy_from_slice(&chunk[chunk.len() - new_len..]);
        } else {
            let keep = new_len - chunk.len();
            self.carry
                .copy_within(self.carry_bytes - keep..self.carry_bytes, 0);
            self.carry[keep..new_len].copy_from_slice(chunk);
        }
        self.carry_bytes = new_len;
    }
}

/// A place in a directory chain: the volume-relative sector and the byte offset in that sector.
#[derive(Clone, Copy)]
struct Place {
    sector: u64,
    offset: usize,
}

/// A directory scan's results.
struct Scan {
    chooser: Option<(Place, [u8; SLOT_BYTES])>,
    second: Option<(Place, [u8; SLOT_BYTES])>,
    free: Option<Place>,
    free_is_end: bool,
}

/// The EFI/BOOT directory's boot sector, chain, the two short names, and whether the old copy is
/// present.
struct DirectoryDetails {
    boot: BootSector,
    chain: Vec<Cluster>,
    chooser_name: [u8; 11],
    second_name: [u8; 11],
    old_copy_exists: bool,
}

/// Stream-read the installed chooser and report whether its bytes contain the version 2 marker.
fn installed_reads_version_2<D: SectorDevice>(device: &mut D) -> Result<bool, Error<D::Error>> {
    let mut volume = Volume::open(&mut *device).map_err(Error::Open)?;
    let entry = match volume.lookup(CHOOSER_PATH) {
        Ok(entry) => entry,
        Err(LookupError::NotFound) => return Err(Error::NoChooser),
        Err(error) => return Err(Error::Lookup(error)),
    };
    let mut reader = volume.open_file_reader(&entry).map_err(Error::OpenFile)?;
    let mut scan = MarkerScan::new();
    let mut chunk = [0u8; CHUNK_BYTES];
    loop {
        let n = reader.read(&mut chunk).map_err(Error::Read)?;
        if n == 0 {
            break;
        }
        scan.feed(&chunk[..n]);
        if scan.found {
            break;
        }
    }
    Ok(scan.found)
}

/// Hash a file's bytes with a streaming SHA-256.
fn file_digest<D: SectorDevice>(
    device: &mut D,
    path: &str,
) -> Result<measured_boot::Digest, Error<D::Error>> {
    let mut volume = Volume::open(&mut *device).map_err(Error::Open)?;
    let entry = volume.lookup(path).map_err(Error::Lookup)?;
    let mut reader = volume.open_file_reader(&entry).map_err(Error::OpenFile)?;
    let mut hash = measured_boot::Sha256::new();
    let mut chunk = [0u8; CHUNK_BYTES];
    loop {
        let n = reader.read(&mut chunk).map_err(Error::Read)?;
        if n == 0 {
            break;
        }
        hash.update(&chunk[..n]);
    }
    Ok(hash.finalize())
}

/// Remove `path` if it exists, through an open writable volume.
fn remove_path_in<D: WritableSectorDevice>(
    volume: &mut WritableVolume<D, NoClock>,
    path: &str,
) -> Result<(), Error<D::Error>> {
    match volume.get_mut().lookup(path) {
        Ok(entry) => volume.remove_file(&entry).map_err(Error::Write),
        Err(LookupError::NotFound) => Ok(()),
        Err(error) => Err(Error::Lookup(error)),
    }
}

/// Prepare `BOOTX64.NEW` on an open volume: remove leftovers, create the file, write the new
/// chooser.
fn prepare_second_in<D: WritableSectorDevice>(
    volume: &mut WritableVolume<D, NoClock>,
    new_chooser: &[u8],
) -> Result<(), Error<D::Error>> {
    let chooser = match volume.get_mut().lookup(CHOOSER_PATH) {
        Ok(entry) => entry,
        Err(LookupError::NotFound) => return Err(Error::NoChooser),
        Err(error) => return Err(Error::Lookup(error)),
    };
    if chooser.long_name().is_some() {
        return Err(Error::ChooserIsALongName);
    }
    match volume.get_mut().lookup(SECOND_PATH) {
        Ok(entry) => {
            if entry.first_cluster() == chooser.first_cluster() {
                return Err(Error::SecondSharesChooserChain);
            }
            volume.remove_file(&entry).map_err(Error::Write)?;
        }
        Err(LookupError::NotFound) => {}
        Err(error) => return Err(Error::Lookup(error)),
    }
    match volume.get_mut().lookup(OLD_COPY_PATH) {
        Ok(entry) => {
            if entry.first_cluster() != chooser.first_cluster() {
                volume.remove_file(&entry).map_err(Error::Write)?;
            }
        }
        Err(LookupError::NotFound) => {}
        Err(error) => return Err(Error::Lookup(error)),
    }
    let boot = volume.get_mut().lookup("EFI/BOOT").map_err(Error::Lookup)?;
    let Some(boot_directory) = boot.directory_cluster() else {
        return Err(Error::NotADirectory);
    };
    let second = volume
        .create_file(boot_directory, "BOOTX64.NEW")
        .map_err(Error::Write)?;
    {
        let mut writer = volume.open_file_writer(&second).map_err(Error::OpenFile)?;
        let mut written = 0usize;
        while written < new_chooser.len() {
            let n = writer
                .write(&new_chooser[written..])
                .map_err(Error::Write)?;
            if n == 0 {
                return Err(Error::ShortWrite);
            }
            written += n;
        }
    }
    Ok(())
}

/// Prepare and write `BOOTX64.NEW`, then mark the volume clean.
fn prepare_second<D: FlushableSectorDevice>(
    device: &mut D,
    new_chooser: &[u8],
) -> Result<(), Error<D::Error>> {
    let (result, clean) = {
        let mut volume = WritableVolume::open(&mut *device, NoClock).map_err(Error::Open)?;
        let result = prepare_second_in(&mut volume, new_chooser);
        let clean = volume.mark_clean();
        (result, clean)
    };
    match result {
        Ok(()) => clean.map_err(Error::Chain),
        Err(error) => {
            let _ = clean;
            Err(error)
        }
    }
}

/// Remove `BOOTX64.NEW` through a writable volume and mark it clean.
fn remove_second<D: FlushableSectorDevice>(device: &mut D) -> Result<(), Error<D::Error>> {
    let (result, clean) = {
        let mut volume = WritableVolume::open(&mut *device, NoClock).map_err(Error::Open)?;
        let result = remove_path_in(&mut volume, SECOND_PATH);
        let clean = volume.mark_clean();
        (result, clean)
    };
    match result {
        Ok(()) => clean.map_err(Error::Chain),
        Err(error) => {
            let _ = clean;
            Err(error)
        }
    }
}

/// The `NoFreeSlot` cleanup: remove `BOOTX64.NEW` and flush.
fn remove_second_and_flush<D: FlushableSectorDevice>(
    device: &mut D,
) -> Result<(), Error<D::Error>> {
    remove_second(device)?;
    device.flush().map_err(Error::Device)
}

/// Remove `BOOTX64.OLD`, freeing the old chain and its slot.
fn free_old_chain<D: FlushableSectorDevice>(device: &mut D) -> Result<(), Error<D::Error>> {
    let (result, clean) = {
        let mut volume = WritableVolume::open(&mut *device, NoClock).map_err(Error::Open)?;
        let result = (|| -> Result<(), Error<D::Error>> {
            let entry = volume
                .get_mut()
                .lookup(OLD_COPY_PATH)
                .map_err(Error::Lookup)?;
            volume.remove_file(&entry).map_err(Error::Write)
        })();
        let clean = volume.mark_clean();
        (result, clean)
    };
    match result {
        Ok(()) => {
            clean.map_err(Error::Chain)?;
            device.flush().map_err(Error::Device)
        }
        Err(error) => {
            let _ = clean;
            Err(error)
        }
    }
}

/// Collect the boot sector, EFI/BOOT chain, the chooser and second short names, and whether the
/// old copy exists.
fn directory_details<D: SectorDevice>(device: &mut D) -> Result<DirectoryDetails, Error<D::Error>> {
    let mut volume = Volume::open(&mut *device).map_err(Error::Open)?;
    let boot = *volume.boot_sector();
    let boot_entry = volume.lookup("EFI/BOOT").map_err(Error::Lookup)?;
    let Some(boot_directory) = boot_entry.directory_cluster() else {
        return Err(Error::NotADirectory);
    };
    let chain = volume
        .chain(Cluster::from(boot_directory))
        .collect::<Result<Vec<Cluster>, _>>()
        .map_err(Error::Chain)?;
    let chooser = match volume.lookup(CHOOSER_PATH) {
        Ok(entry) => entry,
        Err(LookupError::NotFound) => return Err(Error::NoChooser),
        Err(error) => return Err(Error::Lookup(error)),
    };
    let second = match volume.lookup(SECOND_PATH) {
        Ok(entry) => entry,
        Err(LookupError::NotFound) => return Err(Error::EntryMissing),
        Err(error) => return Err(Error::Lookup(error)),
    };
    let old_copy_exists = match volume.lookup(OLD_COPY_PATH) {
        Ok(_) => true,
        Err(LookupError::NotFound) => false,
        Err(error) => return Err(Error::Lookup(error)),
    };
    Ok(DirectoryDetails {
        boot,
        chain,
        chooser_name: chooser.short_name(),
        second_name: second.short_name(),
        old_copy_exists,
    })
}

/// Scan the EFI/BOOT directory's sectors up to the first `Slot::End` slot for the first short
/// entry of each name and the first free or end slot.
fn scan_slots<D: SectorDevice>(
    device: &mut D,
    boot: BootSector,
    chain: &[Cluster],
    chooser_name: [u8; 11],
    second_name: [u8; 11],
) -> Result<Scan, Error<D::Error>> {
    let size = boot.sector_size().size_bytes();
    let mut sector = [0u8; SectorSize::MAXIMUM_BYTES];
    let mut scan = Scan {
        chooser: None,
        second: None,
        free: None,
        free_is_end: false,
    };
    'slots: for cluster in chain {
        let first_sector = boot
            .cluster_first_sector(*cluster)
            .ok_or(Error::Chain(ChainError::NotADataCluster(*cluster)))?;
        for index in 0..boot.sectors_per_cluster() {
            let sector_number = first_sector + u64::from(index);
            device
                .read_sector(sector_number, &mut sector[..size])
                .map_err(Error::Device)?;
            for offset in (0..size).step_by(SLOT_BYTES) {
                let mut raw = [0u8; SLOT_BYTES];
                raw.copy_from_slice(&sector[offset..offset + SLOT_BYTES]);
                let place = Place {
                    sector: sector_number,
                    offset,
                };
                match Slot::parse(&raw, boot.file_allocation_table_type()) {
                    Slot::Free => {
                        if scan.free.is_none() {
                            scan.free = Some(place);
                        }
                    }
                    Slot::End => {
                        if scan.free.is_none() {
                            scan.free = Some(place);
                            scan.free_is_end = true;
                        }
                        break 'slots;
                    }
                    Slot::Used(DirectoryEntry::Short(short)) => {
                        let name = short.name();
                        if name == chooser_name {
                            scan.chooser.get_or_insert((place, raw));
                        }
                        if name == second_name {
                            scan.second.get_or_insert((place, raw));
                        }
                    }
                    Slot::Used(DirectoryEntry::LongName(_)) => {}
                }
            }
        }
    }
    Ok(scan)
}

/// Read a sector, replace one slot, and write the sector back.
fn write_slot<D: WritableSectorDevice>(
    device: &mut D,
    place: Place,
    slot: &[u8; SLOT_BYTES],
) -> Result<(), Error<D::Error>> {
    let size = device.sector_size().size_bytes();
    let mut sector = [0u8; SectorSize::MAXIMUM_BYTES];
    device
        .read_sector(place.sector, &mut sector[..size])
        .map_err(Error::Device)?;
    sector[place.offset..place.offset + SLOT_BYTES].copy_from_slice(slot);
    device
        .write_sector(place.sector, &sector[..size])
        .map_err(Error::Device)
}

/// Read a sector, mark one slot free with `0xE5`, and write the sector back.
fn free_slot<D: WritableSectorDevice>(device: &mut D, place: Place) -> Result<(), Error<D::Error>> {
    let size = device.sector_size().size_bytes();
    let mut sector = [0u8; SectorSize::MAXIMUM_BYTES];
    device
        .read_sector(place.sector, &mut sector[..size])
        .map_err(Error::Device)?;
    sector[place.offset] = 0xE5;
    device
        .write_sector(place.sector, &sector[..size])
        .map_err(Error::Device)
}

/// Clear the first byte of the slot after an end marker when it is not zero, so stale slots
/// after the marker stay hidden once a used entry takes its place.
fn clear_after_end<D: WritableSectorDevice>(
    device: &mut D,
    boot: BootSector,
    chain: &[Cluster],
    place: Place,
) -> Result<(), Error<D::Error>> {
    let size = boot.sector_size().size_bytes();
    let next = if place.offset + SLOT_BYTES < size {
        Some(Place {
            sector: place.sector,
            offset: place.offset + SLOT_BYTES,
        })
    } else {
        let mut after = false;
        let mut found = None;
        for cluster in chain {
            let first_sector = boot
                .cluster_first_sector(*cluster)
                .ok_or(Error::Chain(ChainError::NotADataCluster(*cluster)))?;
            for index in 0..boot.sectors_per_cluster() {
                let sector = first_sector + u64::from(index);
                if after {
                    found = Some(Place { sector, offset: 0 });
                    break;
                }
                if sector == place.sector {
                    after = true;
                }
            }
            if found.is_some() {
                break;
            }
        }
        found
    };
    let Some(next) = next else {
        return Ok(());
    };
    let mut sector = [0u8; SectorSize::MAXIMUM_BYTES];
    device
        .read_sector(next.sector, &mut sector[..size])
        .map_err(Error::Device)?;
    if sector[next.offset] != 0 {
        sector[next.offset] = 0;
        device
            .write_sector(next.sector, &sector[..size])
            .map_err(Error::Device)?;
    }
    Ok(())
}

/// The EFI/BOOT directory's boot sector and chain.
fn boot_directory<D: SectorDevice>(
    device: &mut D,
) -> Result<(BootSector, Vec<Cluster>), Error<D::Error>> {
    let mut volume = Volume::open(&mut *device).map_err(Error::Open)?;
    let boot = *volume.boot_sector();
    let entry = volume.lookup("EFI/BOOT").map_err(Error::Lookup)?;
    let Some(directory) = entry.directory_cluster() else {
        return Err(Error::NotADirectory);
    };
    let chain = volume
        .chain(Cluster::from(directory))
        .collect::<Result<Vec<Cluster>, _>>()
        .map_err(Error::Chain)?;
    Ok((boot, chain))
}

/// Find each remembered short name in the EFI/BOOT directory and mark its slot free.
fn free_named_slots<D: WritableSectorDevice>(
    device: &mut D,
    names: &[[u8; 11]],
) -> Result<(), Error<D::Error>> {
    let (boot, chain) = boot_directory(device)?;
    let size = boot.sector_size().size_bytes();
    let mut sector = [0u8; SectorSize::MAXIMUM_BYTES];
    let mut found = alloc::vec![false; names.len()];
    let mut places = Vec::new();
    for cluster in &chain {
        let first_sector = boot
            .cluster_first_sector(*cluster)
            .ok_or(Error::Chain(ChainError::NotADataCluster(*cluster)))?;
        for index in 0..boot.sectors_per_cluster() {
            let sector_number = first_sector + u64::from(index);
            device
                .read_sector(sector_number, &mut sector[..size])
                .map_err(Error::Device)?;
            for offset in (0..size).step_by(SLOT_BYTES) {
                let mut raw = [0u8; SLOT_BYTES];
                raw.copy_from_slice(&sector[offset..offset + SLOT_BYTES]);
                if let Slot::Used(DirectoryEntry::Short(short)) =
                    Slot::parse(&raw, boot.file_allocation_table_type())
                {
                    let name = short.name();
                    for (i, wanted) in names.iter().enumerate() {
                        if !found[i] && name == *wanted {
                            found[i] = true;
                            places.push(Place {
                                sector: sector_number,
                                offset,
                            });
                        }
                    }
                }
            }
        }
    }
    if !found.iter().all(|&seen| seen) {
        return Err(Error::EntryMissing);
    }
    for place in places {
        free_slot(device, place)?;
    }
    Ok(())
}

/// Clean up leftovers on an open writable volume: remove uncommitted files, and remember second
/// names on the current chain.
fn clean_up_in<D: WritableSectorDevice>(
    volume: &mut WritableVolume<D, NoClock>,
    remembered: &mut Vec<[u8; 11]>,
) -> Result<bool, Error<D::Error>> {
    let chooser = match volume.get_mut().lookup(CHOOSER_PATH) {
        Ok(entry) => entry,
        Err(LookupError::NotFound) => return Err(Error::NoChooser),
        Err(error) => return Err(Error::Lookup(error)),
    };
    let mut removed_any = false;
    for path in [SECOND_PATH, OLD_COPY_PATH] {
        match volume.get_mut().lookup(path) {
            Ok(entry) => {
                if entry.first_cluster() == chooser.first_cluster() {
                    remembered.push(entry.short_name());
                } else {
                    volume.remove_file(&entry).map_err(Error::Write)?;
                    removed_any = true;
                }
            }
            Err(LookupError::NotFound) => {}
            Err(error) => return Err(Error::Lookup(error)),
        }
    }
    Ok(removed_any)
}

/// Clean up leftovers when the installed chooser already reads version 2.
fn clean_up<D: FlushableSectorDevice>(device: &mut D) -> Result<(), Error<D::Error>> {
    let (result, clean, remembered) = {
        let mut volume = WritableVolume::open(&mut *device, NoClock).map_err(Error::Open)?;
        let mut remembered = Vec::new();
        let result = clean_up_in(&mut volume, &mut remembered);
        let clean = volume.mark_clean();
        (result, clean, remembered)
    };
    let removed_any = match result {
        Ok(removed) => {
            clean.map_err(Error::Chain)?;
            removed
        }
        Err(error) => {
            let _ = clean;
            return Err(error);
        }
    };
    let mut wrote = removed_any;
    if !remembered.is_empty() {
        free_named_slots(device, &remembered)?;
        wrote = true;
    }
    if wrote {
        device.flush().map_err(Error::Device)?;
    }
    Ok(())
}

/// Create `BOOTX64.OLD` if absent, commit the rename, and free the `BOOTX64.NEW` slot.
fn commit_rename<D: FlushableSectorDevice>(device: &mut D) -> Result<(), Error<D::Error>> {
    let details = directory_details(device)?;
    let scan = scan_slots(
        device,
        details.boot,
        &details.chain,
        details.chooser_name,
        details.second_name,
    )?;
    let (chooser_place, chooser_raw) = scan.chooser.ok_or(Error::EntryMissing)?;
    let (second_place, second_raw) = scan.second.ok_or(Error::EntryMissing)?;
    if !details.old_copy_exists {
        let Some(free_place) = scan.free else {
            remove_second_and_flush(device)?;
            return Err(Error::NoFreeSlot);
        };
        // An end marker is the first zero slot; writing over it exposes the next slot, which
        // may hold stale bytes, so it becomes the end marker first.
        if scan.free_is_end {
            clear_after_end(device, details.boot, &details.chain, free_place)?;
            device.flush().map_err(Error::Device)?;
        }
        let mut old_raw = chooser_raw;
        old_raw[..11].copy_from_slice(b"BOOTX64 OLD");
        old_raw[11] &= !0x01;
        write_slot(device, free_place, &old_raw)?;
        device.flush().map_err(Error::Device)?;
    }
    let mut committed = second_raw;
    committed[..11].copy_from_slice(&details.chooser_name);
    committed[12] = 0;
    write_slot(device, chooser_place, &committed)?;
    device.flush().map_err(Error::Device)?;
    free_slot(device, second_place)?;
    Ok(())
}

/// **Make sure the installed chooser reads version 2 slot headers**, replacing it with
/// `new_chooser` if it does not.
///
/// Returns [`Outcome::AlreadyReadsVersion2`] when the installed chooser already carries
/// [`boot_slot::members::CHOOSER_VERSION_2_LINE`], after removing any `BOOTX64.NEW` or
/// `BOOTX64.OLD` leftovers. Returns [`Outcome::Replaced`] when it replaced the chooser and
/// verified the result by SHA-256.
///
/// # Errors
///
/// Every refusal is an [`Error`] variant; see its variants for the causes. A failure before the
/// commit leaves the old chooser at [`CHOOSER_PATH`], and a failure after the commit leaves the
/// new chooser there.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5443-installed-chooser-replacement.
pub fn ensure_reads_version_2<D: FlushableSectorDevice>(
    device: &mut D,
    new_chooser: &[u8],
) -> Result<Outcome, Error<D::Error>> {
    if installed_reads_version_2(device)? {
        clean_up(device)?;
        return Ok(Outcome::AlreadyReadsVersion2);
    }
    if !contains_marker(new_chooser) {
        return Err(Error::NewChooserReadsVersionOne);
    }
    if u32::try_from(new_chooser.len()).is_err() {
        return Err(Error::NewChooserTooLarge);
    }
    if let Err(error) = prepare_second(device, new_chooser) {
        if !matches!(error, Error::SecondSharesChooserChain) {
            let _ = remove_second_and_flush(device);
        }
        return Err(error);
    }
    let wanted = measured_boot::sha256(new_chooser);
    let second_digest = file_digest(device, SECOND_PATH)?;
    if second_digest != wanted {
        remove_second(device)?;
        device.flush().map_err(Error::Device)?;
        return Err(Error::DigestMismatch);
    }
    device.flush().map_err(Error::Device)?;
    commit_rename(device)?;
    free_old_chain(device)?;
    let final_digest = file_digest(device, CHOOSER_PATH)?;
    if final_digest != wanted {
        return Err(Error::DigestMismatch);
    }
    Ok(Outcome::Replaced)
}

/// **Read the installed chooser's bytes** from [`CHOOSER_PATH`].
///
/// # Errors
///
/// [`Error::NoChooser`] when [`CHOOSER_PATH`] is not on the volume, and the other [`Error`]
/// variants for a volume, lookup, open or read that fails.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5443-installed-chooser-replacement.
pub fn read_chooser<D: SectorDevice>(device: &mut D) -> Result<Vec<u8>, Error<D::Error>> {
    let mut volume = Volume::open(&mut *device).map_err(Error::Open)?;
    let entry = match volume.lookup(CHOOSER_PATH) {
        Ok(entry) => entry,
        Err(LookupError::NotFound) => return Err(Error::NoChooser),
        Err(error) => return Err(Error::Lookup(error)),
    };
    let mut reader = volume.open_file_reader(&entry).map_err(Error::OpenFile)?;
    let mut bytes = Vec::with_capacity(entry.size_bytes() as usize);
    let mut chunk = [0u8; CHUNK_BYTES];
    loop {
        let n = reader.read(&mut chunk).map_err(Error::Read)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
