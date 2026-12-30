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

/// Skip unless this is the ext4 leg, which says so with `NIFE_EXT4_SERVER_REQUIRED`; fail where
/// it is and its disk is missing. Every archive packs the program, since it serves every boot disk.
///
/// The flag decides, not the disk: without the leg's disk, block device 4 is the first PCI disk
/// on a board with four virtio-mmio disks, and that carries no volume of the leg's making.
macro_rules! skip_without_the_ext4_leg {
    () => {
        assert!(
            program("ext4_server_program").is_some(),
            "no ext4_server_program in this archive: `packages/base-image.toml` lists it"
        );
        if env!("NIFE_EXT4_SERVER_REQUIRED").is_empty() {
            crate::testing::skip!("not the ext4 leg: only it attaches its disk");
        }
        assert!(
            fs_service::is_ext4_disk_present(),
            "no ext4 disk at block device 4, and NIFE_EXT4_SERVER_REQUIRED is set: the runner did \
             not attach NIFE_EXT4_DISK"
        );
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
    use caretaker_start_conventions::READY;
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
/// now use `ext4_formatter` too: it refuses with no entropy and with no disk, neither refusal
/// leaves a filesystem, and with both it formats the partition and writes the file a second
/// process then reads. `tools/ext4_oracle/qemu_round_trip.py` judges the partition afterwards with
/// `e2fsck -fn` and `debugfs`.
///
/// It runs on a blank disk no test has partitioned, and skips when the write half got there first:
/// that test's host check reads the ext4 filesystem it made, which a format here would replace.
/// Every archive carries the formatter, since `packages/base-image.toml` lists it; this test stays
/// for the ext4 leg's filtered boot.
///
/// Falsification: unfalsified. A replay needs the ext4 leg, which only the `ext4-server-qemu` CI
/// rows run.
#[test_case]
fn ext4_server_formatter_needs_a_disk_and_an_entropy_rendezvous() {
    let required = !env!("NIFE_EXT4_SERVER_REQUIRED").is_empty();
    let formatter = program("ext4_formatter")
        .expect("no ext4_formatter in this archive, though packages/base-image.toml lists it");
    let Some(disk) = disk_service::blank_disk(fs_service::blk_server_image()) else {
        assert!(
            !required,
            "no blank-disk fixture attached, and NIFE_EXT4_SERVER_REQUIRED is set"
        );
        crate::testing::skip!("no blank-disk fixture attached (this boot did not build one)");
    };
    if let Some(ready) = disk.blk_ready {
        let [word, ..] = crate::sched::ipc_receive(ready);
        assert_eq!(word, caretaker_start_conventions::READY);
    }
    let report = disk_service::start_partitioner(
        super::disk_tests::partitioner_image(),
        &disk,
        super::disk_tests::ROLE_VERIFY,
        None,
    );
    let [_, partitions, ..] = crate::sched::ipc_receive(report);
    if partitions != 0 {
        crate::testing::skip!(
            "the write half partitioned the blank disk first in this boot: its host check reads \
             the ext4 filesystem it made"
        );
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
