//! The binaries the service runs, looked up in the boot archive, and the reasons a test
//! gives when one is missing.
//!
//! Name: provisional (lane `maintainer/last-three-over-2000`, 2026-10-12 UTC), for the module and
//! the file.

use super::*;

/// The program that serves every boot disk: `ext4_server_program`, since milestone 1131 (ext4
/// becomes the launch store, and Linux reads the image).
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub const FILE_SERVER: &str = "ext4_server_program";

/// The FS server's binary, packed as [`FILE_SERVER`], or `None` when nothing built it before the
/// archive was packed.
///
/// A test that needs a filesystem skips with [`NO_FS_SERVER`] rather than panicking on the lookup.
/// A wrong archive name would read as `None` everywhere and skip every such test silently.
pub fn fs_server_image() -> Option<&'static [u8]> {
    program(FILE_SERVER)
}

/// The reason a test gives when there is no FS service to talk to. One string, because a dozen
/// files share one cause and a reader comparing two runs should not have to decide whether two
/// wordings mean the same thing.
///
/// It names two causes on purpose: a caller reaches it from [`fs_server_image`] being `None`, or on a
/// machine with no file disk.
pub const NO_FS_SERVER: &str = "no file service on this boot: either nothing packed an \
                                ext4_server_program into this archive, or this machine has no \
                                file disk for one to serve";

/// The binary carrying the block server's role, `block_driver` on every architecture.
///
/// It panics rather than returning `None` because a boot archive without it is a build that did
/// not finish, not a machine without a disk; the disk's absence is [`root_directory`]'s `None`.
pub fn blk_server_image() -> &'static [u8] {
    program("block_driver").expect("no block_driver program in the initial ramdisk")
}
