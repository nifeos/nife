//! **The ext4 server program**: [`ext4_server::Server`] serving an `rsext4` mount
//! ([`rsext4_volume::mount_writable_with_clock`]) of the disk a block server drives, to every
//! client window the kernel maps, so a client of the file-service contract writes an ext4 volume
//! and Linux reads it back.
//!
//! **Each reply follows its commit** ([`Server::handle_and_commit`]): a request that changed the
//! volume has its journal transaction committed before the program replies, so a server that dies
//! or a machine that loses power after a reply loses nothing that reply acknowledged. The
//! file-system contract promises less, durability at `SYNC` alone. RedoxFS commits each write
//! without a flush, so its reply survives a server death and not a power cut. A refused commit is
//! answered as the volume's error and retried before each later receive once
//! [`Server::commit_deadline`] has passed.
//!
//! # Capability contract (the slots `redoxfs_server` takes, wired by `spawn_fs_server`)
//! - **slot 0**: an untyped budget, the heap's.
//! - **slot 1**: the block-service endpoint, `WRITE`.
//! - **slot 2**: the file-service endpoint, `READ`; a badge names a window and its subtree binding.
//! - **slot 3**: the readiness endpoint, `WRITE`. The program sends [`caretaker_start_conventions::READY`]
//!   once the volume is mounted, or [`MOUNT_REFUSED`] and exits; and, after a test's stop,
//!   [`UNMOUNTED`] or [`UNMOUNT_FAILED`].
//! - **slot 4** (optional): the clock page's `PageFrame`, `READ`, which the spawner maps read-only
//!   at [`CLOCK_VIRTUAL_ADDRESS`]. Without it, or before the clock is set, the first change
//!   carries [`rsext4_volume::FIXED_SECONDS`] and each later one a second more.
//! - **slot 5** (optional): [`WAKE_UP`], a notification bound to this program's thread, `WRITE`.
//! - **[`BLK_PAGE`]** and **[`FILE_PAGE`]**: the block channel and client windows, mapped as there.
//!
//! **The first START argument may enable a test's stop** ([`STOP_ON_SEND`]) **or arm the crash
//! injector** (`inject`). Every boot but a test's passes `0`.
//!
//! # BUGS
//!
//! - A commit and its flushes for every mutating request cost write speed. §331 (when the ext4
//!   server commits its journal) sets the end state, a commit about every 5 seconds, and lists
//!   what must be true before the program stops committing per reply.
//! - `rsext4` writes its journal a block at a time: eight `CALL`s a create, where one would do.
//! - A volume never unmounted, every one but a test's, keeps its journal's recovery flag set
//!   between commits, so a reader of the partition while it is mounted finds a journal to replay.
//! - Every build carries the crash injector, which only the starter (never a client) can arm. A
//!   build feature, as `file_service_restart_probe` is, would keep it out of shipped images.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu. calef names programs.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use ext4_server::{BlockDevice, CommitTimer, ErrorNumber, INPUT_OUTPUT_ERROR, Server, TimerChange};
use moho_abi::service_error::{Code, Decoded};
use moho_abi::{block, file_system};
use user_mode_runtime::{
    Received, call, counter_hertz, counter_ticks, exit, monotonic_nanoseconds,
    receive_capability_message, send, timer_arm, timer_cancel,
};

// **This server enforces subtree grants itself**: `ext4_server` checks every walk through
// `subtree_scope::walk` and every handle through `subtree_scope::admit`, as `redoxfs_server` does,
// so the progenitor gives its clients a bound badge rather than a caretaker. `helpers/packages.py`
// checks that the `ext4` package declares it.
capability_manifest_note::carry_subtree_grants!(capability_manifest_note::Scope::SubtreeScope);

/// Capability table slots, by convention with `spawn_fs_server`.
const MEMORY_REGION: u64 = 0;
const BLK: u64 = 1;
const FILE: u64 = 2;
const READY: u64 = 3;
const CLOCK: u64 = 4;
/// The notification the spawner bound to this program's thread
/// (`tree_plan::Source::BoundNotification`). The program arms a timer on it at each commit
/// deadline, so the deadline ends the receive on [`FILE`]. An idle server arms nothing, and a
/// server the kernel spawns itself is granted no such slot and retries before each receive.
const WAKE_UP: u64 = 5;

/// Where the spawner maps the clock page, read-only: where `redoxfs_server` and `date` read it.
const CLOCK_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x00c0_0000))
    .start()
    .get();

/// The first START argument that makes a Reply-less message on the file endpoint the order to
/// unmount and exit: `file_system_fixture::ext4_leg::STOP_ON_SEND`, which this workspace cannot
/// import, since a shipped program links no test data. The kernel's test leg passes it and no
/// other spawner does. On that order the program unmounts the volume, which commits the journal and
/// leaves the file system clean for `e2fsck -fn`, says how that went on the readiness endpoint, and
/// exits. A client of the contract always `CALL`s, so no request of the contract can mean it. On
/// every other boot such a message is dropped unanswered; a shipped store stops as milestone 853
/// (orderly shutdown closes the sync window) says, on a channel the starter holds.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-server-shipped.
pub const STOP_ON_SEND: u64 = 0x0E40_5709;

/// The readiness word the crash injector sends just before it traps:
/// `file_system_fixture::crash::CUT`, for the reason [`STOP_ON_SEND`] is.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
pub const CUT: u64 = 0x0C07_DEAD;

/// The crash injector, armed by a non-zero first START argument other than [`STOP_ON_SEND`] and
/// inert otherwise, under the rules `redoxfs_server`'s follows, from milestone 37 (prove RedoxFS's
/// crash consistency). The program dies inside the `WRITE` request the first argument counts, from
/// 1, after letting through as many block writes in it as the second argument says, laying the
/// first bytes of the last one, as many as the third argument says, over the old block. It sends
/// [`CUT`] on the readiness endpoint and traps. Zero, on every boot but a test's, leaves it inert.
/// `system_initializer`'s restart probe passes `[2, 1, 2048]`.
mod inject {
    use core::sync::atomic::{AtomicU64, Ordering};

    /// Which `WRITE` request to die in, from 1. Zero means never.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
    pub static AT_WRITE: AtomicU64 = AtomicU64::new(0);
    /// Block writes to allow inside that request before dying.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
    pub static AFTER_BLOCKS: AtomicU64 = AtomicU64::new(0);
    /// Bytes of the final block that reach the disk (0 means the write never happens).
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
    pub static TEAR_BYTES: AtomicU64 = AtomicU64::new(0);
    static WRITES_SEEN: AtomicU64 = AtomicU64::new(0);
    static BLOCKS: AtomicU64 = AtomicU64::new(0);
    static ARMED: AtomicU64 = AtomicU64::new(0);

    /// The serve loop begins a `WRITE`: arm the injector if this is the one.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
    pub fn note_write() {
        let at = AT_WRITE.load(Ordering::Relaxed);
        if at != 0 && WRITES_SEEN.fetch_add(1, Ordering::Relaxed) + 1 == at {
            ARMED.store(1, Ordering::Relaxed);
        }
    }

    /// Whether this `WRITE` is the one to die in, so its block writes go one at a time and each
    /// passes [`tear_now`].
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-server-operation-cost.
    pub fn is_armed() -> bool {
        ARMED.load(Ordering::Relaxed) != 0
    }

    /// Before each block write: `Some(n)` when this is the one to tear at `n` bytes and die on.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
    pub fn tear_now() -> Option<usize> {
        if ARMED.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let n = BLOCKS.fetch_add(1, Ordering::Relaxed) + 1;
        (n == AFTER_BLOCKS.load(Ordering::Relaxed))
            .then(|| TEAR_BYTES.load(Ordering::Relaxed) as usize)
    }
}

/// The readiness word when `rsext4` refused the volume: nothing is served. This and the two words
/// below are `file_system_fixture::ext4_leg`'s, for the reason [`STOP_ON_SEND`] is.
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

/// The block channel and the first client window, where `redoxfs_server` has them: service windows
/// on the address-space map, the client windows directly above the block one, one
/// `file_system::MAXIMUM_TRANSFER_BYTES` apart.
const BLK_PAGE: u64 = moho_abi::layout::SERVICE_WINDOWS
    .page(memory_address_kinds::VirtualCpuAddress::new(0x5000_0000))
    .start()
    .get();
const FILE_PAGE: u64 = BLK_PAGE + block::MAXIMUM_TRANSFER_BYTES as u64;

/// The heap cap: 4 MiB, which the kernel's file-server budget matches with its page tables on top.
/// The riscv64 suite peaked at 0.84 MiB live, 2 MiB committed, with the held checkpoint images
/// bounded by [`PENDING_CHECKPOINT_BYTES_MAXIMUM`]; the cap leaves room for one more doubling.
const HEAP_MAXIMUM: u64 = 4 * 1024 * 1024;

/// **The most bytes of committed block images the mount holds until their checkpoint**: 512 KiB,
/// 128 blocks of 4 KiB. `rsext4` keeps a copy of every block each committed transaction changed
/// until it writes them home. Unbounded, with a commit before every reply, those copies grew with
/// the journal and exhausted the heap on riscv64; `rsext4`'s default bound, 4 MiB, is all of
/// [`HEAP_MAXIMUM`]. Past this bound the next change checkpoints first, which writes
/// each held block home once, so a smaller bound costs only more frequent home writes.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
const PENDING_CHECKPOINT_BYTES_MAXIMUM: usize = 512 * 1024;

// The held images stay a small part of the heap: at most an eighth of it.
const _: () = assert!(PENDING_CHECKPOINT_BYTES_MAXIMUM as u64 * 8 <= HEAP_MAXIMUM);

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
        Self::call_blocks(operation, index, 1)
    }

    /// One block-service `CALL` for `blocks` blocks from `index`, at most
    /// `block::TRANSFER_BLOCKS`; the reply's first word, negative for an errno.
    fn call_blocks(operation: block::Operation, index: u64, blocks: usize) -> i64 {
        let request = block::request(operation, blocks).expect("a block count the contract packs");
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
        if let Some(tear) = inject::tear_now() {
            // A torn write: the first `tear` new bytes over the old block, then death with the
            // commit unwritten, announced first so the waiting side knows the kill was the
            // injector's.
            if tear > 0 {
                Self::result(Self::call(block::Operation::READ, index))?;
                let tear = tear.min(data.len());
                // SAFETY: as below; the old block's bytes are in the channel from the read.
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), BLK_PAGE as *mut u8, tear) };
                Self::result(Self::call(block::Operation::WRITE, index))?;
            }
            send(READY, CUT, 0, 0);
            panic!();
        }
        // SAFETY: as in `read_block`; the block server reads the block from the channel's start.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), BLK_PAGE as *mut u8, data.len()) };
        Self::result(Self::call(block::Operation::WRITE, index)).map(|_| ())
    }

    /// One `CALL` per `block::MAXIMUM_TRANSFER_BYTES` of `out`, where one per block cost a 64 KiB
    /// read sixteen round trips.
    fn read_blocks(&mut self, first: u64, out: &mut [u8]) -> Result<(), ErrorNumber> {
        if !out.len().is_multiple_of(block::BLOCK_BYTES) {
            return Err(INPUT_OUTPUT_ERROR);
        }
        let mut index = first;
        for chunk in out.chunks_mut(block::MAXIMUM_TRANSFER_BYTES) {
            let blocks = chunk.len() / block::BLOCK_BYTES;
            Self::result(Self::call_blocks(block::Operation::READ, index, blocks))?;
            // SAFETY: the kernel maps `block::MAXIMUM_TRANSFER_BYTES` writable bytes at BLK_PAGE,
            // no fewer than `chunk.len()`, and the completed read landed at its start.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    BLK_PAGE as *const u8,
                    chunk.as_mut_ptr(),
                    chunk.len(),
                )
            };
            index += blocks as u64;
        }
        Ok(())
    }

    /// One `CALL` per `block::MAXIMUM_TRANSFER_BYTES` of `data`, except in the `WRITE` the crash
    /// injector dies in, whose blocks go one at a time so it counts and tears them as before.
    fn write_blocks(&mut self, first: u64, data: &[u8]) -> Result<(), ErrorNumber> {
        if !data.len().is_multiple_of(block::BLOCK_BYTES) {
            return Err(INPUT_OUTPUT_ERROR);
        }
        if inject::is_armed() {
            for (index, chunk) in (first..).zip(data.chunks_exact(block::BLOCK_BYTES)) {
                let chunk: &[u8; block::BLOCK_BYTES] =
                    chunk.try_into().map_err(|_| INPUT_OUTPUT_ERROR)?;
                self.write_block(index, chunk)?;
            }
            return Ok(());
        }
        let mut index = first;
        for chunk in data.chunks(block::MAXIMUM_TRANSFER_BYTES) {
            let blocks = chunk.len() / block::BLOCK_BYTES;
            // SAFETY: as in `read_blocks`; the block server reads the blocks from the channel's
            // start.
            unsafe {
                core::ptr::copy_nonoverlapping(chunk.as_ptr(), BLK_PAGE as *mut u8, chunk.len())
            };
            Self::result(Self::call_blocks(block::Operation::WRITE, index, blocks))?;
            index += blocks as u64;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        Self::result(Self::call(block::Operation::FLUSH, 0))
    }

    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        let bytes = Self::result(Self::call(block::Operation::GET_LOGICAL_BLOCK_BYTES, 0))?;
        u32::try_from(bytes).map_err(|_| INPUT_OUTPUT_ERROR)
    }
}

/// The wall clock, read from the clock page: the page's offset plus the monotonic counter, and
/// `None` until the page says the clock is set.
#[derive(Clone)]
struct ClockPageClock(moho_abi::clock::ClockPage);

impl rsext4_volume::WallClock for ClockPageClock {
    fn wall_nanoseconds(&self) -> Option<u64> {
        let reading = self.0.read();
        reading.state.is_known().then(|| {
            moho_abi::clock::wall_nanoseconds(reading.offset_nanoseconds, monotonic_nanoseconds())
        })
    }
}

/// The clock page if the spawner granted it, and the last stamp given, which every copy shares.
///
/// A stamp is never earlier than the one before it, so a `touch` after a write always reads as
/// later, as `redoxfs_server`'s stamps are. Until the clock is set, the first stamp is
/// [`rsext4_volume::FIXED_SECONDS`] and each after it one second later, since a reader sees whole
/// seconds; once it is set, a stamp is the clock's reading, or one nanosecond past the last stamp
/// when that reading is not later.
#[derive(Clone)]
struct GrantedClock {
    page: Option<ClockPageClock>,
    last: Arc<AtomicU64>,
}

impl rsext4_volume::WallClock for GrantedClock {
    fn wall_nanoseconds(&self) -> Option<u64> {
        const SECOND: u64 = 1_000_000_000;
        // One thread serves every request, so a load and a store are not raced.
        let last = self.last.load(Ordering::Relaxed);
        let stamp = match self
            .page
            .as_ref()
            .and_then(|clock| clock.wall_nanoseconds())
        {
            Some(reading) => reading.max(last.saturating_add(1)),
            None if last == 0 => rsext4_volume::FIXED_SECONDS * SECOND,
            None => last.saturating_add(SECOND),
        };
        self.last.store(stamp, Ordering::Relaxed);
        Some(stamp)
    }
}

fn granted_clock() -> GrantedClock {
    let page = user_mode_runtime::is_granted(CLOCK).then(|| {
        // SAFETY: the spawner maps the clock page read-only at CLOCK_VIRTUAL_ADDRESS together with
        // the capability in slot CLOCK, and `is_granted` just found that capability.
        ClockPageClock(unsafe {
            moho_abi::clock::ClockPage::new(CLOCK_VIRTUAL_ADDRESS as *const _)
        })
    });
    GrantedClock {
        page,
        last: Arc::new(AtomicU64::new(0)),
    }
}

/// The base of the window a request's badge names: window `badge` sits `badge` windows above
/// [`FILE_PAGE`]. A badge at or past `file_system::CLIENT_WINDOWS` is folded onto window 0, as
/// `redoxfs_server` folds it, rather than read past the mapping; `subtree_scope::admit` refuses
/// such a badge before any verb reads the window, so the fold is only the second line.
fn window_base(badge: u64) -> u64 {
    let window = if (badge as usize) < file_system::CLIENT_WINDOWS {
        badge
    } else {
        0
    };
    FILE_PAGE + window * file_system::MAXIMUM_TRANSFER_BYTES as u64
}

/// **The commit wake-up: a timer retyped from [`MEMORY_REGION`], and the notification in
/// [`WAKE_UP`] it signals**, or `None` when the spawner bound no notification. Every slot through
/// [`WAKE_UP`] must hold a capability first, so the timer lands past them all and no optional slot
/// reads as granted ([`user_mode_runtime::retype_sleeper`]'s reason). A region too small for the
/// timer traps: the spawner that binds the notification sizes the region for both.
fn commit_wake_up() -> Option<(u64, u64)> {
    if !(0..=WAKE_UP).all(user_mode_runtime::is_granted) {
        return None;
    }
    let timer =
        user_mode_runtime::retype_into_kernel_object(MEMORY_REGION, moho_abi::object_type::TIMER);
    user_mode_runtime::require(timer >= 0);
    Some((timer as u64, WAKE_UP))
}

/// The counter's ticks at monotonic nanosecond `deadline`, never earlier: the nanoseconds are read
/// before the ticks, and the remainder rounds up.
fn ticks_at(deadline: u64) -> u64 {
    const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;
    let left = deadline.saturating_sub(monotonic_nanoseconds());
    counter_ticks().saturating_add(moho_abi::timer::counter_ticks_for(
        left / NANOSECONDS_PER_SECOND,
        (left % NANOSECONDS_PER_SECOND) as u32,
        counter_hertz(),
    ))
}

/// Hold the wake-up's timer to the server's commit deadline: arm it when one starts or moves,
/// cancel it when the work is committed.
fn follow_deadline(wake_up: (u64, u64), commit_timer: &mut CommitTimer, deadline: Option<u64>) {
    let (timer, notification) = wake_up;
    match commit_timer.follow(deadline) {
        TimerChange::Keep => {}
        TimerChange::Arm(deadline) => {
            if timer_arm(timer, ticks_at(deadline), notification, 1) < 0 {
                commit_timer.disarmed();
            }
        }
        TimerChange::Cancel => {
            timer_cancel(timer);
        }
    }
}

user_mode_runtime::program_entry!(start);

fn start(first_argument: u64, crash_after_blocks: u64, crash_tear_bytes: u64) -> ! {
    user_mode_runtime::require(
        HEAP.initialize(
            MEMORY_REGION,
            memory_region_heap::DEFAULT_BASE_VIRTUAL_ADDRESS,
            HEAP_MAXIMUM,
        )
        .is_ok(),
    );
    let stop_on_send = first_argument == STOP_ON_SEND;
    if !stop_on_send {
        use core::sync::atomic::Ordering;
        inject::AT_WRITE.store(first_argument, Ordering::Relaxed);
        inject::AFTER_BLOCKS.store(crash_after_blocks, Ordering::Relaxed);
        inject::TEAR_BYTES.store(crash_tear_bytes, Ordering::Relaxed);
    }
    let size = IpcBlocks::result(IpcBlocks::call(block::Operation::GET_SIZE_BYTES, 0));
    let mounted = size
        .map(|size| rsext4_volume::mount_writable_with_clock(IpcBlocks { size }, granted_clock()));
    let mut volume = match mounted {
        Ok(Ok(volume)) => volume,
        _ => {
            send(READY, MOUNT_REFUSED, 0, 0);
            exit();
        }
    };
    volume.set_pending_checkpoint_bytes_maximum(PENDING_CHECKPOINT_BYTES_MAXIMUM);
    let mut server = Server::new(volume);
    let wake_up = commit_wake_up();
    let mut commit_timer = CommitTimer::new();
    send(READY, caretaker_start_conventions::READY, 0, 0);
    loop {
        // Only a refused commit leaves work uncommitted: retry it once its deadline has passed,
        // and hold the timer to whatever deadline is left.
        let _ = server.commit_if_due(monotonic_nanoseconds());
        if let Some(wake_up) = wake_up {
            follow_deadline(wake_up, &mut commit_timer, server.commit_deadline());
        }
        let request = match receive_capability_message(FILE) {
            Received::Message(request) => request,
            // The timer fired: it holds no deadline until it is armed again.
            Received::Notification(_) => {
                commit_timer.disarmed();
                continue;
            }
        };
        // A delegation is deleted here, and a plain `SEND` has nobody to answer.
        let Some(reply) = request.delivered.into_reply() else {
            if stop_on_send {
                break;
            }
            continue;
        };
        // SAFETY: the kernel maps `file_system::MAXIMUM_TRANSFER_BYTES` writable bytes at each
        // window `window_base` returns, and this is the only slice of them alive until the reply.
        let window = unsafe {
            core::slice::from_raw_parts_mut(
                window_base(request.badge) as *mut u8,
                file_system::MAXIMUM_TRANSFER_BYTES,
            )
        };
        if file_system::operation(request.w0) == file_system::Operation::WRITE {
            inject::note_write();
        }
        // A capability receive puts the Reply's slot in `w1`, so the sender's second word, a rights
        // mask, offset or length, is `w2`.
        let (r0, r1) = server.handle_and_commit(
            monotonic_nanoseconds(),
            request.badge,
            request.w0,
            request.w2,
            window,
        );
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
