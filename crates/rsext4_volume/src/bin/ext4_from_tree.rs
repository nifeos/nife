//! **Make an ext4 volume from a host directory tree**, with `rsext4` through this crate's adapter:
//! the launch volume `cargo xtask base-image` writes and the boot disks `cargo xtask` builds
//! (milestone 1131 (ext4 becomes the launch store, and Linux reads the image)).
//!
//! Usage: `ext4_from_tree <image> <mebibytes> <tree>`
//!
//! It creates `<image>`, or truncates it, at `<mebibytes>` MiB of 512-byte sectors, formats it at
//! 4 KiB blocks and 256-byte inodes, mounts it writable through
//! [`rsext4_volume::mount_writable_with_clock`],
//! the mount the on-target server takes, and copies `<tree>` onto the volume's root through the
//! server's [`Volume`] calls: each directory, regular file and symbolic link under it, in byte
//! order of name, and nothing else. A link is copied as its target's bytes, not followed. Any
//! other special file in the tree is refused.
//!
//! The format and every node it writes are dated by `SOURCE_DATE_EPOCH` when it is set, and by the
//! host's clock when it is not, as `redoxfs_host` dates its images: an image made for shipping
//! (`cargo xtask base-image` always sets the variable) holds the same bytes on every build, and a
//! test disk's files carry the time they were made. `rsext4` derives the volume's id and hash seed
//! from constants. No host owner, mode, file time or directory order reaches the volume.
//!
//! Exits 0 when the volume is written and unmounted; 2 with `FORMAT-ERROR` when the format is
//! refused (16 MiB is too small for the journal at 4 KiB blocks); 3 with `MOUNT-ERROR`,
//! `WRITE-ERROR` or `UNMOUNT-ERROR` and what refused it; 64 on a usage error.
//!
//! # BUGS
//!
//! - **Every volume it writes has the same filesystem universally unique identifier (UUID)**,
//!   because `rsext4` derives the UUID from constants and takes none from its caller, so a host
//!   that mounts by UUID cannot tell two such volumes apart.
//!
//! Name: provisional, minted 2026-12-04 (UTC) by milestone/1131-ext4-becomes-the-launch-store.
//! calef names files.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::exit;

use ext4_server::{BlockDevice, ErrorNumber, INPUT_OUTPUT_ERROR, NodeId, Volume};
use file_system_contract::block;
use rsext4::error::Ext4Result;
use rsext4::{
    BlockIo, Clock, DeviceCapabilities, DeviceGeometry, Ext4Error, Ext4Timestamp, MkfsOptions,
    SectorId, format,
};

/// The logical sector size the image is formatted for, the one every virtio block device in the
/// boot path reports.
const SECTOR_BYTES: u32 = 512;
/// The filesystem block size: what `mkfs.ext4` picks for a volume this size and over.
const BLOCK_BYTES: u32 = 4096;
/// The on-disk inode size, room for the extended attributes the launch store keeps in-inode.
const INODE_BYTES: u16 = 256;
/// How much of a file one write call carries.
const WRITE_BYTES: usize = 64 * 1024;

/// The image file as `rsext4`'s device, for the format.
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

/// The time the volume records, for the format and every node: `SOURCE_DATE_EPOCH`'s whole seconds
/// when it is set, for reproducible bytes, and the host's clock when it is not.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
#[derive(Clone, Copy)]
struct EpochClock(Option<i64>);

impl EpochClock {
    /// The reading in nanoseconds since the epoch. A host clock before 1970 reads as 0.
    fn nanoseconds(self) -> u64 {
        match self.0 {
            Some(seconds) => (seconds.max(0) as u64).saturating_mul(1_000_000_000),
            None => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |t| t.as_nanos() as u64),
        }
    }
}

impl Clock for EpochClock {
    fn now(&self) -> Ext4Result<Ext4Timestamp> {
        let nanoseconds = self.nanoseconds();
        Ok(Ext4Timestamp::new(
            (nanoseconds / 1_000_000_000) as i64,
            (nanoseconds % 1_000_000_000) as u32,
        ))
    }
}

impl rsext4_volume::WallClock for EpochClock {
    fn wall_nanoseconds(&self) -> Option<u64> {
        Some(self.nanoseconds())
    }
}

/// The image file as the block device the server reads, in whole blocks of the contract.
struct FileBlocks {
    file: File,
    size_bytes: u64,
    flushes: u64,
}

impl BlockDevice for FileBlocks {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        let at = index * block::BLOCK_BYTES as u64;
        if at >= self.size_bytes {
            return Err(INPUT_OUTPUT_ERROR);
        }
        let take = (self.size_bytes - at).min(block::BLOCK_BYTES as u64) as usize;
        out[take..].fill(0);
        self.file
            .read_exact_at(&mut out[..take], at)
            .map_err(|_| INPUT_OUTPUT_ERROR)
    }

    fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    fn write_block(
        &mut self,
        index: u64,
        data: &[u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        let at = index * block::BLOCK_BYTES as u64;
        if at >= self.size_bytes {
            return Err(INPUT_OUTPUT_ERROR);
        }
        let take = (self.size_bytes - at).min(block::BLOCK_BYTES as u64) as usize;
        self.file
            .write_all_at(&data[..take], at)
            .map_err(|_| INPUT_OUTPUT_ERROR)
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        self.file.sync_data().map_err(|_| INPUT_OUTPUT_ERROR)?;
        self.flushes += 1;
        Ok(self.flushes)
    }

    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        Ok(SECTOR_BYTES)
    }
}

/// Copy the host directory `from` into the volume's directory `into`, entries in byte order of
/// name. What refused it, as a line to print, on failure.
fn copy_tree(volume: &mut impl Volume, from: &Path, into: NodeId) -> Result<(), String> {
    let listed = std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
    let mut entries = listed
        .map(|entry| entry.map_err(|e| format!("{}: {e}", from.display())))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let host = entry.path();
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", host.display()))?;
        let refused = |errno: ErrorNumber| format!("{}: errno {errno}", host.display());
        if kind.is_dir() {
            let node = volume.create_directory(into, name).map_err(refused)?;
            copy_tree(volume, &host, node)?;
        } else if kind.is_file() {
            let node = volume.create_file(into, name).map_err(refused)?;
            let data = std::fs::read(&host).map_err(|e| format!("{}: {e}", host.display()))?;
            let mut done = 0;
            while done < data.len() {
                let end = data.len().min(done + WRITE_BYTES);
                let n = volume
                    .write(node, done as u64, &data[done..end])
                    .map_err(refused)?;
                if n == 0 {
                    return Err(format!("{}: the volume took no bytes", host.display()));
                }
                done += n;
            }
        } else if kind.is_symlink() {
            let target =
                std::fs::read_link(&host).map_err(|e| format!("{}: {e}", host.display()))?;
            volume
                .create_symbolic_link(into, name, target.as_os_str().as_encoded_bytes())
                .map_err(refused)?;
        } else {
            return Err(format!(
                "{}: neither a directory, a regular file nor a symbolic link",
                host.display()
            ));
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: ext4_from_tree <image> <mebibytes> <tree>");
        exit(64);
    }
    let Ok(mebibytes) = args[2].parse::<u64>() else {
        eprintln!("ext4_from_tree: the size is a number of mebibytes");
        exit(64);
    };
    let clock = match std::env::var("SOURCE_DATE_EPOCH") {
        Ok(s) => match s.parse() {
            Ok(epoch) => EpochClock(Some(epoch)),
            Err(_) => {
                eprintln!("ext4_from_tree: SOURCE_DATE_EPOCH is a number of seconds");
                exit(64);
            }
        },
        Err(_) => EpochClock(None),
    };
    let bytes = mebibytes << 20;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&args[1])
        .and_then(|file| file.set_len(bytes).map(|()| file));
    let file = match file {
        Ok(file) => file,
        Err(e) => {
            eprintln!("ext4_from_tree: {}: {e}", args[1]);
            exit(3);
        }
    };
    let image = Image {
        file,
        sectors: bytes / u64::from(SECTOR_BYTES),
    };
    let options = MkfsOptions {
        block_size: BLOCK_BYTES,
        inode_size: INODE_BYTES,
    };
    if let Err(e) = format(image, clock, options) {
        println!("FORMAT-ERROR\t{e:?}");
        exit(2);
    }
    let file = match OpenOptions::new().read(true).write(true).open(&args[1]) {
        Ok(file) => file,
        Err(e) => {
            eprintln!("ext4_from_tree: {}: {e}", args[1]);
            exit(3);
        }
    };
    let blocks = FileBlocks {
        file,
        size_bytes: bytes,
        flushes: 0,
    };
    let mut volume = match rsext4_volume::mount_writable_with_clock(blocks, clock) {
        Ok(volume) => volume,
        Err(e) => {
            println!("MOUNT-ERROR\t{e:?}");
            exit(3);
        }
    };
    let root = volume.root();
    if let Err(complaint) = copy_tree(&mut volume, Path::new(&args[3]), root) {
        println!("WRITE-ERROR\t{complaint}");
        exit(3);
    }
    if let Err(e) = volume.unmount() {
        println!("UNMOUNT-ERROR\t{e:?}");
        exit(3);
    }
}
