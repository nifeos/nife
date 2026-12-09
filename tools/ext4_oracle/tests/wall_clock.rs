//! A writable mount stamps what it changes with the wall clock it was given, to the second, and
//! with `rsext4_volume::FIXED_SECONDS` while that clock cannot say, over an image `mkfs.ext4`
//! makes. `e2fsck -fn` then finds the volume clean once it is unmounted.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-server-shipped.

use std::path::Path;
use std::process::Command;

use ext4_oracle_manifest::volume::{self, WallClock};
use ext4_server::{BlockDevice, ErrorNumber, Volume};
use file_system_contract::block;

/// An image held in memory, read and written whole blocks at a time.
struct Memory(Vec<u8>);

impl Memory {
    fn block(&mut self, index: u64) -> Result<&mut [u8], ErrorNumber> {
        let at = index as usize * block::BLOCK_BYTES;
        self.0
            .get_mut(at..at + block::BLOCK_BYTES)
            .ok_or(ext4_server::INPUT_OUTPUT_ERROR)
    }
}

impl BlockDevice for &mut Memory {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        out.copy_from_slice(self.block(index)?);
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        self.0.len() as u64
    }

    fn write_block(
        &mut self,
        index: u64,
        data: &[u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        self.block(index)?.copy_from_slice(data);
        Ok(())
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        Ok(0)
    }

    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        Ok(512)
    }
}

/// A clock stopped at one reading, or one that cannot say.
#[derive(Clone)]
struct Stopped(Option<u64>);

impl WallClock for Stopped {
    fn wall_nanoseconds(&self) -> Option<u64> {
        self.0
    }
}

fn run(program: &str, arguments: &[&str]) -> std::process::Output {
    Command::new(program)
        .args(arguments)
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"))
}

/// An 8 MiB ext4 image of 4,096-byte blocks, as `mkfs.ext4` makes one.
fn image(directory: &Path, name: &str) -> Vec<u8> {
    let path = directory.join(name);
    let path = path.to_str().unwrap();
    let made = run("mkfs.ext4", &["-q", "-F", "-b", "4096", path, "8M"]);
    assert!(made.status.success(), "mkfs.ext4: {made:?}");
    let bytes = std::fs::read(path).unwrap();
    std::fs::remove_file(path).unwrap();
    bytes
}

/// Create `/stamped` under `clock`, give it a modification time of one second and then, when
/// `touch` asks, a `UTIMENS` of now; unmount, and return its modification seconds as a fresh
/// read-only mount reads them, and whether `e2fsck -fn` found the image clean.
fn stamp(name: &str, clock: Stopped, touch: bool) -> (i64, bool) {
    let directory = std::env::temp_dir();
    let mut memory = Memory(image(&directory, name));
    let mut writable = volume::mount_writable_with_clock(&mut memory, clock).unwrap();
    let root = writable.root();
    let file = writable.create_file(root, b"stamped").unwrap();
    if touch {
        writable.set_modified(file, Some(1)).unwrap();
        writable.set_modified(file, None).unwrap();
    }
    writable.unmount().unwrap();
    let mut read = volume::mount(&mut memory).unwrap();
    let root = read.root();
    let (node, _) = read.lookup(root, b"stamped").unwrap().unwrap();
    let seconds = read.status(node).unwrap().modification_seconds;
    drop(read);
    let path = directory.join(name);
    std::fs::write(&path, &memory.0).unwrap();
    let checked = run("e2fsck", &["-fn", path.to_str().unwrap()]);
    std::fs::remove_file(&path).unwrap();
    (seconds, checked.status.success())
}

#[test]
fn a_change_carries_the_wall_clock_to_the_second() {
    let (seconds, clean) = stamp(
        "wall-clock-known.img",
        Stopped(Some(1_765_000_000_999_999_999)),
        false,
    );
    assert_eq!(seconds, 1_765_000_000);
    assert!(clean, "e2fsck -fn found the stamped volume unclean");
}

#[test]
fn a_change_before_the_clock_is_set_carries_the_fixed_time() {
    let (seconds, clean) = stamp("wall-clock-unknown.img", Stopped(None), false);
    assert_eq!(seconds, volume::FIXED_SECONDS as i64);
    assert!(clean, "e2fsck -fn found the stamped volume unclean");
}

#[test]
fn a_utimens_of_now_reads_the_wall_clock() {
    let (seconds, clean) = stamp(
        "wall-clock-touched.img",
        Stopped(Some(1_765_000_000_000_000_000)),
        true,
    );
    assert_eq!(seconds, 1_765_000_000);
    assert!(clean, "e2fsck -fn found the touched volume unclean");
}
