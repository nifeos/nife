//! `ext4_server_tests`: `ext4_server` reads and writes a drive Linux formatted (milestone 190
//! (ext4, read and write), its QEMU leg), on each architecture.
//!
//! The host half is `tools/ext4_oracle/qemu_round_trip.py`: it formats the disk with `mkfs.ext4`,
//! puts the files and the script on it, runs this test, and afterwards judges the disk with
//! `e2fsck -fn`, `debugfs` and `borg check`. This half proves the guest side: the server mounted
//! the volume, every line of the script succeeded, and the unmount left it clean.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu, for the module and
//! the file.

use super::*;

/// The server program's word after a stop that unmounted cleanly: `UNMOUNTED` in
/// `tools/ext4_server_program/src/main.rs`, which is its own workspace and cannot be imported.
const UNMOUNTED: u64 = 0xE4_0002;

/// Skip unless the ext4 leg packed the program and attached its disk; fail instead where it said
/// it did.
macro_rules! skip_without_the_ext4_leg {
    () => {
        let required = !env!("NIFE_EXT4_SERVER_REQUIRED").is_empty();
        if program("ext4_server_program").is_none() {
            assert!(
                !required,
                "no ext4_server_program in this archive, and NIFE_EXT4_SERVER_REQUIRED is set: \
                 the ext4 leg built it and it did not reach the archive"
            );
            crate::testing::skip!(
                "no ext4_server_program in this archive: only the ext4 leg packs it"
            );
        }
        if !fs_service::is_ext4_disk_present() {
            assert!(
                !required,
                "no ext4 disk at block device 5, and NIFE_EXT4_SERVER_REQUIRED is set: the runner \
                 did not attach NIFE_EXT4_DISK"
            );
            crate::testing::skip!("no ext4 disk attached: only the ext4 leg attaches it");
        }
    };
}

/// **`ext4_server` runs a scripted workload on a drive `mkfs.ext4` made, and unmounts it clean.**
/// The script, which the host wrote onto the volume, reads the files Linux put there, copies a
/// `borg` repository, writes new files, renames, removes, sets an extended attribute and syncs;
/// the client reports every line done. The stop that follows must unmount without error, so the
/// host's `e2fsck -fn` finds the journal empty and the volume clean.
///
/// Falsification: unfalsified. A replay needs the ext4 leg, which only the `ext4-server-qemu` CI
/// rows run.
#[test_case]
fn ext4_server_writes_a_drive_linux_formatted() {
    use file_system_contract::start_conventions::READY;
    use file_system_fixture::SUCCESS;
    skip_without_the_ext4_leg!();
    let run = fs_service::start_ext4(
        program("block_driver").expect("no block_driver program in the initial ramdisk"),
        program("ext4_server_program").expect("checked above"),
        program("fs_test_client").expect("no fs_test_client program in the initial ramdisk"),
    )
    .expect("the ext4 disk was present a moment ago and the block server refused it");
    assert_eq!(
        crate::sched::ipc_receive(run.blk_ready)[0],
        READY,
        "the block server did not bring the ext4 disk up",
    );
    let mounted = crate::sched::ipc_receive(run.ready)[0];
    assert_eq!(
        mounted, READY,
        "the ext4 server did not mount the volume mkfs.ext4 made (word {mounted:#x})",
    );
    let [w0, w1, w2, ..] = crate::sched::ipc_receive(run.report);
    assert_eq!(
        w0, SUCCESS,
        "the workload failed at script line {w2}: reply {w0:#x}, {w1:#x} (0xBADD_0000 | stage << \
         12 | errno; stages in fixtures/src/fs_test_client/ext4_workload.rs)",
    );
    crate::println!("    (ext4 workload: {w1} script lines run) ");
    fs_service::stop_ext4(&run);
    let unmounted = crate::sched::ipc_receive(run.ready)[0];
    assert_eq!(
        unmounted, UNMOUNTED,
        "the ext4 server did not unmount the volume cleanly (word {unmounted:#x})",
    );
}
