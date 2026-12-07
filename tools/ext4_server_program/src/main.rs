//! **The test-only ext4 server program** (milestone 190 (ext4, read and write), its QEMU leg):
//! [`ext4_server::Server`] serving an `rsext4` mount ([`rsext4_volume::mount_writable`]) of the
//! disk a block server drives, so a client of the file-service contract writes a drive Linux
//! formatted and Linux reads it back.
//!
//! [`IpcBlocks`] is the server's [`BlockDevice`] as a client of the block service, one 4,096-byte
//! block per `CALL`. The serve loop answers each request through the Reply the kernel mints and,
//! before each receive, commits the volume when [`Server::commit_deadline`] has passed.
//!
//! # Capability contract (the same slots `redoxfs_server` takes, wired by the kernel test)
//! - **slot 0**: an untyped budget, the heap's.
//! - **slot 1**: the block-service endpoint, `WRITE`.
//! - **slot 2**: the file-service endpoint, `READ`. One client, bound to the volume's root.
//! - **slot 3**: the readiness endpoint, `WRITE`. The program sends [`caretaker_start_conventions::READY`]
//!   once the volume is mounted, or [`MOUNT_REFUSED`] and exits; and, after a stop, [`UNMOUNTED`]
//!   or [`UNMOUNT_FAILED`].
//! - **[`BLK_PAGE`]** and **[`FILE_PAGE`]**: the block channel and the client's channel, as
//!   `redoxfs_server` maps them.
//!
//! **A message on the file endpoint that carries no Reply is the order to stop**: the program
//! unmounts the volume, which commits the journal and leaves the file system clean for
//! `e2fsck -fn`, says how that went on the readiness endpoint, and exits. A client of the contract
//! always `CALL`s, so no request of the contract can mean it.
//!
//! # BUGS
//!
//! - It serves one client: every request reads and writes window 0, whatever its badge.
//! - An idle server commits only when the next request arrives: the loop holds no timer, so a
//!   change waits past [`ext4_server::COMMIT_INTERVAL_NANOSECONDS`] if no request follows it. A
//!   `SYNC` or the stop commits it.
//! - Each block is one `CALL`: a 64 KiB write is sixteen round trips to the block server.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu. calef names programs.

#![no_std]
#![no_main]

extern crate alloc;

use ext4_server::{BlockDevice, ErrorNumber, INPUT_OUTPUT_ERROR, Server};
use moho_abi::service_error::{Code, Decoded};
use moho_abi::{block, file_system};
use user_mode_runtime::{call, exit, monotonic_nanoseconds, receive_request, send};

/// Capability table slots, by convention with the kernel test's wiring.
const MEMORY_REGION: u64 = 0;
const BLK: u64 = 1;
const FILE: u64 = 2;
const READY: u64 = 3;

/// The readiness word when `rsext4` refused the volume: nothing is served.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu.
pub const MOUNT_REFUSED: u64 = 0xE4_0001;
/// The word after a stop when the volume unmounted cleanly.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu.
pub const UNMOUNTED: u64 = 0xE4_0002;
/// The word after a stop when the unmount failed: the volume may need its journal replayed.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu.
pub const UNMOUNT_FAILED: u64 = 0xE4_0003;

/// The block channel and the client's channel, where `redoxfs_server` has them: service windows
/// on the address-space map, the file channel directly above the block one.
const BLK_PAGE: u64 = moho_abi::layout::SERVICE_WINDOWS.page(0x5000_0000).start();
const FILE_PAGE: u64 = BLK_PAGE + block::MAXIMUM_TRANSFER_BYTES as u64;

/// The heap cap. The untyped the kernel grants is the real ceiling.
const HEAP_MAXIMUM: u64 = 8 * 1024 * 1024;

#[global_allocator]
static HEAP: memory_region_heap::MemoryRegionHeap = memory_region_heap::MemoryRegionHeap::new();

/// The block service as the server's device: the size asked once, at the start, since
/// [`BlockDevice::size_bytes`] cannot ask.
struct IpcBlocks {
    size: u64,
}

impl IpcBlocks {
    /// One block-service `CALL` for one block; the reply's first word, negative for an errno.
    fn call(operation: block::Operation, index: u64) -> i64 {
        let request = block::request(operation, 1).expect("a block count the contract packs");
        call(BLK, request, index).0 as i64
    }

    /// The block service's answer as a result: a negative word is its errno.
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
}

impl BlockDevice for IpcBlocks {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        Self::result(Self::call(block::Operation::READ, index))?;
        // SAFETY: the kernel maps `block::MAXIMUM_TRANSFER_BYTES` writable bytes at BLK_PAGE, more
        // than one block, and the completed read landed at its start.
        unsafe {
            core::ptr::copy_nonoverlapping(BLK_PAGE as *const u8, out.as_mut_ptr(), out.len())
        };
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        self.size
    }

    fn write_block(
        &mut self,
        index: u64,
        data: &[u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        // SAFETY: as in `read_block`; the block server reads the block from the channel's start.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), BLK_PAGE as *mut u8, data.len()) };
        Self::result(Self::call(block::Operation::WRITE, index)).map(|_| ())
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        Self::result(Self::call(block::Operation::FLUSH, 0))
    }

    fn logical_block_bytes(&mut self) -> Result<u32, ErrorNumber> {
        let bytes = Self::result(Self::call(block::Operation::GET_LOGICAL_BLOCK_BYTES, 0))?;
        u32::try_from(bytes).map_err(|_| INPUT_OUTPUT_ERROR)
    }
}

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    user_mode_runtime::require(
        HEAP.initialize(
            MEMORY_REGION,
            memory_region_heap::DEFAULT_BASE_VIRTUAL_ADDRESS,
            HEAP_MAXIMUM,
        )
        .is_ok(),
    );
    let size = IpcBlocks::result(IpcBlocks::call(block::Operation::GET_SIZE_BYTES, 0));
    let volume = match size.map(|size| rsext4_volume::mount_writable(IpcBlocks { size })) {
        Ok(Ok(volume)) => volume,
        _ => {
            send(READY, MOUNT_REFUSED, 0, 0);
            exit();
        }
    };
    let mut server = Server::new(volume);
    send(READY, caretaker_start_conventions::READY, 0, 0);
    loop {
        // A refused commit keeps its work uncommitted and moves the deadline on; the next `SYNC`,
        // or the stop's unmount, reports the volume's error.
        let _ = server.commit_if_due(monotonic_nanoseconds());
        let request = receive_request(FILE);
        let Some(reply) = request.delivered.into_reply() else {
            break;
        };
        // SAFETY: the kernel maps `file_system::MAXIMUM_TRANSFER_BYTES` writable bytes at
        // FILE_PAGE, and this is the only slice of them alive until the reply.
        let window = unsafe {
            core::slice::from_raw_parts_mut(
                FILE_PAGE as *mut u8,
                file_system::MAXIMUM_TRANSFER_BYTES,
            )
        };
        let (r0, r1) = server.handle(monotonic_nanoseconds(), request.w0, request.w1, window);
        user_mode_runtime::reply(reply, r0 as u64, r1);
    }
    let word = match server.into_volume().unmount() {
        Ok(()) => UNMOUNTED,
        Err(_) => UNMOUNT_FAILED,
    };
    send(READY, word, 0, 0);
    exit();
}

// A fault is a dead server: trap, and the kernel reaps it legibly.
user_mode_runtime::panic_handler!();
