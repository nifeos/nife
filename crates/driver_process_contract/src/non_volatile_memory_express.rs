//! **What the kernel, the NVMe admin process and the NVMe data plane agree on**: the DMA run's
//! layout, each process's capability slots and windows, the admin process's report to the kernel,
//! the queue pair the data plane asks the admin process for, the transfer windows the data plane
//! keeps, one per client, and the largest doorbell stride its one page of BAR0 can serve. The NVMe protocol itself is `non_volatile_memory_express`'s; this module holds only
//! nife's process plan around it. See `nifeos/record:notes/non-volatile-memory-express.md`.
//!
//! Name: provisional, minted 2026-10-26 (UTC) by lane driver-contracts-folded, after the crate it
//! serves, as this crate's other modules are named.

use ::non_volatile_memory_express::registers::FIRST_DOORBELL_REGISTER;
use ::non_volatile_memory_express::{
    Capabilities, CommandId, Completion, CompletionQueue, Doorbell, ImpossibleHeadError,
    SubmissionQueue,
};
use moho_abi::service_error::Code;
use startup_page_contract::WindowKind;

// ---------------------------------------------------------------------------------------------
// The split between an admin plane and a data plane (§86 (whether an NVMe driver can leave the
// kernel)).
//
// The kernel finds the controller, confines its requester id to one DMA run, and knows nothing
// else about NVMe. The admin process holds BAR0's register and doorbell pages and the run's admin
// pages: it resets the controller, builds the admin rings, IDENTIFYs the namespace and creates the
// one I/O queue pair, which it deletes and creates again each time the data plane asks
// ([`QUEUE_PAIR`]). The data plane's spawner maps it the doorbell page and the run's data-plane
// pages. The data plane builds commands, rings doorbells and watches phase tags. Below, every fact
// the three exchange is packed, unpacked and bounds-checked where the prover reaches it.
// ---------------------------------------------------------------------------------------------

/// **The role word an NVMe process finds in `arg0`**: the one program image serves as the admin
/// process or as the data plane, and the capabilities each spawn grants are what separate them.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const ADMINISTRATION_ROLE: u64 = 0x4E56_4D45_4144_4D31;
/// The data plane's role word, [`ADMINISTRATION_ROLE`]'s twin.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const DATA_PLANE_ROLE: u64 = 0x4E56_4D45_4441_5431;

/// Pages of BAR0 the admin process is mapped, from BAR0's base: the register page (`CAP`, `CC`,
/// `CSTS`, `AQA`, `ASQ`, `ACQ`) and the doorbell page at [`FIRST_DOORBELL_REGISTER`]. The pages
/// past them hold no register this driver uses, and on a controller that puts its MSI-X table
/// there, mapping them would hand a process the power to aim an interrupt.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const REGISTER_PAGES: u64 = 2;

/// The admin submission ring's page in the DMA run.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const ADMINISTRATION_SUBMISSION_QUEUE_PAGE: u64 = 0;
/// The admin completion ring's page in the DMA run.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const ADMINISTRATION_COMPLETION_QUEUE_PAGE: u64 = 1;
/// The page IDENTIFY writes the namespace structure into.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const IDENTIFY_PAGE: u64 = 2;
/// How many pages at the run's start are the admin process's alone: the two admin rings and the
/// IDENTIFY page. The data plane is never mapped them.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const ADMINISTRATION_PAGES: u64 = 3;
/// **The page of the run its own physical base is written in**, at
/// `moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`, when the
/// kernel hands the controller to the progenitor, which passes it on as the admin process's and
/// the data plane's `arg1`. The IDENTIFY page, not the first: the first is the admin submission
/// ring, and IDENTIFY overwrites this page whole before anything reads it.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-nvme-arm.
pub const PHYSICAL_BASE_PAGE: u64 = IDENTIFY_PAGE;
/// **Where in [`PHYSICAL_BASE_PAGE`] the kernel writes the boot slot**: the slot number plus one
/// when a chooser started this boot from this disk, 0 when none did. The word just below the
/// physical base's, which is the page's last (`kernel/src/user/progenitor_boot.rs` asserts the
/// two are adjacent). The progenitor reads it before the admin process reuses the page, and
/// confirms that slot once the disk's file service is up (fork 8, ruled A on 2026-11-29 UTC).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-nvme-arm.
pub const BOOT_SLOT_WORD_OFFSET: u64 = 4096 - 16;
/// Pages in one client's transfer window: one request's worth of filesystem blocks.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const TRANSFER_PAGES: u64 = moho_abi::block::TRANSFER_BLOCKS as u64;
/// Pages of the run mapped into the data plane, from [`ADMINISTRATION_PAGES`] on: the I/O submission ring, the I/O
/// completion ring, then one [`TRANSFER_PAGES`] window per client and [`PRIVATE_PAGE`].
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const DATA_PLANE_PAGES: u64 = PRIVATE_PAGE + 1;
/// The whole DMA run the kernel allocates and confines the controller to.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const DIRECT_MEMORY_ACCESS_PAGES: u64 = ADMINISTRATION_PAGES + DATA_PLANE_PAGES;
/// The I/O submission ring's page, counted from the start of the data plane's pages.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const IO_SUBMISSION_QUEUE_PAGE: u64 = 0;
/// The I/O completion ring's page, counted from the start of the data plane's pages.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const IO_COMPLETION_QUEUE_PAGE: u64 = 1;
/// The first transfer window's page, counted from the start of the data plane's pages.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const FIRST_TRANSFER_PAGE: u64 = 2;
/// The page of the data plane's run that only the data plane maps, where it reads the partition
/// table before parsing it: the file server maps transfer window 0 read-write, so a lookup staged
/// there could be overwritten with a forged table between the transfer and the parse, and the
/// readiness read would put the partition header in front of the file server.
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
pub const PRIVATE_PAGE: u64 = FIRST_TRANSFER_PAGE + TRANSFER_PAGES * CLIENT_WINDOWS as u64;
/// **Entries in each of the I/O pair's two rings.** The admin process creates the pair with this
/// many, and the ordering bench (`kernel/src/disk_read_bench_ordering.rs`) reads the rings back
/// with the same number, so it is one constant and not two agreeing literals. Sixteen keeps the
/// wrap, where the phase discipline earns its keep, inside every run.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/nvme-ordering-bench.
pub const IO_QUEUE_ENTRIES: u16 = 16;
/// **The I/O pair's queue identifier**, which every completion on it carries as `SQID`. The admin
/// process creates the pair under it, the data plane rings its doorbells by it, and the ordering
/// bench checks each completion against it.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/nvme-ordering-bench.
pub const IO_QUEUE_ID: u16 = 1;

/// The admin process's register window on its startup page: [`REGISTER_PAGES`] pages of BAR0,
/// device memory.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const REGISTER_KIND: WindowKind = WindowKind(1);
/// The admin process's queue window on its startup page: the run's first
/// [`ADMINISTRATION_WINDOW_PAGES`] pages.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const ADMINISTRATION_QUEUE_KIND: WindowKind = WindowKind(2);
/// Pages in the admin process's queue window: its own [`ADMINISTRATION_PAGES`], then the data
/// plane's two I/O ring pages. It writes the rings only to zero them between deleting the I/O
/// pair and creating it again, when the controller has finished with every command in them and
/// the data plane is blocked waiting for the new pair. A ring the controller first writes must
/// read zero, or the phase tag of its first lap means nothing.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const ADMINISTRATION_WINDOW_PAGES: u64 = ADMINISTRATION_PAGES + FIRST_TRANSFER_PAGE;
/// The data plane's run window on its startup page: its [`DATA_PLANE_PAGES`] pages of the run,
/// normal memory.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const DATA_PLANE_KIND: WindowKind = WindowKind(28);
/// The data plane's doorbell window on its startup page: the one page of BAR0 at
/// [`FIRST_DOORBELL_REGISTER`], device memory.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const DOORBELL_KIND: WindowKind = WindowKind(29);

/// **The admin process's capability slots**, in the order its spawn grants them.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub mod administration_slots {
    /// `WRITE`: the endpoint the admin process sends its one [`super::AdministrationReport`] on.
    ///
    /// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
    pub const REPORT: u64 = 0;
    /// `READ`: the endpoint the admin process answers [`super::QUEUE_PAIR`] and
    /// [`super::RETIRE`] on.
    ///
    /// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
    pub const CONTROL: u64 = 1;
}

/// **The data plane's capability slots**, in the order its spawn grants them. Its spawner maps
/// its run and the doorbell page and lists them on its startup page ([`DATA_PLANE_KIND`],
/// [`DOORBELL_KIND`]); the spawn's second argument is the run's physical base, which physical
/// region page (PRP) fields name.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub mod data_plane_slots {
    /// `READ`: the request endpoint the data plane serves `moho_abi::block` on.
    ///
    /// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
    pub const REQUEST: u64 = 0;
    /// `WRITE`: the readiness endpoint, written once.
    ///
    /// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
    pub const READY: u64 = 1;
    /// `WRITE`, badged [`super::DATA_PLANE_BADGE`]: the admin process's control endpoint, which
    /// the data plane calls with [`super::QUEUE_PAIR`].
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    pub const CONTROL: u64 = 2;
}

/// **The badge on the data plane's copy of the admin process's control endpoint**, which its
/// spawner mints. The admin process answers [`QUEUE_PAIR`] for this badge and refuses it from every
/// other, unbadged (0) included, because a renewal zeroes rings the live data plane may be writing.
/// [`RETIRE`] asks no badge.
///
/// Name: provisional, minted 2026-12-03 (UTC) by maintainer/nvme-queue-pair-badge.
pub const DATA_PLANE_BADGE: u64 = 1;

/// **The verb that gives the data plane a fresh I/O queue pair**: a `CALL` on the admin process's
/// control endpoint, badged [`DATA_PLANE_BADGE`], with this in word 0. The data plane calls it when
/// it starts and again after a command times out. The admin process deletes the pair if it exists,
/// submission queue first, which completes or aborts every command still in it (NVMe 1.4 section
/// 5.6) and lets the completion queue go (section 5.5). It zeroes both rings, creates the pair
/// again, and replies [`Handoff::pack`]'s two words. A failure replies 0 in word 0, which
/// [`Handoff::unpack`] refuses, and in word 1 the [`BringUpError`] as
/// [`AdministrationReport::Refused`] packs it in its word 1. A caller with any other badge is
/// answered 0 in both words and the pair is left as it stands.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const QUEUE_PAIR: u64 = 0x4E56_5150;

/// **The verb that retires the controller**, on the admin process's control endpoint: take the
/// controller down (`CC.EN` cleared, `CSTS.RDY` followed) and exit. A `CALL` with this in word 0;
/// the reply's word 0 is 0 once the controller reports not-ready, and nonzero when it never does.
/// Only a caller about to free the DMA run needs it: freeing under an enabled controller is
/// use-after-free by hardware.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
pub const RETIRE: u64 = 0x4E56_5254;

/// **Why the admin process refused the controller**, each naming the phase it died in, because
/// "the disk did not come up" from a five-step bring-up is the kind of message this project's
/// debugging notes complain about. It crosses from the admin process to the kernel in
/// [`AdministrationReport`].
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BringUpError {
    /// `CSTS.RDY` never followed `CC.EN` within the spin bound (either direction).
    ControllerTimeout,
    /// `CSTS.CFS`: the controller declared a fatal internal error.
    ControllerFatal,
    /// A completion never arrived for a submitted admin command.
    CompletionTimeout,
    /// The controller completed an admin command with a nonzero status field (the field is
    /// carried).
    Command(u16),
    /// The identify data described a namespace this driver cannot serve (a logical block format
    /// outside 512..=4096 bytes, or a size of zero). `logical_block_size_shift` is the format's
    /// size shift as the controller reported it, 0 if the structure was too short to carry one, so
    /// the refusal names the logical block size it refused (fatal risk 6's second night-of
    /// condition).
    UnsupportedNamespace {
        /// The logical block format's size shift.
        logical_block_size_shift: u8,
        /// The namespace's size in logical blocks.
        blocks: u64,
    },
    /// `CAP` describes a controller this driver cannot drive: queues too shallow, a minimum page
    /// size above 4 KiB, or a doorbell stride above [`MAXIMUM_DOORBELL_STRIDE`].
    UnsupportedController,
}

/// **What the admin process tells the kernel once**, after bring-up: the geometry the kernel's
/// wiring reports, or why there is no disk.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdministrationReport {
    /// The controller is enabled and identified, and the admin process answers [`QUEUE_PAIR`]
    /// from here on.
    Ready {
        /// The namespace's capacity in bytes.
        size_bytes: u64,
        /// Logical blocks per filesystem block, `1..=8`.
        blocks_per_transfer: u16,
    },
    /// Bring-up stopped at the named phase, and the admin process granted nothing.
    Refused(BringUpError),
}

/// [`AdministrationReport::Ready`]'s word 0.
const REPORT_READY: u64 = 0x4E56_4144_0000_0001;
/// [`AdministrationReport::Refused`]'s word 0; the low byte of word 1 names the variant.
const REPORT_REFUSED: u64 = 0x4E56_4144_0000_0002;

impl AdministrationReport {
    /// The three words of one `SEND`.
    ///
    /// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
    pub const fn pack(&self) -> [u64; 3] {
        match *self {
            AdministrationReport::Ready {
                size_bytes,
                blocks_per_transfer,
            } => [REPORT_READY, size_bytes, blocks_per_transfer as u64],
            AdministrationReport::Refused(why) => {
                let (kind, detail, blocks) = match why {
                    BringUpError::ControllerTimeout => (1, 0, 0),
                    BringUpError::ControllerFatal => (2, 0, 0),
                    BringUpError::CompletionTimeout => (3, 0, 0),
                    BringUpError::Command(status) => (4, status as u64, 0),
                    BringUpError::UnsupportedNamespace {
                        logical_block_size_shift,
                        blocks,
                    } => (5, logical_block_size_shift as u64, blocks),
                    BringUpError::UnsupportedController => (6, 0, 0),
                };
                [REPORT_REFUSED, kind + (detail << 8), blocks]
            }
        }
    }

    /// [`pack`](Self::pack)'s inverse, or `None` for words no admin process sends: a wrong word 0,
    /// a variant byte that names none, or a ready geometry outside `1..=8`.
    ///
    /// Name: provisional, minted 2026-11-10 (UTC) by lane/1062-nvme-admin-plane-in-userspace.
    pub const fn unpack(words: [u64; 3]) -> Option<AdministrationReport> {
        match words[0] {
            REPORT_READY => {
                if words[2] < 1 || words[2] > 8 {
                    return None;
                }
                Some(AdministrationReport::Ready {
                    size_bytes: words[1],
                    blocks_per_transfer: words[2] as u16,
                })
            }
            REPORT_REFUSED => {
                let detail = words[1] >> 8;
                let why = match words[1] & 0xff {
                    1 => BringUpError::ControllerTimeout,
                    2 => BringUpError::ControllerFatal,
                    3 => BringUpError::CompletionTimeout,
                    4 => BringUpError::Command(detail as u16),
                    5 => BringUpError::UnsupportedNamespace {
                        logical_block_size_shift: detail as u8,
                        blocks: words[2],
                    },
                    6 => BringUpError::UnsupportedController,
                    _ => return None,
                };
                Some(AdministrationReport::Refused(why))
            }
            _ => None,
        }
    }
}

/// **How many transfer windows the EL0 server keeps, one per client.** Each window is
/// `moho_abi::block::TRANSFER_BLOCKS` pages of the DMA region, and the server stages a
/// request in window `badge`, the badge on the endpoint capability the client called (one frame
/// per client channel), so two clients staging at once cannot overwrite each other.
///
/// The clients are a fixed set the kernel wires, one window each, so there is no pool and nothing
/// to hand back: [`FILESYSTEM_WINDOW`], [`INSTALLER_WINDOW`] and [`DISK_TREE_WINDOW`]. A new client
/// gets a new constant and this count grows by one; each window costs 64 KiB of the DMA region.
/// [`DATA_PARTITION_BADGE`] is not a window number: a client that calls with it stages in
/// [`FILESYSTEM_WINDOW`].
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/ioping-direct-io.
pub const CLIENT_WINDOWS: usize = 3;

/// The unbadged window: the kernel's own callers of the request endpoint and the formatter it
/// starts. The filesystem server calls badged [`DATA_PARTITION_BADGE`] and stages here too.
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/ioping-direct-io.
pub const FILESYSTEM_WINDOW: u64 = 0;
/// `system_installer`'s window, whether it is installing or confirming a boot slot beside a live
/// filesystem server.
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/ioping-direct-io.
pub const INSTALLER_WINDOW: u64 = 1;
/// The read-only disk tree's window, a program that reads the namespace
/// beside a live filesystem server.
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/ioping-direct-io.
pub const DISK_TREE_WINDOW: u64 = 2;

/// **The badge on the endpoint that means "the Moho data partition only"**. A client that calls
/// the data plane with it sees the Moho data partition as the whole device, or is refused; the
/// lookup is staged in [`PRIVATE_PAGE`] and a request stages in [`FILESYSTEM_WINDOW`]. It is no
/// window number, so a window added later cannot take its value, and it fits a tree plan's badge
/// field (`u32`).
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
pub const DATA_PARTITION_BADGE: u64 = 1 << 8;

const _: () = assert!(
    DATA_PARTITION_BADGE >= CLIENT_WINDOWS as u64 && DATA_PARTITION_BADGE <= u32::MAX as u64
);

/// **Which window a request's badge names**, or `None` for a badge no client was given. Refused
/// rather than clamped: a badge folded onto window 0 would stage in the filesystem server's window,
/// which is the corruption the windows exist to prevent.
///
/// ```
/// use driver_process_contract::non_volatile_memory_express::{
///     CLIENT_WINDOWS, DATA_PARTITION_BADGE, DISK_TREE_WINDOW, FILESYSTEM_WINDOW, client_window,
/// };
/// assert_eq!(client_window(DISK_TREE_WINDOW), Some(2));
/// assert_eq!(client_window(DATA_PARTITION_BADGE), Some(FILESYSTEM_WINDOW as usize));
/// assert_eq!(client_window(CLIENT_WINDOWS as u64), None);
/// ```
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/ioping-direct-io.
pub const fn client_window(badge: u64) -> Option<usize> {
    if badge == DATA_PARTITION_BADGE {
        Some(FILESYSTEM_WINDOW as usize)
    } else if badge < CLIENT_WINDOWS as u64 {
        Some(badge as usize)
    } else {
        None
    }
}

/// **The largest `CAP.DSTRD` the data plane's one page of BAR0 can serve**, a refusal rather than
/// an assumption.
///
/// The data plane is mapped one page of BAR0, the doorbell page at `0x1000`
/// ([`FIRST_DOORBELL_REGISTER`]), and the data plane rings the doorbells of queues 0 and 1 only, up to
/// doorbell index 3. Doorbell N sits at `0x1000 + N * (4 << DSTRD)`, so they fit while
/// `0x1000 + 3 * (4 << DSTRD) + 4 <= 0x2000`, which is `DSTRD <= 8`. `CAP`'s four-bit field lets a
/// controller report 9 to 15, which the admin process refuses at bring-up and [`Handoff::unpack`]
/// refuses again. Kani found the bound: `DSTRD = 15` puts queue 1's submission tail at `0x41000`, a
/// quarter of a megabyte past the mapped window, and QEMU reports 0.
///
/// Name: ratified 2026-10-26 (UTC), on #2760. Refused `MAX_DSTRD` (it copied the field's
/// abbreviation into a name this tree authors) and `MAX_DOORBELL_STRIDE` (max spelled out, as the
/// tree-wide ruling asks). The ruling of 2026-10-26 (UTC) on #2749 set it in
/// this module rather than in `non_volatile_memory_express`, because the bound is nife's mapping
/// and not the specification's.
pub const MAXIMUM_DOORBELL_STRIDE: u32 = 8;

/// The one page of BAR0 the data plane is mapped, from the doorbell base.
const DOORBELL_PAGE_END: u64 = FIRST_DOORBELL_REGISTER + 0x1000;

// The bound is the page's edge, at compile time: doorbell index 3 ends inside the page at
// `MAXIMUM_DOORBELL_STRIDE` and past it one stride wider.
const _: () =
    assert!(FIRST_DOORBELL_REGISTER + 3 * (4 << MAXIMUM_DOORBELL_STRIDE) + 4 <= DOORBELL_PAGE_END);
const _: () = assert!(
    FIRST_DOORBELL_REGISTER + 3 * (4 << (MAXIMUM_DOORBELL_STRIDE + 1)) + 4 > DOORBELL_PAGE_END
);

/// **The sentinel that selects the test-only DMA-escape role**, written by the confinement
/// falsification's wiring into the first `u64` of the data plane's transfer buffer before `_start`
/// runs, with the victim frame's physical address in the next `u64`. The EL0 server reads it first
/// thing; a real boot's transfer buffer is zeroed (`alloc_contiguous_zeroed`), so the magic never
/// matches. The kernel writes it and the EL0 server reads it, so it lives in this one module. Its
/// one caller is a test that breaks the data plane's DMA confinement and watches it fail, the NVMe
/// twin of `block_driver`'s two virtio attacker roles. Behind the
/// `confinement_attackers` feature, so a shipped server cannot even name it.
///
/// Name: provisional. No ruling covers it.
#[cfg(feature = "confinement_attackers")]
pub const ESCAPE_MAGIC: u64 = 0xE5CA_9E00_4E56_4D45;

/// **What the admin process tells the data plane with each queue pair**, and the whole of it: the
/// geometry, because reading it means IDENTIFY, the admin authority this split withholds; the ring
/// depth; and the doorbell stride, because it lives in `CAP`, on the register page the data plane
/// is not mapped.
///
/// **Two `u64`s because a reply carries two words**, the answer to [`QUEUE_PAIR`]. The admin
/// process packs them and the data plane unpacks them, so the packing is written once, here, and
/// a Kani round trip checks its inverse.
///
/// Name: provisional. No ruling covers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handoff {
    /// `CAP.DSTRD`, for [`Handoff::doorbell`]'s arithmetic.
    pub dstrd: u32,
    /// Logical blocks per filesystem block, from IDENTIFY. `1..=8` for every namespace
    /// [`parse_identify_namespace`](::non_volatile_memory_express::parse_identify_namespace) admits.
    pub blocks_per_transfer: u16,
    /// Entries per I/O ring, as the admin plane created them.
    pub entries: u16,
    /// The namespace's capacity in bytes, the `SIZE` answer.
    pub size_bytes: u64,
}

/// The handoff word's three fields share no bit (dstrd, a `u32`, shifted above bit 32;
/// `blocks_per_transfer`, a `u16`, above bit 16; `entries`, a `u16`, below it), which the compiler
/// checks here; the mutation exclusion for [`Handoff::pack`] names this constant. The
/// constant-assertion lint is off on purpose: the assertion is constant by construction, and the
/// compiler checking it is its job.
///
/// Name: provisional, minted 2026-10-28 (UTC) by lane/954-remaining-crates.
#[allow(clippy::assertions_on_constants, clippy::eq_op)]
pub const THE_HANDOFF_WORD_FIELDS_SHARE_NO_BIT: () =
    assert!(((u32::MAX as u64) << 32) + ((u16::MAX as u64) << 16) + u16::MAX as u64 == u64::MAX);

impl Handoff {
    /// The two words of the reply.
    ///
    /// Name: provisional. No ruling covers it.
    pub fn pack(&self) -> [u64; 2] {
        [
            (self.dstrd as u64) << 32
                | (self.blocks_per_transfer as u64) << 16
                | self.entries as u64,
            self.size_bytes,
        ]
    }

    /// The namespace's formatted logical block size in bytes, as `block::Operation::GET_LOGICAL_BLOCK_BYTES`
    /// answers it: one 4,096-byte filesystem block divided by [`Handoff::blocks_per_transfer`].
    /// `None` for a count that does not divide it into a power of two, which no namespace
    /// `parse_identify_namespace` admits produces.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/190-logical-block-size.
    pub fn logical_block_size_bytes(&self) -> Option<u32> {
        self.blocks_per_transfer
            .is_power_of_two()
            .then(|| 4096 / u32::from(self.blocks_per_transfer))
            .filter(|bytes| *bytes >= 512)
    }

    /// **Where queue `queue_id`'s `role` doorbell sits in Base Address Register 0 (BAR0)**, in bytes
    /// from its start, by [`Capabilities::doorbell`]'s arithmetic at this handoff's stride. The data
    /// plane is not mapped the page that holds `CAP`, so this rebuilds the one field of it that
    /// arithmetic reads, the Doorbell Stride (`CAP.DSTRD`, NVMe 1.4 section 3.1.1), from
    /// [`Handoff::dstrd`].
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/pin-nvme-pre-6.
    pub fn doorbell(&self, queue_id: u16, role: Doorbell) -> u64 {
        Capabilities::new(u64::from(self.dstrd) << 32).doorbell(queue_id, role)
    }

    /// [`pack`](Self::pack)'s inverse, refusing a word that cannot describe a controller this
    /// driver could serve rather than carrying the nonsense forward into a doorbell offset.
    /// `None` for a zero ring depth, a zero or out-of-range `blocks_per_transfer` (the shift bounds
    /// `parse_identify_namespace` enforces make `1..=8` the whole reachable range for a 4096-byte
    /// unit), or a `dstrd` above [`MAXIMUM_DOORBELL_STRIDE`].
    ///
    /// Name: provisional. No ruling covers it.
    pub fn unpack(words: [u64; 2]) -> Option<Handoff> {
        let dstrd = (words[0] >> 32) as u32;
        let blocks_per_transfer = (words[0] >> 16) as u16;
        let entries = words[0] as u16;
        if dstrd > MAXIMUM_DOORBELL_STRIDE || !(1..=8).contains(&blocks_per_transfer) || entries < 2
        {
            return None;
        }
        Some(Handoff {
            dstrd,
            blocks_per_transfer,
            entries,
            size_bytes: words[1],
        })
    }
}

/// **Take the completion entry the controller posted at the polled slot, reading its phase tag
/// before the rest of it.** `read_double_word(i)` reads dword `i` of the entry and `acquire` orders the
/// reads before it ahead of those after it; the admin process and the data plane both poll through
/// this, so they read an entry in one order. `None` while the entry is still last lap's.
///
/// The controller writes the entry while the poll runs, from another thread on QEMU and from
/// another agent on hardware, so the four dwords are four reads that a posting can fall between.
/// Read in address order and judged afterwards, the phase tag (in dword 3) could be the new lap's
/// while dword 2, the submission queue head, was still the old one: on a ring's first lap that is
/// the zero a fresh ring holds, a head the driver cannot accept, and the request answered `EIO`.
/// riscv64 builds the read as four 32-bit loads, so its swish-check's `ioping` on the disk tree
/// met that intermittently; aarch64's single `ldp` kept dwords 2 and 3 in one load. Dword 3 also
/// carries the command identifier and the status, so the one read of it that decided ownership
/// is the read every one of those comes from.
///
/// # BUGS
///
/// - It belongs in `non_volatile_memory_express`, beside the two pieces its ownership test uses,
///   `Completion::is_phase_tag_set` and `CompletionQueue::expects_phase_tag_set`.
///
/// Name: provisional, minted 2026-11-12 (UTC) by lane maintainer/riscv64-nvme-ioping-io-error.
pub fn take_completion(
    queue: &::non_volatile_memory_express::CompletionQueue,
    mut read_double_word: impl FnMut(usize) -> u32,
    acquire: impl FnOnce(),
) -> Option<Completion> {
    let double_word_three = read_double_word(3);
    if Completion::is_phase_tag_set(double_word_three) != queue.expects_phase_tag_set() {
        return None;
    }
    acquire();
    Some(Completion::from_dwords([
        read_double_word(0),
        read_double_word(1),
        read_double_word(2),
        double_word_three,
    ]))
}

/// **Record that the newest command on `queue` completed**, where its completion reported
/// `reported_head` as the submission queue head. [`newest_command_status`] calls this once per
/// completion of the one command in flight, after matching it to that command.
///
/// The reported head is checked first, through [`SubmissionQueue::record_head`], and an impossible
/// one is refused with the ring unchanged. A possible one is not enough, though: a controller that
/// keeps completing commands but reports a stale head would free no slot, and after `entries - 1`
/// commands [`SubmissionQueue::push`] would have nothing to hand out. A completion is itself the
/// proof of consumption: the controller fetched the command before it completed it, and it fetches
/// in order, so every slot up to the tail is consumed once the newest command completes, and a
/// conforming controller's reported head, taken when it posted the completion, is already past
/// that command. The head then moves to the tail. FreeBSD's `nvme_qpair.c` and OpenBSD's
/// `nvme.c` likewise never wait on the reported head before reusing a slot: a slot comes free when
/// its command completes, through FreeBSD's trackers and OpenBSD's command control blocks, each
/// fewer than the ring's entries.
///
/// # Errors
///
/// [`ImpossibleHeadError`] for a reported head the controller cannot have reached. The caller
/// treats the pair as lost, as for a completion that never arrived.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane maintainer/nvme-full-submission-ring-bugs.
fn record_newest_completed(
    queue: &mut SubmissionQueue,
    reported_head: u16,
) -> Result<(), ImpossibleHeadError> {
    queue.record_head(reported_head)?;
    // Forward from the head and not past the tail, so `record_head` accepts it.
    queue.record_head(queue.tail())
}

/// **The status of the newest command on `queue`**, the one command in flight, from the completion
/// taken for it; its slot is then free. `None` when the completion is not that command's: another
/// command identifier, another submission queue's identifier, or a head the controller cannot have
/// reached. The caller treats the pair as lost, as for a completion that never arrived.
///
/// Each queue here has its own completion queue, so the queue identifier separates nothing a
/// conforming controller would mix. It refuses an entry no controller wrote: a zeroed one names
/// queue 0, so on the I/O queue it is never a completion. The admin queue is queue 0, and there the
/// command identifier refuses it ([`next_command_id`]).
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane maintainer/nvme-completion-queue-identity.
#[must_use]
pub fn newest_command_status(
    queue: &mut SubmissionQueue,
    completion: &Completion,
    command_id: CommandId,
    queue_id: u16,
) -> Option<u16> {
    if completion.command_id != command_id || completion.submission_queue_id != queue_id {
        return None;
    }
    record_newest_completed(queue, completion.submission_queue_head).ok()?;
    Some(completion.status)
}

/// **The command identifier after `previous`**, never 0: a command with identifier 0 would match a
/// zeroed completion entry, and the completion of a zeroed submission slot the controller ran.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane maintainer/nvme-completion-queue-identity.
#[must_use]
pub fn next_command_id(previous: CommandId) -> CommandId {
    CommandId::new(previous.get().checked_add(1).unwrap_or(1))
}

/// **The data plane's cursors into its I/O pair**, or none once a renewal has failed.
///
/// A renewal that fails may already have zeroed both rings, and a zeroed completion entry is not
/// harmless to the old cursors: on a lap that expects the phase tag clear it reads as owned, with
/// command identifier 0, submission queue head 0 and status 0. [`newest_command_status`] and
/// [`next_command_id`] each refuse to match one, and neither is a reason to use cursors into
/// rings no queue is behind. So a failed renewal leaves nothing to submit through or poll with, and
/// only a renewal that succeeds, which starts both cursors over in empty rings, brings them back.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane maintainer/nvme-review-follow-ups.
pub struct QueuePairCursors {
    rings: Option<(SubmissionQueue, CompletionQueue)>,
}

impl QueuePairCursors {
    /// The cursors into the empty pair `pair` describes.
    ///
    /// # Panics
    ///
    /// On fewer than two entries, which [`Handoff::unpack`] refuses.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane maintainer/nvme-review-follow-ups.
    pub fn new(pair: &Handoff) -> Self {
        Self {
            rings: Some((
                SubmissionQueue::new(pair.entries),
                CompletionQueue::new(pair.entries),
            )),
        }
    }

    /// **Take the admin process's reply to a renewal**: cursors into the fresh pair the words
    /// describe, which is returned, or none when they describe no pair. Taking the words, rather
    /// than a pair already unpacked, leaves a caller no failure it could forget to pass on.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane maintainer/nvme-review-follow-ups.
    pub fn renew(&mut self, words: [u64; 2]) -> Option<Handoff> {
        let pair = Handoff::unpack(words);
        self.rings = pair.map(|pair| {
            (
                SubmissionQueue::new(pair.entries),
                CompletionQueue::new(pair.entries),
            )
        });
        pair
    }

    /// Claim the next submission slot. `None` when the ring is full or the last renewal failed.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane maintainer/nvme-review-follow-ups.
    #[must_use]
    pub fn push(&mut self) -> Option<u16> {
        self.rings.as_mut()?.0.push()
    }

    /// The rings to submit and poll through, or `None` when the last renewal failed.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane maintainer/nvme-review-follow-ups.
    pub fn rings(&mut self) -> Option<(&mut SubmissionQueue, &mut CompletionQueue)> {
        self.rings
            .as_mut()
            .map(|(submission, completion)| (submission, completion))
    }
}

/// **The data plane's status when no submission slot is free after one renewal**: the
/// renewal failed, so there is no pair ([`QueuePairCursors`]); a renewal that succeeds empties the
/// ring.
/// The client is answered `EIO` for it, as for every refusal (see [`refusal_word`]); the status
/// only keeps that apart from a lost completion in the boot transcript. A completion's
/// status field is 15 bits, so no controller status can take this value, nor [`u16::MAX`], the
/// status for a completion that never arrived or broke the protocol.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane maintainer/nvme-full-submission-ring-bugs.
pub const SUBMISSION_RING_FULL: u16 = u16::MAX - 1;

// No 15-bit controller status can be this one.
const _: () = assert!(SUBMISSION_RING_FULL > 0x7FFF);

/// **The data plane's reply word for a refused command**: `EIO` (5), whatever the device or the
/// protocol refused, and when there is no pair to submit through. A distinct answer a client could
/// retry would add an error code to the block protocol, which is a contract change of its own.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane maintainer/nvme-full-submission-ring-bugs.
#[must_use]
pub fn refusal_word(_status: u16) -> i64 {
    Code::InputOutputError.word() // EIO
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use super::*;

    /// A controller that completes every command but reports the head it had before it: recorded
    /// as reported, the ring fills after `entries - 1` commands and `push` has nothing to hand out;
    /// recorded through [`record_newest_completed`], it never fills.
    #[test]
    fn a_stale_head_fills_the_ring_only_without_the_completion() {
        let mut as_reported = SubmissionQueue::new(16);
        for _ in 0..15 {
            let stale = as_reported.head();
            assert!(as_reported.push().is_some());
            assert!(
                as_reported.record_head(stale).is_ok(),
                "a stale head is still possible"
            );
        }
        assert_eq!(
            as_reported.push(),
            None,
            "15 commands later, no slot is free"
        );

        let mut by_completion = SubmissionQueue::new(16);
        for _ in 0..100 {
            let stale = by_completion.head();
            assert!(by_completion.push().is_some());
            assert!(record_newest_completed(&mut by_completion, stale).is_ok());
            assert_eq!(by_completion.head(), by_completion.tail());
        }
    }

    /// A full ring refuses the next command without changing, and the newest command's completion
    /// then frees every slot, so the next push succeeds.
    #[test]
    fn a_full_ring_refuses_and_recovers_on_the_next_completion() {
        let mut queue = SubmissionQueue::new(4);
        for slot in 0..3 {
            assert_eq!(queue.push(), Some(slot));
        }
        assert_eq!(queue.push(), None, "three of four slots in use is full");
        assert_eq!(
            (queue.head(), queue.tail()),
            (0, 3),
            "the refusal changes nothing"
        );

        assert!(record_newest_completed(&mut queue, 0).is_ok());
        assert_eq!((queue.head(), queue.tail()), (3, 3));
        assert_eq!(queue.push(), Some(3), "the ring takes commands again");
    }

    /// A head the controller cannot have reached is refused, and the ring keeps its state, so the
    /// caller can renew the pair rather than trust it.
    #[test]
    fn an_impossible_head_is_refused_and_changes_nothing() {
        let mut queue = SubmissionQueue::new(4);
        assert_eq!(queue.push(), Some(0));
        for impossible in [2, 3, 9] {
            assert!(record_newest_completed(&mut queue, impossible).is_err());
            assert_eq!((queue.head(), queue.tail()), (0, 1));
        }
    }

    /// The handoff the cursor tests renew with: a ring of four.
    const FOUR_ENTRIES: Handoff = Handoff {
        dstrd: 0,
        blocks_per_transfer: 8,
        entries: 4,
        size_bytes: 1 << 20,
    };

    /// Submit one command through `cursors`, the controller's side being a completion entry of
    /// zeroes, as a renewal that failed halfway leaves it. `Some(true)` is an entry the cursors alone
    /// take for command 0's success: the test leaves out the queue identifier.
    fn completed_by_a_zeroed_entry(cursors: &mut QueuePairCursors) -> Option<bool> {
        cursors.push()?;
        let (submission, completion) = cursors.rings()?;
        let entry = take_completion(completion, |_| 0, || {})?;
        Some(
            entry.command_id == CommandId::new(0)
                && record_newest_completed(submission, entry.submission_queue_head).is_ok()
                && entry.status == 0,
        )
    }

    /// A completion as a conforming controller posts it, for a ring whose reported head is `head`.
    fn completion_of(command_id: u16, queue_id: u16, head: u16) -> Completion {
        Completion::from_dwords([
            0,
            0,
            u32::from(head) | u32::from(queue_id) << 16,
            u32::from(command_id) | 1 << 16,
        ])
    }

    /// The newest command's completion yields its status and frees its slot; one for another
    /// command, another queue or an impossible head yields nothing and frees nothing.
    #[test]
    fn only_the_newest_commands_completion_yields_its_status() {
        let command = CommandId::new(7);
        for refused in [
            completion_of(8, 1, 1),
            completion_of(7, 0, 1),
            completion_of(7, 2, 1),
            completion_of(7, 1, 2),
        ] {
            let mut queue = SubmissionQueue::new(4);
            assert!(queue.push().is_some());
            assert_eq!(
                newest_command_status(&mut queue, &refused, command, 1),
                None
            );
            assert_eq!(queue.head(), 0, "nothing is freed");
        }

        let mut queue = SubmissionQueue::new(4);
        assert!(queue.push().is_some());
        let mut completion = completion_of(7, 1, 1);
        completion.status = 5;
        assert_eq!(
            newest_command_status(&mut queue, &completion, command, 1),
            Some(5)
        );
        assert_eq!(queue.head(), 1, "the slot is free");
    }

    /// **A zeroed entry is no I/O command's success**, at every point of a lap and even for command
    /// identifier 0, whoever zeroed it.
    #[test]
    fn a_zeroed_entry_never_completes_an_io_command() {
        for commands in 0..9 {
            let mut cursors = after(commands);
            assert!(cursors.push().is_some());
            let (submission, _) = cursors.rings().expect("there is a pair");
            let zeroed = Completion::from_dwords([0; 4]);
            assert_eq!(
                newest_command_status(submission, &zeroed, CommandId::new(0), 1),
                None
            );
        }
    }

    /// Identifiers count up and wrap past 0, from the 0 a process starts at.
    #[test]
    fn no_command_takes_identifier_zero() {
        let mut command_id = CommandId::new(0);
        for expected in 1..=u16::MAX {
            command_id = next_command_id(command_id);
            assert_eq!(command_id, CommandId::new(expected));
        }
        assert_eq!(next_command_id(command_id), CommandId::new(1));
    }

    /// Run `commands` commands, each completed, so the cursors sit on a known lap.
    fn after(commands: u16) -> QueuePairCursors {
        let mut cursors = QueuePairCursors::new(&FOUR_ENTRIES);
        for _ in 0..commands {
            assert!(cursors.push().is_some(), "a slot is free");
            let (submission, completion) = cursors.rings().expect("there is a pair");
            let _ = completion.pop();
            let newest = submission.tail();
            record_newest_completed(submission, newest).expect("the tail is possible");
        }
        cursors
    }

    /// **Where a zeroed entry would be taken for command 0's success**: the second lap, which
    /// expects the phase tag clear, at the two slots where a head of 0 is possible: the recorded
    /// head is 0, or the push wrapped the tail to 0. After a renewal that failed, none can be, at
    /// any point of either lap, and a renewal that succeeds starts over.
    #[test]
    fn a_failed_renewal_leaves_no_cursors_for_a_zeroed_entry_to_complete() {
        let accepted: [bool; 9] = core::array::from_fn(|n| {
            completed_by_a_zeroed_entry(&mut after(n as u16)) == Some(true)
        });
        assert_eq!(
            accepted,
            [false, false, false, false, true, false, false, true, false],
            "the hazard the cursors must not outlive a renewal into"
        );

        for commands in 0..9 {
            let mut cursors = after(commands);
            assert!(cursors.renew([0, 0]).is_none());
            assert_eq!(completed_by_a_zeroed_entry(&mut cursors), None);
            assert_eq!(cursors.push(), None, "no pair, no slot");
            assert!(cursors.rings().is_none(), "no pair, nothing to poll");

            assert!(cursors.renew(FOUR_ENTRIES.pack()).is_some());
            assert_eq!(
                completed_by_a_zeroed_entry(&mut cursors),
                None,
                "a fresh pair expects the phase tag set"
            );
        }
    }

    /// A full ring has no slot, and a renewal frees them all.
    #[test]
    fn a_renewal_replaces_a_full_ring() {
        let mut cursors = QueuePairCursors::new(&FOUR_ENTRIES);
        for slot in 0..3 {
            assert_eq!(cursors.push(), Some(slot));
        }
        assert!(cursors.push().is_none());
        assert!(cursors.renew(FOUR_ENTRIES.pack()).is_some());
        assert_eq!(cursors.push(), Some(0));
    }

    /// No pair and a lost completion are different statuses, so the boot transcript can tell them
    /// apart.
    #[test]
    fn no_pair_is_not_a_lost_completion() {
        assert_ne!(SUBMISSION_RING_FULL, u16::MAX);
    }

    /// Every refusal is answered `EIO`: no pair, a controller status, a completion that never
    /// arrived and a protocol violation alike, so the block protocol gains no error code.
    #[test]
    fn every_refusal_is_answered_as_an_input_output_error() {
        for status in [SUBMISSION_RING_FULL, 1, 0x7FFF, u16::MAX] {
            assert_eq!(refusal_word(status), Code::InputOutputError.word());
        }
    }

    /// The boot slot word is the one just below the physical base's, which is the page's last
    /// (`moho_abi::virtual_io`'s offset, 4088, which this crate does not depend on): a word that
    /// moved would overlap the base or leave the page, and the kernel and the progenitor would
    /// read different bytes.
    #[test]
    fn the_boot_slot_word_sits_just_below_the_physical_base() {
        assert_eq!(BOOT_SLOT_WORD_OFFSET, 4080);
        assert_eq!(BOOT_SLOT_WORD_OFFSET + 8, 4088);
    }

    /// The formatted LBA size is one filesystem block over the logical blocks it spans: 512 for
    /// eight, 4,096 for one, and `None` for a count that divides it into no power of two.
    #[test]
    fn the_logical_block_size_is_one_block_over_blocks_per_transfer() {
        let with_count = |blocks_per_transfer| Handoff {
            dstrd: 0,
            blocks_per_transfer,
            entries: 2,
            size_bytes: 0,
        };
        for (count, bytes) in [
            (1, Some(4096)),
            (2, Some(2048)),
            (4, Some(1024)),
            (8, Some(512)),
        ] {
            assert_eq!(
                with_count(count).logical_block_size_bytes(),
                bytes,
                "{count} per block"
            );
        }
        for count in [0, 3, 5, 6, 7, 16] {
            assert_eq!(
                with_count(count).logical_block_size_bytes(),
                None,
                "{count} per block"
            );
        }
    }

    /// **A completion posted between any two of the poll's reads is taken whole or not at all.**
    /// The controller posts an entry, lap one, slot 1 (head 2, command 7) over the zeros a fresh
    /// ring holds; the posting is placed after each count of reads in turn. Reading the four
    /// dwords in address order before judging the phase fails at three reads: a fresh phase with
    /// the stale head of zero, the `EIO` riscv64's swish-check met.
    #[test]
    fn a_completion_posted_mid_poll_is_never_taken_torn() {
        use ::non_volatile_memory_express::{Completion, CompletionQueue};
        let stale = [0u32; 4];
        let posted = [0, 0, 2 | 1 << 16, 7 | 1 << 16];
        let queue = CompletionQueue::new(16);
        for posted_after in 0..=8 {
            let mut reads = 0;
            let mut acquired_at = None;
            let taken = take_completion(
                &queue,
                |i| {
                    let double_word = if reads >= posted_after {
                        posted[i]
                    } else {
                        stale[i]
                    };
                    reads += 1;
                    double_word
                },
                || acquired_at = Some(posted_after),
            );
            match taken {
                Some(c) => {
                    assert_eq!(
                        c,
                        Completion::from_dwords(posted),
                        "posted after {posted_after}"
                    );
                    assert_eq!(acquired_at, Some(posted_after), "taken with no acquire");
                }
                None => assert!(posted_after >= 1, "a posting before any read is missed"),
            }
        }
    }

    /// The acquire falls between the phase read and the rest, and the phase is read first.
    #[test]
    fn the_phase_is_read_first_and_acquired_before_the_rest() {
        use ::non_volatile_memory_express::CompletionQueue;
        let posted = [0, 0, 2 | 1 << 16, 7 | 1 << 16];
        let order = core::cell::RefCell::new(std::vec::Vec::new());
        let taken = take_completion(
            &CompletionQueue::new(16),
            |i| {
                order.borrow_mut().push(i as i32);
                posted[i]
            },
            || order.borrow_mut().push(-1),
        );
        assert!(taken.is_some());
        assert_eq!(*order.borrow(), [3, -1, 0, 1, 2]);
        // Last lap's entry is not taken, and nothing past its phase is read.
        order.borrow_mut().clear();
        let stale = take_completion(
            &CompletionQueue::new(16),
            |i| {
                order.borrow_mut().push(i as i32);
                0
            },
            || order.borrow_mut().push(-1),
        );
        assert!(stale.is_none());
        assert_eq!(*order.borrow(), [3]);
    }

    /// The handoff the admin process builds is the handoff the data plane reads, and a
    /// word that cannot describe a servable controller is refused rather than decoded.
    #[test]
    fn the_handoff_survives_two_words_and_refuses_nonsense() {
        let h = Handoff {
            dstrd: 0,
            blocks_per_transfer: 8,
            entries: 16,
            size_bytes: 8 * 1024 * 1024,
        };
        assert_eq!(Handoff::unpack(h.pack()), Some(h));

        // A stride whose doorbell file would not fit the one page of BAR0 this wiring maps (see
        // `MAXIMUM_DOORBELL_STRIDE`, which Kani found), a ring of one, and a geometry no namespace
        // `parse_identify_namespace` admits can produce for a 4096-byte unit.
        assert!(
            Handoff::unpack([(MAXIMUM_DOORBELL_STRIDE as u64 + 1) << 32 | 8 << 16 | 16, 0])
                .is_none()
        );
        // And the largest stride that does fit is admitted, with its last doorbell inside the
        // page: this bound is a real edge, not a round number chosen for comfort.
        let widest = Handoff::unpack([(MAXIMUM_DOORBELL_STRIDE as u64) << 32 | 8 << 16 | 16, 0])
            .expect("MAXIMUM_DOORBELL_STRIDE itself must be servable");
        assert!(widest.doorbell(1, Doorbell::CompletionHead) + 4 <= DOORBELL_PAGE_END);
        assert!(Handoff::unpack([8 << 16 | 1, 0]).is_none());
        assert!(Handoff::unpack([9 << 16 | 16, 0]).is_none());
        assert!(
            Handoff::unpack([16, 0]).is_none(),
            "blocks_per_transfer zero"
        );
        // The spec's minimum queue depth is 2 (`SubmissionQueue::new`'s own doc says why: a one-slot
        // ring cannot distinguish full from empty), and nothing above sits exactly on that
        // boundary: `entries: 1` is refused either by `< 2` or by the `<= 2` this guards against.
        assert!(
            Handoff::unpack([8 << 16 | 2, 0]).is_some(),
            "the minimum queue depth must be accepted, not refused"
        );
    }

    /// Every report the admin process can send comes back as itself, each refusal keeping its
    /// variant and detail apart from every other's.
    #[test]
    fn every_administration_report_round_trips() {
        let reports = [
            AdministrationReport::Ready {
                size_bytes: 8 * 1024 * 1024,
                blocks_per_transfer: 8,
            },
            AdministrationReport::Ready {
                size_bytes: u64::MAX,
                blocks_per_transfer: 1,
            },
            AdministrationReport::Refused(BringUpError::ControllerTimeout),
            AdministrationReport::Refused(BringUpError::ControllerFatal),
            AdministrationReport::Refused(BringUpError::CompletionTimeout),
            AdministrationReport::Refused(BringUpError::Command(0x4002)),
            AdministrationReport::Refused(BringUpError::Command(u16::MAX)),
            AdministrationReport::Refused(BringUpError::UnsupportedNamespace {
                logical_block_size_shift: 13,
                blocks: 0x1_0000_0001,
            }),
            AdministrationReport::Refused(BringUpError::UnsupportedController),
        ];
        for (n, r) in reports.iter().enumerate() {
            assert_eq!(AdministrationReport::unpack(r.pack()), Some(*r), "{r:?}");
            for other in &reports[..n] {
                assert_ne!(r.pack(), other.pack(), "{r:?} packs as {other:?}");
            }
        }
    }

    /// Words no admin process sends are refused: a wrong first word, a variant byte that names
    /// none, and a ready geometry outside `1..=8`.
    #[test]
    fn an_administration_report_no_administration_process_sends_is_refused() {
        assert_eq!(AdministrationReport::unpack([0, 0, 0]), None);
        assert_eq!(AdministrationReport::unpack([REPORT_READY, 4096, 0]), None);
        assert_eq!(AdministrationReport::unpack([REPORT_READY, 4096, 9]), None);
        assert!(AdministrationReport::unpack([REPORT_READY, 4096, 1]).is_some());
        assert_eq!(AdministrationReport::unpack([REPORT_REFUSED, 0, 0]), None);
        assert_eq!(AdministrationReport::unpack([REPORT_REFUSED, 7, 0]), None);
        // The detail rides above the variant byte, so a status whose low byte is a variant number
        // still decodes as the status it is.
        assert_eq!(
            AdministrationReport::unpack([REPORT_REFUSED, 4 | 0x0106 << 8, 0]),
            Some(AdministrationReport::Refused(BringUpError::Command(0x0106)))
        );
    }

    /// The admin process's queue window reaches both I/O rings, which it zeroes between pairs,
    /// and stops before the first transfer window: it is never mapped a client's data.
    #[test]
    fn the_administration_window_holds_the_rings_and_no_transfer_page() {
        for ring in [IO_SUBMISSION_QUEUE_PAGE, IO_COMPLETION_QUEUE_PAGE] {
            assert!(ADMINISTRATION_PAGES + ring < ADMINISTRATION_WINDOW_PAGES);
        }
        const { assert!(ADMINISTRATION_WINDOW_PAGES <= ADMINISTRATION_PAGES + FIRST_TRANSFER_PAGE) };
    }

    /// The run's layout: the admin pages first, then the data plane's rings and windows, with
    /// nothing between or past them.
    #[test]
    fn the_direct_memory_access_run_is_the_administration_pages_then_the_data_plane() {
        let administration = [
            ADMINISTRATION_SUBMISSION_QUEUE_PAGE,
            ADMINISTRATION_COMPLETION_QUEUE_PAGE,
            IDENTIFY_PAGE,
        ];
        assert!(administration.iter().all(|&p| p < ADMINISTRATION_PAGES));
        assert_eq!(ADMINISTRATION_PAGES, 3);
        assert_eq!(PRIVATE_PAGE + 1, DATA_PLANE_PAGES);
        const { assert!(IO_SUBMISSION_QUEUE_PAGE < FIRST_TRANSFER_PAGE) };
        const { assert!(IO_COMPLETION_QUEUE_PAGE < FIRST_TRANSFER_PAGE) };
        assert_ne!(IO_SUBMISSION_QUEUE_PAGE, IO_COMPLETION_QUEUE_PAGE);
        assert_eq!(DIRECT_MEMORY_ACCESS_PAGES, 54);
    }

    #[test]
    fn pack_shifts_dstrd_left_not_right() {
        // The round-trip test above uses `dstrd: 0`, where `<< 32` and `>> 32` both give 0.
        // Nothing else calls `pack` at all, so a nonzero `dstrd` never reached it.
        let h = Handoff {
            dstrd: MAXIMUM_DOORBELL_STRIDE,
            blocks_per_transfer: 8,
            entries: 16,
            size_bytes: 8 * 1024 * 1024,
        };
        let words = h.pack();
        assert_eq!(
            words[0] >> 32,
            MAXIMUM_DOORBELL_STRIDE as u64,
            "dstrd lands in the high word, shifted left, not right"
        );
        assert_eq!(Handoff::unpack(words), Some(h));
    }

    #[test]
    fn pack_words_three_fields_share_no_bit_so_or_and_xor_agree() {
        // The remaining two `| -> ^` survivors in `pack` are both this shape: `entries` (a plain
        // `u16`, bits 0-15), `blocks_per_transfer as u64 << 16` (bits 16-31, a `u16` shifted left
        // 16), and `dstrd as u64 << 32` (bits 32-63, a `u32` shifted left 32). Each shift zeroes
        // exactly the bits the field below it occupies, checked at the widest each field can be.
        assert_eq!(
            0xffffu64 & (0xffffu64 << 16),
            0,
            "entries against blocks_per_transfer"
        );
        assert_eq!(
            0xffff_ffffu64 & (0xffff_ffffu64 << 32),
            0,
            "the low 32 bits against dstrd"
        );
    }

    /// The stride bound is the page's edge: the widest admitted stride's last doorbell ends inside
    /// the page, and the next stride's begins past it.
    #[test]
    fn maximum_doorbell_stride_is_the_widest_whose_doorbells_fit_one_page() {
        let page_end = DOORBELL_PAGE_END;
        let at_stride = |dstrd| Handoff {
            dstrd,
            blocks_per_transfer: 8,
            entries: 16,
            size_bytes: 0,
        };
        assert!(
            at_stride(MAXIMUM_DOORBELL_STRIDE).doorbell(1, Doorbell::CompletionHead) + 4
                <= page_end
        );
        assert!(
            at_stride(MAXIMUM_DOORBELL_STRIDE + 1).doorbell(1, Doorbell::CompletionHead)
                >= page_end
        );
    }
}
