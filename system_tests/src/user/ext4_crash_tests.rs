//! `ext4_crash_tests`: milestone 37 (prove RedoxFS's crash consistency)'s kill mid-transaction, on
//! `ext4_server` (the ext4 twin of the RedoxFS crash test, a prerequisite of milestone 1132
//! (RedoxFS leaves the tree)), on each architecture.
//!
//! The host half is `cargo xtask ext4-crash` (xtask/src/disk.rs `ext4_crash_disk_builds` and
//! xtask/src/disk_check.rs `ext4_crash_disk_is_whole_after_run`): it builds the disk with `rsext4`,
//! holding `cut` at its initial value, boots this test alone with the disk as the ext4 leg's block
//! device 5, and afterwards judges the disk with `e2fsck` and `debugfs`. This half proves the guest
//! side: the server was killed inside the injector, a fresh server mounted what it left, and `cut`
//! holds one payload whole.
//!
//! Its own boot, not the round trip's: the round trip's workload and this kill would share one
//! volume, and each would make the other's verdict a function of the order they ran in.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/1132-ext4-crash-twins, for the module and
//! the file.

use super::std_tests::assert_a_kill_mid_transaction_recovers;
use super::*;

/// **A kill mid-transaction leaves an ext4 volume consistent**: milestone 37's six steps with
/// `ext4_server_program` in place of the RedoxFS server, through the same driver and verifier, the
/// same injector arguments and the same assertions
/// (`std_tests::assert_a_kill_mid_transaction_recovers`). The recovering server replays the
/// journal the killed one left; `cut` must then hold payload A or payload B whole.
///
/// Skips unless this is the ext4 crash boot (`NIFE_EXT4_SERVER_REQUIRED`, set only by the ext4
/// legs, with this test selected by name); fails there if the disk is missing.
///
/// Falsification: attested 2026-12-14. On aarch64, riscv64 and x86_64, with
/// `ext4_server_program` replying through `Server::handle` instead of `Server::handle_and_commit`,
/// the killed server lost its first acknowledged write and the recovering server read the volume's
/// initial 65 bytes, failing this test. Its replay is `cargo xtask ext4-crash <arch>`, since the
/// test needs the ext4 crash boot; the patch against the server program lives in `nifeos/ext4`.
#[test_case]
fn ext4_crash_a_kill_mid_transaction_leaves_the_volume_consistent() {
    let server = program("ext4_server_program")
        .expect("no ext4_server_program in this archive: `packages/base-image.toml` lists it");
    if env!("NIFE_EXT4_SERVER_REQUIRED").is_empty() {
        crate::testing::skip!("not an ext4 leg: only it attaches the ext4 disk");
    }
    assert!(
        fs_service::is_ext4_disk_present(),
        "no ext4 disk at block device 5, and NIFE_EXT4_SERVER_REQUIRED is set: the runner did not \
         attach NIFE_EXT4_DISK"
    );
    assert_a_kill_mid_transaction_recovers(
        fs_service::CrashDisk::Ext4,
        program("block_driver").expect("no block_driver program in the initial ramdisk"),
        server,
        program("fs_test_client").expect("no fs_test_client program in the initial ramdisk"),
    );
}
