//! **The NVMe data plane**: the `non_volatile_memory_express` image's block server role. It drives
//! a real DMA device with no authority to reset the controller, move a queue, or reach memory
//! outside the run an IOMMU already confined the controller to, including the block-range check
//! [`non_volatile_memory_express::Namespace::transfer_command`] applies. A `#[path]` module of the
//! one program. See nifeos/record:notes/non-volatile-memory-express.md.

//! # Capability contract
//!
//! The data plane holds, the complete list: `data_plane_slots::REQUEST`, the request endpoint
//! (`moho_abi::block`, as the virtio block server speaks); `READY`, a readiness endpoint;
//! `CONTROL`, the admin process's control endpoint, badged as this server's, which it calls for
//! its queue pair ([`QUEUE_PAIR`]); and two windows its spawner maps and names on the startup page,
//! named by no capability it holds: the data-plane run ([`RUN`]: the two I/O rings, one window of
//! [`TRANSFER_BLOCKS`] pages per client, and [`PRIVATE_PAGE`], which only this process maps and
//! where it reads the partition table) and BAR0's doorbell page ([`DOORBELLS`]). A client whose
//! endpoint carries [`DATA_PARTITION_BADGE`] sees the Moho data partition as the whole device, or
//! is refused [`Code::BadState`]; its lookup is staged in [`PRIVATE_PAGE`] and its transfers in
//! [`FILESYSTEM_WINDOW`](driver_process_contract::non_volatile_memory_express::FILESYSTEM_WINDOW).
//! Denied, each
//! by decision: its own address space, so it maps nothing; BAR0's register page (`CC`, `CSTS`, the
//! admin ring registers), which NVMe 1.4 puts on its own page so this split costs no system call; the
//! admin pages of the run; every admin command, so where the rings live is the admin process's
//! statement; an `Interrupt`; a `VirtualIo`; and everything else.

//! # BUGS
//!
//! - The limit binds the file server, not this process, which can address the whole disk.
//! - A table changed after the first lookup is not seen until the driver restarts.
//! - One command in flight, so measured throughput is a lower bound on the device.
//! - It polls: no interrupt vector, and nothing would confine one aimed from userspace (§86
//!   (whether an NVMe driver can leave the kernel)). Milestone 1123 (the NVMe driver learns of a
//!   completion by interrupt, not by polling) moves it to MSI-X and INTx.
//! - A hung controller is `EIO` after [`SPIN_BOUND`] polls: `CSTS.CFS` is on the unmapped page.
//! - A PRP aimed backwards from its run's physical base could overwrite the admin ring; not an
//!   escape, and §86 option 4's doorbell validator would close it.
//! - One command per filesystem block (`physical_region_page_pair` builds no PRP list); bulk trails virtio.
//!
//! Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace, for the
//! module and its file. The program's name is ratified; this module's is not.

use driver_process_contract::non_volatile_memory_express::{
    DATA_PARTITION_BADGE, DATA_PLANE_KIND, DATA_PLANE_PAGES, DISK_TREE_WINDOW, DOORBELL_KIND,
    FIRST_TRANSFER_PAGE, Handoff, IO_COMPLETION_QUEUE_PAGE, IO_SUBMISSION_QUEUE_PAGE, PRIVATE_PAGE,
    QUEUE_PAIR, QueuePairCursors, SUBMISSION_RING_FULL, client_window, data_plane_slots,
    newest_command_status, next_command_id, refusal_word, take_completion,
};
use memory_address_kinds::VirtualDeviceAddress;
use moho_abi::block;
use moho_abi::service_error::Code;
use non_volatile_memory_express::{Command, CommandId, Completion, Direction, Doorbell, Namespace};
use partition_window::{TABLE_BLOCKS, Window, find_data_partition};
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::{call, exit, receive_request, reply, send};

use crate::{IO_QID, MEMORY_PAGE_SIZE, NSID, SPIN_BOUND, barrier};

/// Capability slots, as `driver_process_contract::non_volatile_memory_express::data_plane_slots`
/// names them.
const REQ: u64 = data_plane_slots::REQUEST;
const READY: u64 = data_plane_slots::READY;

/// **Whether a window's client may write the disk.** The disk tree's may not: it serves a read-only
/// view at the prompt, and refusing its `WRITE` and `FLUSH` here makes that a property of the
/// capability it holds rather than of the code it runs. Only this server asks, so it lives here
/// rather than in the contract crate.
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/ioping-direct-io.
const fn can_write(window: u64) -> bool {
    window != DISK_TREE_WINDOW
}

/// How many blocks one request may carry, and how many pages of transfer buffer the spawner
/// mapped: the blk contract's own number, so this server and the virtio one clamp identically.
const TRANSFER_BLOCKS: usize = block::TRANSFER_BLOCKS;

/// The data plane's layout, in byte offsets from the start of its run, as the contract crate
/// lays the pages out.
const IO_SQ_OFF: u64 = IO_SUBMISSION_QUEUE_PAGE * PAGE_BYTES;
const IO_CQ_OFF: u64 = IO_COMPLETION_QUEUE_PAGE * PAGE_BYTES;
#[cfg(feature = "confinement_attackers")]
const TRANSFER_OFF: u64 = FIRST_TRANSFER_PAGE * PAGE_BYTES;

/// The partition table buffer, in `.bss`.
static mut TABLE: [u8; TABLE_BLOCKS * block::BLOCK_BYTES] = [0; TABLE_BLOCKS * block::BLOCK_BYTES];

/// The partition table buffer.
///
/// # Safety
/// This program has one thread and cannot be given a second: it is built without its own process,
/// so nothing holds the `BIND` that adds a thread to it (milestone 812 (`std::thread::spawn` runs
/// real threads in one address space)). So there is no second reference. Taking the raw pointer
/// first is what `static_mut_refs` asks for.
fn table() -> &'static mut [u8] {
    let p = &raw mut TABLE;
    // SAFETY: see above.
    unsafe { &mut *p }
}

/// The data-plane run: two rings, one transfer window per client, and the private page, window
/// `w` at `FIRST_TRANSFER_PAGE + w * TRANSFER_BLOCKS` pages.
// SAFETY: the spawner lists this window on the startup page and maps all of it read/write normal
// memory before `_start` runs, for the life of the process.
static RUN: StartupWindow =
    unsafe { StartupWindow::new(DATA_PLANE_KIND, DATA_PLANE_PAGES * PAGE_BYTES) };

/// BAR0's doorbell page, device-typed, so every access is uncached and unreordered: a cached
/// write is a command the controller never hears about.
// SAFETY: as [`RUN`], mapped device memory.
static DOORBELLS: StartupWindow = unsafe { StartupWindow::new(DOORBELL_KIND, PAGE_BYTES) };

/// A window from the startup page, as a bounds-checked [`MappedWindow`] of the length its static
/// declares.
fn mapped(window: &StartupWindow) -> MappedWindow {
    // SAFETY: each `StartupWindow` here was declared on the spawner's promise that it maps the
    // window for the life of the process, which is what `MappedWindow::new` asks.
    unsafe { MappedWindow::new(window.virtual_address(), window.length_bytes()) }
}

/// The bring-up step words this server reports on its readiness endpoint, in the `0xDEAD_..`
/// shape `moho_abi::entropy::bring_up_failure` established, so a boot transcript reads the same way
/// across services. A report of [`caretaker_start_conventions::READY`] means a command went to
/// the controller and came back.
const STEP_NO_QUEUE_PAIR: u64 = 0xDEAD_0001;
const STEP_FIRST_READ: u64 = 0xDEAD_0002;

/// The server's whole mutable state: the ring cursors, a command id and a flush count.
struct Plane {
    handoff: Handoff,
    /// The run's **physical** base, which PRP fields name.
    physical: u64,
    /// The data-plane run, [`RUN`].
    data: MappedWindow,
    /// The doorbell page, [`DOORBELLS`].
    bells: MappedWindow,
    /// The cursors into the pair, or none after a renewal that failed.
    pair: QueuePairCursors,
    cid: CommandId,
    /// How many device flushes have completed, answered back on every successful `block::Operation::FLUSH`.
    /// A strictly increasing count is what makes that verb's success falsifiable; see the
    /// contract's own argument at `moho_abi::block::Operation::FLUSH`.
    flushes: i64,
    /// The Moho data partition's window once found, kept so a later request does not look again.
    data_partition: Option<Window>,
}

impl Plane {
    /// **Ask the admin process for a fresh I/O pair** and start both cursors over: the pair it
    /// creates is empty, in zeroed rings. Every command this process had in the old pair is
    /// complete or aborted by then, which the admin process's deletion of it guarantees. `false`
    /// when the admin process could not create one, and the old cursors are dropped: it may have
    /// zeroed the rings they point into ([`QueuePairCursors`]).
    fn renew_queue_pair(&mut self) -> bool {
        let Some(handoff) = self.pair.renew(request_queue_pair()) else {
            return false;
        };
        self.handoff = handoff;
        true
    }

    fn next_cid(&mut self) -> CommandId {
        self.cid = next_command_id(self.cid);
        self.cid
    }

    /// **The window of the Moho data partition**, looked up the first time a client asks and kept
    /// once found. A refusal is never kept, so the next request looks again: a table that is being
    /// rewritten when the driver restarts is found once it is whole.
    fn data_partition(&mut self) -> Option<Window> {
        if let Some(window) = self.data_partition {
            return Some(window);
        }
        let block_bytes = self.handoff.logical_block_size_bytes()? as usize;
        let table = table();
        for b in 0..TABLE_BLOCKS as u64 {
            self.transfer(b, PRIVATE_PAGE, false).ok()?;
            let start = b as usize * block::BLOCK_BYTES;
            self.data.copy_to_slice(
                PRIVATE_PAGE * PAGE_BYTES,
                &mut table[start..start + block::BLOCK_BYTES],
            );
        }
        let window = find_data_partition(table, block_bytes, self.handoff.size_bytes).ok()?;
        self.data_partition = Some(window);
        Some(window)
    }

    /// **Submit one command on the I/O queue and poll its completion.** The copy into the
    /// submission ring, the publish barrier, the tail doorbell, the phase-gated poll, the head
    /// doorbell. Every one of those is a volatile access through a window this process mapped;
    /// every index and offset in it came out of `crates/non_volatile_memory_express`.
    ///
    /// `Err(status)` carries the controller's status field, [`SUBMISSION_RING_FULL`] when there is
    /// no pair and none could be had, or [`u16::MAX`] for a completion that never arrived or broke
    /// the protocol, which this server cannot distinguish from a fatal controller error because `CSTS`
    /// is not in its address space.
    fn transact(&mut self, cmd: Command) -> Result<(), u16> {
        // The command identifier is dword 0's upper half (NVMe 1.4 figure 105).
        let expect_cid = CommandId::new((cmd.as_dwords()[0] >> 16) as u16);

        // One command in flight frees its slot when it completes, and every other ending renews the
        // pair, so no free slot means a renewal failed and there is no pair. Ask again here, since
        // no later failure would; while the admin process still cannot create one, the request is
        // refused, answered EIO like any other refusal.
        let slot = match self.pair.push() {
            Some(slot) => slot,
            None => match self.renew_queue_pair().then(|| self.pair.push()).flatten() {
                Some(slot) => slot,
                None => return Err(SUBMISSION_RING_FULL),
            },
        };
        // A claimed slot means there are rings; refused rather than trapped if not.
        let Some((submission, completion)) = self.pair.rings() else {
            return Err(SUBMISSION_RING_FULL);
        };
        self.data
            .write_volatile(IO_SQ_OFF + slot as u64 * 64, *cmd.as_dwords());
        // Publish the command before the doorbell: the controller is another observer.
        barrier();
        self.bells.write_volatile::<u32>(
            self.handoff
                .doorbell(IO_QID.get(), Doorbell::SubmissionTail)
                - PAGE_BYTES,
            submission.tail() as u32,
        );

        // Poll the completion ring at the head slot until the phase tag says the entry is this
        // lap's. That is the whole completion mechanism: no shared index, no memory the controller
        // and this process both write.
        let cqe = IO_CQ_OFF + completion.head() as u64 * 16;
        let mut done: Option<Completion> = None;
        for _ in 0..SPIN_BOUND {
            // The barrier inside orders the phase read before the rest of the entry and the
            // payload reads that follow it (the block's bytes).
            done = take_completion(
                completion,
                |i| self.data.read_volatile::<u32>(cqe + 4 * i as u64),
                barrier,
            );
            if done.is_some() {
                break;
            }
            core::hint::spin_loop();
        }
        // A command that never completed leaves the pair in a state this process cannot see, so
        // the next command gets a fresh pair, and this one is EIO.
        let Some(c) = done else {
            self.renew_queue_pair();
            return Err(u16::MAX);
        };

        let new_head = completion.pop();
        self.bells.write_volatile::<u32>(
            self.handoff
                .doorbell(IO_QID.get(), Doorbell::CompletionHead)
                - PAGE_BYTES,
            new_head as u32,
        );
        // The one-at-a-time discipline makes a completion that is not this command's a protocol
        // violation. It leaves the pair in a state this process cannot trust, so the next command
        // gets a fresh pair, and this one is EIO, as for a command that never completed.
        match newest_command_status(submission, &c, expect_cid, IO_QID.get()) {
            Some(0) => Ok(()),
            Some(status) => Err(status),
            None => {
                self.renew_queue_pair();
                Err(u16::MAX)
            }
        }
    }

    /// One whole-filesystem-block transfer into or out of page `page` of the run.
    fn transfer(&mut self, block: u64, page: u64, write: bool) -> Result<(), u16> {
        let data_phys = self.physical + page * PAGE_BYTES;
        let cid = self.next_cid();
        // A refusal from either call means the namespace the handoff describes does not divide
        // into whole transfers, the block is outside it, or the transfer's pages would not close;
        // `Handoff::unpack` and bring-up rule out the first, so it is the caller's request that is
        // wrong, and the crate refused to build a command rather than let the controller answer
        // for it. Each answers `EIO`.
        let direction = if write {
            Direction::Write
        } else {
            Direction::Read
        };
        let namespace = Namespace::new(
            self.handoff.size_bytes,
            PAGE_BYTES,
            self.handoff.blocks_per_transfer,
            MEMORY_PAGE_SIZE,
        )
        .map_err(|_| u16::MAX)?;
        let cmd = namespace
            .transfer_command(
                cid,
                NSID,
                block,
                VirtualDeviceAddress::new(data_phys),
                direction,
            )
            .map_err(|_| u16::MAX)?;
        self.transact(cmd)
    }
}

/// One [`QUEUE_PAIR`] call: the reply's two words, which [`Handoff::unpack`] reads as the new
/// pair's handoff, or refuses when the admin process could not create one.
fn request_queue_pair() -> [u64; 2] {
    let (w0, w1) = call(data_plane_slots::CONTROL, QUEUE_PAIR, 0);
    [w0, w1]
}

/// **The data plane**: ask for a queue pair, prove one read, report, serve. `physical` is its
/// run's physical base, the spawn's second argument. Never returns.
pub(crate) fn run(physical: u64) -> ! {
    // The run, the doorbell page and the pair the admin process creates are the whole of what
    // this process is given; no pair is reported rather than acted on.
    let Some(handoff) = Handoff::unpack(request_queue_pair()) else {
        send(READY, STEP_NO_QUEUE_PAIR, 0, 0);
        exit();
    };
    let mut plane = Plane {
        handoff,
        physical,
        data: mapped(&RUN),
        bells: mapped(&DOORBELLS),
        pair: QueuePairCursors::new(&handoff),
        cid: CommandId::new(0),
        flushes: 0,
        data_partition: None,
    };

    // **Test-only: the DMA-escape attacker role**, compiled only with `confinement_attackers`,
    // which only `cargo xtask test` turns on. `start_dma_escape` in
    // `kernel/src/user/non_volatile_memory_express_service.rs` writes `[ESCAPE_MAGIC, victim_phys]`
    // into the transfer buffer's first two `u64`s before either process runs; a real boot's is
    // zeroed. The readiness read uses the private page, so it leaves transfer page 0 alone. See
    // nifeos/record:notes/non-volatile-memory-express/the-direct-memory-access-escape-test.md.
    #[cfg(feature = "confinement_attackers")]
    if plane.data.read_volatile::<u64>(TRANSFER_OFF)
        == driver_process_contract::non_volatile_memory_express::ESCAPE_MAGIC
    {
        let victim = plane.data.read_volatile::<u64>(TRANSFER_OFF + 8);
        run_dma_escape(&mut plane, victim);
    }

    // **Read one block before reporting ready** (`entropy.rs`'s discipline): "up" means a client
    // that asks is answered. It is also the only end-to-end check here, since `CSTS` is unmapped.
    let first = plane.transfer(0, PRIVATE_PAGE, false);
    let report = if first.is_ok() {
        caretaker_start_conventions::READY
    } else {
        STEP_FIRST_READ
    };
    // Word 1 is the namespace size this process was handed, so a boot transcript can see the
    // geometry reached ring 3 intact; word 2 is the status of that first read, which is the one
    // number that says whether the controller answered and what it said if it refused.
    send(
        READY,
        report,
        handoff.size_bytes,
        first.err().unwrap_or(0) as u64,
    );

    serve(plane)
}

/// The serve loop: one endpoint, one wait point, forever. `moho_abi::block`, the same
/// four verbs the virtio block server answers, so the FS server and the disk tools cannot tell
/// which kind of disk is underneath.
///
/// **A request stages in the window its badge names** (milestone 834 (ioping on nife and Linux)). Each client maps only its
/// own window (`kernel/src/user/non_volatile_memory_express_service.rs`), and this server answers
/// one request at a time, so two clients staging at once touch different pages. A badge no client
/// was given is refused before anything is staged.
fn serve(mut plane: Plane) -> ! {
    loop {
        let req = receive_request(REQ);
        let (w0, block) = (req.w0, req.w1);
        let Some(reply_to) = req.delivered.into_reply() else {
            // A plain SEND or a SEND_CAPABILITY on a CALL-only contract: nothing to answer, and a
            // delegation is deleted rather than answered into (milestone 706 (a `CALL` server can
            // tell a Reply from a delegation)).
            continue;
        };
        // **Refuse** a count past the shared region, as the virtio block server does at the same
        // line: a request is never trusted to stay inside the region it shares just because the
        // packing allows a larger number to be spelled, and a clamped transfer would move fewer
        // blocks than asked without saying so.
        let Some(count) = block::request_block_count(w0) else {
            reply(reply_to, Code::InvalidInput.word() as u64, 0);
            continue;
        };
        let Some(window) = client_window(req.badge) else {
            reply(reply_to, Code::InvalidInput.word() as u64, 0);
            continue;
        };
        let op = block::operation(w0);
        if (op == block::Operation::WRITE || op == block::Operation::FLUSH) && !can_write(req.badge)
        {
            reply(reply_to, Code::ReadOnlyFilesystem.word() as u64, 0);
            continue;
        }
        let limit = if req.badge == DATA_PARTITION_BADGE {
            let Some(limit) = plane.data_partition() else {
                reply(reply_to, Code::BadState.word() as u64, 0);
                continue;
            };
            Some(limit)
        } else {
            None
        };
        let r0: i64 = match op {
            block::Operation::READ => match placed(limit, block, count) {
                Some(at) => transfer_range(&mut plane, at, window, count, false),
                None => Code::InvalidInput.word(),
            },
            block::Operation::WRITE => match placed(limit, block, count) {
                Some(at) => transfer_range(&mut plane, at, window, count, true),
                None => Code::InvalidInput.word(),
            },
            block::Operation::GET_SIZE_BYTES => {
                limit.map_or(plane.handoff.size_bytes, |w| w.size_bytes()) as i64
            }
            // The namespace's formatted LBA size, from IDENTIFY through the handoff.
            block::Operation::GET_LOGICAL_BLOCK_BYTES => plane
                .handoff
                .logical_block_size_bytes()
                .map_or(Code::InvalidInput.word(), i64::from), // cannot say
            block::Operation::FLUSH => {
                let cid = plane.next_cid();
                match plane.transact(Command::flush(cid, NSID)) {
                    // Never EOPNOTSUPP, unlike the virtio server: NVMe 1.4 section 6.8 makes Flush
                    // mandatory. The rising count is the contract's: two syncs returning one
                    // number would mean the second never reached the device.
                    Ok(()) => {
                        plane.flushes += 1;
                        plane.flushes
                    }
                    Err(status) => refusal_word(status),
                }
            }
            _ => Code::UnknownOperation.word(), // an opcode this server has no verb for
        };
        reply(reply_to, r0 as u64, 0);
    }
}

/// **Aim DMA outside this server's region, both directions, and report what the controller did**
/// (milestone 261 (the NVMe driver leaves the kernel)'s Outstanding item; milestone 202 (every
/// confinement test is a ritual until somebody breaks the confinement)). It goes around
/// [`Namespace::transfer_command`]'s refusal and hands [`Command::read`]/[`Command::write`] a PRP of
/// its own, `victim`, a physical address outside this process's DMA window: a `READ` would
/// overwrite a frame this server was never granted, a `WRITE` would leak `victim` onto the disk.
/// With the IOMMU confining the controller to its own region both fault, and the kernel test reads
/// `victim`'s untouched canary and the IOMMU's fault record. **This process holds no name for
/// `victim`**: a raw number out of shared memory, the authority an escaping driver would fabricate.
#[cfg(feature = "confinement_attackers")]
fn run_dma_escape(plane: &mut Plane, victim: u64) -> ! {
    let blocks = plane.handoff.blocks_per_transfer;
    let pages = non_volatile_memory_express::PhysicalRegionPagePair {
        first_entry: VirtualDeviceAddress::new(victim),
        second_entry: VirtualDeviceAddress::new(0),
    };
    // disk -> victim: the controller would overwrite a frame outside the region.
    let rd = {
        let cid = plane.next_cid();
        plane.transact(Command::read(cid, NSID, 0, blocks, pages))
    };
    // victim -> disk: the controller would read a frame outside the region.
    let wr = {
        let cid = plane.next_cid();
        plane.transact(Command::write(cid, NSID, 0, blocks, pages))
    };
    // Word 1 the read-escape status, word 2 the write-escape status: each an Err from a confined
    // controller (its status, `SUBMISSION_RING_FULL` for no pair, or u16::MAX for no
    // completion), and for the transcript only. The kernel test's proof is the IOMMU fault and the
    // untouched canary.
    let code = |r: Result<(), u16>| r.err().unwrap_or(0) as u64;
    send(READY, code(rd), code(wr), 0);
    exit();
}

/// Where `count` blocks from `block` start on the device under `limit`, or `block` itself with no
/// limit. `None` when the request is outside the limit.
fn placed(limit: Option<Window>, block: u64, count: usize) -> Option<u64> {
    match limit {
        Some(window) => window.translate_to_block(block, count as u64),
        None => Some(block),
    }
}

/// `count` contiguous blocks, one command each. See this module's `BUGS` for why it is not one
/// command: `non_volatile_memory_express::physical_region_page_pair` refuses a transfer needing a PRP list, and a multi-page one does.
fn transfer_range(plane: &mut Plane, block: u64, window: usize, count: usize, write: bool) -> i64 {
    for i in 0..count {
        let page = FIRST_TRANSFER_PAGE + (window * TRANSFER_BLOCKS + i) as u64;
        if let Err(status) = plane.transfer(block.saturating_add(i as u64), page, write) {
            return refusal_word(status);
        }
    }
    0
}
