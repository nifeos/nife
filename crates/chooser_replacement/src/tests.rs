use alloc::vec::Vec;
use alloc::{format, vec};

use boot_slot::members::CHOOSER_VERSION_2_LINE;
use file_allocation_table::{
    ChainError, DirectoryCluster, FileAllocationTableType, FileReadError, FormatOptions,
    FormatPlan, LookupError, NoClock, OpenError, ReadError, SectorDevice, SectorSize, Volume,
    WritableSectorDevice, WritableVolume, WriteError,
};

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TestError;

impl core::fmt::Display for TestError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("test error")
    }
}

impl core::error::Error for TestError {}

#[derive(Debug, Clone)]
enum Event {
    Write { sector: u64, data: Vec<u8> },
    Flush,
}

struct MemoryDevice {
    bytes: Vec<u8>,
    writes: usize,
    events: Vec<Event>,
    write_budget: Option<usize>,
    fail_flush: bool,
    corrupt_data_writes: bool,
    record_data: bool,
}

impl MemoryDevice {
    fn new(size_bytes: usize) -> MemoryDevice {
        MemoryDevice {
            bytes: vec![0u8; size_bytes],
            writes: 0,
            events: Vec::new(),
            write_budget: None,
            fail_flush: false,
            corrupt_data_writes: false,
            record_data: false,
        }
    }

    fn reset(&mut self) {
        self.writes = 0;
        self.events.clear();
        self.write_budget = None;
        self.fail_flush = false;
        self.corrupt_data_writes = false;
        self.record_data = false;
    }
}

impl SectorDevice for MemoryDevice {
    type Error = TestError;

    fn sector_size(&self) -> SectorSize {
        SectorSize::Bytes512
    }

    fn read_sector(&mut self, index: u64, buffer: &mut [u8]) -> Result<(), TestError> {
        let start = usize::try_from(index).map_err(|_| TestError)? * 512;
        let end = start.checked_add(buffer.len()).ok_or(TestError)?;
        let bytes = self.bytes.get(start..end).ok_or(TestError)?;
        buffer.copy_from_slice(bytes);
        Ok(())
    }
}

impl WritableSectorDevice for MemoryDevice {
    fn write_sector(&mut self, index: u64, buffer: &[u8]) -> Result<(), TestError> {
        if let Some(budget) = self.write_budget
            && self.writes >= budget
        {
            return Err(TestError);
        }
        let start = usize::try_from(index).map_err(|_| TestError)? * 512;
        let end = start.checked_add(buffer.len()).ok_or(TestError)?;
        if end > self.bytes.len() {
            return Err(TestError);
        }
        self.writes += 1;
        let line = CHOOSER_VERSION_2_LINE.as_bytes();
        let corrupt =
            self.corrupt_data_writes && buffer.windows(line.len()).any(|window| window == line);
        if corrupt {
            let mut data = buffer.to_vec();
            data[0] ^= 0x01;
            self.bytes[start..end].copy_from_slice(&data);
            self.events.push(Event::Write {
                sector: index,
                data: if self.record_data { data } else { Vec::new() },
            });
        } else {
            self.bytes[start..end].copy_from_slice(buffer);
            self.events.push(Event::Write {
                sector: index,
                data: if self.record_data {
                    buffer.to_vec()
                } else {
                    Vec::new()
                },
            });
        }
        Ok(())
    }
}

impl FlushableSectorDevice for MemoryDevice {
    fn flush(&mut self) -> Result<(), TestError> {
        self.events.push(Event::Flush);
        if self.fail_flush {
            Err(TestError)
        } else {
            Ok(())
        }
    }
}

fn formatted_with(sectors_per_cluster: u32) -> MemoryDevice {
    let sectors = if sectors_per_cluster == 1 {
        16_384
    } else {
        65_536
    };
    let mut device = MemoryDevice::new(sectors as usize * 512);
    let plan = FormatPlan::new(
        FormatOptions::new(SectorSize::Bytes512, sectors)
            .with_file_allocation_table_type(FileAllocationTableType::Fat16)
            .with_sectors_per_cluster(sectors_per_cluster),
        &mut NoClock,
    )
    .expect("formats");
    plan.write_to(&mut device).expect("writes the format");
    device
}

fn formatted() -> MemoryDevice {
    formatted_with(1)
}

fn write_chooser_ahead(device: &mut MemoryDevice, name: &str, bytes: &[u8], ahead: usize) {
    let mut volume = WritableVolume::open(&mut *device, NoClock).expect("opens");
    let efi = volume
        .create_directory(DirectoryCluster::ROOT, "EFI")
        .expect("creates EFI");
    let efi_directory = efi.directory_cluster().expect("EFI is a directory");
    let boot = volume
        .create_directory(efi_directory, "BOOT")
        .expect("creates BOOT");
    let boot_directory = boot.directory_cluster().expect("BOOT is a directory");
    for index in 0..ahead {
        let dummy = format!("A{index:02}.TXT");
        volume
            .create_file(boot_directory, &dummy)
            .expect("creates a file ahead of the chooser");
    }
    let entry = volume
        .create_file(boot_directory, name)
        .expect("creates chooser");
    {
        let mut writer = volume.open_file_writer(&entry).expect("opens writer");
        let mut written = 0;
        while written < bytes.len() {
            let n = writer.write(&bytes[written..]).expect("writes");
            assert_ne!(n, 0);
            written += n;
        }
        writer
            .set_len(bytes.len() as u32)
            .expect("sets the file length");
    }
    volume.mark_clean().expect("marks the volume clean");
}

fn write_chooser(device: &mut MemoryDevice, name: &str, bytes: &[u8]) {
    write_chooser_ahead(device, name, bytes, 0);
}

fn fresh_volume(old: &[u8]) -> MemoryDevice {
    let mut device = formatted();
    write_chooser(&mut device, "BOOTX64.EFI", old);
    device.reset();
    device
}

fn fresh_volume_with(old: &[u8], sectors_per_cluster: u32, ahead: usize) -> MemoryDevice {
    let mut device = formatted_with(sectors_per_cluster);
    write_chooser_ahead(&mut device, "BOOTX64.EFI", old, ahead);
    device.reset();
    device
}

fn directory_names(device: &mut MemoryDevice, path: &str) -> Vec<[u8; 11]> {
    let mut volume = Volume::open(&mut *device).expect("opens");
    let entry = volume.lookup(path).expect("looks up");
    let directory = entry.directory_cluster().expect("is a directory");
    volume
        .named_entries(directory)
        .map(|entry| entry.expect("entry").short_name())
        .collect()
}

fn efi_boot_base(device: &mut MemoryDevice) -> usize {
    let mut volume = Volume::open(&mut *device).expect("opens");
    let boot = *volume.boot_sector();
    let entry = volume.lookup("EFI/BOOT").expect("looks up");
    let directory = entry.directory_cluster().expect("directory");
    let sector = boot
        .cluster_first_sector(Cluster::from(directory))
        .expect("sector");
    sector as usize * 512
}

fn old_chooser() -> Vec<u8> {
    b"old chooser, without the version 2 line".to_vec()
}

fn new_chooser() -> Vec<u8> {
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    let mut bytes = vec![b'x'; 200];
    bytes[..line.len()].copy_from_slice(line);
    bytes
}

fn different_new_chooser() -> Vec<u8> {
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    let mut bytes = vec![b'y'; 600];
    bytes[..line.len()].copy_from_slice(line);
    bytes
}

fn clusters(bytes: &[u8], bytes_per_cluster: usize) -> u32 {
    bytes.len().div_ceil(bytes_per_cluster) as u32
}

fn lookup_exists(device: &mut MemoryDevice, path: &str) -> bool {
    let mut volume = Volume::open(&mut *device).expect("opens");
    match volume.lookup(path) {
        Ok(_) => true,
        Err(LookupError::NotFound) => false,
        Err(error) => panic!("lookup failed: {error:?}"),
    }
}

fn read_path(device: &mut MemoryDevice, path: &str) -> Vec<u8> {
    let mut volume = Volume::open(&mut *device).expect("opens");
    let entry = volume.lookup(path).expect("looks up");
    let mut reader = volume.open_file_reader(&entry).expect("opens reader");
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let n = reader.read(&mut chunk).expect("reads");
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    bytes
}

#[test]
fn a_line_across_a_read_boundary_is_found() {
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    for offset in (512 - line.len())..=512 {
        let mut installed = vec![b'x'; offset + line.len() + 64];
        installed[offset..offset + line.len()].copy_from_slice(line);
        let mut device = fresh_volume(&installed);
        let before = device.bytes.clone();
        let outcome = ensure_reads_version_2(&mut device, &new_chooser()).expect("leaves alone");
        assert_eq!(outcome, Outcome::AlreadyReadsVersion2, "offset {offset}");
        assert_eq!(device.writes, 0, "offset {offset}");
        assert_eq!(device.bytes, before, "offset {offset}");
    }
}

#[test]
fn an_old_chooser_is_replaced_and_the_old_chain_is_freed() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume(&old);
    let before_free = {
        let mut volume = Volume::open(&mut device).expect("opens");
        volume.count_free_clusters().expect("counts")
    };
    let outcome = ensure_reads_version_2(&mut device, &new).expect("replaces");
    assert_eq!(outcome, Outcome::Replaced);
    assert_eq!(read_chooser(&mut device).expect("reads"), new);
    assert!(!lookup_exists(&mut device, SECOND_PATH));
    assert!(!lookup_exists(&mut device, OLD_COPY_PATH));
    let (clean, after_free) = {
        let mut volume = Volume::open(&mut device).expect("opens");
        (
            volume.is_clean().expect("reads clean bit"),
            volume.count_free_clusters().expect("counts"),
        )
    };
    assert_eq!(clean, Some(true));
    assert_eq!(
        after_free,
        before_free + clusters(&old, 512) - clusters(&new, 512)
    );
}

#[test]
fn a_new_chooser_that_does_not_read_version_two_is_refused() {
    let old = old_chooser();
    let new = b"a new chooser with no version line".to_vec();
    let mut device = fresh_volume(&old);
    let before = device.bytes.clone();
    let error = ensure_reads_version_2(&mut device, &new).expect_err("refuses");
    assert!(matches!(error, Error::NewChooserReadsVersionOne));
    assert_eq!(device.bytes, before);
    assert_eq!(device.writes, 0);
}

#[test]
fn a_chooser_that_already_reads_version_two_is_left_alone() {
    let installed = new_chooser();
    let new = different_new_chooser();
    let mut device = fresh_volume(&installed);
    let before = device.bytes.clone();
    let outcome = ensure_reads_version_2(&mut device, &new).expect("leaves alone");
    assert_eq!(outcome, Outcome::AlreadyReadsVersion2);
    assert_eq!(read_chooser(&mut device).expect("reads"), installed);
    assert_eq!(device.bytes, before);
    assert_eq!(device.writes, 0);
}

#[test]
fn a_volume_without_the_chooser_is_refused() {
    let mut device = formatted();
    device.reset();
    let error = ensure_reads_version_2(&mut device, &new_chooser()).expect_err("refuses");
    assert!(matches!(error, Error::NoChooser));
}

#[test]
fn a_new_chooser_larger_than_the_volume_is_refused_and_leaves_the_old_chooser() {
    let old = old_chooser();
    let mut device = fresh_volume(&old);
    let before_free = {
        let mut volume = Volume::open(&mut device).expect("opens");
        volume.count_free_clusters().expect("counts")
    };
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    let mut big = vec![b'x'; 9 * 1024 * 1024];
    big[..line.len()].copy_from_slice(line);
    let error = ensure_reads_version_2(&mut device, &big).expect_err("refuses");
    assert!(matches!(error, Error::Write(WriteError::VolumeFull)));
    assert_eq!(read_chooser(&mut device).expect("reads"), old);
    assert!(!lookup_exists(&mut device, SECOND_PATH));
    let after_free = {
        let mut volume = Volume::open(&mut device).expect("opens");
        volume.count_free_clusters().expect("counts")
    };
    assert_eq!(after_free, before_free);
}

fn cut_at_any_write(sectors_per_cluster: u32, ahead: usize) {
    let old = vec![b'o'; 3000];
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    let mut new = vec![b'n'; 5000];
    new[..line.len()].copy_from_slice(line);
    let mut probe = fresh_volume_with(&old, sectors_per_cluster, ahead);
    assert_eq!(
        ensure_reads_version_2(&mut probe, &new).expect("replaces"),
        Outcome::Replaced
    );
    let w = probe.writes;
    assert!(w > 0);
    let mut saw_second_before_commit = false;
    for budget in 0..w {
        let mut device = fresh_volume_with(&old, sectors_per_cluster, ahead);
        let before = directory_names(&mut device, "EFI/BOOT");
        device.write_budget = Some(budget);
        let result = ensure_reads_version_2(&mut device, &new);
        assert!(result.is_err(), "budget {budget} of {w} should cut");
        let (chooser, second_exists) = {
            let mut volume = Volume::open(&mut device).expect("opens");
            let chooser = {
                let entry = volume.lookup(CHOOSER_PATH).expect("chooser exists");
                let mut reader = volume.open_file_reader(&entry).expect("opens reader");
                let mut bytes = Vec::new();
                let mut chunk = [0u8; 512];
                loop {
                    let n = reader.read(&mut chunk).expect("reads");
                    if n == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&chunk[..n]);
                }
                bytes
            };
            let second_exists = match volume.lookup(SECOND_PATH) {
                Ok(_) => true,
                Err(LookupError::NotFound) => false,
                Err(error) => panic!("lookup failed: {error:?}"),
            };
            (chooser, second_exists)
        };
        assert!(
            chooser == old || chooser == new,
            "budget {budget}: chooser is neither the old nor the new bytes"
        );
        if second_exists && chooser == old && read_path(&mut device, SECOND_PATH) == new {
            saw_second_before_commit = true;
        }
        device.write_budget = None;
        ensure_reads_version_2(&mut device, &new).expect("retry finishes");
        assert_eq!(read_chooser(&mut device).expect("reads"), new);
        assert!(!lookup_exists(&mut device, SECOND_PATH));
        assert!(!lookup_exists(&mut device, OLD_COPY_PATH));
        assert_eq!(
            directory_names(&mut device, "EFI/BOOT"),
            before,
            "budget {budget}: the other entries of EFI/BOOT changed"
        );
    }
    assert!(
        saw_second_before_commit,
        "no cut saw BOOTX64.NEW holding the new chooser before the commit"
    );
}

#[test]
fn a_cut_at_any_write_leaves_a_chooser_and_a_retry_finishes() {
    cut_at_any_write(1, 0);
}

#[test]
fn a_cut_at_any_write_with_eight_sectors_per_cluster_leaves_a_chooser_and_a_retry_finishes() {
    cut_at_any_write(8, 20);
}

#[test]
fn a_long_name_chooser_is_refused() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = formatted();
    write_chooser(&mut device, "bootx64.efi", &old);
    device.reset();
    let before = device.bytes.clone();
    let error = ensure_reads_version_2(&mut device, &new).expect_err("refuses");
    assert!(matches!(error, Error::ChooserIsALongName));
    assert_eq!(device.bytes, before);
    assert_eq!(device.writes, 0);
}

#[test]
fn a_corrupting_device_is_refused() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume(&old);
    device.corrupt_data_writes = true;
    let error = ensure_reads_version_2(&mut device, &new).expect_err("refuses");
    assert!(matches!(error, Error::DigestMismatch));
    assert_eq!(read_chooser(&mut device).expect("reads"), old);
}

fn has_chooser_slot(data: &[u8], size: u32) -> bool {
    let name = b"BOOTX64 EFI";
    for offset in (0..data.len().saturating_sub(31)).step_by(32) {
        let slot = &data[offset..offset + 32];
        if slot[0] != 0
            && slot[0] != 0xE5
            && slot[..11] == name[..]
            && u32::from_le_bytes([slot[28], slot[29], slot[30], slot[31]]) == size
        {
            return true;
        }
    }
    false
}

#[test]
fn the_commit_is_flushed_and_ordered() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume(&old);
    device.record_data = true;
    assert_eq!(
        ensure_reads_version_2(&mut device, &new).expect("replaces"),
        Outcome::Replaced
    );
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    let commit = device
        .events
        .iter()
        .position(|event| match event {
            Event::Write { data, .. } => has_chooser_slot(data, new.len() as u32),
            Event::Flush => false,
        })
        .expect("a commit write");
    let last_data = device
        .events
        .iter()
        .enumerate()
        .take(commit)
        .filter(|(_, event)| match event {
            Event::Write { data, .. } => data.windows(line.len()).any(|window| window == line),
            Event::Flush => false,
        })
        .map(|(i, _)| i)
        .next_back()
        .expect("a data write");
    assert!(
        device.events[last_data + 1..commit]
            .iter()
            .any(|event| matches!(event, Event::Flush)),
        "no flush between the last data write and the commit write"
    );
    let (table_first, table_end) = {
        let volume = Volume::open(&mut device).expect("opens");
        let boot = *volume.boot_sector();
        let first = boot.table_first_sector(0).expect("a table");
        (
            first,
            first + boot.table_sectors() * u64::from(boot.table_count()),
        )
    };
    let first_fat_after = device
        .events
        .iter()
        .enumerate()
        .skip(commit + 1)
        .find(|(_, event)| match event {
            Event::Write { sector, .. } => *sector >= table_first && *sector < table_end,
            Event::Flush => false,
        })
        .map(|(i, _)| i)
        .expect("a FAT write that frees the old chain");
    assert!(
        device.events[commit + 1..first_fat_after]
            .iter()
            .any(|event| matches!(event, Event::Flush)),
        "no flush between the commit write and the first FAT write that frees the old chain"
    );

    let mut failing = fresh_volume(&old);
    failing.fail_flush = true;
    let error = ensure_reads_version_2(&mut failing, &new).expect_err("refuses");
    assert!(matches!(error, Error::Device(_)));
    assert_eq!(read_chooser(&mut failing).expect("reads"), old);
}

#[test]
fn the_marker_is_found_in_pieces_of_any_length() {
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    for piece in 1..=130usize {
        for offset in 0..=line.len() {
            let mut bytes = vec![b'x'; offset + line.len() + 3];
            bytes[offset..offset + line.len()].copy_from_slice(line);
            let mut scan = MarkerScan::new();
            for chunk in bytes.chunks(piece) {
                scan.feed(chunk);
            }
            assert!(scan.found, "piece {piece} offset {offset}");
        }
        let mut absent = vec![b'x'; 2 * piece + line.len()];
        absent[piece] = b'y';
        let mut scan = MarkerScan::new();
        for chunk in absent.chunks(piece) {
            scan.feed(chunk);
        }
        assert!(!scan.found, "piece {piece} without the line");
    }
}

#[test]
fn a_marker_of_exactly_the_line_length_is_found() {
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    assert!(contains_marker(line));
    assert!(!contains_marker(&line[..line.len() - 1]));
    assert!(!contains_marker(&[]));
    let mut device = fresh_volume(line);
    let before = device.bytes.clone();
    assert_eq!(
        ensure_reads_version_2(&mut device, &new_chooser()).expect("leaves alone"),
        Outcome::AlreadyReadsVersion2
    );
    assert_eq!(device.writes, 0);
    assert_eq!(device.bytes, before);
    let mut device = fresh_volume(&old_chooser());
    assert_eq!(
        ensure_reads_version_2(&mut device, line).expect("replaces"),
        Outcome::Replaced
    );
    assert_eq!(read_chooser(&mut device).expect("reads"), line);
}

#[test]
fn every_error_variant_displays_and_names_its_source() {
    let cases: Vec<(Error<TestError>, &str, bool)> = vec![
        (
            Error::Open(ReadError::Device(TestError)),
            "the volume could not be opened",
            true,
        ),
        (
            Error::OpenFile(OpenError::IsADirectory),
            "the file could not be opened",
            true,
        ),
        (
            Error::Lookup(LookupError::NotFound),
            "a path could not be looked up",
            true,
        ),
        (
            Error::Chain(ChainError::Device(TestError)),
            "a cluster chain could not be followed",
            true,
        ),
        (
            Error::Write(WriteError::VolumeFull),
            "a write was refused",
            true,
        ),
        (
            Error::Read(FileReadError::ShorterThanItsSize),
            "a file read was refused",
            true,
        ),
        (Error::ShortWrite, "a write accepted no byte", false),
        (
            Error::Device(TestError),
            "the device refused a read, write or flush",
            true,
        ),
        (
            Error::NoChooser,
            "the installed chooser is not on the volume",
            false,
        ),
        (Error::NotADirectory, "EFI/BOOT is not a directory", false),
        (
            Error::ChooserIsALongName,
            "the installed chooser has a long name",
            false,
        ),
        (
            Error::NewChooserReadsVersionOne,
            "the new chooser does not name version 2 slot headers",
            false,
        ),
        (
            Error::NewChooserTooLarge,
            "the new chooser is too large for a FAT file",
            false,
        ),
        (
            Error::DigestMismatch,
            "the bytes read back do not hash to the new chooser",
            false,
        ),
        (
            Error::NoFreeSlot,
            "the EFI/BOOT directory has no free slot for the old copy",
            false,
        ),
        (
            Error::EntryMissing,
            "the directory scan did not find a short entry the lookup found",
            false,
        ),
        (
            Error::SecondSharesChooserChain,
            "BOOTX64.NEW shares the installed chooser's first cluster",
            false,
        ),
    ];
    for (error, text, has_source) in cases {
        assert_eq!(format!("{error}"), text);
        assert_eq!(
            core::error::Error::source(&error).is_some(),
            has_source,
            "{text}"
        );
    }
    let source = core::error::Error::source(&Error::Device(TestError)).expect("a source");
    assert_eq!(format!("{source}"), "test error");
}

#[test]
fn stale_entries_after_the_end_marker_stay_hidden() {
    let old = old_chooser();
    let mut device = fresh_volume(&old);
    let base = efi_boot_base(&mut device);
    let chooser_slot = device.bytes[base + 2 * 32..base + 3 * 32].to_vec();
    for (index, name) in [
        (5, b"STALE1  TXT"),
        (6, b"STALE2  TXT"),
        (7, b"STALE3  TXT"),
    ] {
        let mut slot = chooser_slot.clone();
        slot[..11].copy_from_slice(name);
        device.bytes[base + index * 32..base + (index + 1) * 32].copy_from_slice(&slot);
    }
    assert!(!lookup_exists(&mut device, "EFI/BOOT/STALE1.TXT"));
    let outcome = ensure_reads_version_2(&mut device, &new_chooser()).expect("replaces");
    assert_eq!(outcome, Outcome::Replaced);
    assert_eq!(device.bytes[base + 5 * 32], 0);
    assert!(!lookup_exists(&mut device, "EFI/BOOT/STALE1.TXT"));
    assert!(!lookup_exists(&mut device, "EFI/BOOT/STALE2.TXT"));
    assert!(!lookup_exists(&mut device, "EFI/BOOT/STALE3.TXT"));
}

#[test]
fn stale_entries_with_the_live_names_after_the_end_marker_are_ignored() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume(&old);
    let base = efi_boot_base(&mut device);
    let chooser_slot = device.bytes[base + 2 * 32..base + 3 * 32].to_vec();
    device.bytes[base + 6 * 32..base + 7 * 32].copy_from_slice(&chooser_slot);
    let mut stale_second = chooser_slot;
    stale_second[..11].copy_from_slice(b"BOOTX64 NEW");
    device.bytes[base + 7 * 32..base + 8 * 32].copy_from_slice(&stale_second);
    let outcome = ensure_reads_version_2(&mut device, &new).expect("replaces");
    assert_eq!(outcome, Outcome::Replaced);
    assert_eq!(read_chooser(&mut device).expect("reads"), new);
    assert!(!lookup_exists(&mut device, SECOND_PATH));
    assert!(!lookup_exists(&mut device, OLD_COPY_PATH));
    assert_eq!(
        ensure_reads_version_2(&mut device, &new).expect("leaves alone"),
        Outcome::AlreadyReadsVersion2
    );
    assert_eq!(read_chooser(&mut device).expect("reads"), new);
}

#[test]
fn clear_after_end_clears_a_stale_slot_in_the_next_sector() {
    let mut device = formatted_with(8);
    write_chooser_ahead(&mut device, "BOOTX64.EFI", &old_chooser(), 12);
    device.reset();
    let (boot, chain, first_sector, base) = {
        let mut volume = Volume::open(&mut device).expect("opens");
        let boot = *volume.boot_sector();
        let entry = volume.lookup("EFI/BOOT").expect("looks up");
        let directory = entry.directory_cluster().expect("directory");
        let chain: Vec<Cluster> = volume
            .chain(Cluster::from(directory))
            .collect::<Result<_, _>>()
            .expect("chain");
        let first_sector = boot.cluster_first_sector(chain[0]).expect("sector");
        (boot, chain, first_sector, first_sector as usize * 512)
    };
    let chooser_slot = device.bytes[base + 2 * 32..base + 3 * 32].to_vec();
    let mut stale = chooser_slot;
    stale[..11].copy_from_slice(b"STALE   TXT");
    device.bytes[base + 16 * 32..base + 17 * 32].copy_from_slice(&stale);
    assert_eq!(device.bytes[base + 15 * 32], 0);
    let place = Place {
        sector: first_sector,
        offset: 15 * 32,
    };
    clear_after_end(&mut device, boot, &chain, place).expect("clears");
    assert_eq!(device.bytes[base + 16 * 32], 0);
}

#[test]
fn a_read_only_chooser_is_replaced_and_the_old_copy_is_removed() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume(&old);
    let base = efi_boot_base(&mut device);
    device.bytes[base + 2 * 32 + 11] |= 0x01;
    assert_eq!(
        ensure_reads_version_2(&mut device, &new).expect("replaces"),
        Outcome::Replaced
    );
    assert_eq!(read_chooser(&mut device).expect("reads"), new);
    assert!(!lookup_exists(&mut device, OLD_COPY_PATH));
    for _ in 0..3 {
        assert_eq!(
            ensure_reads_version_2(&mut device, &new).expect("leaves alone"),
            Outcome::AlreadyReadsVersion2
        );
    }
    assert_eq!(read_chooser(&mut device).expect("reads"), new);
    assert!(!lookup_exists(&mut device, OLD_COPY_PATH));
}

#[test]
fn a_duplicate_chooser_entry_is_rewritten_at_the_first_slot() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume(&old);
    let base = efi_boot_base(&mut device);
    let chooser_slot = device.bytes[base + 2 * 32..base + 3 * 32].to_vec();
    device.bytes[base + 3 * 32..base + 4 * 32].copy_from_slice(&chooser_slot);
    assert_eq!(
        ensure_reads_version_2(&mut device, &new).expect("replaces"),
        Outcome::Replaced
    );
    assert_eq!(read_chooser(&mut device).expect("reads"), new);
    assert!(!lookup_exists(&mut device, SECOND_PATH));
    assert!(!lookup_exists(&mut device, OLD_COPY_PATH));
    assert_eq!(
        ensure_reads_version_2(&mut device, &new).expect("leaves alone"),
        Outcome::AlreadyReadsVersion2
    );
    assert_eq!(read_chooser(&mut device).expect("reads"), new);
}

#[test]
fn a_second_entry_that_shares_the_chooser_chain_is_refused_without_a_write() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume(&old);
    let base = efi_boot_base(&mut device);
    let mut second_slot = device.bytes[base + 2 * 32..base + 3 * 32].to_vec();
    second_slot[..11].copy_from_slice(b"BOOTX64 NEW");
    device.bytes[base + 3 * 32..base + 4 * 32].copy_from_slice(&second_slot);
    let before = device.bytes.clone();
    device.reset();
    for _ in 0..2 {
        let error = ensure_reads_version_2(&mut device, &new).expect_err("refuses");
        assert!(matches!(error, Error::SecondSharesChooserChain));
        assert_eq!(device.writes, 0);
        assert_eq!(device.bytes, before);
        assert_eq!(read_chooser(&mut device).expect("reads"), old);
        assert!(lookup_exists(&mut device, SECOND_PATH));
    }
}

#[test]
fn the_end_marker_clear_is_flushed_before_the_old_copy_is_written() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume_with(&old, 8, 11);
    let base = efi_boot_base(&mut device);
    let chooser_slot = device.bytes[base + 13 * 32..base + 14 * 32].to_vec();
    device.bytes[base + 16 * 32..base + 17 * 32].copy_from_slice(&chooser_slot);
    device.record_data = true;
    assert_eq!(
        ensure_reads_version_2(&mut device, &new).expect("replaces"),
        Outcome::Replaced
    );
    let next_sector = (base / 512) as u64 + 1;
    let clear = device
        .events
        .iter()
        .position(|event| matches!(event, Event::Write { sector, .. } if *sector == next_sector))
        .expect("a write that clears the stale slot in the next sector");
    let old_copy = device
        .events
        .iter()
        .position(|event| match event {
            Event::Write { data, .. } => data.get(480..491) == Some(&b"BOOTX64 OLD"[..]),
            Event::Flush => false,
        })
        .expect("a write of the old copy at slot 15");
    assert!(
        device.events[clear + 1..old_copy]
            .iter()
            .any(|event| matches!(event, Event::Flush)),
        "no flush between the end-marker clear and the BOOTX64.OLD write"
    );
}

#[test]
fn a_full_directory_returns_no_free_slot_and_removes_the_new_chooser() {
    let old = old_chooser();
    let new = new_chooser();
    let mut device = fresh_volume_with(&old, 1, 12);
    let error = ensure_reads_version_2(&mut device, &new).expect_err("refuses");
    assert!(matches!(error, Error::NoFreeSlot));
    assert_eq!(read_chooser(&mut device).expect("reads"), old);
    assert!(!lookup_exists(&mut device, SECOND_PATH));
}

#[test]
fn the_stored_marker_is_not_the_line() {
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    assert_eq!(MASKED.len(), line.len());
    for (i, (&masked, &byte)) in MASKED.iter().zip(line.iter()).enumerate() {
        assert_eq!(masked ^ KEY, byte, "byte {i}");
    }
    assert!(
        !MASKED.windows(line.len()).any(|window| window == line),
        "MASKED contains the line as one run of bytes"
    );
}
