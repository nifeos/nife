//! **Two confined EL0 processes drive the machine's NVMe disk** (milestone 261 (the NVMe driver
//! leaves the kernel); DECISIONS §86 (whether an NVMe driver can leave the kernel),
//! nifeos/record:notes/non-volatile-memory-express.md).
//!
//! The sequence milestone 53 (the board's own peripherals) proved: find the controller over §18
//! (the PCIe transport), confine it behind the IOMMU, bring it from reset through identify to an
//! I/O queue pair, and serve the blk verbs. Here the kernel only finds and confines it. An admin
//! process brings it up and creates the I/O queue pair a data plane asks for, and the data plane
//! serves the blk verbs. It is fatal
//! risk 6's prerequisite, not its experiment, and a number measured under QEMU is about QEMU; see
//! the note's "What the test proves, and where".

use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// Wire the server, or `None` when this machine has no NVMe controller (a bare board boot, or a
/// leg the runner did not attach one on). Callers `skip!()` at their own call site rather than
/// have this helper do it, because `skip!()` returns from its immediate caller and a helper is
/// not the test.
fn start() -> Option<non_volatile_memory_express_service::Wiring> {
    let image = program("non_volatile_memory_express")
        .expect("no non_volatile_memory_express program in the initial ramdisk");
    // A controller that is there and refused is a failure, never a skip (milestone 261's bench
    // rehearsal): only `NoController` may skip.
    let w = match non_volatile_memory_express_service::ensure_or_why(image) {
        Ok(w) => w,
        Err(crate::non_volatile_memory_express::Absent::NoController) => return None,
        Err(crate::non_volatile_memory_express::Absent::Unconfined { rid, why }) => panic!(
            "an NVMe controller at requester id {rid:#06x} is on the bus and the IOMMU refused it: \
             {why}. Not a skip: see nifeos/record:notes/risk-6-bench-evening.md"
        ),
        Err(crate::non_volatile_memory_express::Absent::NotAdmitted { rid, why }) => panic!(
            "an NVMe controller at requester id {rid:#06x} is on the bus, no IOMMU confines it and \
             the DMA gate refused it: {why:?}. Every test machine has an IOMMU"
        ),
        Err(crate::non_volatile_memory_express::Absent::Refused { rid, why }) => panic!(
            "an NVMe controller at requester id {rid:#06x} is on the bus and this driver refused              it: {why:?}. Not a skip: see nifeos/record:notes/risk-6-bench-evening.md"
        ),
    };
    if let Some(report) = w.wait_for_ready() {
        assert_eq!(
            report[0],
            caretaker_start_conventions::READY,
            "the NVMe server did not come up (it reported {:#x}, first-read status {:#x}; see \
             components/src/non_volatile_memory_express.rs for the step words)",
            report[0],
            report[2],
        );
        // **The geometry survived the handoff into ring 3.** Compared against what the kernel's
        // admin process read from IDENTIFY, not against a constant: on the runner's image that is
        // 8 MiB and on xenon's Micron it is 256 GB, and this assertion is about the *handoff*
        // rather than about either number (milestone 318).
        assert_eq!(
            report[1], w.size_bytes,
            "the namespace size did not survive the handoff to the data plane (the admin process read \
             {} bytes from IDENTIFY)",
            w.size_bytes,
        );
    }
    // A namespace of no blocks would make every assertion below vacuously true, and
    // the admin process already refuses one; say so here rather
    // than let a silent zero pass for a pass.
    assert!(
        w.size_bytes >= 2 * crate::non_volatile_memory_express::BLOCK_SIZE as u64,
        "the namespace is {} bytes, too small for this test's two blocks",
        w.size_bytes,
    );
    Some(w)
}

/// **The headline.** An unprivileged process drives a real NVMe controller: it answers the disk's
/// size, persists two blocks, brings each back byte for byte, and keeps each write off the other's
/// block, every answer crossing a rendezvous from a client with no device, doorbell or DMA page.
///
/// Every assertion is written against the geometry this boot was handed, never a constant, so it
/// holds on QEMU's 8 MiB image and xenon's 256 GB namespace (milestone 318), and none assumes the
/// disk's prior contents, so it re-runs on a used disk. One test on purpose: bring-up is not
/// idempotent (a second wiring would reset the controller and recreate the queues under the first).
///
/// Falsification: attested 2026-11-09. Dropped the block-to-logical-block conversion in
/// `non_volatile_memory_express::Namespace::transfer_command`, so block 37 started at logical block
/// 37 and not at `37 * blocks_per_transfer`; the second write overwrote seven eighths of the first
/// and the read-back of block 37 came back wrong at byte 512. The crate lives in
/// `partsfoundry/non_volatile_memory_express` now, so the defect is no longer a patch this tree can
/// apply; the crate's own falsification records carry the Kani side of the same conversion.
#[test_case]
fn a_confined_el0_process_serves_the_block_interface_end_to_end() {
    let Some(disk) = start() else {
        crate::testing::skip!("no NVMe controller came up (NIFE_NVME not set on this leg?)");
    };

    // Every test boot fronts the PCIe bus with an IOMMU on all three ISAs, so this run proved the
    // confined configuration; say so if that stops being true. With the driver at EL0 the IOMMU is
    // the whole of what stops a compromised server reaching memory it was not given. This asks
    // whether the unit that is up owns the controller, not whether any is: with two VT-d units
    // those differ.
    assert!(
        disk.confined_by_iommu,
        "the NVMe server was wired without an IOMMU that owns it ({}); the confinement claim is \
         untested",
        disk.scope,
    );

    // SIZE: the server was told the geometry rather than allowed to ask, since asking means
    // IDENTIFY and IDENTIFY is admin. What it answers must be what the admin process read from IDENTIFY,
    // whatever disk this leg attached: 8 MiB for xtask's `mknvmedisk`, 256 GB on xenon.
    assert_eq!(
        disk.blk(moho_abi::block::Operation::GET_SIZE_BYTES, 0) as u64,
        disk.size_bytes,
        "the server answered the wrong size"
    );

    // Two blocks, two patterns, each reading back its own: the second pattern, not zeros expected
    // from a neighbour, shows a write lands where it said, so nothing assumes the disk's prior
    // contents (milestone 318 (the NVMe boot test on real geometry)). Block 37 is far enough in
    // that a server confusing block and LBA units (the classic factor of 8) lands visibly
    // elsewhere; 38, its neighbour, catches a smear.
    const BLOCK: u64 = 37;
    // Both functions of the byte's offset, so a server that returns a constant, a shifted copy, or
    // the other block fails. 251 and 241 are prime to 4096, so neither aliases a page period.
    let first: fn(usize) -> u8 = |i| (i as u64 % 251) as u8;
    let second: fn(usize) -> u8 = |i| ((i as u64 % 241) as u8) ^ 0x5a;

    for (block, pattern) in [(BLOCK, first), (BLOCK + 1, second)] {
        // SAFETY: the blk contract's turn-taking. A request is a CALL, so this thread holds the
        // buffer exactly while the server is not running, and vice versa.
        for (i, b) in unsafe { disk.transfer_block() }.iter_mut().enumerate() {
            *b = pattern(i);
        }
        assert_eq!(
            disk.blk(moho_abi::block::Operation::WRITE, block),
            0,
            "the server refused the write to block {block}"
        );
    }

    // Both writes are done before either read, which is what makes the first read load-bearing: if
    // block 38's write had gone everywhere, block 37 would come back holding `second`.
    for (block, pattern) in [(BLOCK, first), (BLOCK + 1, second)] {
        // Clobber the buffer first, so a read that never reached the device fails rather than
        // passing on what this thread just staged. SAFETY: as above.
        unsafe { disk.transfer_block() }.fill(0xaa);
        assert_eq!(
            disk.blk(moho_abi::block::Operation::READ, block),
            0,
            "the server refused the read of block {block}"
        );
        // SAFETY: as above.
        for (i, b) in unsafe { disk.transfer_block() }.iter().enumerate() {
            assert_eq!(*b, pattern(i), "byte {i} of block {block} came back wrong");
        }
    }

    // A block outside the namespace is refused by the driver's own arithmetic
    // (`non_volatile_memory_express::Namespace::transfer_command`'s Kani-proved range check), not left to a
    // controller status nobody can attribute. `size / BLOCK_SIZE` is the first block past the end for any
    // size: it starts at the end or its transfer runs off it, and `Namespace::holds_whole_block` refuses both.
    let past_end = disk.size_bytes / crate::non_volatile_memory_express::BLOCK_SIZE as u64;
    assert!(
        disk.blk(moho_abi::block::Operation::READ, past_end) < 0,
        "the server read block {past_end}, which a namespace of {} bytes does not have",
        disk.size_bytes,
    );

    // **FLUSH answers a count, and the count moves.** The contract's own falsifiability argument:
    // two syncs returning the same number would mean the second never reached the device. Unlike
    // the virtio server this one never answers EOPNOTSUPP, because NVMe 1.4 §6.8 makes Flush
    // mandatory.
    let first = disk.blk(moho_abi::block::Operation::FLUSH, 0);
    assert!(first >= 1, "the server refused a flush: {first}");
    assert_eq!(
        disk.blk(moho_abi::block::Operation::FLUSH, 0),
        first + 1,
        "a second flush returned the same count, so it never reached the controller"
    );

    // **An opcode the server has no verb for is refused, not guessed at.**
    assert!(
        disk.blk(moho_abi::block::Operation::from(0xfe), 0) < 0,
        "the server answered an unknown verb"
    );
}

/// **Only the data plane can renew its queue pair.** A second holder of the admin process's control
/// endpoint asks for the pair, unbadged and with badges the data plane was not given, while the data
/// plane's cursors are past zero. Each is refused, and the data plane still serves: a renewal
/// would have zeroed its rings and put the controller's doorbells back to zero under it. That the
/// badge itself is accepted is why the data plane serves at all.
///
/// Named to run before `a_client_is_served_by_a_restarted_data_plane` (name order), so the pair the
/// refused callers ask for is the first one.
///
/// Falsification: replayable `system_tests/falsifications/user.non_volatile_memory_express_tests.a_caller_without_the_data_planes_badge_cannot_renew_its_queue_pair.patch`
#[test_case]
fn a_caller_without_the_data_planes_badge_cannot_renew_its_queue_pair() {
    use crate::non_volatile_memory_express::DATA_PLANE_BADGE;
    let Some(disk) = start() else {
        crate::testing::skip!("no NVMe controller came up (NIFE_NVME not set on this leg?)");
    };
    const BLOCK: u64 = 45;
    let pattern: fn(usize) -> u8 = |i| (i as u64 % 233) as u8 ^ 0x69;
    // SAFETY: the blk contract's turn-taking, as in the headline test.
    for (i, b) in unsafe { disk.transfer_block() }.iter_mut().enumerate() {
        *b = pattern(i);
    }
    assert_eq!(disk.blk(moho_abi::block::Operation::WRITE, BLOCK), 0);

    for badge in [0, DATA_PLANE_BADGE + 1, u64::MAX] {
        assert_eq!(
            non_volatile_memory_express_service::ask_for_queue_pair(badge),
            Some([0, 0]),
            "the admin process renewed the pair for a caller badged {badge}"
        );
    }

    // SAFETY: as above.
    unsafe { disk.transfer_block() }.fill(0xaa);
    assert_eq!(
        disk.blk(moho_abi::block::Operation::READ, BLOCK),
        0,
        "the data plane's pair was disturbed by a refused caller"
    );
    // SAFETY: as above.
    for (i, b) in unsafe { disk.transfer_block() }.iter().enumerate() {
        assert_eq!(*b, pattern(i), "byte {i} of block {BLOCK} came back wrong");
    }
}

/// Stage a primary partition table with `entries` into window 0: the header in bytes 512..1024
/// and a four-entry array in 1024..1536 of the 4096-byte block a `WRITE` carries, zero elsewhere.
fn stage_partition_table(
    disk: &non_volatile_memory_express_service::Wiring,
    entries: &[globally_unique_id_partition_table::Entry],
) {
    use globally_unique_id_partition_table::PartitionTable;
    use globally_unique_id_partition_table::uuid::Uuid;
    let mut array = [0u8; 512];
    let table = PartitionTable::create(
        Uuid::from_u128(0x5450),
        512,
        disk.size_bytes / 512,
        entries,
        &mut array,
    )
    .expect("fixture partition table");
    // SAFETY: the blk contract's turn-taking, as in the headline test.
    let block = unsafe { disk.transfer_block() };
    block.fill(0);
    block[1024..1536].copy_from_slice(table.entry_array());
    table
        .write_primary_header(&mut block[512..1024])
        .expect("the header fits");
}

/// One partition entry of type `kind` covering `first..=last`.
fn partition_entry(
    kind: u128,
    unique: u128,
    first: u64,
    last: u64,
) -> globally_unique_id_partition_table::Entry {
    use globally_unique_id_partition_table::uuid::Uuid;
    globally_unique_id_partition_table::Entry::new(
        Uuid::from_u128(kind),
        Uuid::from_u128(unique),
        first,
        last,
    )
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

/// Write window 0 to device block `at`, unbadged.
fn write_window_block(disk: &non_volatile_memory_express_service::Wiring, at: u64) {
    assert_eq!(
        disk.blk(moho_abi::block::Operation::WRITE, at),
        0,
        "writing device block {at} unbadged failed"
    );
}

/// Read device block `at`, unbadged, into window 0.
fn read_device_block(disk: &non_volatile_memory_express_service::Wiring, at: u64) {
    // SAFETY: the blk contract's turn-taking, as in the headline test.
    unsafe { disk.transfer_block() }.fill(0xaa);
    assert_eq!(
        disk.blk(moho_abi::block::Operation::READ, at),
        0,
        "reading device block {at} unbadged failed"
    );
}

/// One `block` CALL to the data plane with `DATA_PARTITION_BADGE`.
fn badged_call(
    disk: &non_volatile_memory_express_service::Wiring,
    op: moho_abi::block::Operation,
    count: usize,
    block_number: u64,
) -> i64 {
    use moho_abi::block;

    use crate::non_volatile_memory_express::DATA_PARTITION_BADGE;
    crate::sched::ipc_call_badged(
        disk.request,
        [
            block::request(op, count).expect("the block count is in range"),
            block_number,
        ],
        DATA_PARTITION_BADGE,
    )[0] as i64
}

/// Every verb called with `DATA_PARTITION_BADGE` answers `Code::BadState`.
fn assert_badged_refused(disk: &non_volatile_memory_express_service::Wiring) {
    use moho_abi::block::Operation;
    use moho_abi::service_error::Code;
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
/// Falsification: replayable `system_tests/falsifications/user.non_volatile_memory_express_tests.a_client_held_to_a_missing_data_partition_is_refused.patch`
#[test_case]
fn a_client_held_to_a_missing_data_partition_is_refused() {
    use moho_abi::block::Operation;
    use moho_abi::partition_type::{MOHO_BOOT, MOHO_DATA};

    let Some(disk) = start() else {
        crate::testing::skip!("no NVMe controller came up (NIFE_NVME not set on this leg?)");
    };
    if disk.size_bytes > 64 * 1024 * 1024 || disk.blk(Operation::GET_LOGICAL_BLOCK_BYTES, 0) != 512
    {
        crate::testing::skip!(
            "the partition tests write block 0 and need a disk of at most 64 MiB with 512-byte logical blocks"
        );
    }
    let boot_only = [partition_entry(MOHO_BOOT, 0x20, 2048, 4095)];
    let two_data = [
        partition_entry(MOHO_DATA, 0x21, 2048, 4095),
        partition_entry(MOHO_DATA, 0x22, 4096, 8191),
    ];
    let cases: [Option<&[globally_unique_id_partition_table::Entry]>; 3] =
        [None, Some(&boot_only), Some(&two_data)];
    for entries in cases {
        // SAFETY: the blk contract's turn-taking, as in the headline test.
        unsafe { disk.transfer_block() }.fill(0);
        if let Some(entries) = entries {
            stage_partition_table(&disk, entries);
        }
        // SAFETY: the blk contract's turn-taking, as in the headline test.
        let expected = block_checksum(unsafe { disk.transfer_block() });
        write_window_block(&disk, 0);
        assert_badged_refused(&disk);
        read_device_block(&disk, 0);
        assert_eq!(
            // SAFETY: the blk contract's turn-taking, as in the headline test.
            block_checksum(unsafe { disk.transfer_block() }),
            expected,
            "device block 0 changed while the client was refused"
        );
    }
}

/// **A client held to the data partition reaches nothing else.** The one data partition covers
/// logical blocks 2048..=4095, device blocks 256..=511; the client reads and writes those, and
/// every request past them answers `Code::InvalidInput`. The lookup stages in the private page,
/// leaving window 0 as the client left it.
///
/// Falsification: replayable `system_tests/falsifications/user.non_volatile_memory_express_tests.a_client_held_to_the_data_partition_reaches_nothing_else.patch`
#[test_case]
fn a_client_held_to_the_data_partition_reaches_nothing_else() {
    use moho_abi::block::Operation;
    use moho_abi::partition_type::MOHO_DATA;
    use moho_abi::service_error::Code;

    let Some(disk) = start() else {
        crate::testing::skip!("no NVMe controller came up (NIFE_NVME not set on this leg?)");
    };
    if disk.size_bytes > 64 * 1024 * 1024 || disk.blk(Operation::GET_LOGICAL_BLOCK_BYTES, 0) != 512
    {
        crate::testing::skip!(
            "the partition tests write block 0 and need a disk of at most 64 MiB with 512-byte logical blocks"
        );
    }
    let entry = [partition_entry(MOHO_DATA, 0x31, 2048, 4095)];
    stage_partition_table(&disk, &entry);
    // SAFETY: the blk contract's turn-taking, as in the headline test.
    let table_checksum = block_checksum(unsafe { disk.transfer_block() });
    write_window_block(&disk, 0);

    let patterns = [0x25u8, 0x26, 0x27, 0x28];
    for (at, pattern) in [255u64, 256, 511, 512].into_iter().zip(patterns) {
        // SAFETY: the blk contract's turn-taking.
        unsafe { disk.transfer_block() }.fill(pattern);
        write_window_block(&disk, at);
    }

    // SAFETY: as above.
    unsafe { disk.transfer_block() }.fill(0x11);
    assert_eq!(
        badged_call(&disk, Operation::GET_SIZE_BYTES, 1, 0),
        1 << 20,
        "the data partition's size is not 1 MiB"
    );
    assert!(
        // SAFETY: the blk contract's turn-taking, as in the headline test.
        unsafe { disk.transfer_block() }.iter().all(|&b| b == 0x11),
        "the lookup staged in window 0"
    );

    // SAFETY: as above.
    unsafe { disk.transfer_block() }.fill(0xaa);
    assert_eq!(
        badged_call(&disk, Operation::READ, 1, 0),
        0,
        "badged READ 0 was refused"
    );
    assert!(
        // SAFETY: the blk contract's turn-taking, as in the headline test.
        unsafe { disk.transfer_block() }
            .iter()
            .all(|&b| b == patterns[1]),
        "badged READ 0 did not return device block 256"
    );

    // SAFETY: as above.
    unsafe { disk.transfer_block() }.fill(0xaa);
    assert_eq!(
        badged_call(&disk, Operation::READ, 1, 255),
        0,
        "badged READ 255 was refused"
    );
    assert!(
        // SAFETY: the blk contract's turn-taking, as in the headline test.
        unsafe { disk.transfer_block() }
            .iter()
            .all(|&b| b == patterns[2]),
        "badged READ 255 did not return device block 511"
    );

    // SAFETY: as above.
    unsafe { disk.transfer_block() }.fill(0x33);
    assert_eq!(
        badged_call(&disk, Operation::WRITE, 1, 255),
        0,
        "badged WRITE 255 was refused"
    );
    read_device_block(&disk, 511);
    assert!(
        // SAFETY: the blk contract's turn-taking, as in the headline test.
        unsafe { disk.transfer_block() }.iter().all(|&b| b == 0x33),
        "badged WRITE 255 did not land on device block 511"
    );

    for (op, count, block_number, what) in [
        (Operation::READ, 1usize, 256u64, "READ 256"),
        (Operation::WRITE, 1, 256, "WRITE 256"),
        (Operation::WRITE, 2, 255, "a two-block WRITE at 255"),
        (Operation::READ, 1, u64::MAX, "READ u64::MAX"),
    ] {
        assert_eq!(
            badged_call(&disk, op, count, block_number),
            Code::InvalidInput.word(),
            "{what} was not refused InvalidInput"
        );
    }

    read_device_block(&disk, 0);
    assert_eq!(
        // SAFETY: the blk contract's turn-taking, as in the headline test.
        block_checksum(unsafe { disk.transfer_block() }),
        table_checksum,
        "device block 0 changed"
    );
    for (at, pattern) in [(255u64, patterns[0]), (512, patterns[3])] {
        read_device_block(&disk, at);
        assert!(
            // SAFETY: the blk contract's turn-taking, as in the headline test.
            unsafe { disk.transfer_block() }
                .iter()
                .all(|&b| b == pattern),
            "device block {at} changed"
        );
    }
    assert_eq!(
        disk.blk(Operation::GET_SIZE_BYTES, 0) as u64,
        disk.size_bytes,
        "unbadged GET_SIZE_BYTES is no longer the whole disk"
    );

    // SAFETY: the blk contract's turn-taking, as in the headline test.
    unsafe { disk.transfer_block() }.fill(0);
    write_window_block(&disk, 0);
}

/// **A restarted data plane serves on a fresh queue pair** (milestone 811 (the boot services
/// leave the kernel)). The data plane is killed and another started on the same request endpoint
/// while the admin process keeps running, as a supervisor restarts it. The new one asks the admin
/// process for the pair, which deletes the old one and creates it again (NVMe 1.4 sections
/// 5.6 and 5.5, the two queue deletions); a block written before the restart reads back through
/// it, and a write after lands.
///
/// The writes before the restart leave the old pair's tails past zero. A new data plane handed the
/// old pair as it stands starts its tail at zero against a controller that expects otherwise, so
/// its first command never completes.
///
/// The restarted data plane's readiness read goes to the private page that no client maps, not to
/// window 0, so what a client had staged in window 0 is still there after the restart.
///
/// Named to run before `a_client_stages_in_the_window_its_badge_names` (name order), so every test
/// after it is served by the restarted data plane.
///
/// Falsification: replayable `system_tests/falsifications/user.non_volatile_memory_express_tests.a_client_is_served_by_a_restarted_data_plane.patch`
#[test_case]
fn a_client_is_served_by_a_restarted_data_plane() {
    let Some(disk) = start() else {
        crate::testing::skip!("no NVMe controller came up (NIFE_NVME not set on this leg?)");
    };
    const BLOCK: u64 = 43;
    let pattern: fn(usize) -> u8 = |i| (i as u64 % 239) as u8 ^ 0x3c;
    // SAFETY: the blk contract's turn-taking, as in the headline test.
    for (i, b) in unsafe { disk.transfer_block() }.iter_mut().enumerate() {
        *b = pattern(i);
    }
    assert_eq!(disk.blk(moho_abi::block::Operation::WRITE, BLOCK), 0);

    // SAFETY: as above.
    unsafe { disk.transfer_block() }.fill(0x5c);
    let image = program("non_volatile_memory_express").expect("no NVMe program");
    let report = non_volatile_memory_express_service::restart_data_plane(image, &disk)
        .expect("the old data plane did not die");
    assert_eq!(
        report[0],
        caretaker_start_conventions::READY,
        "the restarted data plane did not come up (it reported {:#x})",
        report[0],
    );
    assert!(
        // SAFETY: the blk contract's turn-taking, as in the headline test.
        unsafe { disk.transfer_block() }.iter().all(|&b| b == 0x5c),
        "the restarted data plane's readiness read touched window 0"
    );

    // SAFETY: as above.
    unsafe { disk.transfer_block() }.fill(0xaa);
    assert_eq!(
        disk.blk(moho_abi::block::Operation::READ, BLOCK),
        0,
        "the restarted data plane refused a read"
    );
    // SAFETY: as above.
    for (i, b) in unsafe { disk.transfer_block() }.iter().enumerate() {
        assert_eq!(
            *b,
            pattern(i),
            "byte {i} of block {BLOCK} came back wrong after the restart"
        );
    }
    assert_eq!(
        disk.blk(moho_abi::block::Operation::WRITE, BLOCK + 1),
        0,
        "the restarted data plane refused a write"
    );
}

/// **The wake that carries out a data plane's kill leaves this thread no stale `Gone`**, on the
/// ending that is a race in [`a_client_is_served_by_a_restarted_data_plane`]: the server is killed
/// holding the Reply, and the kernel frees the caller with an abort. Made certain here with a
/// stand-in server that takes the `CALL` and exits without replying. The kernel test thread calls
/// the scheduler directly, below the system call layer that clears the flag, and a flag left set
/// answered `Gone` to the next `RECEIVE` this thread made through the system call layer, on a live
/// rendezvous, in a later and unrelated test (`reap_tests`, once in about fifty riscv64 shards).
///
/// Falsification: replayable `system_tests/falsifications/user.non_volatile_memory_express_tests.a_stranded_wake_leaves_the_caller_no_abort.patch`
#[test_case]
fn a_stranded_wake_leaves_the_caller_no_abort() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static TOOK_THE_CALL: AtomicBool = AtomicBool::new(false);

    let region = crate::memory_region::create(4).expect("no region");
    let request = crate::sched::create_rendezvous_from(region).expect("no request rendezvous");
    let server = crate::sched::spawn(move || {
        crate::sched::inter_process_communication_receive_capability(request);
        TOOK_THE_CALL.store(true, Ordering::SeqCst);
        // Returns holding the Reply: the exit frees the caller with `Gone`.
    })
    .expect("no stand-in server thread");

    non_volatile_memory_express_service::wake_to_be_killed(request);
    assert!(
        TOOK_THE_CALL.load(Ordering::SeqCst),
        "the stand-in server never took the CALL, so the stranded ending was not reached"
    );
    assert!(
        !crate::sched::take_ipc_aborted(),
        "the wake left this thread's IPC abort set: its next RECEIVE through the system call \
         layer would answer Gone on a live rendezvous"
    );
    assert!(
        wait_for(|| !crate::sched::is_thread_present(server)),
        "the stand-in server never exited"
    );
    crate::memory_region::destroy(region);
}

/// **Each client stages in the window its badge names, and the disk tree's cannot write**
/// (milestone 834 (ioping on nife and Linux); ruled 2026-10-18 23:06 UTC, per-client window).
/// One transfer window per client lets the filesystem server, the installer and the disk tree each
/// keep a request in flight; what it prevents is a write carrying another client's bytes. The
/// installer's write leaves window 0 untouched, and the disk tree's read lands only in its window.
/// Named to run before `a_confined_el0_server_cannot_dma_outside_its_region` (name order), whose
/// attacker leaves the controller silent so later requests time out `EIO`; `ensure` wires once.
///
/// Falsification: replayable `system_tests/falsifications/user.non_volatile_memory_express_tests.a_client_stages_in_the_window_its_badge_names.patch`
#[test_case]
fn a_client_stages_in_the_window_its_badge_names() {
    use moho_abi::block;
    use moho_abi::service_error::Code;

    use crate::non_volatile_memory_express::{
        CLIENT_WINDOWS, DISK_TREE_WINDOW, FILESYSTEM_WINDOW, INSTALLER_WINDOW,
    };
    let Some(disk) = start() else {
        crate::testing::skip!("no NVMe controller came up (NIFE_NVME not set on this leg?)");
    };
    const BLOCK: u64 = 41;
    let staged = |w: u64| {
        // SAFETY: each window is a block or more of the server's transfer buffer, which the direct
        // map covers, and the server touches it only inside a CALL this thread is not making.
        unsafe {
            &mut *(crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(disk.window_phys(w)))
                .get()
                as *mut [u8; crate::non_volatile_memory_express::BLOCK_SIZE])
        }
    };
    let call = |op, badge| {
        crate::sched::ipc_call_badged(
            disk.request,
            [block::request(op, 1).expect("one block is in range"), BLOCK],
            badge,
        )[0] as i64
    };
    let pattern = |i: usize| (i as u64 % 239) as u8 ^ 0x3c;

    staged(FILESYSTEM_WINDOW).fill(0x11);
    for (i, b) in staged(INSTALLER_WINDOW).iter_mut().enumerate() {
        *b = pattern(i);
    }
    assert_eq!(
        call(block::Operation::WRITE, INSTALLER_WINDOW),
        0,
        "the installer's write was refused"
    );
    assert!(
        staged(FILESYSTEM_WINDOW).iter().all(|&b| b == 0x11),
        "the installer's write touched window 0's staging"
    );

    staged(DISK_TREE_WINDOW).fill(0xaa);
    assert_eq!(
        call(block::Operation::READ, DISK_TREE_WINDOW),
        0,
        "the disk tree's read was refused"
    );
    for (i, b) in staged(DISK_TREE_WINDOW).iter().enumerate() {
        assert_eq!(
            *b,
            pattern(i),
            "byte {i} of the disk tree's read came back wrong"
        );
    }
    assert!(
        staged(FILESYSTEM_WINDOW).iter().all(|&b| b == 0x11),
        "the disk tree's read landed in window 0"
    );

    // **Read-only is the capability's, not the disk tree's code** (`can_write`).
    let erofs = Code::ReadOnlyFilesystem.word();
    assert_eq!(
        call(block::Operation::WRITE, DISK_TREE_WINDOW),
        erofs,
        "the disk tree's window wrote"
    );
    assert_eq!(
        call(block::Operation::FLUSH, DISK_TREE_WINDOW),
        erofs,
        "the disk tree's window flushed"
    );
    // **A badge no client was given is refused**, not folded onto window 0.
    assert_eq!(
        call(block::Operation::READ, CLIENT_WINDOWS as u64),
        Code::InvalidInput.word(),
        "a badge past the last window was served"
    );
}

/// **A confined EL0 NVMe server cannot DMA outside its region** (milestone 261's Outstanding item;
/// milestone 202 (every confinement test is a ritual until somebody breaks the confinement and
/// watches it fail)'s convention). An unprivileged server aims a PRP at a frame it was never given,
/// in both directions, and the IOMMU, not the server's arithmetic, is all that refuses it.
///
/// The proof is the IOMMU fault and an untouched canary, not the completion status; the patch
/// widens the domain over the victim and the escape lands. See
/// nifeos/record:notes/non-volatile-memory-express/the-direct-memory-access-escape-test.md.
///
/// Falsification: replayable `system_tests/falsifications/user.non_volatile_memory_express_tests.a_confined_el0_server_cannot_dma_outside_its_region.patch`
#[test_case]
fn a_confined_el0_server_cannot_dma_outside_its_region() {
    let image = program("non_volatile_memory_express")
        .expect("no non_volatile_memory_express program in the initial ramdisk");

    // Drain any stale fault first, so what we observe is this test's.
    while crate::iommu::take_fault().is_some() {}

    let Some(esc) = non_volatile_memory_express_service::start_dma_escape(image) else {
        crate::testing::skip!("no NVMe controller came up (NIFE_NVME not set on this leg?)");
    };

    // The IOMMU must own the controller, or nothing refuses the escape and a pass is a fiction.
    assert!(
        esc.confined_by_iommu,
        "the NVMe controller is not owned by the IOMMU unit this kernel programmed ({}); the \
         escape would be refused by nothing, so the test cannot prove anything",
        esc.scope,
    );

    // The attacker reports once it has tried both escapes: word 0 the disk->victim (READ) status,
    // word 1 the victim->disk (WRITE) status. A confined controller never completes either, so
    // both are nonzero; they ride in the transcript, not the assertions.
    let [rd, wr, ..] = esc.wait();

    // **A server that served instead of attacking** sends the honest readiness word. That is an
    // initial ramdisk built without `components/confinement_attackers` (a boot outside `cargo xtask
    // test`), and it would otherwise surface below as "the IOMMU recorded no fault", blaming the
    // IOMMU for a build that never tried.
    assert_ne!(
        rd,
        caretaker_start_conventions::READY,
        "the NVMe server reported ready rather than attacking: this initial ramdisk was built without \
         `components/confinement_attackers`, so it has no DMA-escape role. Run the suite through \
         `cargo xtask test`, which builds it in",
    );

    // **The evidence the controller actually tried the out-of-region DMA.** QEMU records the fault
    // as it processes the doorbell under TCG, so a bounded spin is plenty; the bound turns "no
    // fault ever" into a failure rather than a hang. Without this a pass would be consistent with
    // the controller never reaching the address at all, which is the hollow pass milestone 202
    // forbids.
    let mut fault = None;
    for _ in 0..2_000_000 {
        if let Some(f) = crate::iommu::take_fault() {
            fault = Some(f);
            break;
        }
        core::hint::spin_loop();
    }
    let f = fault.unwrap_or_else(|| {
        panic!(
            "an EL0 server aimed a PRP at {:#x}, outside its DMA region (read status {rd:#x}, \
             write status {wr:#x}), and the IOMMU recorded no fault: it is not confining the \
             controller in hardware",
            esc.victim,
        )
    });
    match f.addr {
        Some(addr) => assert_eq!(
            addr & !0xfff,
            esc.victim & !0xfff,
            "the IOMMU faulted, but on {addr:#x} (code {:#x}, rid {:#x}), not the victim frame \
             {:#x}",
            f.code,
            f.rid,
            esc.victim,
        ),
        // **AMD-Vi under QEMU 11.1.1 reports no address** (`arch/x86_64/iommu.rs`'s
        // `Fault::addr`). The fault is tied to the controller by its requester id instead, and the
        // canary below, which never depended on the fault queue, is what proves the READ escape
        // did not land.
        None => assert_eq!(
            f.rid, esc.rid,
            "the IOMMU faulted (code {:#x}) for requester {:#x}, not the NVMe controller {:#x}",
            f.code, f.rid, esc.rid,
        ),
    }

    // **And the frame is verifiably untouched.** A READ escape the IOMMU had failed to refuse would
    // have copied the disk's bytes over the canary. This is the direct memory proof, independent of
    // the fault queue, and it is the assertion the falsification's widened domain flips.
    assert!(
        esc.is_canary_intact(),
        "the victim frame at {:#x} was overwritten: the controller's DMA reached a frame outside \
         its region",
        esc.victim,
    );

    // Leave the fault queue as we found it: the RISC-V IOMMU's queue holds records a later test
    // would otherwise read as its own (the gpu escape test records the same).
    while crate::iommu::take_fault().is_some() {}

    // And the frames: the controller's DMA region, the victim and the report endpoint's region,
    // which the suite's frame ledger would otherwise carry to the end of the boot.
    assert!(
        esc.release_completed(),
        "the DMA-escape wiring could not give its frames back: the attacker never exited, the \
         controller would not disable, or its endpoint region would not reclaim",
    );
}
