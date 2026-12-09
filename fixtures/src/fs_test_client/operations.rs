//! **File system operations** through the FS server (`ROLE_OPERATIONS`, milestone 1133 (filesystem
//! operations on one ext4 volume, through nife and through Linux)): create, stat, list, rename,
//! unlink and a durable write, each self-timed over a directory of small files.
//!
//! The phases and their numbers are `file_system_fixture::operations`; the Linux program that runs
//! the same phases is `bench/host/linux_fs_operations.rs`. Each phase is reported as
//! `[ticks, operations, tag]`, where `operations` is the count the ticks divide by.
//!
//! Name: provisional (lane `lane/1133-ext4-operations-bench`, 2026-12-09 UTC), for the module and
//! the file.

use file_system_contract::directory::rights;
use file_system_contract::file_system;
use file_system_fixture::operations as op;
use user_mode_runtime::{call, counter_ticks, exit, require, send};

use crate::channel::{FILE, REPORT, STAGE_WRITE, WINDOW, fail, put_page, put_page_at};

/// One request, its first reply word, or the report of the refusal.
fn request(
    operation: file_system::Operation,
    handle: u64,
    length: u64,
    w1: u64,
    stage: u64,
) -> u64 {
    let (r0, _) = call(
        FILE,
        file_system::request(operation, handle, length).expect("a request the contract packs"),
        w1,
    );
    if (r0 as i64) < 0 {
        fail(stage, r0);
    }
    r0
}

/// A request that names something: `name` goes into the window first.
fn named(operation: file_system::Operation, handle: u64, name: &[u8], w1: u64) -> u64 {
    put_page(name);
    request(operation, handle, name.len() as u64, w1, STAGE_NAMED)
}

/// What a failure report names: a request the server refused.
const STAGE_NAMED: u64 = 4;

/// The name of file `index` under `prefix`.
fn file_name(prefix: u8, index: u64, buffer: &mut [u8; 5]) -> &[u8] {
    let length = op::file_name(prefix, index, buffer);
    &buffer[..length]
}

/// Report one phase: the ticks it took, how many operations it made, and its tag.
fn report(start: u64, operations: u64, tag: u64) {
    send(REPORT, counter_ticks().wrapping_sub(start), operations, tag);
}

/// How many `READDIR` records the first `bytes` of the window hold: a kind byte, a length byte, then
/// that many bytes of name (`file_system_contract::file_system::directory_entry`).
fn count_records(bytes: u64) -> u64 {
    let mut at = 0u64;
    let mut records = 0u64;
    while at + 2 <= bytes {
        let length = u64::from(WINDOW.read_volatile::<u8>(at + 1));
        at += 2 + length;
        records += 1;
    }
    records
}

/// The `create` phase.
fn create_phase(directory: u64) {
    let mut buffer = [0u8; 5];
    // --- create: each file made and its handle closed. ---
    let start = counter_ticks();
    for index in 0..op::FILES {
        let made = named(
            file_system::Operation::CREATE,
            directory,
            file_name(op::BEFORE, index, &mut buffer),
            0,
        );
        request(file_system::Operation::CLOSE, made, 0, 0, STAGE_NAMED);
    }
    report(start, op::FILES, op::CREATE);
}

/// The `stat` phase.
fn status_phase(directory: u64) {
    let mut buffer = [0u8; 5];
    // --- stat: open, read the size, close. ---
    let start = counter_ticks();
    for index in 0..op::FILES {
        let opened = named(
            file_system::Operation::OPEN,
            directory,
            file_name(op::BEFORE, index, &mut buffer),
            rights::READ,
        );
        require(request(file_system::Operation::FSTAT, opened, 0, 0, STAGE_NAMED) == 0);
        request(file_system::Operation::CLOSE, opened, 0, 0, STAGE_NAMED);
    }
    report(start, op::FILES, op::STATUS);
}

/// The `list` phase.
fn list_phase(directory: u64) {
    // --- list: the directory read to its end, one `READDIR` after another. ---
    let start = counter_ticks();
    for _ in 0..op::LISTINGS {
        let mut cursor = 0u64;
        loop {
            let bytes = request(
                file_system::Operation::READDIR,
                directory,
                0,
                cursor,
                STAGE_NAMED,
            );
            if bytes == 0 {
                break;
            }
            cursor += count_records(bytes);
        }
        require(cursor >= op::FILES);
    }
    report(start, op::LISTINGS, op::LIST);
}

/// The `rename` phase.
fn rename_phase(directory: u64) {
    let mut buffer = [0u8; 5];
    // --- rename: each file to a name of the same length in the same directory. ---
    let mut after = [0u8; 5];
    let start = counter_ticks();
    for index in 0..op::FILES {
        let from = file_name(op::BEFORE, index, &mut buffer);
        let to = file_name(op::AFTER, index, &mut after);
        put_page(from);
        put_page_at(from.len(), to);
        request(
            file_system::Operation::RENAME,
            directory,
            from.len() as u64,
            file_system::rename_destination(directory, to.len() as u64)
                .expect("a destination the contract packs"),
            STAGE_NAMED,
        );
    }
    report(start, op::FILES, op::RENAME);
}

/// The `unlink` phase.
fn remove_phase(directory: u64) {
    let mut buffer = [0u8; 5];
    // --- unlink: each renamed file removed. ---
    let start = counter_ticks();
    for index in 0..op::FILES {
        named(
            file_system::Operation::UNLINK,
            directory,
            file_name(op::AFTER, index, &mut buffer),
            0,
        );
    }
    report(start, op::FILES, op::REMOVE);
}

/// The `fsync` phase.
fn durable_write_phase(directory: u64) {
    // --- fsync: a write at a new offset, then the volume flushed, timed together. The file and one
    // untimed write and flush come first, so the first timed pair is not the file's creation. ---
    let durable = named(
        file_system::Operation::CREATE,
        directory,
        op::SYNC_FILE_NAME.as_bytes(),
        0,
    );
    let mut payload = 0x1133_0000_0000_0001_u64;
    let mut write_and_flush = |offset: u64| {
        // A fresh page of bytes each time, as the throughput phases do, so no layer can skip a
        // write whose bytes did not change.
        let mut at = 0u64;
        while at < op::SYNC_BYTES {
            payload ^= payload << 13;
            payload ^= payload >> 7;
            payload ^= payload << 17;
            WINDOW.write_volatile::<u64>(at, payload);
            at += 8;
        }
        let (wrote, _) = call(
            FILE,
            file_system::request(file_system::Operation::WRITE, durable, op::SYNC_BYTES)
                .expect("a request the contract packs"),
            offset,
        );
        if (wrote as i64) < 0 {
            fail(STAGE_WRITE, wrote);
        }
        require(wrote == op::SYNC_BYTES);
        request(
            file_system::Operation::SYNC,
            file_system::ROOT,
            0,
            0,
            STAGE_NAMED,
        );
    };
    write_and_flush(0);
    let start = counter_ticks();
    for index in 1..=op::SYNCS {
        write_and_flush(index * op::SYNC_BYTES);
    }
    report(start, op::SYNCS, op::DURABLE_WRITE);
}

/// The role: six phases, each reported once, in the order `file_system_fixture::operations` lists.
pub(crate) fn operations() -> ! {
    let directory = named(
        file_system::Operation::MKDIR,
        file_system::ROOT,
        op::DIRECTORY_NAME.as_bytes(),
        rights::PARENT_RIGHTS,
    );
    create_phase(directory);
    status_phase(directory);
    list_phase(directory);
    rename_phase(directory);
    remove_phase(directory);
    durable_write_phase(directory);
    exit();
}
