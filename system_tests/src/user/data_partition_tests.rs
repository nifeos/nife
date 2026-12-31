//! **The virtio block server's marked endpoint holds a client to the Moho data partition**
//! (nifeos/nife#5453). The tests run the real virtio block server over the blank-disk fixture,
//! stage partition tables in device block 0, and save and restore every block they touch.
//!
//! The missing-partition test runs first alphabetically, because the server caches a found window
//! and never re-looks it up after success; the missing test's refusals are not cached.
//!
//! Name: provisional, minted 2026-12-30 (UTC) by lane/5453-data-partition-virtio-sd.

use moho_abi::block;
use moho_abi::service_error::Code;

use super::*;

/// The blank disk under the real virtio block server, with its geometry checked: 512-byte logical
/// blocks and at most 64 MiB, which the partition tests need to write block 0. `None` when the
/// fixture is absent or has another geometry, so the test skips through `skip_unless_required!`.
fn start() -> Option<disk_service::BlankDisk> {
    let disk = disk_service::blank_disk(fs_service::blk_server_image())?;
    if let Some(ready) = disk.blk_ready {
        let [word, ..] = crate::sched::ipc_receive(ready);
        assert_eq!(
            word,
            caretaker_start_conventions::READY,
            "the virtio block server did not bring the blank disk up",
        );
    }
    let logical = call(&disk, block::Operation::GET_LOGICAL_BLOCK_BYTES, 1, 0);
    let size = call(&disk, block::Operation::GET_SIZE_BYTES, 1, 0);
    if logical != 512 || size > 64 * 1024 * 1024 {
        return None;
    }
    Some(disk)
}

/// The shared block, as the blk contract's turn-taking gives it: one client at a time, and the
/// server touches this page only during a CALL this thread is not making.
fn shared_block(disk: &disk_service::BlankDisk) -> &'static mut [u8; block::BLOCK_BYTES] {
    // SAFETY: see above.
    unsafe {
        &mut *(crate::arch::mmu::phys_to_virt(disk.blk_shared).get()
            as *mut [u8; block::BLOCK_BYTES])
    }
}

/// One unbadged `block` CALL to the virtio block server.
fn call(
    disk: &disk_service::BlankDisk,
    operation: block::Operation,
    count: usize,
    block_number: u64,
) -> i64 {
    crate::sched::ipc_call(
        disk.blk_ep,
        [
            block::request(operation, count).expect("the block count is in range"),
            block_number,
        ],
    )[0] as i64
}

/// One `block` CALL to the virtio block server with `DATA_PARTITION_BADGE`.
fn badged_call(
    disk: &disk_service::BlankDisk,
    operation: block::Operation,
    count: usize,
    block_number: u64,
) -> i64 {
    crate::sched::ipc_call_badged(
        disk.blk_ep,
        [
            block::request(operation, count).expect("the block count is in range"),
            block_number,
        ],
        driver_process_contract::block::DATA_PARTITION_BADGE,
    )[0] as i64
}

/// Read device block `at` unbadged into `shared_block`.
fn read_block(disk: &disk_service::BlankDisk, at: u64) {
    shared_block(disk).fill(0xaa);
    assert_eq!(
        call(disk, block::Operation::READ, 1, at),
        0,
        "reading device block {at} unbadged failed"
    );
}

/// The blocks the tests save for restoring, in `.bss` so they do not sit on the boot stack.
fn saved() -> &'static mut [[u8; block::BLOCK_BYTES]; 5] {
    static mut SAVED: [[u8; block::BLOCK_BYTES]; 5] = [[0; block::BLOCK_BYTES]; 5];
    let p = &raw mut SAVED;
    // SAFETY: the harness runs test cases one at a time, and only this module's save and restore
    // touch the array.
    unsafe { &mut *p }
}

/// Save device block `at`'s bytes into `slot` for restoring it after the test.
fn save_block(disk: &disk_service::BlankDisk, at: u64, slot: &mut [u8; block::BLOCK_BYTES]) {
    read_block(disk, at);
    *slot = *shared_block(disk);
}

/// Write `saved` back to device block `at` unbadged.
fn restore_block(disk: &disk_service::BlankDisk, at: u64, saved: &[u8; block::BLOCK_BYTES]) {
    *shared_block(disk) = *saved;
    assert_eq!(
        call(disk, block::Operation::WRITE, 1, at),
        0,
        "restoring device block {at} unbadged failed"
    );
}

/// Write the shared block to device block `at` unbadged.
fn write_block(disk: &disk_service::BlankDisk, at: u64) {
    assert_eq!(
        call(disk, block::Operation::WRITE, 1, at),
        0,
        "writing device block {at} unbadged failed"
    );
}

/// One partition entry of type `kind` covering `first..=last`.
fn partition_entry(
    kind: u128,
    unique: u128,
    first: u64,
    last: u64,
) -> globally_unique_id_partition_table::Entry {
    use globally_unique_id_partition_table::Entry;
    use globally_unique_id_partition_table::uuid::Uuid;
    Entry::new(Uuid::from_u128(kind), Uuid::from_u128(unique), first, last)
}

/// Stage a primary partition table with `entries` into the shared block: the header in bytes
/// 512..1024 and a four-entry array in 1024..1536 of the 4096-byte block a `WRITE` carries, zero
/// elsewhere.
fn stage_partition_table(
    disk: &disk_service::BlankDisk,
    disk_size_bytes: u64,
    entries: &[globally_unique_id_partition_table::Entry],
) {
    use globally_unique_id_partition_table::PartitionTable;
    use globally_unique_id_partition_table::uuid::Uuid;
    let mut array = [0u8; 512];
    let table = PartitionTable::create(
        Uuid::from_u128(0x5453),
        512,
        disk_size_bytes / 512,
        entries,
        &mut array,
    )
    .expect("fixture partition table");
    let block = shared_block(disk);
    block.fill(0);
    block[1024..1536].copy_from_slice(table.entry_array());
    table
        .write_primary_header(&mut block[512..1024])
        .expect("the header fits");
}

/// A 64-bit checksum of a block, for comparing a block read back with what was staged.
fn block_checksum(block: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in block {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Every verb called with `DATA_PARTITION_BADGE` answers `Code::BadState`.
fn assert_badged_refused(disk: &disk_service::BlankDisk) {
    use moho_abi::block::Operation;
    for (op, what) in [
        (Operation::GET_SIZE_BYTES, "GET_SIZE_BYTES"),
        (
            Operation::GET_LOGICAL_BLOCK_BYTES,
            "GET_LOGICAL_BLOCK_BYTES",
        ),
        (Operation::READ, "READ"),
        (Operation::WRITE, "WRITE"),
        (Operation::FLUSH, "FLUSH"),
    ] {
        let reply = badged_call(disk, op, 1, 0);
        assert_eq!(
            reply,
            Code::BadState.word(),
            "{what} with DATA_PARTITION_BADGE was not refused BadState"
        );
    }
}

/// **A client held to the data partition is refused when the disk has none.** Three disks in turn,
/// block 0 holding all zeros, a table with only a boot slot, and a table with two data partitions:
/// every verb called with `DATA_PARTITION_BADGE` answers `Code::BadState`, and device block 0 reads
/// back as it was written. A missing partition serves nothing, never the whole disk.
///
/// Falsification: replayable `system_tests/falsifications/user.data_partition_tests.a_client_held_to_a_missing_data_partition_is_refused_on_virtual_io.patch`
#[test_case]
fn a_client_held_to_a_missing_data_partition_is_refused_on_virtual_io() {
    use moho_abi::block::Operation;
    use moho_abi::partition_type::{MOHO_BOOT, MOHO_DATA};

    let Some(disk) = start() else {
        skip_unless_required!(
            PCI_FIXTURES_REQUIRED,
            "no blank-disk fixture attached or its geometry is not 512-byte blocks of at most 64 MiB"
        );
    };
    let disk_size_bytes = call(&disk, Operation::GET_SIZE_BYTES, 1, 0) as u64;
    let saved = saved();
    save_block(&disk, 0, &mut saved[0]);
    let boot_only = [partition_entry(MOHO_BOOT, 0x20, 2048, 4095)];
    let two_data = [
        partition_entry(MOHO_DATA, 0x21, 2048, 4095),
        partition_entry(MOHO_DATA, 0x22, 4096, 8191),
    ];
    let cases: [Option<&[globally_unique_id_partition_table::Entry]>; 3] =
        [None, Some(&boot_only), Some(&two_data)];
    for entries in cases {
        shared_block(&disk).fill(0);
        if let Some(entries) = entries {
            stage_partition_table(&disk, disk_size_bytes, entries);
        }
        let expected = block_checksum(shared_block(&disk));
        write_block(&disk, 0);
        assert_badged_refused(&disk);
        read_block(&disk, 0);
        assert_eq!(
            block_checksum(shared_block(&disk)),
            expected,
            "device block 0 changed while the client was refused"
        );
    }
    restore_block(&disk, 0, &saved[0]);
}

/// Assert the marked endpoint reports the partition's size and blocks and refuses every request
/// past them, leaving device blocks 255 and 512 as `patterns` wrote them.
fn assert_marked_endpoint_holds_to_the_partition(
    disk: &disk_service::BlankDisk,
    patterns: [u8; 4],
) {
    use moho_abi::block::Operation;
    shared_block(disk).fill(0x11);
    assert_eq!(
        badged_call(disk, Operation::GET_SIZE_BYTES, 1, 0),
        1 << 20,
        "the data partition's size is not 1 MiB"
    );
    assert_eq!(
        badged_call(disk, Operation::GET_LOGICAL_BLOCK_BYTES, 1, 0),
        512,
        "the data partition's logical block size is not 512"
    );

    shared_block(disk).fill(0xaa);
    assert_eq!(
        badged_call(disk, Operation::READ, 1, 0),
        0,
        "badged READ 0 was refused"
    );
    assert!(
        shared_block(disk).iter().all(|&b| b == patterns[1]),
        "badged READ 0 did not return device block 256"
    );

    shared_block(disk).fill(0xaa);
    assert_eq!(
        badged_call(disk, Operation::READ, 1, 255),
        0,
        "badged READ 255 was refused"
    );
    assert!(
        shared_block(disk).iter().all(|&b| b == patterns[2]),
        "badged READ 255 did not return device block 511"
    );

    shared_block(disk).fill(0x33);
    assert_eq!(
        badged_call(disk, Operation::WRITE, 1, 255),
        0,
        "badged WRITE 255 was refused"
    );
    read_block(disk, 511);
    assert!(
        shared_block(disk).iter().all(|&b| b == 0x33),
        "badged WRITE 255 did not land on device block 511"
    );

    for (op, count, block_number, what) in [
        (Operation::READ, 1usize, 256u64, "READ 256"),
        (Operation::WRITE, 1, 256, "WRITE 256"),
        (Operation::WRITE, 2, 255, "a two-block WRITE at 255"),
        (Operation::READ, 1, u64::MAX, "READ u64::MAX"),
    ] {
        assert_eq!(
            badged_call(disk, op, count, block_number),
            Code::InvalidInput.word(),
            "{what} was not refused InvalidInput"
        );
    }

    read_block(disk, 255);
    assert!(
        shared_block(disk).iter().all(|&b| b == patterns[0]),
        "a refused badged write changed device block 255"
    );
    read_block(disk, 512);
    assert!(
        shared_block(disk).iter().all(|&b| b == patterns[3]),
        "a refused badged write changed device block 512"
    );
}

/// **A client held to the data partition reaches nothing else.** The one data partition covers
/// logical blocks 2048..=4095, device blocks 256..=511; the client reads and writes those, and
/// every request past them answers `Code::InvalidInput`. The unbadged connection still sees the
/// whole disk.
///
/// Falsification: replayable `system_tests/falsifications/user.data_partition_tests.a_client_held_to_the_data_partition_reaches_nothing_else_on_virtual_io.patch`
#[test_case]
fn a_client_held_to_the_data_partition_reaches_nothing_else_on_virtual_io() {
    use moho_abi::block::Operation;
    use moho_abi::partition_type::MOHO_DATA;

    let Some(disk) = start() else {
        skip_unless_required!(
            PCI_FIXTURES_REQUIRED,
            "no blank-disk fixture attached or its geometry is not 512-byte blocks of at most 64 MiB"
        );
    };
    let whole_size = call(&disk, Operation::GET_SIZE_BYTES, 1, 0) as u64;
    let saved = saved();
    for (slot, at) in saved.iter_mut().zip([0u64, 255, 256, 511, 512]) {
        save_block(&disk, at, slot);
    }
    let entry = [partition_entry(MOHO_DATA, 0x31, 2048, 4095)];
    stage_partition_table(&disk, whole_size, &entry);
    let table_checksum = block_checksum(shared_block(&disk));
    write_block(&disk, 0);

    let patterns = [0x25u8, 0x26, 0x27, 0x28];
    for (at, pattern) in [255u64, 256, 511, 512].into_iter().zip(patterns) {
        shared_block(&disk).fill(pattern);
        write_block(&disk, at);
    }

    assert_marked_endpoint_holds_to_the_partition(&disk, patterns);

    assert_eq!(
        call(&disk, Operation::GET_SIZE_BYTES, 1, 0) as u64,
        whole_size,
        "unbadged GET_SIZE_BYTES is no longer the whole disk"
    );
    read_block(&disk, 0);
    assert_eq!(
        block_checksum(shared_block(&disk)),
        table_checksum,
        "device block 0 changed during the marked requests"
    );

    restore_block(&disk, 0, &saved[0]);
    restore_block(&disk, 255, &saved[1]);
    restore_block(&disk, 256, &saved[2]);
    restore_block(&disk, 511, &saved[3]);
    restore_block(&disk, 512, &saved[4]);
    read_block(&disk, 0);
    assert_eq!(
        block_checksum(shared_block(&disk)),
        block_checksum(&saved[0]),
        "device block 0 was not restored"
    );
}
