//! **The shape of the file system operations benchmark** (milestone 1133 (filesystem operations on
//! one ext4 volume, through nife and through Linux)): the metadata operations a file server and a
//! kernel file system both serve, timed one phase each over a directory of small files.
//!
//! The client that runs it, the boot that names its results and the Linux program that runs the
//! same phases (`bench/host/linux_fs_operations.rs`) all read these numbers, so the comparison is of
//! one workload. The phases, in the order they run:
//!
//! 1. `create`: [`FILES`] empty files in one new directory, each created and closed.
//! 2. `stat`: each file opened, its size read and closed (three requests, as a `stat(2)` through a
//!    capability is on nife; Linux does the same three calls, and the one-call `stat(2)` too).
//! 3. `list`: the directory listed through to its end, [`LISTINGS`] times.
//! 4. `rename`: each file renamed within the directory.
//! 5. `unlink`: each renamed file removed.
//! 6. `fsync`: [`SYNCS`] times, a [`SYNC_BYTES`] write at a new offset, then the volume flushed.
//!    The write and the flush are timed together, so a server that applies each write at once and
//!    a kernel that defers it are compared on the cost of a durable write.
//!
//! Name: provisional (lane `lane/1133-ext4-operations-bench`, 2026-12-09 UTC), for the module and
//! every constant in it.

/// Files in the directory the phases work over.
pub const FILES: u64 = 256;

/// Times the `list` phase lists the whole directory.
pub const LISTINGS: u64 = 16;

/// Writes the `fsync` phase makes, each followed by a flush.
pub const SYNCS: u64 = 16;

/// Bytes of each write in the `fsync` phase.
pub const SYNC_BYTES: u64 = 4096;

/// The directory every phase works in, created at the volume's root.
pub const DIRECTORY_NAME: &str = "operations";

/// The file the `fsync` phase writes, inside [`DIRECTORY_NAME`].
pub const SYNC_FILE_NAME: &str = "durable";

/// The client role the bench boot spawns and the client matches on.
pub const ROLE: u64 = 16;

/// How many phase reports the bench boot waits for.
pub const PHASES: usize = 6;

/// The `create` phase's tag, the third word of its report.
pub const CREATE: u64 = 1;
/// The `stat` phase's tag.
pub const STAT: u64 = 2;
/// The `list` phase's tag.
pub const LIST: u64 = 3;
/// The `rename` phase's tag.
pub const RENAME: u64 = 4;
/// The `unlink` phase's tag.
pub const UNLINK: u64 = 5;
/// The `fsync` phase's tag.
pub const FSYNC: u64 = 6;

/// The name of file number `index`: `f` and its four decimal digits. Written into `buffer`, whose
/// length is the return value.
pub const fn file_name(prefix: u8, index: u64, buffer: &mut [u8; 5]) -> usize {
    buffer[0] = prefix;
    let mut digit = 4;
    let mut rest = index;
    while digit > 0 {
        buffer[digit] = b'0' + (rest % 10) as u8;
        rest /= 10;
        digit -= 1;
    }
    5
}

/// The prefix of a file before the `rename` phase.
pub const BEFORE: u8 = b'a';
/// The prefix of a file after the `rename` phase.
pub const AFTER: u8 = b'b';

/// The name the bench boot prints for a phase tag, or `None` for a tag this table does not know.
pub const fn name(tag: u64) -> Option<&'static str> {
    match tag {
        CREATE => Some("fs_ops_create"),
        STAT => Some("fs_ops_stat"),
        LIST => Some("fs_ops_list"),
        RENAME => Some("fs_ops_rename"),
        UNLINK => Some("fs_ops_unlink"),
        FSYNC => Some("fs_ops_fsync"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_five_bytes_and_distinct() {
        let mut a = [0u8; 5];
        let mut b = [0u8; 5];
        assert_eq!(file_name(BEFORE, 7, &mut a), 5);
        assert_eq!(&a, b"a0007");
        file_name(AFTER, FILES - 1, &mut b);
        assert_eq!(&b, b"b0255");
    }

    #[test]
    fn every_phase_has_a_name() {
        for tag in CREATE..=FSYNC {
            assert!(name(tag).is_some());
        }
        assert_eq!(name(0), None);
        assert_eq!(name(FSYNC + 1), None);
        assert_eq!((FSYNC - CREATE + 1) as usize, PHASES);
    }
}
