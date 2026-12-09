//! Count the block requests, flushes and journal commits each file-system operation of the
//! operations and throughput benchmarks costs, through the server path the ext4 program runs.
//!
//! Usage: `ext4_oracle_operation_counts <image>`
//!
//! The image is changed in place, so give it a copy. It is mounted read-write by the library's
//! adapter, at a logical block size of 4,096 bytes as virtio-blk reports it, with the pending
//! checkpoint bound the program sets, and an `ext4_server::Server` serves the mount. Each request
//! goes through `Server::handle`, and a request that changed the volume is then committed with
//! `Server::commit_if_due`, which is what `Server::handle_and_commit`, the program's call, does.
//! The block device is the image file, with every request through `BlockDevice` counted;
//! nothing below the `BlockDevice` boundary differs from the program, so the counts are the
//! program's.
//!
//! The workload is `fs_test_client`'s: its throughput role (the six phases of
//! `file_system_fixture::throughput`, record read included) and then its operations role
//! (`file_system_fixture::operations`), with the same names, offsets and counts. It prints one
//! line per phase: the operations, then per operation the requests the client sent, the
//! block-service calls the program would make for them (a flush, or up to
//! `block::MAXIMUM_TRANSFER_BYTES` of blocks read or written), the blocks read, the blocks written
//! (of them, blocks of the journal), the flushes and the commits.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-server-operation-cost. calef names
//! files.
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;

use ext4_oracle_manifest::volume::{self, Ext4Volume};
use ext4_server::{BlockDevice, ErrorNumber, Server};
use file_system_contract::directory::rights;
use file_system_contract::{block, file_system};

/// The bound `ext4_server_program` sets (`PENDING_CHECKPOINT_BYTES_MAXIMUM`), so checkpoints come
/// as often as on target.
const PENDING_CHECKPOINT_BYTES_MAXIMUM: usize = 512 * 1024;

/// What the device has been asked, since the counters were last taken.
#[derive(Clone, Copy, Default)]
struct Counts {
    requests: u64,
    calls: u64,
    reads: u64,
    writes: u64,
    journal_writes: u64,
    flushes: u64,
    commits: u64,
}

impl core::ops::Sub for Counts {
    type Output = Counts;
    fn sub(self, o: Counts) -> Counts {
        Counts {
            requests: self.requests - o.requests,
            calls: self.calls - o.calls,
            reads: self.reads - o.reads,
            writes: self.writes - o.writes,
            journal_writes: self.journal_writes - o.journal_writes,
            flushes: self.flushes - o.flushes,
            commits: self.commits - o.commits,
        }
    }
}

thread_local! {
    static COUNTS: core::cell::Cell<Counts> = const { core::cell::Cell::new(Counts {
        requests: 0, calls: 0, reads: 0, writes: 0, journal_writes: 0, flushes: 0, commits: 0,
    }) };
}

fn count(f: impl FnOnce(&mut Counts)) {
    COUNTS.with(|c| {
        let mut now = c.get();
        f(&mut now);
        c.set(now);
    });
}

fn counts() -> Counts {
    COUNTS.with(|c| c.get())
}

/// The image file as a 4,096-byte-sector block device that counts what it is asked.
struct CountedBlocks {
    file: File,
    size: u64,
    /// The device blocks the journal occupies, from the superblock's backup of its block map.
    journal: Vec<core::ops::Range<u64>>,
}

impl BlockDevice for CountedBlocks {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        count(|c| {
            c.calls += 1;
            c.reads += 1;
        });
        self.file
            .read_exact_at(out, index * block::BLOCK_BYTES as u64)
            .map_err(|_| ext4_server::INPUT_OUTPUT_ERROR)
    }

    fn size_bytes(&self) -> u64 {
        self.size
    }

    fn write_block(
        &mut self,
        index: u64,
        data: &[u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        let journal = self.journal.iter().any(|r| r.contains(&index));
        count(|c| {
            c.calls += 1;
            c.writes += 1;
            c.journal_writes += u64::from(journal);
        });
        self.file
            .write_all_at(data, index * block::BLOCK_BYTES as u64)
            .map_err(|_| ext4_server::INPUT_OUTPUT_ERROR)
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        count(|c| {
            c.calls += 1;
            c.flushes += 1;
        });
        Ok(counts().flushes)
    }

    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        Ok(block::BLOCK_BYTES as u32)
    }

    /// One call per `block::MAXIMUM_TRANSFER_BYTES`, as the program's channel moves them.
    fn read_blocks(&mut self, first: u64, out: &mut [u8]) -> Result<(), ErrorNumber> {
        let blocks = (out.len() / block::BLOCK_BYTES) as u64;
        count(|c| {
            c.calls += blocks.div_ceil(block::TRANSFER_BLOCKS as u64);
            c.reads += blocks;
        });
        self.file
            .read_exact_at(out, first * block::BLOCK_BYTES as u64)
            .map_err(|_| ext4_server::INPUT_OUTPUT_ERROR)
    }

    /// One call per `block::MAXIMUM_TRANSFER_BYTES`, as the program's channel moves them.
    fn write_blocks(&mut self, first: u64, data: &[u8]) -> Result<(), ErrorNumber> {
        let blocks = (data.len() / block::BLOCK_BYTES) as u64;
        let journal = (first..first + blocks)
            .filter(|index| self.journal.iter().any(|r| r.contains(index)))
            .count() as u64;
        count(|c| {
            c.calls += blocks.div_ceil(block::TRANSFER_BLOCKS as u64);
            c.writes += blocks;
            c.journal_writes += journal;
        });
        self.file
            .write_all_at(data, first * block::BLOCK_BYTES as u64)
            .map_err(|_| ext4_server::INPUT_OUTPUT_ERROR)
    }
}

/// The device blocks of the journal: the journal inode's (`s_journal_inum`) extent tree, read
/// from the inode table of group 0. Empty when the tree is not of depth 0, or the journal is not an
/// inode of group 0, and then no write counts as the journal's.
fn journal_blocks(file: &File) -> Vec<core::ops::Range<u64>> {
    let read = |at: u64, length: usize| {
        let mut bytes = vec![0u8; length];
        file.read_exact_at(&mut bytes, at).ok().map(|_| bytes)
    };
    let le16 = |b: &[u8], o: usize| u64::from(u16::from_le_bytes([b[o], b[o + 1]]));
    let le32 = |b: &[u8], o: usize| u64::from(u32::from_le_bytes(b[o..o + 4].try_into().unwrap()));
    let Some(superblock) = read(1024, 1024) else {
        return Vec::new();
    };
    let block_bytes = 1024u64 << le32(&superblock, 0x18);
    let inodes_per_group = le32(&superblock, 0x28);
    let inode_bytes = le16(&superblock, 0x58);
    let journal_inode = le32(&superblock, 0xE0);
    let sixty_four = le32(&superblock, 0x60) & 0x80 != 0;
    if journal_inode == 0 || journal_inode > inodes_per_group {
        return Vec::new();
    }
    // Group 0's descriptor is the first entry of the table in the block after the superblock's.
    let descriptors = if block_bytes == 1024 {
        2048
    } else {
        block_bytes
    };
    let Some(descriptor) = read(descriptors, 64) else {
        return Vec::new();
    };
    let mut table = le32(&descriptor, 8);
    if sixty_four {
        table |= le32(&descriptor, 0x28) << 32;
    }
    let Some(inode) = read(
        table * block_bytes + (journal_inode - 1) * inode_bytes,
        0x64,
    ) else {
        return Vec::new();
    };
    let tree = 0x28;
    if le16(&inode, tree) != 0xF30A || le16(&inode, tree + 6) != 0 {
        return Vec::new();
    }
    let entries = le16(&inode, tree + 2).min(4) as usize;
    (0..entries)
        .map(|e| {
            let at = tree + 12 + 12 * e;
            let length = le16(&inode, at + 4) & 0x7FFF;
            let start = (le16(&inode, at + 6) << 32) | le32(&inode, at + 8);
            let first = start * block_bytes / block::BLOCK_BYTES as u64;
            let end = ((start + length) * block_bytes).div_ceil(block::BLOCK_BYTES as u64);
            first..end
        })
        .collect()
}

/// A client of the server through one window, counting the requests it sends.
struct Client {
    server: Server<Ext4Volume<CountedBlocks>>,
    window: Vec<u8>,
}

impl Client {
    /// Send one request and commit what it changed, as `Server::handle_and_commit` does; the
    /// first reply word, which must not be an error.
    fn call(&mut self, op: file_system::Operation, handle: u64, len: usize, w1: u64) -> u64 {
        count(|c| c.requests += 1);
        let w0 =
            file_system::request(op, handle, len as u64).expect("a request the contract packs");
        let (r0, _) = self.server.handle(0, 0, w0, w1, &mut self.window);
        if self.server.commit_if_due(u64::MAX) == Ok(true) {
            count(|c| c.commits += 1);
        }
        assert!(r0 >= 0, "{op:?} answered {r0}");
        r0 as u64
    }

    fn named(&mut self, op: file_system::Operation, handle: u64, name: &[u8], w1: u64) -> u64 {
        self.window[..name.len()].copy_from_slice(name);
        self.call(op, handle, name.len(), w1)
    }
}

/// Print one phase's counts per operation.
fn report(name: &str, operations: u64, since: Counts) {
    let d = counts() - since;
    let per = |v: u64| v as f64 / operations as f64;
    println!(
        "{name:<22} {operations:>4} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>8.2}",
        per(d.requests),
        per(d.calls),
        per(d.reads),
        per(d.writes),
        per(d.journal_writes),
        per(d.flushes),
        per(d.commits),
    );
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn throughput(c: &mut Client) {
    use file_system_fixture::throughput as tp;
    let unit = tp::UNIT_BYTES as usize;
    let name = file_system_fixture::THROUGHPUT_NAME.as_bytes();
    let handle = c.named(file_system::Operation::CREATE, file_system::ROOT, name, 0);
    let mut payload = 0x9E37_79B9_7F4A_7C15_u64;
    let mut paint = |window: &mut [u8]| {
        for word in window[..unit].chunks_exact_mut(8) {
            word.copy_from_slice(&xorshift(&mut payload).to_le_bytes());
        }
    };
    let next_offset = |rng: &mut u64| (xorshift(rng) % tp::BLOCKS) * tp::UNIT_BYTES;

    let since = counts();
    for k in 0..tp::BLOCKS {
        paint(&mut c.window);
        c.call(
            file_system::Operation::WRITE,
            handle,
            unit,
            k * tp::UNIT_BYTES,
        );
    }
    report("fs_seq_write", tp::BLOCKS, since);

    for _ in 0..tp::WARMUP_TRANSFERS {
        c.call(file_system::Operation::READ, handle, unit, 0);
    }
    let since = counts();
    for k in 0..tp::BLOCKS {
        c.call(
            file_system::Operation::READ,
            handle,
            unit,
            k * tp::UNIT_BYTES,
        );
    }
    report("fs_seq_read", tp::BLOCKS, since);

    let mut rng = 0x38F5_7042_1DEA_u64;
    for _ in 0..tp::WARMUP_TRANSFERS {
        let at = next_offset(&mut rng);
        c.call(file_system::Operation::READ, handle, unit, at);
    }
    let since = counts();
    for _ in 0..tp::BLOCKS {
        let at = next_offset(&mut rng);
        c.call(file_system::Operation::READ, handle, unit, at);
    }
    report("fs_rand_read", tp::BLOCKS, since);

    let records = (tp::BLOCKS * tp::UNIT_BYTES) / tp::RECORD_BYTES;
    for k in 0..tp::WARMUP_TRANSFERS {
        c.call(
            file_system::Operation::READ,
            handle,
            unit,
            (k % records) * tp::RECORD_BYTES,
        );
    }
    let since = counts();
    for k in 0..tp::BLOCKS {
        c.call(
            file_system::Operation::READ,
            handle,
            unit,
            (k % records) * tp::RECORD_BYTES,
        );
    }
    report("fs_record_read", tp::BLOCKS, since);

    for _ in 0..tp::WARMUP_TRANSFERS {
        paint(&mut c.window);
        let at = next_offset(&mut rng);
        c.call(file_system::Operation::WRITE, handle, unit, at);
    }
    let since = counts();
    for _ in 0..tp::BLOCKS {
        paint(&mut c.window);
        let at = next_offset(&mut rng);
        c.call(file_system::Operation::WRITE, handle, unit, at);
    }
    report("fs_rand_write", tp::BLOCKS, since);
    c.call(file_system::Operation::CLOSE, handle, 0, 0);
}

fn operations(c: &mut Client) {
    use file_system_fixture::operations as op;
    let directory = c.named(
        file_system::Operation::MKDIR,
        file_system::ROOT,
        op::DIRECTORY_NAME.as_bytes(),
        rights::PARENT_RIGHTS,
    );
    let mut a = [0u8; 5];
    let mut b = [0u8; 5];

    let since = counts();
    for index in 0..op::FILES {
        let n = op::file_name(op::BEFORE, index, &mut a);
        let made = c.named(file_system::Operation::CREATE, directory, &a[..n], 0);
        c.call(file_system::Operation::CLOSE, made, 0, 0);
    }
    report("fs_ops_create", op::FILES, since);

    let since = counts();
    for index in 0..op::FILES {
        let n = op::file_name(op::BEFORE, index, &mut a);
        let opened = c.named(
            file_system::Operation::OPEN,
            directory,
            &a[..n],
            rights::READ,
        );
        c.call(file_system::Operation::FSTAT, opened, 0, 0);
        c.call(file_system::Operation::CLOSE, opened, 0, 0);
    }
    report("fs_ops_stat", op::FILES, since);

    let since = counts();
    for _ in 0..op::LISTINGS {
        let mut cursor = 0u64;
        loop {
            let bytes = c.call(file_system::Operation::READDIR, directory, 0, cursor);
            if bytes == 0 {
                break;
            }
            cursor += file_system_contract::directory_entry::iter(&c.window[..bytes as usize])
                .count() as u64;
        }
    }
    report("fs_ops_list", op::LISTINGS, since);

    let since = counts();
    for index in 0..op::FILES {
        let from = op::file_name(op::BEFORE, index, &mut a);
        let to = op::file_name(op::AFTER, index, &mut b);
        c.window[..from].copy_from_slice(&a[..from]);
        c.window[from..from + to].copy_from_slice(&b[..to]);
        let w1 = file_system::rename_destination(directory, to as u64)
            .expect("a destination the contract packs");
        c.call(file_system::Operation::RENAME, directory, from, w1);
    }
    report("fs_ops_rename", op::FILES, since);

    let since = counts();
    for index in 0..op::FILES {
        let n = op::file_name(op::AFTER, index, &mut b);
        c.named(file_system::Operation::UNLINK, directory, &b[..n], 0);
    }
    report("fs_ops_unlink", op::FILES, since);

    let durable = c.named(
        file_system::Operation::CREATE,
        directory,
        op::SYNC_FILE_NAME.as_bytes(),
        0,
    );
    let mut payload = 0x1133_0000_0000_0001_u64;
    let sync_bytes = op::SYNC_BYTES as usize;
    let mut write_and_flush = |c: &mut Client, offset: u64| {
        for word in c.window[..sync_bytes].chunks_exact_mut(8) {
            word.copy_from_slice(&xorshift(&mut payload).to_le_bytes());
        }
        c.call(file_system::Operation::WRITE, durable, sync_bytes, offset);
        c.call(file_system::Operation::SYNC, file_system::ROOT, 0, 0);
    };
    write_and_flush(c, 0);
    let since = counts();
    for index in 1..=op::SYNCS {
        write_and_flush(c, index * op::SYNC_BYTES);
    }
    report("fs_ops_fsync", op::SYNCS, since);
}

fn main() {
    ext4_oracle_manifest::crc32c_path::select();
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: ext4_oracle_operation_counts <image>");
        std::process::exit(64);
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&args[1])
        .expect("the image opens for reading and writing");
    let size = file.metadata().expect("the image has a length").len();
    let journal = journal_blocks(&file);
    let blocks = CountedBlocks {
        file,
        size,
        journal,
    };
    let mut volume = volume::mount_writable(blocks).expect("the image mounts read-write");
    volume.set_pending_checkpoint_bytes_maximum(PENDING_CHECKPOINT_BYTES_MAXIMUM);
    let mut client = Client {
        server: Server::new(volume),
        window: vec![0u8; file_system::MAXIMUM_TRANSFER_BYTES],
    };
    println!(
        "{:<22} {:>4} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
        "phase", "ops", "requests", "calls", "reads", "writes", "journal", "flushes", "commits"
    );
    throughput(&mut client);
    operations(&mut client);
}
