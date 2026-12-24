//! **The NVMe admin process**: the `non_volatile_memory_express` image's admin role, §86 (whether
//! an NVMe driver can leave the kernel) as ruled. It owns the controller: reset, the admin rings,
//! enable, IDENTIFY, and the one I/O queue pair, built inside the DMA run the kernel confined the
//! controller to before this process existed. It reports once, then answers the data plane's
//! [`QUEUE_PAIR`] (delete the pair, zero its rings, create it again), told by its badge, and any
//! caller's [`RETIRE`]. All the arithmetic is `crates/non_volatile_memory_express`'s. A `#[path]`
//! module of the one program, as `net_stack`'s transports are. See
//! nifeos/record:notes/non-volatile-memory-express.md.

//! # Capability contract
//!
//! Held, the complete list: `administration_slots::REPORT` and `CONTROL`, two endpoints; BAR0's
//! register and doorbell pages, [`REGISTERS`]; and the run's admin pages with the two I/O ring
//! pages after them, [`ADMIN_QUEUES`], both mapped by the spawner and named by no capability.
//! Denied: the pages of BAR0 past the doorbell page, the transfer windows, an `Interrupt`, and
//! everything else. [`QUEUE_PAIR`] is answered only for [`DATA_PLANE_BADGE`]. A holder of an
//! unbadged `CONTROL` with `WRITE` and `GRANT` can mint that badge, so a spawner that has one is
//! trusted with it. Whoever holds `CONTROL` can ask for [`RETIRE`], the data plane included; a data
//! plane that retires the controller has denied its clients nothing it could not deny them by not
//! answering.

//! # BUGS
//!
//! - It polls: no interrupt vector, and nothing would confine one aimed from userspace (§86).
//! - Without an IOMMU nothing bounds the queues it creates; nife trusts it there (§86).
//! - A refused bring-up exits without resetting the controller.
//! - An admin completion that arrives after its command timed out puts every later completion one
//!   command behind, so each is refused as a timeout. `QUEUE_PAIR` is refused from that first late
//!   completion on, not only once the admin ring fills, and only a controller reset, which nothing
//!   performs, recovers. The controller still executes each refused command while
//!   `has_submission_queue` and `has_completion_queue` stay as they were, so a refused renewal can
//!   delete the I/O pair under the data plane.
//!
//! Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace, for the
//! module and its file. `non_volatile_memory_express_admin` as a program name is 33 bytes, past the
//! archive's 32-byte `MAXIMUM_NAME_BYTES`, which is one reason the admin process is a role of the
//! existing program.

use driver_process_contract::non_volatile_memory_express::{
    ADMINISTRATION_COMPLETION_QUEUE_PAGE, ADMINISTRATION_PAGES, ADMINISTRATION_QUEUE_KIND,
    ADMINISTRATION_SUBMISSION_QUEUE_PAGE, ADMINISTRATION_WINDOW_PAGES, AdministrationReport,
    BringUpError, DATA_PLANE_BADGE, Handoff, IDENTIFY_PAGE, IO_COMPLETION_QUEUE_PAGE,
    IO_SUBMISSION_QUEUE_PAGE, MAXIMUM_DOORBELL_STRIDE, QUEUE_PAIR, REGISTER_KIND, REGISTER_PAGES,
    RETIRE, administration_slots, newest_command_status, next_command_id, take_completion,
};
use memory_address_kinds::VirtualDeviceAddress;
use non_volatile_memory_express::{
    Capabilities, Command, CommandId, Completion, CompletionQueue, Doorbell, IdentifyError,
    Namespace, SubmissionQueue, registers,
};
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::{exit, receive_request, reply, send};

use crate::{IO_QID, MEMORY_PAGE_SIZE, NSID, SPIN_BOUND, barrier};

/// One filesystem block, the unit IDENTIFY's geometry is checked against.
const BLOCK_SIZE: u64 = moho_abi::block::BLOCK_BYTES as u64;

/// A window from the startup page, as a bounds-checked [`MappedWindow`] of the length its static
/// declares.
fn mapped(window: &StartupWindow) -> MappedWindow {
    // SAFETY: each `StartupWindow` here was declared on the spawner's promise that it maps the
    // window for the life of the process, which is what `MappedWindow::new` asks.
    unsafe { MappedWindow::new(window.virtual_address(), window.length_bytes()) }
}

/// Entries per ring: one page holds 64 (submission) or 256 (completion), but the data plane
/// completes each command before submitting the next, so depth buys nothing and a small ring keeps
/// the wrap (where the phase discipline earns its keep) inside every test run. The contract crate
/// owns the number, so the ordering bench reads the same one.
const ENTRIES: u16 = driver_process_contract::non_volatile_memory_express::IO_QUEUE_ENTRIES;

/// BAR0's register page and doorbell page, device-typed.
// SAFETY: the spawner (`kernel/src/user/non_volatile_memory_express_service.rs`'s `start_admin`)
// lists this window on the startup page and maps all of it device-typed before `_start` runs.
static REGISTERS: StartupWindow =
    unsafe { StartupWindow::new(REGISTER_KIND, REGISTER_PAGES * PAGE_BYTES) };

/// The admin submission ring, the admin completion ring and the IDENTIFY page, then the data
/// plane's two I/O rings, which this process only zeroes.
// SAFETY: as [`REGISTERS`], mapped read/write normal memory.
static ADMIN_QUEUES: StartupWindow = unsafe {
    StartupWindow::new(
        ADMINISTRATION_QUEUE_KIND,
        ADMINISTRATION_WINDOW_PAGES * PAGE_BYTES,
    )
};

/// How many bytes of the IDENTIFY namespace structure the parse reads: through the LBA format
/// table, which ends at byte 384.
const IDENTIFY_BYTES: usize = 384;

/// The admin plane's state: the run's physical base, the controller's `CAP`, the two admin ring
/// cursors, a command id and which half of the I/O pair exists.
struct Controller {
    /// The DMA run's **physical** base, which queue creation and IDENTIFY name.
    dma: u64,
    /// `CAP` as bring-up read it, whose doorbell stride places every doorbell this process rings.
    capabilities: Capabilities,
    admin_sq: SubmissionQueue,
    admin_cq: CompletionQueue,
    /// Echoed back in completions and checked there; monotonic and wrapping, so a stale
    /// completion cannot impersonate a fresh one within 65535 commands.
    cid: CommandId,
    /// Which half of the I/O pair the controller holds, so [`Controller::renew_queue_pair`]
    /// deletes only what exists, even after a renewal that failed halfway.
    has_submission_queue: bool,
    has_completion_queue: bool,
}

/// Zero `pages` pages of [`ADMIN_QUEUES`] from page `first`.
fn zero_pages(first: u64, pages: u64) {
    let window = mapped(&ADMIN_QUEUES);
    for offset in (first * PAGE_BYTES..(first + pages) * PAGE_BYTES).step_by(8) {
        window.write_volatile::<u64>(offset, 0);
    }
}

impl Controller {
    fn reg32(&self, off: u64) -> u32 {
        mapped(&REGISTERS).read_volatile::<u32>(off)
    }

    fn wr32(&self, off: u64, v: u32) {
        mapped(&REGISTERS).write_volatile::<u32>(off, v);
    }

    /// The spec allows 64-bit registers to be accessed as aligned 32-bit halves (NVMe 1.4 §3.1),
    /// which keeps the accessor surface one width on every ISA.
    fn reg64(&self, off: u64) -> u64 {
        self.reg32(off) as u64 | (self.reg32(off + 4) as u64) << 32
    }

    fn wr64(&self, off: u64, v: u64) {
        self.wr32(off, v as u32);
        self.wr32(off + 4, (v >> 32) as u32);
    }

    fn next_cid(&mut self) -> CommandId {
        self.cid = next_command_id(self.cid);
        self.cid
    }

    /// Wait for `CSTS.RDY` to become `want`, bounded. `CFS` short-circuits: a controller that has
    /// declared a fatal error will never become ready and the caller should hear which happened.
    fn wait_ready(&self, want: bool) -> Result<(), BringUpError> {
        for _ in 0..SPIN_BOUND {
            let csts = self.reg32(registers::CONTROLLER_STATUS_REGISTER);
            if csts & non_volatile_memory_express::CONTROLLER_STATUS_FATAL != 0 {
                return Err(BringUpError::ControllerFatal);
            }
            if (csts & non_volatile_memory_express::CONTROLLER_STATUS_READY != 0) == want {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(BringUpError::ControllerTimeout)
    }

    /// Submit one **admin** command and poll its completion: the copy into the ring, the publish
    /// barrier, the tail doorbell, the phase-gated poll, the head doorbell. The data plane rides
    /// the identical discipline on the I/O queue.
    fn transact(&mut self, cmd: Command) -> Result<(), BringUpError> {
        // The command identifier is dword 0's upper half (NVMe 1.4 figure 105).
        let expect_cid = CommandId::new((cmd.as_dwords()[0] >> 16) as u16);
        let queues = mapped(&ADMIN_QUEUES);
        // One command in flight frees its slot when it completes, so a full ring means the
        // commands in it never completed or never matched: refused as the completion timeout it
        // is, never a trap. Only a controller reset frees the admin ring after that (BUGS).
        let Some(slot) = self.admin_sq.push() else {
            return Err(BringUpError::CompletionTimeout);
        };
        queues.write_volatile(
            ADMINISTRATION_SUBMISSION_QUEUE_PAGE * PAGE_BYTES + slot as u64 * 64,
            *cmd.as_dwords(),
        );
        // The entry before the doorbell that announces it; the same barrier orders the poll
        // reads below.
        barrier();
        self.wr32(
            self.capabilities.doorbell(0, Doorbell::SubmissionTail),
            self.admin_sq.tail() as u32,
        );

        let cqe =
            ADMINISTRATION_COMPLETION_QUEUE_PAGE * PAGE_BYTES + self.admin_cq.head() as u64 * 16;
        let mut done: Option<Completion> = None;
        for _ in 0..SPIN_BOUND {
            // The barrier inside orders the phase read before the rest of the entry and the
            // payload reads that follow it (the identify parse).
            done = take_completion(
                &self.admin_cq,
                |i| queues.read_volatile::<u32>(cqe + 4 * i as u64),
                barrier,
            );
            if done.is_some() {
                break;
            }
            if self.reg32(registers::CONTROLLER_STATUS_REGISTER)
                & non_volatile_memory_express::CONTROLLER_STATUS_FATAL
                != 0
            {
                return Err(BringUpError::ControllerFatal);
            }
            core::hint::spin_loop();
        }
        let c = done.ok_or(BringUpError::CompletionTimeout)?;

        let new_head = self.admin_cq.pop();
        self.wr32(
            self.capabilities.doorbell(0, Doorbell::CompletionHead),
            new_head as u32,
        );
        // A completion that is not this command's is a protocol violation: refuse the controller
        // rather than misattribute a completion. The admin queue is queue 0.
        match newest_command_status(&mut self.admin_sq, &c, expect_cid, 0) {
            Some(0) => Ok(()),
            Some(status) => Err(BringUpError::Command(status)),
            None => Err(BringUpError::CompletionTimeout),
        }
    }

    /// **Bring the controller from reset to ready**: check `CAP`, reset, the admin queues, enable,
    /// identify the namespace. Returns the namespace it identified, served in filesystem blocks.
    /// The I/O pair waits for the data plane's first [`QUEUE_PAIR`].
    fn bring_up(&mut self) -> Result<Namespace, BringUpError> {
        let capabilities =
            Capabilities::new(self.reg64(registers::CONTROLLER_CAPABILITIES_REGISTER));
        // The doorbell stride is also checked in `Handoff::unpack`; here it fails at bring-up,
        // naming the controller, not in a process that cannot reach its doorbells.
        if capabilities.maximum_queue_entries() < ENTRIES as u32
            || capabilities.minimum_page_size_bytes() > PAGE_BYTES
            || capabilities.doorbell_stride_exponent() > MAXIMUM_DOORBELL_STRIDE
        {
            return Err(BringUpError::UnsupportedController);
        }
        self.capabilities = capabilities;

        // A controller that was already enabled (a warm reboot, or a previous test) must be taken
        // down before the admin queue registers may change; RDY follows EN in both directions.
        if self.reg32(registers::CONTROLLER_STATUS_REGISTER)
            & non_volatile_memory_express::CONTROLLER_STATUS_READY
            != 0
        {
            self.wr32(registers::CONTROLLER_CONFIGURATION_REGISTER, 0);
            self.wait_ready(false)?;
        }

        // The admin queue pair, by register: attributes (both depths, 0-based), then the two
        // page-aligned ring bases. The rings are zeroed here, with the controller disabled, which
        // is what makes the phase discipline sound: the controller's first lap writes phase 1
        // into memory that reads 0. A restarted admin process finds last life's entries in them.
        zero_pages(ADMINISTRATION_SUBMISSION_QUEUE_PAGE, 1);
        zero_pages(ADMINISTRATION_COMPLETION_QUEUE_PAGE, 1);
        self.wr32(
            registers::ADMIN_QUEUE_ATTRIBUTES_REGISTER,
            (ENTRIES as u32 - 1) << 16 | (ENTRIES as u32 - 1),
        );
        self.wr64(
            registers::ADMIN_SUBMISSION_QUEUE_BASE_PHYSICAL_ADDRESS_REGISTER,
            self.dma + ADMINISTRATION_SUBMISSION_QUEUE_PAGE * PAGE_BYTES,
        );
        self.wr64(
            registers::ADMIN_COMPLETION_QUEUE_BASE_PHYSICAL_ADDRESS_REGISTER,
            self.dma + ADMINISTRATION_COMPLETION_QUEUE_PAGE * PAGE_BYTES,
        );
        // `MEMORY_PAGE_SIZE` was checked against the controller's minimum above, and its type holds
        // only sizes the configuration can name, so enabling has no refusal of its own.
        self.wr32(
            registers::CONTROLLER_CONFIGURATION_REGISTER,
            non_volatile_memory_express::enabled_controller_configuration(MEMORY_PAGE_SIZE),
        );
        self.wait_ready(true)?;

        // IDENTIFY the namespace: its block count and LBA format are the two facts the block
        // arithmetic stands on, and refusing an exotic format here beats corrupting it later.
        let cid = self.next_cid();
        self.transact(Command::identify(
            cid,
            non_volatile_memory_express::CONTROLLER_OR_NAMESPACE_STRUCTURE_NAMESPACE,
            NSID,
            VirtualDeviceAddress::new(self.dma + IDENTIFY_PAGE * PAGE_BYTES),
        ))?;
        let mut data = [0u8; IDENTIFY_BYTES];
        mapped(&ADMIN_QUEUES).copy_to_slice(IDENTIFY_PAGE * PAGE_BYTES, &mut data);
        // Every refusal is the namespace's, and names the logical block size it refused: the
        // selected format's size shift when the structure reaches one, else 0.
        let refused = |logical_block_size_shift: u8| BringUpError::UnsupportedNamespace {
            logical_block_size_shift,
            blocks: u64::from_le_bytes(data[0..8].try_into().unwrap_or([0; 8])),
        };
        let identified =
            non_volatile_memory_express::parse_identify_namespace(&data).map_err(|why| {
                refused(match why {
                    IdentifyError::UnsupportedLogicalBlockSize {
                        logical_block_size_shift,
                        ..
                    }
                    | IdentifyError::MetadataNotSupported {
                        logical_block_size_shift,
                        ..
                    } => logical_block_size_shift,
                    // A structure too short to select a format, a format index past the list,
                    // and any refusal a later release of the crate adds.
                    _ => 0,
                })
            })?;
        // The parse admits only the shifts 9 to 12, so the narrowing keeps every bit.
        let shift = identified.logical_block_size_shift as u8;
        if identified.size_in_logical_blocks == 0 {
            return Err(refused(shift));
        }
        // A filesystem block that is no whole number of logical blocks, or a capacity in bytes
        // past a `u64`, is a namespace this driver cannot serve either.
        Namespace::from_identify(&identified, BLOCK_SIZE, MEMORY_PAGE_SIZE)
            .map_err(|_| refused(shift))
    }

    /// **Give the data plane a fresh I/O pair**: delete the one that exists, zero both rings,
    /// create them again. Deleting the submission queue first is what makes the rest safe: its
    /// completion means every command in it has completed or been aborted and the controller
    /// will post nothing more for them (NVMe 1.4 section 5.6), and only then may the
    /// completion queue go (section 5.5). The rings are this process's to zero after that.
    fn renew_queue_pair(&mut self) -> Result<(), BringUpError> {
        if self.has_submission_queue {
            let cid = self.next_cid();
            self.transact(Command::delete_io_submission_queue(cid, IO_QID))?;
            self.has_submission_queue = false;
        }
        if self.has_completion_queue {
            let cid = self.next_cid();
            self.transact(Command::delete_io_completion_queue(cid, IO_QID))?;
            self.has_completion_queue = false;
        }
        zero_pages(ADMINISTRATION_PAGES + IO_SUBMISSION_QUEUE_PAGE, 1);
        zero_pages(ADMINISTRATION_PAGES + IO_COMPLETION_QUEUE_PAGE, 1);
        // The zeroes reach memory before the controller is told the rings exist.
        barrier();

        // Completion queue first: the submission queue names it, so the other order is an Invalid
        // Queue Identifier. Both rings sit in the data plane's pages.
        let data_plane = self.dma + ADMINISTRATION_PAGES * PAGE_BYTES;
        let cid = self.next_cid();
        self.transact(Command::create_io_completion_queue(
            cid,
            IO_QID,
            ENTRIES,
            VirtualDeviceAddress::new(data_plane + IO_COMPLETION_QUEUE_PAGE * PAGE_BYTES),
        ))?;
        self.has_completion_queue = true;
        let cid = self.next_cid();
        self.transact(Command::create_io_submission_queue(
            cid,
            IO_QID,
            ENTRIES,
            IO_QID,
            VirtualDeviceAddress::new(data_plane + IO_SUBMISSION_QUEUE_PAGE * PAGE_BYTES),
        ))?;
        self.has_submission_queue = true;
        Ok(())
    }

    /// Take the controller down: `CC.EN` cleared, `CSTS.RDY` followed.
    fn retire(&self) -> Result<(), BringUpError> {
        self.wr32(registers::CONTROLLER_CONFIGURATION_REGISTER, 0);
        self.wait_ready(false)
    }
}

/// **The admin role**, `dma` the run's physical base the spawn passed. Never returns.
pub(crate) fn run(dma: u64) -> ! {
    let mut controller = Controller {
        dma,
        // Read from the register before any doorbell rings.
        capabilities: Capabilities::new(0),
        admin_sq: SubmissionQueue::new(ENTRIES),
        admin_cq: CompletionQueue::new(ENTRIES),
        cid: CommandId::new(0),
        has_submission_queue: false,
        has_completion_queue: false,
    };
    let namespace = match controller.bring_up() {
        Ok(namespace) => namespace,
        Err(why) => {
            let [w0, w1, w2] = AdministrationReport::Refused(why).pack();
            send(administration_slots::REPORT, w0, w1, w2);
            exit();
        }
    };
    let blocks_per_transfer = namespace.blocks_per_transfer();
    let report = AdministrationReport::Ready {
        size_bytes: namespace.capacity_bytes(),
        blocks_per_transfer,
    };
    let [w0, w1, w2] = report.pack();
    send(administration_slots::REPORT, w0, w1, w2);
    let handoff = Handoff {
        dstrd: controller.capabilities.doorbell_stride_exponent(),
        blocks_per_transfer,
        entries: ENTRIES,
        size_bytes: namespace.capacity_bytes(),
    };

    // Hold the controller, renewing the I/O pair whenever the data plane asks, until asked to
    // give it up.
    loop {
        let request = receive_request(administration_slots::CONTROL);
        let Some(to) = request.delivered.into_reply() else {
            continue;
        };
        if request.w0 == QUEUE_PAIR {
            if request.badge != DATA_PLANE_BADGE {
                reply(to, 0, 0);
                continue;
            }
            match controller.renew_queue_pair() {
                Ok(()) => {
                    let [w0, w1] = handoff.pack();
                    reply(to, w0, w1);
                }
                Err(why) => {
                    reply(to, 0, AdministrationReport::Refused(why).pack()[1]);
                }
            }
            continue;
        }
        if request.w0 != RETIRE {
            reply(to, 1, 0);
            continue;
        }
        let retired = controller.retire().is_ok();
        reply(to, u64::from(!retired), 0);
        if retired {
            exit();
        }
    }
}
