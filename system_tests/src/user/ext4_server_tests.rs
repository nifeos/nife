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
    use file_system_fixture::ext4_leg::{STOP_ON_SEND, UNMOUNTED};
    skip_without_the_ext4_leg!();
    let run = fs_service::start_ext4(
        program("block_driver").expect("no block_driver program in the initial ramdisk"),
        program("ext4_server_program").expect("checked above"),
        program("fs_test_client").expect("no fs_test_client program in the initial ramdisk"),
        STOP_ON_SEND,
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

/// **`ext4_formatter` makes an ext4 filesystem in the Moho data partition, and cannot without
/// both the disk and the entropy rendezvous.** The write half's steps
/// (`disk_tests::the_write_half_needs_a_disk_and_an_entropy_rendezvous_and_holds_nothing_else`)
/// run with the ext4 formatter in `mkfs`'s place: it refuses with no entropy and with no disk,
/// neither refusal leaves a filesystem, and with both it formats the partition and writes the file
/// a second process then reads. `tools/ext4_oracle/qemu_round_trip.py` judges the partition
/// afterwards with `e2fsck -fn` and `debugfs`.
///
/// It runs on a blank disk no test has partitioned, and skips when the write half got there first:
/// that test's host check reads the RedoxFS filesystem it made, which a format here would replace.
/// Only the ext4 leg packs the formatter, and its filter runs this test alone of the two.
///
/// Falsification: unfalsified. A replay needs the ext4 leg, which only the `ext4-server-qemu` CI
/// rows run.
#[test_case]
fn ext4_server_formatter_needs_a_disk_and_an_entropy_rendezvous() {
    let required = !env!("NIFE_EXT4_SERVER_REQUIRED").is_empty();
    let Some(formatter) = program("ext4_formatter") else {
        assert!(
            !required,
            "no ext4_formatter in this archive, and NIFE_EXT4_SERVER_REQUIRED is set: the ext4 leg \
             built it and it did not reach the archive"
        );
        crate::testing::skip!("no ext4_formatter in this archive: only the ext4 leg packs it");
    };
    let Some(disk) = disk_service::blank_disk(fs_service::blk_server_image()) else {
        assert!(
            !required,
            "no blank-disk fixture attached, and NIFE_EXT4_SERVER_REQUIRED is set"
        );
        crate::testing::skip!("no blank-disk fixture attached (this boot did not build one)");
    };
    if let Some(ready) = disk.blk_ready {
        let [word, ..] = crate::sched::ipc_receive(ready);
        assert_eq!(word, file_system_contract::start_conventions::READY);
    }
    let report = disk_service::start_partitioner(
        super::disk_tests::partitioner_image(),
        &disk,
        super::disk_tests::ROLE_VERIFY,
        None,
    );
    let [_, partitions, ..] = crate::sched::ipc_receive(report);
    if partitions != 0 {
        crate::testing::skip!("the write half partitioned the blank disk first in this boot");
    }
    let entropy = super::disk_tests::entropy_rendezvous();
    let Some(entropy) = entropy else {
        assert!(
            !required,
            "no entropy device, and NIFE_EXT4_SERVER_REQUIRED is set"
        );
        crate::testing::skip!("no virtio-rng device on the bus this fixture asks for");
    };
    super::disk_tests::partition_phase(&disk, entropy);
    super::disk_tests::mkfs_phase(formatter, &disk, entropy);
}
