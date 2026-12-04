//! Format a fresh ext4 volume with `rsext4` on the host: the first half of the ext4 launch volume
//! `cargo xtask base-image` writes (milestone 1131 (ext4 becomes the launch store, and Linux reads
//! the image)).
//!
//! Usage: `ext4_oracle_format <image> <mebibytes>`
//!
//! It creates `<image>`, or truncates it, at `<mebibytes>` MiB of 512-byte sectors and formats it
//! at 4 KiB blocks and 256-byte inodes. The format's own timestamps come from `SOURCE_DATE_EPOCH`
//! (0 when unset), so the same epoch gives the same bytes: `rsext4` derives the volume's UUID and
//! hash seed from constants, not from a random source. `ext4_oracle_server_write` then puts the
//! files on it through `ext4_server`'s file-service requests, the path the on-target server takes.
//! A format refused prints `FORMAT-ERROR` and exits 2.
//!
//! Name: provisional, minted 2026-12-04 (UTC) by milestone/1131-ext4-becomes-the-launch-store.
//! calef names files.
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;

use rsext4::error::Ext4Result;
use rsext4::*;

/// The logical sector size the image is formatted for, the one every virtio block device in the
/// boot path reports.
const SECTOR_BYTES: u32 = 512;
/// The filesystem block size: what `mkfs.ext4` picks for a volume this size and over.
const BLOCK_BYTES: u32 = 4096;
/// The on-disk inode size, room for the extended attributes the launch store keeps in-inode.
const INODE_BYTES: u16 = 256;

struct Image {
    file: File,
    sectors: u64,
}

impl BlockIo for Image {
    fn read(&mut self, buffer: &mut [u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        let n = SECTOR_BYTES as usize * count as usize;
        if buffer.len() < n {
            return Err(Ext4Error::buffer_too_small(buffer.len(), n));
        }
        self.file
            .read_exact_at(&mut buffer[..n], sector.raw() * u64::from(SECTOR_BYTES))
            .map_err(|_| Ext4Error::io())
    }
    fn write(&mut self, buffer: &[u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        let n = SECTOR_BYTES as usize * count as usize;
        if buffer.len() < n {
            return Err(Ext4Error::buffer_too_small(buffer.len(), n));
        }
        self.file
            .write_all_at(&buffer[..n], sector.raw() * u64::from(SECTOR_BYTES))
            .map_err(|_| Ext4Error::io())
    }
    fn flush(&mut self) -> Ext4Result<()> {
        self.file.sync_data().map_err(|_| Ext4Error::io())
    }
    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(SECTOR_BYTES, self.sectors)
    }
    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities {
            flush: true,
            ..DeviceCapabilities::default()
        }
    }
}

/// The time the format records: `SOURCE_DATE_EPOCH`, for reproducible bytes.
struct EpochClock(i64);
impl Clock for EpochClock {
    fn now(&self) -> Ext4Result<Ext4Timestamp> {
        Ok(Ext4Timestamp::new(self.0, 0))
    }
}

fn main() {
    ext4_oracle_manifest::crc32c_path::select();
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: ext4_oracle_format <image> <mebibytes>");
        std::process::exit(64);
    }
    let mebibytes: u64 = args[2].parse().expect("the size is a number of mebibytes");
    let epoch: i64 = match std::env::var("SOURCE_DATE_EPOCH") {
        Ok(s) => s.parse().expect("SOURCE_DATE_EPOCH is a number of seconds"),
        Err(_) => 0,
    };
    let bytes = mebibytes << 20;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&args[1])
        .expect("the image opens for writing");
    file.set_len(bytes).expect("the image takes its length");
    let image = Image {
        file,
        sectors: bytes / u64::from(SECTOR_BYTES),
    };
    let options = MkfsOptions {
        block_size: BLOCK_BYTES,
        inode_size: INODE_BYTES,
    };
    if let Err(e) = format(image, EpochClock(epoch), options) {
        println!("FORMAT-ERROR\t{e:?}");
        std::process::exit(2);
    }
}
