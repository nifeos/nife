//! **`ext4_formatter`: make an ext4 filesystem in the Moho data partition**, on the target, with two
//! capabilities and no more: a block-service endpoint for one disk (`moho_abi::block`),
//! the power to destroy that disk, and an entropy endpoint (`moho_abi::entropy`), the power to
//! obtain random bytes. It is `mkfs` (`redoxfs_server/src/bin/mkfs.rs`) for the ext4 store, with the
//! same capability table, roles and report words, so `disk_service::start_maker` spawns either and
//! a caller tells them apart by the image alone. The format itself is `rsext4`'s, through
//! [`rsext4_volume::format`].
//!
//! # What it does
//!
//! 1. Finds the Moho data partition by type GUID, never by name, as `mkfs` does.
//! 2. Draws [`rsext4_volume::FORMAT_RANDOM_BYTES`] random bytes before the first write, for the
//!    filesystem's UUID and directory hash seed, so a refusal leaves the partition intact.
//! 3. Formats through a [`PartitionBlocks`] bounded to the partition, so `rsext4` cannot address a
//!    byte outside it even by arithmetic error.
//! 4. Mounts the new filesystem writable, writes `moho_abi::blank_disk::MADE_NAME`, and unmounts,
//!    so the partition holds a tree with a name in it rather than only a superblock, and a clean
//!    journal for `e2fsck -fn`.
//!
//! # EXAMPLES
//!
//! ```text
//!   wired with a disk AND an entropy endpoint:    report: R_MADE, 12288 blocks, first block 3840
//!   wired with the disk and NO entropy endpoint:  report: R_NO_ENTROPY (partition untouched)
//!   wired with entropy and NO disk:               report: R_NO_DISK (nothing to write to)
//!   ROLE_CHECK on a partition it formatted:       report: R_FOUND, 49 (the file's length)
//! ```
//!
//! # BUGS
//!
//! - Every time on the new filesystem is [`rsext4_volume::FIXED_SECONDS`]: it holds no clock
//!   capability, and adding one would blur the two-capability claim.
//! - It refuses a partition not 4096-aligned at both ends rather than rounding in, as `mkfs` does.
//! - The partition table is not checked against the disk's size.
//! - No progress, no resume, and no confirmation: it formats one partition of one disk.
//! - Each block is one `CALL`, as in the ext4 server program.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-formatter. Considered `mkfs_ext4`
//! (Linux's `mkfs.ext4`, which a reader of `mkfs` would guess) and `newfs_ext2fs` (NetBSD's); an
//! agent noun as `disk_partitioner` is, since `mkfs` keeps its name while RedoxFS is the store.
//! calef names programs.

#![no_std]
#![no_main]

extern crate alloc;

use ext4_server::{BlockDevice, ErrorNumber, INPUT_OUTPUT_ERROR, Volume};
use globally_unique_id_partition_table::PartitionTable;
use moho_abi::block::LOGICAL_BLOCK_BYTES;
use moho_abi::service_error::{Code, Decoded};
use moho_abi::{blank_disk as blank, block};
use user_mode_runtime::{call, send};

/// Capability table slots, by convention with `kernel/src/user/disk_service.rs`, `mkfs`'s.
const MEMORY_REGION: u64 = 0;
/// The block service for the one disk. **Empty in the no-disk control.**
const BLK: u64 = 1;
/// The entropy service. **Empty in the no-entropy control.**
const ENTROPY: u64 = 2;
/// Where the verdict goes.
const REPORT: u64 = 3;
/// The page shared with the block server, `READ|WRITE`, granted in every wiring.
const BLK_PAGE_FRAME: u64 = 4;

/// Where this program maps the page it shares with the block server, where `mkfs` maps it.
const BLK_PAGE: u64 = moho_abi::layout::SERVICE_WINDOWS
    .page(memory_address_kinds::VirtualCpuAddress::new(0x5000_0000))
    .start()
    .get();

/// One block of the block capability, in bytes, and one filesystem block of the format.
const BLOCK: usize = block::BLOCK_BYTES;
const _: () = assert!(BLOCK == rsext4_volume::FORMAT_BLOCK_BYTES as usize);

/// The heap cap. The untyped the kernel grants (`disk_service::MAKER_BUDGET_PAGES`) is the real
/// ceiling.
const HEAP_MAXIMUM: u64 = 8 * 1024 * 1024;

#[global_allocator]
static HEAP: memory_region_heap::MemoryRegionHeap = memory_region_heap::MemoryRegionHeap::new();

// The roles, in `a0`: `mkfs`'s. Must match kernel/src/user/disk_service.rs.
/// Create a filesystem in the Moho data partition.
const ROLE_MAKE: u64 = 0;
/// Read the partition back and say whether it holds an ext4 filesystem with the file in it.
const ROLE_CHECK: u64 = 1;

// The report's first word: `mkfs`'s, so a caller reads either program's report the same way.
/// A filesystem was created and a file written into it. ASCII `MKFSD`.
const R_MADE: u64 = 0x_4D_4B_46_53_44;
/// No entropy endpoint, so nothing was created: a filesystem UUID that is not random is not unique.
const R_NO_ENTROPY: u64 = 0x_4E_4F_52_4E_47;
/// No block-service endpoint, so there is no disk to read a table off or write a filesystem to.
const R_NO_DISK: u64 = 0x_4E_4F_44_53_4B;
/// The disk answered, but it carries no Moho data partition to format.
const R_NO_PARTITION: u64 = 0x_4E_4F_50_54_4E;
/// The partition is there and a step failed. The second word is the step, the third its
/// error code's reply word (`ext4_server::ErrorNumber`, a `moho_abi::service_error::Code`).
const R_FAILED: u64 = 0x_4D_4B_45_52_52;

// [`ROLE_CHECK`]'s verdicts.
/// The filesystem mounted and holds the file this program writes, with the right bytes in it.
const R_FOUND: u64 = 0x_46_4F_55_4E_44;
/// The partition holds no ext4 filesystem at all.
const R_NO_FS: u64 = 0x_4E_4F_46_53_00;
/// A filesystem is there and the file is not, or its bytes are wrong.
const R_NO_FILE: u64 = 0x_4E_4F_46_4C_45;

/// ext4's superblock magic, `0xEF53`, little-endian at byte 0x38 of the superblock, which starts
/// at byte 1024 of the partition.
const SUPERBLOCK_MAGIC_AT: usize = 1024 + 0x38;
const SUPERBLOCK_MAGIC: [u8; 2] = 0xEF53_u16.to_le_bytes();

user_mode_runtime::program_entry!(start);

fn start(role: u64, _a1: u64, _a2: u64) -> ! {
    user_mode_runtime::require(
        HEAP.initialize(
            MEMORY_REGION,
            memory_region_heap::DEFAULT_BASE_VIRTUAL_ADDRESS,
            HEAP_MAXIMUM,
        )
        .is_ok(),
    );
    if !user_mode_runtime::map_page_frame(BLK_PAGE_FRAME, BLK_PAGE, true, MEMORY_REGION) {
        user_mode_runtime::exit()
    }

    // The disk first, so "no disk" and "no entropy" are told apart, as `mkfs` tells them.
    let Some((first_block, blocks)) = data_partition() else {
        send(REPORT, R_NO_DISK, 0, 0);
        user_mode_runtime::exit()
    };
    if blocks == 0 {
        send(REPORT, R_NO_PARTITION, 0, 0);
        user_mode_runtime::exit()
    }
    let partition = PartitionBlocks {
        first_block,
        blocks,
    };
    if role == ROLE_CHECK {
        check(partition)
    }
    debug_assert!(role == ROLE_MAKE);

    // **Before the first write**, so a program that cannot be given randomness finds out while the
    // partition still holds whatever it held.
    let mut random = [0u8; rsext4_volume::FORMAT_RANDOM_BYTES];
    if user_mode_runtime::entropy::fill_random_bytes(ENTROPY, &mut random).is_none() {
        send(REPORT, R_NO_ENTROPY, 0, 0);
        user_mode_runtime::exit()
    }

    if let Err(e) = rsext4_volume::format(partition, random) {
        fail(1, rsext4_volume::error_number(e))
    }
    let mut volume = match rsext4_volume::mount_writable(partition) {
        Ok(volume) => volume,
        Err(e) => fail(2, rsext4_volume::error_number(e)),
    };
    let root = volume.root();
    let written = volume
        .create_file(root, blank::MADE_NAME.as_bytes())
        .and_then(|node| volume.write(node, 0, blank::MADE_BODY));
    match written {
        Ok(n) if n == blank::MADE_BODY.len() => {}
        Ok(n) => {
            send(REPORT, R_FAILED, 3, n as u64);
            user_mode_runtime::exit()
        }
        Err(errno) => fail(4, errno),
    }
    // The unmount commits the journal and flushes, so the partition is clean for a reader who
    // replays nothing.
    if let Err(e) = volume.unmount() {
        fail(5, rsext4_volume::error_number(e))
    }

    send(REPORT, R_MADE, blocks, first_block);
    user_mode_runtime::exit()
}

/// Report `R_FAILED` for `step` with the code's reply word, and exit.
fn fail(step: u64, errno: ErrorNumber) -> ! {
    send(REPORT, R_FAILED, step, errno.word() as u64);
    user_mode_runtime::exit()
}

/// **Is there an ext4 filesystem in the partition, and does it hold what a creation run puts
/// there?** Never writes: it mounts read-only with journal replay off.
fn check(mut partition: PartitionBlocks) -> ! {
    // The magic first, in one read, so an unformatted partition is answered without a mount.
    let mut first = [0u8; BLOCK];
    if partition.read_block(0, &mut first).is_err() {
        send(REPORT, R_NO_DISK, 0, 0);
        user_mode_runtime::exit()
    }
    if first[SUPERBLOCK_MAGIC_AT..SUPERBLOCK_MAGIC_AT + 2] != SUPERBLOCK_MAGIC {
        send(REPORT, R_NO_FS, 0, 0);
        user_mode_runtime::exit()
    }
    let Ok(mut volume) = rsext4_volume::mount(partition) else {
        send(REPORT, R_NO_FS, 0, 0);
        user_mode_runtime::exit()
    };
    let root = volume.root();
    let mut buffer = [0u8; 128];
    let body = &mut buffer[..blank::MADE_BODY.len()];
    let read = match volume.lookup(root, blank::MADE_NAME.as_bytes()) {
        Ok(Some((node, _))) => volume.read(node, 0, body),
        _ => Err(INPUT_OUTPUT_ERROR),
    };
    match read {
        Ok(n) if n == blank::MADE_BODY.len() && *body == *blank::MADE_BODY => {
            send(REPORT, R_FOUND, n as u64, 0)
        }
        _ => send(REPORT, R_NO_FILE, 0, 0),
    };
    user_mode_runtime::exit()
}

/// Find the Moho data partition on the disk this process holds: `(first block, block count)` in
/// blocks of [`BLOCK`] bytes. `None` when there is no disk at all; `Some((_, 0))` when there is a
/// disk and no such partition, or one not aligned to a block at both ends.
///
/// `mkfs`'s `data_partition`, with the same parser (`globally_unique_id_partition_table`).
fn data_partition() -> Option<(u64, u64)> {
    let size = blk_call(block::Operation::GET_SIZE_BYTES, 0);
    if size <= 0 {
        return None;
    }
    let device_blocks = (size as u64) / BLOCK as u64;

    // LBA 0..=33: the protective MBR, the header and the 16 KiB entry array, in five blocks.
    let mut head = alloc::vec![0u8; 5 * BLOCK];
    for i in 0..5u64 {
        if blk_call(block::Operation::READ, i) < 0 {
            return None;
        }
        // SAFETY: BLK_PAGE is a mapped page of at least BLOCK bytes holding the block just read,
        // and the window is inside `head` by construction (five blocks into five blocks).
        unsafe {
            core::ptr::copy_nonoverlapping(
                BLK_PAGE as *const u8,
                head.as_mut_ptr().add(i as usize * BLOCK),
                BLOCK,
            );
        }
    }
    let lba = LOGICAL_BLOCK_BYTES as usize;
    let table = PartitionTable::parse(&head[lba..2 * lba], &head[2 * lba..]).ok()?;
    for (_, part) in table.partitions() {
        if part.type_guid.as_u128() != moho_abi::partition_type::MOHO_DATA {
            continue;
        }
        let start = part.first_logical_block_address * LOGICAL_BLOCK_BYTES;
        let len = part.blocks()? * LOGICAL_BLOCK_BYTES;
        if !start.is_multiple_of(BLOCK as u64) || !len.is_multiple_of(BLOCK as u64) {
            return Some((0, 0));
        }
        let (first_block, blocks) = (start / BLOCK as u64, len / BLOCK as u64);
        if first_block + blocks > device_blocks {
            return Some((0, 0));
        }
        return Some((first_block, blocks));
    }
    Some((0, 0))
}

/// One block `CALL`: the opcode and a block index, with the bulk in [`BLK_PAGE`]. Negative is an
/// error code, and "there is no endpoint in that slot" is one of them.
fn blk_call(operation: block::Operation, index: u64) -> i64 {
    let request = block::request(operation, 1).expect("one block is in range");
    call(BLK, request, index).0 as i64
}

/// The block service's answer as a result: a negative word is its error code.
fn result(word: i64) -> Result<u64, ErrorNumber> {
    if word < 0 {
        Err(match Code::from_word(word) {
            Some(Decoded::Code(code)) => code,
            _ => INPUT_OUTPUT_ERROR,
        })
    } else {
        Ok(word as u64)
    }
}

/// **The block device for one partition**: block zero is the partition's first block and the size
/// is the partition's length, so every address `rsext4` computes lands inside the partition by
/// construction, and one past it is refused here, before it reaches the block server.
///
/// The ext4 server program's `IpcBlocks` plus an origin and a length, as `mkfs`'s `PartitionDisk`
/// is the RedoxFS server's `IpcDisk` plus the same two.
#[derive(Clone, Copy)]
struct PartitionBlocks {
    /// The partition's first block, from the start of the device.
    first_block: u64,
    /// How many blocks the partition holds.
    blocks: u64,
}

impl PartitionBlocks {
    /// The device block a partition block lands on, or `EIO` past the partition's end.
    fn device_block(&self, index: u64) -> Result<u64, ErrorNumber> {
        if index < self.blocks {
            Ok(self.first_block + index)
        } else {
            Err(INPUT_OUTPUT_ERROR)
        }
    }
}

impl BlockDevice for PartitionBlocks {
    fn read_block(&mut self, index: u64, out: &mut [u8; BLOCK]) -> Result<(), ErrorNumber> {
        result(blk_call(block::Operation::READ, self.device_block(index)?))?;
        // SAFETY: BLK_PAGE is a mapped page of at least BLOCK bytes, and the completed read landed
        // at its start.
        unsafe {
            core::ptr::copy_nonoverlapping(BLK_PAGE as *const u8, out.as_mut_ptr(), out.len())
        };
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        // **The partition's size, not the device's**: `rsext4` sizes the filesystem from it.
        self.blocks * BLOCK as u64
    }

    fn write_block(&mut self, index: u64, data: &[u8; BLOCK]) -> Result<(), ErrorNumber> {
        let at = self.device_block(index)?;
        // SAFETY: as in `read_block`; the block server reads the block from the page's start.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), BLK_PAGE as *mut u8, data.len()) };
        result(blk_call(block::Operation::WRITE, at)).map(drop)
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        result(blk_call(block::Operation::FLUSH, 0))
    }

    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        let bytes = result(blk_call(block::Operation::GET_LOGICAL_BLOCK_BYTES, 0))?;
        u32::try_from(bytes).map_err(|_| INPUT_OUTPUT_ERROR)
    }
}

user_mode_runtime::panic_handler!();
