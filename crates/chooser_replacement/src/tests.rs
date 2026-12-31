use alloc::vec;
use alloc::vec::Vec;

use boot_slot::members::CHOOSER_VERSION_2_LINE;
use file_allocation_table::{
    DirectoryCluster, FileAllocationTableType, FormatOptions, FormatPlan, LookupError, NoClock,
    SectorDevice, SectorSize, Volume, WritableSectorDevice, WritableVolume, WriteError,
};

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TestError;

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

fn formatted() -> MemoryDevice {
    let mut device = MemoryDevice::new(16_384 * 512);
    let plan = FormatPlan::new(
        FormatOptions::new(SectorSize::Bytes512, 16_384)
            .with_file_allocation_table_type(FileAllocationTableType::Fat16)
            .with_sectors_per_cluster(1),
        &mut NoClock,
    )
    .expect("formats");
    plan.write_to(&mut device).expect("writes the format");
    device
}

fn write_chooser(device: &mut MemoryDevice, name: &str, bytes: &[u8]) {
    let mut volume = WritableVolume::open(&mut *device, NoClock).expect("opens");
    let efi = volume
        .create_directory(DirectoryCluster::ROOT, "EFI")
        .expect("creates EFI");
    let efi_directory = efi.directory_cluster().expect("EFI is a directory");
    let boot = volume
        .create_directory(efi_directory, "BOOT")
        .expect("creates BOOT");
    let boot_directory = boot.directory_cluster().expect("BOOT is a directory");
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

fn fresh_volume(old: &[u8]) -> MemoryDevice {
    let mut device = formatted();
    write_chooser(&mut device, "BOOTX64.EFI", old);
    device.reset();
    device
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

#[test]
fn a_cut_at_any_write_leaves_a_chooser_and_a_retry_finishes() {
    let old = vec![b'o'; 3000];
    let line = CHOOSER_VERSION_2_LINE.as_bytes();
    let mut new = vec![b'n'; 5000];
    new[..line.len()].copy_from_slice(line);
    let mut probe = fresh_volume(&old);
    assert_eq!(
        ensure_reads_version_2(&mut probe, &new).expect("replaces"),
        Outcome::Replaced
    );
    let w = probe.writes;
    assert!(w > 0);
    let mut saw_second_before_commit = false;
    for budget in 0..w {
        let mut device = fresh_volume(&old);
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
    }
    assert!(
        saw_second_before_commit,
        "no cut saw BOOTX64.NEW holding the new chooser before the commit"
    );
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
