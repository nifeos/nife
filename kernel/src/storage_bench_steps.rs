//! The storage bench's steps that need no hardware of their own: the read-only probe and the
//! scratch write test, written over any `RegisterWindowAndClock`, so the kernel's unit-test image
//! runs them against a fake card on every architecture and their order of operations, which is the
//! safety argument, is tested before it is first tried on the card the board boots from.
//! [`run_read_only_probe`] identifies the card, reads sector 0, parses the MBR, reads the first partition's
//! boot sector and times a sequential read from its start; it sends no command that writes.
//! [`run_scratch_write_test`] writes only inside `MasterBootRecord::scratch_sector_range`'s range, after reading what
//! is there: a pattern, read back, then the original, read back too. A card with no gap is refused,
//! not written. Only `storage_bench.rs` (riscv64, behind the `storage_bench` feature) calls them
//! outside a test; it imports this module as `bench`.
//!
//! Name: provisional. `bench` is the ratified word for the physical test bench (#3135), and the
//! module that holds these steps for the bench is named for that role, `storage_bench_steps`.

use designware_mobile_storage::command::{self, Command, Response};
use designware_mobile_storage::host_controller::{
    Deadlines, Error as HostError, HostController, RegisterWindowAndClock,
};
use designware_mobile_storage::internal_direct_memory_access::DirectMemoryAccessRegion;
use designware_mobile_storage::sd::{
    self, BLOCK_BYTES, BlockTransferError, BusWidth, Card, InitializationError,
};
use master_boot_record::MasterBootRecord;

/// The slot's widest bus, from the device tree's `bus-width` for it. A count no card bus has is
/// taken as one line, the width every card is identified at; the bench's transcript says so when
/// that happens.
fn maximum_bus_width(lines: u8) -> BusWidth {
    BusWidth::from_lines(lines).unwrap_or(BusWidth::One)
}

// The registers and fields below are the ones the bench reads for its transcript and the driver
// does not export, because a caller of the driver never needs them. Each is from the register map
// of the Synopsys DesignWare Cores Mobile Storage Host databook, which the JH7110's two SD/MMC
// controllers implement, with OpenBSD's `sys/dev/fdt/dwmmc.c` spelling first. They are read only,
// for a transcript or a fake card, and the bench writes none of them.

/// **Status Register** (OpenBSD's `SDMMC_STATUS`, the databook's `STATUS`, offset `0x048`): FIFO
/// count, busy, command state.
///
/// Name: provisional. The databook's register, spelled out, as the driver's own private copy is.
#[doc(alias = "STATUS")]
pub(crate) const STATUS_REGISTER: u32 = 0x048;

/// **Transferred CIU Card Byte Count Register** (OpenBSD's `SDMMC_TCBCNT`, the databook's
/// `TCBCNT`, offset `0x05c`): bytes the card interface has moved in the current data phase.
///
/// Name: provisional. The databook's register, spelled out.
#[doc(alias = "TCBCNT")]
pub(crate) const TRANSFERRED_CARD_BYTE_COUNT_REGISTER: u32 = 0x05c;

/// **Transferred Host to BIU-FIFO Byte Count Register** (OpenBSD's `SDMMC_TBBCNT`, the databook's
/// `TBBCNT`, offset `0x060`): bytes moved between the host and the FIFO in the current data phase.
///
/// Name: provisional. The databook's register, spelled out.
#[doc(alias = "TBBCNT")]
pub(crate) const TRANSFERRED_HOST_BYTE_COUNT_REGISTER: u32 = 0x060;

/// **Internal DMAC Status Register** (OpenBSD's `SDMMC_IDSTS32`, the databook's `IDSTS`, offset
/// `0x08c` with 32-bit addressing, `HCON` bit 27 clear): the IDMAC's status bits.
///
/// Name: provisional. The databook's register, spelled out, as the driver's own private copy is.
#[doc(alias = "IDSTS")]
#[doc(alias = "SDMMC_IDSTS32")]
pub(crate) const INTERNAL_DIRECT_MEMORY_ACCESS_STATUS_REGISTER: u32 = 0x08c;

/// **Current Host Descriptor Address Register** (OpenBSD's `SDMMC_DSCADDR`, the databook's
/// `DSCADDR`, offset `0x094` with 32-bit addressing): the descriptor the IDMAC is on.
///
/// Name: provisional. The databook's register, spelled out; the address is physical.
#[doc(alias = "DSCADDR")]
pub(crate) const CURRENT_DESCRIPTOR_PHYSICAL_ADDRESS_REGISTER: u32 = 0x094;

/// **Current Buffer Descriptor Address Register** (OpenBSD's `SDMMC_BUFADDR`, the databook's
/// `BUFADDR`, offset `0x098` with 32-bit addressing): the buffer address the IDMAC is on.
///
/// Name: provisional. The databook's register, spelled out; the address is physical.
#[doc(alias = "BUFADDR")]
pub(crate) const CURRENT_BUFFER_PHYSICAL_ADDRESS_REGISTER: u32 = 0x098;

/// **Raw Interrupt Status Register** (OpenBSD's `SDMMC_RINTSTS`): write one to clear. The matrix
/// reads it straight after each read, for its transcript, and [`TransferWatch`] times its bits.
const RAW_INTERRUPT_STATUS_REGISTER: u32 = 0x044;

/// **Data transfer over** (OpenBSD's `SDMMC_RINTSTS_DTO`, `RINTSTS` bit 3): the data phase ended.
const RAW_INTERRUPT_DATA_TRANSFER_OVER: u32 = 1 << 3;

/// **Automatic command done** (OpenBSD's `SDMMC_RINTSTS_ACD`, `RINTSTS` bit 14): the `CMD12` the
/// controller sends itself after a multi-block transfer was answered.
const RAW_INTERRUPT_AUTOMATIC_COMMAND_DONE: u32 = 1 << 14;

/// **Data busy** (OpenBSD's `SDMMC_STATUS_DATA_BUSY`, `STATUS` bit 9): the card holds `DAT0` low.
const STATUS_DATA_BUSY: u32 = 1 << 9;

/// **Command Register** (OpenBSD's `SDMMC_CMD`, offset `0x02c`): writing it with the start bit
/// (31) set sends the command in bits 5:0, or with bit 21 set only loads new clock settings.
const COMMAND_REGISTER: u32 = 0x02c;
/// The start bit of [`COMMAND_REGISTER`] (OpenBSD's `SDMMC_CMD_START`).
const COMMAND_START: u32 = 1 << 31;
/// The update-clock-only bit of [`COMMAND_REGISTER`] (OpenBSD's `SDMMC_CMD_UPDATE_CLOCK_ONLY`).
const COMMAND_UPDATE_CLOCK_REGISTERS_ONLY: u32 = 1 << 21;

/// **Timeout Register** (OpenBSD's `SDMMC_TMOUT`, the databook's `TMOUT`, offset `0x014`): the data
/// read timeout in card clocks in bits 31:8, the response timeout in card clocks in bits 7:0. The
/// driver's reset writes [`WORKING_TIMEOUT`] there and nothing rewrites it. This is the one
/// register the bench writes, and only [`run_recovery_step`] writes it.
///
/// Name: provisional. The databook's register, spelled out, as the driver's own private copy is.
#[doc(alias = "TMOUT")]
pub(crate) const TIMEOUT_REGISTER: u32 = 0x014;

/// **The timeout word the driver's reset leaves**: every bit set, the longest data and response
/// timeouts the register holds.
///
/// Name: provisional. The word the card works with.
pub(crate) const WORKING_TIMEOUT: u32 = 0xffff_ffff;

/// **The timeout word that forces the failed read**: a data read timeout of one card clock (bits
/// 31:8 = 1) and the response timeout unchanged (bits 7:0 = `0xff`), so the command and its
/// response go through and only the data phase times out.
///
/// Name: provisional. The word the recovery step injects.
pub(crate) const INJECTED_TIMEOUT: u32 = (1 << 8) | 0xff;

/// **FIFO full** (`STATUS_FIFO_FULL`, the databook's `fifo_full`, which `dwmmc-host` keeps): the
/// FIFO is full.
#[cfg(feature = "storage_read_matrix")]
const STATUS_QUEUE_FULL: u32 = 1 << 3;

/// **FIFO count** (OpenBSD's `SDMMC_STATUS_FIFO_COUNT`, the databook's `fifo_count`): how many FIFO
/// words are filled, bits 29:17 of `STATUS_REGISTER`.
pub(crate) const fn queue_count(status: u32) -> u32 {
    (status >> 17) & 0x1fff
}

/// **Where the data FIFO is**, given `VERID`: the databook puts it at `0x200` from release 2.40a
/// and at `0x100` before, and Linux's `dw_mci_probe` makes the same test. OpenBSD assumes `0x200`.
/// The driver makes the same choice; this copy only prints it.
///
/// Name: provisional. The FIFO's offset, named `queue` as the driver names the FIFO.
#[doc(alias = "fifo")]
pub(crate) const fn queue_offset(version_id: u32) -> u32 {
    if version_id & 0xffff < 0x240a {
        0x100
    } else {
        0x200
    }
}

/// **The FIFO's width in bytes**, from `HCON` bits 9:7 (the databook's `H_DATA_WIDTH`, OpenBSD's
/// `SDMMC_HCON_DATA_WIDTH`): 0 is 16-bit, 1 is 32-bit, 2 is 64-bit, `None` for anything else.
///
/// Name: provisional. The FIFO's width; the unit is spelled out.
#[doc(alias = "SDMMC_HCON_DATA_WIDTH")]
pub(crate) const fn queue_width_bytes(hardware_configuration: u32) -> Option<u32> {
    match (hardware_configuration >> 7) & 0x7 {
        0 => Some(2),
        1 => Some(4),
        2 => Some(8),
        _ => None,
    }
}

/// **Does the IDMAC use 64-bit addresses?** `HCON` bit 27 (the databook's `ADDR_CONFIG`, OpenBSD's
/// `SDMMC_HCON_DMA64`). It moves every IDMAC register from `0x88` up, so the offsets above hold
/// only while it is clear, as it is on the JH7110.
///
/// Name: provisional. A question, as the driver's own private copy is.
#[doc(alias = "SDMMC_HCON_DMA64")]
pub(crate) const fn uses_64_bit_direct_memory_access(hardware_configuration: u32) -> bool {
    hardware_configuration & (1 << 27) != 0
}

/// **The FIFO depth the driver uses, in 32-bit words**: `asked` (the tree's `fifo-depth`) when it is
/// nonzero, else `FIFOTH`'s receive watermark (bits 27:16, the databook's `RX_WMark`, reset to
/// `depth - 1`) plus one. This is the rule `HostController::new` applies, copied so a transcript
/// can print the depth; the driver does not report it.
///
/// Name: provisional. The depth in words, as the driver's `new` argument is named.
pub(crate) const fn queue_depth_words(asked: Option<u32>, queue_threshold: u32) -> u32 {
    match asked {
        Some(d) if d > 0 => d,
        _ => ((queue_threshold >> 16) & 0xfff) + 1,
    }
}

/// **The transfer clock, in hertz**: the SD Physical Layer Simplified Specification's default
/// speed ceiling, 25 megahertz, which is the rate `sd::identify` leaves a card at. The driver keeps
/// its own copy private.
///
/// Name: provisional. The driver's name for the same rate; the unit is spelled out.
#[cfg(any(test, feature = "storage_read_matrix"))]
pub(crate) const TRANSFER_HERTZ: u32 = 25_000_000;

/// The first used partition's start, or `None` when nothing is partitioned.
fn first_partition_start_of(master_boot_record: MasterBootRecord) -> Option<u32> {
    master_boot_record
        .entries
        .iter()
        .filter(|e| e.is_used())
        .map(|e| e.start)
        .min()
}

/// How many sectors the write test uses at most: 4 KiB, one multi-block command each way.
///
/// Name: ratified 2026-11-03 (UTC), #3141. The most sectors the write test uses; the maximum is spelled out. Renamed from `SCRATCH_SECTORS`.
pub const MAXIMUM_SCRATCH_SECTORS: u32 = 8;

/// What the read-only probe found.
///
/// Name: ratified 2026-11-03 (UTC), #3141. What the read-only probe found, named for the probe that returns it. Renamed from `ReadReport`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOnlyProbeReport {
    /// The card, identified.
    pub card: Card,
    /// Sector 0, parsed, if it holds an MBR.
    #[doc(alias = "mbr")]
    pub master_boot_record: Option<MasterBootRecord>,
    /// The first partition's first sector ends in `55 aa` (a FAT boot sector does).
    pub partition_boot_signature: bool,
    /// The first partition's first sector's bytes 82..90 (FAT32's `"FAT32   "` file system
    /// type), for the transcript.
    pub file_system_type: [u8; 8],
    /// The block the timed read started at: the first partition's, or 0 without one.
    pub timed_from: u64,
    /// Blocks read in the timed sequential read.
    pub timed_blocks: u64,
    /// Microseconds the timed read took.
    pub timed_microseconds: u64,
}

/// Where the read-only probe stopped.
///
/// Name: ratified 2026-11-03 (UTC), #3141. Where the read-only probe stopped, named for the probe. Renamed from `ReadFailure`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyProbeFailure {
    /// Identification failed.
    Initialization(InitializationError),
    /// A read failed: the block and the error.
    Read(u64, BlockTransferError),
}

impl core::fmt::Display for ReadOnlyProbeFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Initialization(e) => write!(f, "identification failed: {e}"),
            Self::Read(block, e) => write!(f, "reading block {block} failed: {e}"),
        }
    }
}

impl core::error::Error for ReadOnlyProbeFailure {}

/// **The read-only probe.** `buffer` is the transfer buffer (a whole number of blocks; the timed
/// read moves `buffer.len()` bytes per command), `timed_blocks` how many blocks to time.
///
/// # Errors
///
/// The first step that failed.
///
/// Name: ratified 2026-11-03 (UTC), #3141. The function that runs the read-only probe; a verb phrase says that it acts on the card. Renamed from `read_only`.
pub fn run_read_only_probe<R: RegisterWindowAndClock, D: DirectMemoryAccessRegion>(
    host: &mut HostController<R, D>,
    bus_width: u8,
    buffer: &mut [u8],
    timed_blocks: u64,
) -> Result<ReadOnlyProbeReport, ReadOnlyProbeFailure> {
    let card = sd::identify(host, maximum_bus_width(bus_width))
        .map_err(ReadOnlyProbeFailure::Initialization)?;
    let mut sector = [[0u8; BLOCK_BYTES]];
    sd::read_blocks(host, &card, 0, &mut sector).map_err(|e| ReadOnlyProbeFailure::Read(0, e))?;
    let master_boot_record = MasterBootRecord::parse(&sector[0]);
    let first = master_boot_record
        .and_then(first_partition_start_of)
        .map_or(0, u64::from);
    let mut partition_boot_signature = false;
    let mut file_system_type = [0u8; 8];
    if first != 0 {
        sd::read_blocks(host, &card, first, &mut sector)
            .map_err(|e| ReadOnlyProbeFailure::Read(first, e))?;
        partition_boot_signature = sector[0][510..512] == [0x55, 0xaa];
        file_system_type.copy_from_slice(&sector[0][82..90]);
    }
    let (timed, timed_microseconds) = timed_read(host, &card, first, buffer, timed_blocks)?;
    Ok(ReadOnlyProbeReport {
        card,
        master_boot_record,
        partition_boot_signature,
        file_system_type,
        timed_from: first,
        timed_blocks: timed,
        timed_microseconds,
    })
}

/// **The timed sequential read**: up to `timed_blocks` blocks from `first`, `buffer.len()` bytes a
/// command, stopping before the card's end. Returns the blocks read and the microseconds taken.
fn timed_read<R: RegisterWindowAndClock, D: DirectMemoryAccessRegion>(
    host: &mut HostController<R, D>,
    card: &Card,
    first: u64,
    buffer: &mut [u8],
    timed_blocks: u64,
) -> Result<(u64, u64), ReadOnlyProbeFailure> {
    let (buffer, rest) = buffer.as_chunks_mut::<BLOCK_BYTES>();
    debug_assert!(rest.is_empty(), "the transfer buffer is whole blocks");
    let per = buffer.len() as u64;
    let mut timed = 0u64;
    let start = host.registers_mut().now_microseconds();
    if per > 0 {
        while timed < timed_blocks && first + timed + per <= card.blocks() {
            sd::read_blocks(host, card, first + timed, buffer)
                .map_err(|e| ReadOnlyProbeFailure::Read(first + timed, e))?;
            timed += per;
        }
    }
    Ok((
        timed,
        host.registers_mut().now_microseconds().wrapping_sub(start),
    ))
}

/// What the IDMAC's half of the read-only probe found.
///
/// Name: ratified 2026-11-02 (UTC), #3092. `idmac` and the names built on it spell out
/// `internal_direct_memory_access`; the databook's `idmac` is kept as `doc(alias = "idmac")`.
#[doc(alias = "idmac")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InternalDirectMemoryAccessReport {
    /// The first transfer's bytes are the polled host's for the same blocks.
    pub matches: bool,
    /// Blocks read in the timed sequential read.
    pub timed_blocks: u64,
    /// Microseconds the timed read took.
    pub timed_microseconds: u64,
}

/// **The IDMAC's half of the read-only probe**, on a host
/// `HostController::with_internal_direct_memory_access` made from the one [`run_read_only_probe`] ran on and reported
/// `report`. `reference` is the polled host's read of `reference.len()` bytes from
/// `report.timed_from`; the same blocks are read through the IDMAC and compared, then
/// [`run_read_only_probe`]'s timed read runs again from there in `buffer.len()`-byte commands, so the two
/// rates differ only in the data path.
///
/// # Errors
///
/// The read that failed.
///
/// Name: ratified 2026-11-02 (UTC), #3092. `idmac` and the names built on it spell out
/// `internal_direct_memory_access`; the databook's `idmac` is kept as `doc(alias = "idmac")`.
#[doc(alias = "idmac")]
pub fn internal_direct_memory_access_read<
    R: RegisterWindowAndClock,
    D: DirectMemoryAccessRegion,
>(
    host: &mut HostController<R, D>,
    report: &ReadOnlyProbeReport,
    reference: &[u8],
    buffer: &mut [u8],
    timed_blocks: u64,
) -> Result<InternalDirectMemoryAccessReport, ReadOnlyProbeFailure> {
    let (card, first) = (&report.card, report.timed_from);
    debug_assert!(
        reference.len().is_multiple_of(BLOCK_BYTES) && buffer.len().is_multiple_of(BLOCK_BYTES),
        "the reference and the transfer buffer are whole blocks"
    );
    let n = reference.len().min(buffer.len()) / BLOCK_BYTES * BLOCK_BYTES;
    sd::read_blocks(
        host,
        card,
        first,
        buffer[..n].as_chunks_mut::<BLOCK_BYTES>().0,
    )
    .map_err(|e| ReadOnlyProbeFailure::Read(first, e))?;
    // A reference shorter than a block never gets here: a read of no blocks is refused as `NoBlocks`.
    let matches = buffer[..n] == reference[..n];
    let (timed_blocks, timed_microseconds) = timed_read(host, card, first, buffer, timed_blocks)?;
    Ok(InternalDirectMemoryAccessReport {
        matches,
        timed_blocks,
        timed_microseconds,
    })
}

/// The byte the write test puts at offset `i` of the sector at `logical_block_address`: never
/// constant across a sector, different for each sector, so a write that lands one sector off or
/// repeats a block is seen on readback.
///
/// Name: ratified 2026-11-03 (UTC), #3141. The byte of the pattern the write test puts in a scratch sector. Renamed from `pattern`.
#[must_use]
pub const fn scratch_pattern_byte(logical_block_address: u64, i: usize) -> u8 {
    (i as u8).wrapping_mul(31)
        ^ (logical_block_address as u8).wrapping_mul(7)
        ^ 0x5a
        ^ (i >> 8) as u8
}

/// How the scratch write test ended.
///
/// Name: ratified 2026-11-03 (UTC), #3141. The verdict of the scratch write test, named for the test. Renamed from `WriteVerdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScratchWriteVerdict {
    /// No MBR, a GPT disk, or no gap before the first partition: nothing was written.
    Refused,
    /// A buffer is shorter than the scratch range: nothing was read or written.
    BufferTooShort,
    /// The pattern was written, read back intact, and the original contents written back and read
    /// back intact: `(first sector, count, the original was all zero)`.
    Verified(u32, u32, bool),
    /// The pattern did not read back: the first wrong sector. The original was written back.
    PatternMismatch(u64),
    /// The original did not read back after it was restored: the first wrong sector. This is the
    /// one verdict that leaves the scratch range changed, and it is inside the gap no partition
    /// owns.
    RestoreMismatch(u64),
    /// A command failed: which phase (0 read original, 1 write pattern, 2 read pattern, 3 write
    /// original, 4 read original back) and the error.
    Failed(u8, BlockTransferError),
}

/// **The scratch write test.** `master_boot_record` is what [`run_read_only_probe`] parsed from this card;
/// `original` and `scratch` are two buffers of at least [`MAXIMUM_SCRATCH_SECTORS`] blocks.
///
/// Name: ratified 2026-11-03 (UTC), #3141. The function that runs the scratch write test; a verb phrase says that it acts on the card. Renamed from `scratch_write`.
pub fn run_scratch_write_test<R: RegisterWindowAndClock, D: DirectMemoryAccessRegion>(
    host: &mut HostController<R, D>,
    card: &Card,
    master_boot_record: Option<&MasterBootRecord>,
    original: &mut [u8],
    scratch: &mut [u8],
) -> ScratchWriteVerdict {
    let Some((first, count)) =
        master_boot_record.and_then(|m| m.scratch_sector_range(MAXIMUM_SCRATCH_SECTORS))
    else {
        return ScratchWriteVerdict::Refused;
    };
    let blocks = count as usize;
    let original = original.as_chunks_mut::<BLOCK_BYTES>().0;
    let scratch = scratch.as_chunks_mut::<BLOCK_BYTES>().0;
    // Checked before any command goes out.
    if original.len() < blocks || scratch.len() < blocks {
        return ScratchWriteVerdict::BufferTooShort;
    }
    let logical_block_address = u64::from(first);
    let (original, scratch) = (&mut original[..blocks], &mut scratch[..blocks]);
    if let Err(e) = sd::read_blocks(host, card, logical_block_address, original) {
        return ScratchWriteVerdict::Failed(0, e);
    }
    let blank = original.as_flattened().iter().all(|&b| b == 0);
    for (s, block) in scratch.iter_mut().enumerate() {
        for (i, b) in block.iter_mut().enumerate() {
            *b = scratch_pattern_byte(logical_block_address + s as u64, i);
        }
    }
    let mut verdict = None;
    if let Err(e) = sd::write_blocks(host, card, logical_block_address, scratch) {
        verdict = Some(ScratchWriteVerdict::Failed(1, e));
    } else {
        let mut back = [[0u8; BLOCK_BYTES]];
        for s in 0..u64::from(count) {
            if let Err(e) = sd::read_blocks(host, card, logical_block_address + s, &mut back) {
                verdict = Some(ScratchWriteVerdict::Failed(2, e));
                break;
            }
            if back[0] != scratch[s as usize] {
                verdict = Some(ScratchWriteVerdict::PatternMismatch(
                    logical_block_address + s,
                ));
                break;
            }
        }
    }
    // Whatever happened, put back what was there.
    if let Err(v) = restore_scratch(host, card, logical_block_address, original, scratch) {
        return v;
    }
    verdict.unwrap_or(ScratchWriteVerdict::Verified(first, count, blank))
}

/// **Put `original` back at `logical_block_address` and prove it**: write it, read the range into
/// `scratch` (the same number of blocks), and compare. The last two phases of
/// [`run_scratch_write_test`], which [`run_busy_step`] ends with too.
///
/// # Errors
///
/// [`ScratchWriteVerdict::Failed`] with phase 3 (the write) or 4 (the read back), or
/// [`ScratchWriteVerdict::RestoreMismatch`] naming the first sector that did not read back.
fn restore_scratch<R: RegisterWindowAndClock, D: DirectMemoryAccessRegion>(
    host: &mut HostController<R, D>,
    card: &Card,
    logical_block_address: u64,
    original: &[[u8; BLOCK_BYTES]],
    scratch: &mut [[u8; BLOCK_BYTES]],
) -> Result<(), ScratchWriteVerdict> {
    if let Err(e) = sd::write_blocks(host, card, logical_block_address, original) {
        return Err(ScratchWriteVerdict::Failed(3, e));
    }
    if let Err(e) = sd::read_blocks(host, card, logical_block_address, scratch) {
        return Err(ScratchWriteVerdict::Failed(4, e));
    }
    if let Some(s) = scratch
        .iter()
        .zip(original.iter())
        .position(|(a, b)| a != b)
    {
        return Err(ScratchWriteVerdict::RestoreMismatch(
            logical_block_address + s as u64,
        ));
    }
    Ok(())
}

/// **A register window that times a transfer's end and counts the stops the driver sends**, for
/// [`run_recovery_step`] and [`run_busy_step`]. It changes nothing it passes through. After
/// [`TransferWatch::arm`] it keeps, from the inner window's clock:
///
/// - when the host wrote its last word to the data queue (any write at or above the queue's
///   offset, before the transfer is over);
/// - when a `RINTSTS` read first showed data transfer over (`DTO`), and first showed automatic
///   command done (`ACD`);
/// - when a `STATUS` read first showed `DAT0` released, once `DTO` was seen;
/// - how many `CMD12` the host started, so a transcript can say whether the driver stopped the card
///   itself.
///
/// These are the times the driver's own polls saw, so each is late by up to one poll; the busy step
/// prints how it uses them.
///
/// Name: provisional. A window that watches one transfer.
pub struct TransferWatch<R: RegisterWindowAndClock> {
    inner: R,
    /// Where the data queue starts: writes there and above are data words.
    queue_offset: u32,
    /// `CMD12` starts seen since [`TransferWatch::arm`].
    stops_started: u32,
    last_queue_write: Option<u64>,
    transfer_over: Option<u64>,
    automatic_stop_done: Option<u64>,
    released: Option<u64>,
}

impl<R: RegisterWindowAndClock> TransferWatch<R> {
    /// Watch `inner`, whose data queue is at `queue_offset` (the queue offset its `VERID` implies).
    ///
    /// Name: provisional. The constructor.
    pub const fn new(inner: R, queue_offset: u32) -> Self {
        Self {
            inner,
            queue_offset,
            stops_started: 0,
            last_queue_write: None,
            transfer_over: None,
            automatic_stop_done: None,
            released: None,
        }
    }

    /// Say where the data queue starts, once the controller's `VERID` is known.
    ///
    /// Name: provisional. Setting the queue offset.
    pub fn set_queue_offset(&mut self, queue_offset: u32) {
        self.queue_offset = queue_offset;
    }

    /// Forget everything seen so far and watch the next transfer.
    ///
    /// Name: provisional. Arming the watch for one transfer.
    pub fn arm(&mut self) {
        self.stops_started = 0;
        self.last_queue_write = None;
        self.transfer_over = None;
        self.automatic_stop_done = None;
        self.released = None;
    }

    /// The `CMD12` the host started since [`TransferWatch::arm`].
    ///
    /// Name: provisional. The count of stops started.
    #[must_use]
    pub const fn stops_started(&self) -> u32 {
        self.stops_started
    }

    /// The busy the last transfer showed, or `None` when the watch did not see it end: no data
    /// word, no `DTO`, or no release after it.
    ///
    /// Name: provisional. The sample the watch took.
    #[must_use]
    pub fn sample(&self) -> Option<BusySample> {
        let released = self.released?;
        let since = |t: u64| released.saturating_sub(t);
        Some(BusySample {
            after_last_word: since(self.last_queue_write?),
            after_transfer_over: since(self.transfer_over?),
            after_automatic_stop: self.automatic_stop_done.map(since),
        })
    }
}

impl<R: RegisterWindowAndClock> RegisterWindowAndClock for TransferWatch<R> {
    fn read(&mut self, offset: u32) -> u32 {
        let v = self.inner.read(offset);
        if offset == RAW_INTERRUPT_STATUS_REGISTER {
            if v & RAW_INTERRUPT_DATA_TRANSFER_OVER != 0 && self.transfer_over.is_none() {
                self.transfer_over = Some(self.inner.now_microseconds());
            }
            if v & RAW_INTERRUPT_AUTOMATIC_COMMAND_DONE != 0 && self.automatic_stop_done.is_none() {
                self.automatic_stop_done = Some(self.inner.now_microseconds());
            }
        } else if offset == STATUS_REGISTER
            && v & STATUS_DATA_BUSY == 0
            && self.transfer_over.is_some()
            && self.released.is_none()
        {
            self.released = Some(self.inner.now_microseconds());
        }
        v
    }

    fn write(&mut self, offset: u32, value: u32) {
        self.inner.write(offset, value);
        if offset == COMMAND_REGISTER
            && value & COMMAND_START != 0
            && value & COMMAND_UPDATE_CLOCK_REGISTERS_ONLY == 0
            && value & 0x3f == u32::from(command::STOP_TRANSMISSION)
        {
            self.stops_started += 1;
        } else if offset >= self.queue_offset && self.transfer_over.is_none() {
            self.last_queue_write = Some(self.inner.now_microseconds());
        }
    }

    fn now_microseconds(&mut self) -> u64 {
        self.inner.now_microseconds()
    }
}

/// **The card's state in an R1 card status**: `CURRENT_STATE`, bits 12:9 (SD Physical Layer
/// Simplified Specification section 4.10.1, `JESD84-B51` section 6.13).
///
/// Name: provisional. The state, read from the status.
#[must_use]
pub const fn card_state_from_status(card_status: u32) -> u32 {
    (card_status >> 9) & 0xf
}

/// **The transfer state** (`tran`): selected, no data moving. Where a card must be after a read.
///
/// Name: provisional. The specification's state, spelled out.
pub const TRANSFER_STATE: u32 = 4;

/// **The specification's short name for a card state** from [`card_state_from_status`]: `data`
/// (sending) and `rcv` (receiving) are the states a missing `CMD12` leaves a card in.
///
/// Name: provisional. The name of a state.
#[must_use]
pub const fn card_state_name(state: u32) -> &'static str {
    match state {
        0 => "idle",
        1 => "ready",
        2 => "ident",
        3 => "stby",
        TRANSFER_STATE => "tran",
        5 => "data",
        6 => "rcv",
        7 => "prg",
        8 => "dis",
        9 => "btst",
        10 => "slp",
        _ => "reserved",
    }
}

/// How the recovery step ended.
///
/// Name: provisional. The verdict of the recovery step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryVerdict {
    /// The injected read failed with `Data` or `DataTimeout`, the card then reported the transfer
    /// state, and the same blocks read back as before.
    Recovered,
    /// The injected read failed as it should, and the card was then not in the transfer state, or
    /// the read after it failed or differed.
    NotRecovered,
    /// The read did not fail with `Data` or `DataTimeout`, so nothing was tested. Never a pass.
    NotInjected,
}

/// **The recovery verdict**, from whether the injected read failed in its data phase, the state
/// `CMD13` reported (`None` if it failed) and whether the read after matched (`None` if it
/// failed).
///
/// Name: provisional. Choosing the verdict.
#[must_use]
pub const fn recovery_verdict(
    injected: bool,
    state: Option<u32>,
    read_again_matches: Option<bool>,
) -> RecoveryVerdict {
    match (injected, state, read_again_matches) {
        (false, _, _) => RecoveryVerdict::NotInjected,
        (true, Some(TRANSFER_STATE), Some(true)) => RecoveryVerdict::Recovered,
        _ => RecoveryVerdict::NotRecovered,
    }
}

/// Whether a read's error is a data-phase failure, the kind after which the driver must stop the
/// card: `Some` of `RINTSTS` at the failure, else `None`.
const fn data_phase_status(result: &Result<(), BlockTransferError>) -> Option<u32> {
    match result {
        Err(BlockTransferError::Host(
            HostError::Data {
                raw_interrupt_status,
                ..
            }
            | HostError::DataTimeout {
                raw_interrupt_status,
                ..
            },
        )) => Some(*raw_interrupt_status),
        _ => None,
    }
}

/// What the recovery step saw.
///
/// Name: provisional. The report of the recovery step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Blocks in each read: the reference, the injected `CMD18` and the read after it.
    pub blocks: u64,
    /// What the injected read returned.
    pub injected: Result<(), BlockTransferError>,
    /// The controller's own `CMD12` had been answered when the injected read failed (`ACD` in its
    /// `RINTSTS`).
    pub automatic_stop_done: bool,
    /// The `CMD12` the driver started during the injected read.
    pub stops_sent: u32,
    /// The `CMD13` status after the read: the whole R1 word, or the error.
    pub status: Result<u32, HostError>,
    /// The read of the same blocks after the recovery matched the reference.
    pub read_again: Result<bool, BlockTransferError>,
    /// The verdict.
    pub verdict: RecoveryVerdict,
}

/// Where the recovery step stopped before it could inject anything.
///
/// Name: provisional. Why the recovery step did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStepFailure {
    /// Identification failed: on the eMMC socket, no module.
    Initialization(InitializationError),
    /// The buffers hold fewer than two blocks, so no multi-block read fits.
    TooFewBlocks,
    /// The reference read, before anything was changed, failed.
    Reference(BlockTransferError),
}

/// **The recovery step (P1-1), read-only.** Identifies the card, reads `reference.len()` bytes from
/// `logical_block_address` with the working settings, then makes the same multi-block read
/// (`CMD18`) fail in its data phase, puts the working settings back, asks the card its state with
/// `CMD13`, and reads the blocks again into `read_again` to compare.
///
/// **The injection** is a data read timeout of one card clock ([`INJECTED_TIMEOUT`] in
/// [`TIMEOUT_REGISTER`]). A card takes far longer than one clock to start sending a block, so the
/// controller reports a data read timeout (`DRTO`) before any data, which the driver returns as
/// `DataTimeout`. It was chosen over the alternatives because it needs no hand at the board, sends
/// no command that writes, and does not depend on this board's clock: pulling the card needs a
/// person, a card clock too fast for the bus fails with a CRC error only on some cards, and a forced
/// CRC error has no register. A `CMD18` is open-ended, so a card the driver does not stop stays in
/// the sending-data state (`data`), and the `CMD13` that follows tells the two apart. The response
/// timeout is left as it was, so the driver's own `CMD12` is answered normally.
///
/// # Errors
///
/// [`RecoveryStepFailure`], before anything was injected.
///
/// Name: provisional. The function that runs the recovery step; a verb phrase says that it acts on
/// the card.
pub fn run_recovery_step<R: RegisterWindowAndClock>(
    host: &mut HostController<TransferWatch<R>>,
    bus_width: u8,
    logical_block_address: u64,
    reference: &mut [u8],
    read_again: &mut [u8],
) -> Result<RecoveryReport, RecoveryStepFailure> {
    let card = sd::identify(host, maximum_bus_width(bus_width))
        .map_err(RecoveryStepFailure::Initialization)?;
    let blocks = reference.len().min(read_again.len()) / BLOCK_BYTES;
    if blocks < 2 {
        return Err(RecoveryStepFailure::TooFewBlocks);
    }
    let reference = &mut reference.as_chunks_mut::<BLOCK_BYTES>().0[..blocks];
    let read_again = &mut read_again.as_chunks_mut::<BLOCK_BYTES>().0[..blocks];
    sd::read_blocks(host, &card, logical_block_address, reference)
        .map_err(RecoveryStepFailure::Reference)?;

    host.registers_mut()
        .write(TIMEOUT_REGISTER, INJECTED_TIMEOUT);
    host.registers_mut().arm();
    let injected = sd::read_blocks(host, &card, logical_block_address, read_again);
    let stops_sent = host.registers_mut().stops_started();
    host.registers_mut()
        .write(TIMEOUT_REGISTER, WORKING_TIMEOUT);
    let failed_status = data_phase_status(&injected);

    let status = host
        .send_command(&Command::new(
            command::SEND_STATUS,
            u32::from(card.relative_card_address()) << 16,
            Response::R1,
        ))
        .map(|r| r[0]);
    // Every byte differs from the reference, so a read that moves nothing cannot match.
    for (a, r) in read_again.iter_mut().zip(reference.iter()) {
        for (a, r) in a.iter_mut().zip(r.iter()) {
            *a = !r;
        }
    }
    let read_again = sd::read_blocks(host, &card, logical_block_address, read_again)
        .map(|()| read_again == reference);
    let verdict = recovery_verdict(
        failed_status.is_some(),
        match status {
            Ok(s) => Some(card_state_from_status(s)),
            Err(_) => None,
        },
        match read_again {
            Ok(m) => Some(m),
            Err(_) => None,
        },
    );
    Ok(RecoveryReport {
        blocks: blocks as u64,
        injected,
        automatic_stop_done: matches!(failed_status, Some(s) if s & RAW_INTERRUPT_AUTOMATIC_COMMAND_DONE != 0),
        stops_sent,
        status,
        read_again,
        verdict,
    })
}

/// One write's busy, in microseconds, each measured to the first `STATUS` read that found `DAT0`
/// released.
///
/// Name: provisional. One sample of the busy step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusySample {
    /// From the host's last data word into the queue: the figure the verdict uses. It includes the
    /// words still in the queue crossing the bus and the card's CRC status, so it is an upper bound
    /// on the busy.
    pub after_last_word: u64,
    /// From the first `RINTSTS` read that showed `DTO`.
    pub after_transfer_over: u64,
    /// From the first `RINTSTS` read that showed the automatic `CMD12` answered: multi-block only.
    pub after_automatic_stop: Option<u64>,
}

/// The smallest, the median and the largest of some samples.
///
/// Name: provisional. A summary of the samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// The smallest.
    pub minimum: u64,
    /// The median: the middle one, or the mean of the middle two, rounded down.
    pub median: u64,
    /// The largest.
    pub maximum: u64,
}

/// **Summarize `samples`**, sorting them in place. `None` when there are none.
///
/// Name: provisional. Summarizing the samples.
#[must_use]
pub fn summarize(samples: &mut [u64]) -> Option<Summary> {
    samples.sort_unstable();
    let n = samples.len();
    let (&minimum, &maximum) = (samples.first()?, samples.last()?);
    let median = if n % 2 == 1 {
        samples[n / 2]
    } else {
        // The mean of the two middle samples without overflowing their sum.
        let (a, b) = (samples[n / 2 - 1], samples[n / 2]);
        a + (b - a) / 2
    };
    Some(Summary {
        minimum,
        median,
        maximum,
    })
}

/// How the busy step ended.
///
/// Name: provisional. The verdict of the busy step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyVerdict {
    /// Every write was measured and the largest busy is within the default busy deadline.
    WithinDefault {
        /// The largest busy, in microseconds.
        largest: u64,
        /// The default busy deadline, in microseconds.
        deadline: u64,
    },
    /// Every write was measured and the largest busy is past the default busy deadline.
    ExceedsDefault {
        /// The largest busy, in microseconds.
        largest: u64,
        /// The default busy deadline, in microseconds.
        deadline: u64,
    },
    /// A write failed, or one was not seen to end, so nothing is claimed.
    NotMeasured,
    /// The scratch range was not put back and read back intact. Never a pass.
    RestoreFailed,
}

/// **The busy verdict**: `largest` is the largest busy over every write, `None` when some write was
/// not measured; `restored` whether the scratch range read back as it was. The driver gives up
/// only when the wait is past the deadline, so a busy equal to it is within.
///
/// Name: provisional. Choosing the verdict.
#[must_use]
pub const fn busy_verdict(largest: Option<u64>, deadline: u64, restored: bool) -> BusyVerdict {
    match (restored, largest) {
        (false, _) => BusyVerdict::RestoreFailed,
        (true, None) => BusyVerdict::NotMeasured,
        (true, Some(largest)) if largest <= deadline => {
            BusyVerdict::WithinDefault { largest, deadline }
        }
        (true, Some(largest)) => BusyVerdict::ExceedsDefault { largest, deadline },
    }
}

/// **`part` as hundredths of a percent of `whole`**, rounded down, for a transcript that prints
/// `12.34%`; zero for a zero whole.
///
/// Name: provisional. A share in hundredths of a percent.
#[must_use]
pub const fn hundredths_of_percent(part: u64, whole: u64) -> u64 {
    match (part as u128 * 10_000).checked_div(whole as u128) {
        Some(h) if h <= u64::MAX as u128 => h as u64,
        Some(_) => u64::MAX,
        None => 0,
    }
}

/// How many writes of each kind the busy step times.
///
/// Name: provisional. The count of samples of each kind.
pub const BUSY_SAMPLES: usize = 8;

/// **The busy deadline while the busy step runs, in microseconds**: five seconds, five times the
/// default, so a busy past the default is measured rather than cut off. The data deadline is raised
/// to the same, in case the controller holds `DTO` until the card releases `DAT0`.
///
/// Name: provisional. The step's deadline; the unit is spelled out.
pub const BUSY_STEP_DEADLINE_MICROSECONDS: u64 = 5_000_000;

/// One kind of write's samples.
///
/// Name: provisional. The samples of one kind of write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusySeries {
    /// Sectors per write.
    pub sectors: u32,
    /// The samples taken, in order; only the first `taken` are filled.
    pub samples: [BusySample; BUSY_SAMPLES],
    /// How many writes were measured.
    pub taken: usize,
}

impl BusySeries {
    const fn new(sectors: u32) -> Self {
        Self {
            sectors,
            samples: [BusySample {
                after_last_word: 0,
                after_transfer_over: 0,
                after_automatic_stop: None,
            }; BUSY_SAMPLES],
            taken: 0,
        }
    }

    /// One figure of every sample taken, summarized; `None` with no sample, or when a sample lacks
    /// the figure.
    ///
    /// Name: provisional. Summarizing one figure.
    #[must_use]
    pub fn summarize(&self, figure: impl Fn(&BusySample) -> Option<u64>) -> Option<Summary> {
        let mut values = [0u64; BUSY_SAMPLES];
        for (v, s) in values.iter_mut().zip(&self.samples[..self.taken]) {
            *v = figure(s)?;
        }
        summarize(&mut values[..self.taken])
    }
}

/// Where the busy step stopped short.
///
/// Name: provisional. Why the busy step measured less than it meant to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyStepFailure {
    /// Identification failed.
    Initialization(InitializationError),
    /// Reading the partition table (sector 0) failed: nothing was written.
    ReadTable(BlockTransferError),
    /// No MBR, a GPT disk, or no gap before the first partition: nothing was written.
    Refused,
    /// A buffer is shorter than the scratch range: nothing was read or written.
    BufferTooShort,
    /// The scratch range has one sector, so no multi-block write fits; nothing was written.
    TooFewSectors,
    /// Reading what the scratch range held failed: nothing was written.
    ReadOriginal(BlockTransferError),
    /// A timed write failed: the sectors it wrote, which sample, and the error.
    Write(u32, usize, BlockTransferError),
    /// A timed write succeeded and the watch did not see it end: the sectors it wrote and which
    /// sample.
    NotSeen(u32, usize),
}

/// What the busy step saw.
///
/// Name: provisional. The report of the busy step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusyReport {
    /// The scratch range: first sector and count.
    pub range: (u32, u32),
    /// Single-block writes (`CMD24`).
    pub single: BusySeries,
    /// Multi-block writes of the whole range (`CMD25`, stopped by the controller's `CMD12`).
    pub multiple: BusySeries,
    /// Where the step stopped short, if it did.
    pub failure: Option<BusyStepFailure>,
    /// How the restore ended: `Ok` when the original was written back and read back intact;
    /// `Err(ScratchWriteVerdict::Refused)` when nothing was ever written, so nothing needed it.
    pub restore: Result<(), ScratchWriteVerdict>,
    /// The verdict.
    pub verdict: BusyVerdict,
}

/// **The busy step (P1-2), scratch range only.** Identifies the card, reads its partition table
/// (sector 0) to find the scratch range, reads what that range holds into `original`, then writes the scratch pattern [`BUSY_SAMPLES`] times one sector at a
/// time (`CMD24`, walking the range) and [`BUSY_SAMPLES`] times the whole range at once (`CMD25`),
/// timing each write's busy with the [`TransferWatch`], and ends as [`run_scratch_write_test`] does:
/// the original written back and read back into `scratch` and compared. Nothing outside
/// `MasterBootRecord::scratch_sector_range` is written, and nothing at all before the original
/// is read.
///
/// **The method.** Each figure runs to the first `STATUS` read that finds `DAT0` released, which is
/// the driver's own wait after the data phase; the watch only notes the times. The verdict's figure
/// starts at the host's last data word, so it is an upper bound: it also holds the bus time of the
/// words still queued and the card's CRC status. The transcript also prints the part after `DTO`,
/// and for multi-block writes after the automatic `CMD12` was answered. The method cannot separate
/// two things. In a multi-block write the card's programming of the last block and the R1b busy of
/// the `CMD12` are one stretch of `DAT0` held low, so the figure after the automatic `CMD12` is
/// both. And whether the controller raises `DTO` before or after the card releases `DAT0` decides
/// how the busy splits around `DTO`, which is why the verdict starts at the last word.
///
/// `original` and `scratch` hold at least [`MAXIMUM_SCRATCH_SECTORS`] blocks. `default_deadline` is the busy
/// deadline the verdict compares with, the driver's default; the step runs with
/// [`BUSY_STEP_DEADLINE_MICROSECONDS`] and sets the defaults back at the end.
///
/// Name: provisional. The function that runs the busy step; a verb phrase says that it acts on the
/// card.
pub fn run_busy_step<R: RegisterWindowAndClock>(
    host: &mut HostController<TransferWatch<R>>,
    bus_width: u8,
    original: &mut [u8],
    scratch: &mut [u8],
    default_deadline: u64,
) -> BusyReport {
    let mut report = BusyReport {
        range: (0, 0),
        single: BusySeries::new(1),
        multiple: BusySeries::new(0),
        failure: None,
        restore: Err(ScratchWriteVerdict::Refused),
        verdict: BusyVerdict::NotMeasured,
    };
    let stop = |mut report: BusyReport, failure| {
        report.failure = Some(failure);
        report
    };
    let card = match sd::identify(host, maximum_bus_width(bus_width)) {
        Ok(c) => c,
        Err(e) => return stop(report, BusyStepFailure::Initialization(e)),
    };
    let mut sector = [[0u8; BLOCK_BYTES]];
    if let Err(e) = sd::read_blocks(host, &card, 0, &mut sector) {
        return stop(report, BusyStepFailure::ReadTable(e));
    }
    let Some((first, count)) = MasterBootRecord::parse(&sector[0])
        .and_then(|m| m.scratch_sector_range(MAXIMUM_SCRATCH_SECTORS))
    else {
        return stop(report, BusyStepFailure::Refused);
    };
    report.range = (first, count);
    report.multiple.sectors = count;
    let blocks = count as usize;
    let original = original.as_chunks_mut::<BLOCK_BYTES>().0;
    let scratch = scratch.as_chunks_mut::<BLOCK_BYTES>().0;
    if original.len() < blocks || scratch.len() < blocks {
        return stop(report, BusyStepFailure::BufferTooShort);
    }
    if count < 2 {
        return stop(report, BusyStepFailure::TooFewSectors);
    }
    let logical_block_address = u64::from(first);
    let (original, scratch) = (&mut original[..blocks], &mut scratch[..blocks]);
    if let Err(e) = sd::read_blocks(host, &card, logical_block_address, original) {
        return stop(report, BusyStepFailure::ReadOriginal(e));
    }
    for (s, block) in scratch.iter_mut().enumerate() {
        for (i, b) in block.iter_mut().enumerate() {
            *b = scratch_pattern_byte(logical_block_address + s as u64, i);
        }
    }
    let mut deadlines = Deadlines::default();
    deadlines.busy_microseconds = BUSY_STEP_DEADLINE_MICROSECONDS;
    deadlines.data_microseconds = BUSY_STEP_DEADLINE_MICROSECONDS;
    host.set_deadlines(deadlines);

    let timed = |host: &mut HostController<TransferWatch<R>>,
                 series: &mut BusySeries,
                 at: usize,
                 n: usize|
     -> Result<(), BusyStepFailure> {
        host.registers_mut().arm();
        sd::write_blocks(
            host,
            &card,
            logical_block_address + at as u64,
            &scratch[at..at + n],
        )
        .map_err(|e| BusyStepFailure::Write(n as u32, series.taken, e))?;
        let sample = host
            .registers_mut()
            .sample()
            .ok_or(BusyStepFailure::NotSeen(n as u32, series.taken))?;
        series.samples[series.taken] = sample;
        series.taken += 1;
        Ok(())
    };
    let mut failure = None;
    for i in 0..BUSY_SAMPLES {
        if let Err(f) = timed(host, &mut report.single, i % blocks, 1) {
            failure = Some(f);
            break;
        }
    }
    if failure.is_none() {
        for _ in 0..BUSY_SAMPLES {
            if let Err(f) = timed(host, &mut report.multiple, 0, blocks) {
                failure = Some(f);
                break;
            }
        }
    }
    report.failure = failure;
    // Whatever happened, put back what was there.
    report.restore = restore_scratch(host, &card, logical_block_address, original, scratch);
    host.set_deadlines(Deadlines::default());

    let largest = if failure.is_none() {
        report.single.samples[..report.single.taken]
            .iter()
            .chain(&report.multiple.samples[..report.multiple.taken])
            .map(|s| s.after_last_word)
            .max()
    } else {
        None
    };
    report.verdict = busy_verdict(largest, default_deadline, report.restore.is_ok());
    report
}

#[cfg(feature = "storage_read_matrix")]
/// **A register window that remembers how full the queue got**: every `STATUS_REGISTER` read updates the
/// highest fill seen and counts the reads that found the queue full. It answers the multi-block
/// read diagnosis: whether the polled CPU falls behind the card.
///
/// Name: ratified 2026-11-02 (UTC), #3092. `fifo` becomes `queue` in every name this tree authors;
/// the databook's `fifo` is kept as `doc(alias = "fifo")`.
#[doc(alias = "fifo")]
pub struct QueueWatch<R: RegisterWindowAndClock> {
    inner: R,
    /// The highest `STATUS_REGISTER` queue count seen since the last [`QueueWatch::clear`].
    pub maximum_fill: u32,
    /// `STATUS_REGISTER` reads that found the FIFO-full flag set since the last [`QueueWatch::clear`].
    pub full_reads: u32,
}

#[cfg(feature = "storage_read_matrix")]
impl<R: RegisterWindowAndClock> QueueWatch<R> {
    /// Watch the queue of `inner`.
    ///
    /// Name: ratified 2026-11-02 (UTC), #3092. The constructor of the queue watch.
    pub const fn new(inner: R) -> Self {
        Self {
            inner,
            maximum_fill: 0,
            full_reads: 0,
        }
    }

    /// Start counting again.
    ///
    /// Name: ratified 2026-11-02 (UTC), #3092. The method that resets both counters.
    pub fn clear(&mut self) {
        self.maximum_fill = 0;
        self.full_reads = 0;
    }
}

#[cfg(feature = "storage_read_matrix")]
impl<R: RegisterWindowAndClock> RegisterWindowAndClock for QueueWatch<R> {
    fn read(&mut self, offset: u32) -> u32 {
        let v = self.inner.read(offset);
        if offset == STATUS_REGISTER {
            self.maximum_fill = self.maximum_fill.max(queue_count(v));
            if v & STATUS_QUEUE_FULL != 0 {
                self.full_reads += 1;
            }
        }
        v
    }
    fn write(&mut self, offset: u32, value: u32) {
        self.inner.write(offset, value);
    }
    fn now_microseconds(&mut self) -> u64 {
        self.inner.now_microseconds()
    }
}

#[cfg(feature = "storage_read_matrix")]
/// One multi-block read of the matrix: its card clock, length, outcome and what the queue did.
///
/// Name: ratified 2026-11-02 (UTC), #3092. One row of the matrix of multi-block reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatrixRow {
    /// The card clock asked for, in hertz.
    ///
    /// Name: ratified 2026-11-05 (UTC), #3276. The unit is spelled out.
    pub asked_hertz: u32,
    /// The card clock the divider gave, in hertz.
    ///
    /// Name: ratified 2026-11-05 (UTC), #3276. The unit is spelled out.
    pub card_hertz: u32,
    /// Blocks in the one `CMD18`.
    pub blocks: u32,
    /// What the read returned.
    pub result: Result<(), BlockTransferError>,
    /// Microseconds the read took.
    pub microseconds: u64,
    /// The highest queue fill seen during it, in words.
    pub maximum_fill: u32,
    /// `STATUS_REGISTER` reads that found the queue full.
    pub full_reads: u32,
    /// `STATUS_REGISTER`, `RINTSTS`, `TRANSFERRED_CARD_BYTE_COUNT_REGISTER` and `TRANSFERRED_HOST_BYTE_COUNT_REGISTER` read straight after it.
    pub after: [u32; 4],
}

#[cfg(feature = "storage_read_matrix")]
/// The card clocks the matrix reads at: the transfer rate and two halvings of it.
///
/// Name: ratified 2026-11-05 (UTC), #3276. The card clocks of the matrix; the unit is spelled out as
/// `HERTZ`.
pub const MATRIX_HERTZ: [u32; 3] = [TRANSFER_HERTZ, TRANSFER_HERTZ / 2, TRANSFER_HERTZ / 4];
#[cfg(feature = "storage_read_matrix")]
/// The `CMD18` lengths the matrix reads, in blocks.
///
/// Name: ratified 2026-11-02 (UTC), #3092. The `CMD18` lengths of the matrix, in blocks.
pub const MATRIX_BLOCKS: [u32; 4] = [2, 8, 32, 128];

#[cfg(feature = "storage_read_matrix")]
/// **Read the same blocks at each clock and length, re-identifying the card before every read**,
/// so a read that leaves the card mid-transfer cannot fail the next one. Read-only: `CMD18` from
/// `logical_block_address` and identification, nothing else. `buffer` holds at least the longest
/// read.
///
/// # Errors
///
/// Identification failing, which ends the matrix; a failed read is a row, not an error.
///
/// Name: ratified 2026-11-02 (UTC), #3092. The function that reads the whole matrix.
pub fn read_matrix<R: RegisterWindowAndClock>(
    host: &mut HostController<QueueWatch<R>>,
    bus_width: u8,
    logical_block_address: u64,
    buffer: &mut [u8],
    mut row: impl FnMut(MatrixRow),
) -> Result<(), InitializationError> {
    for &hertz in &MATRIX_HERTZ {
        for &blocks in &MATRIX_BLOCKS {
            let card = sd::identify(host, maximum_bus_width(bus_width))?;
            let card_hertz = host
                .set_clock(hertz)
                .map_err(InitializationError::Controller)?;
            let Some(dst) = buffer
                .as_chunks_mut::<BLOCK_BYTES>()
                .0
                .get_mut(..blocks as usize)
            else {
                continue;
            };
            host.registers_mut().clear();
            let start = host.registers_mut().now_microseconds();
            let result = sd::read_blocks(host, &card, logical_block_address, dst);
            let microseconds = host.registers_mut().now_microseconds().wrapping_sub(start);
            let watch = host.registers_mut();
            let after = [
                watch.inner.read(STATUS_REGISTER),
                watch.inner.read(RAW_INTERRUPT_STATUS_REGISTER),
                watch.inner.read(TRANSFERRED_CARD_BYTE_COUNT_REGISTER),
                watch.inner.read(TRANSFERRED_HOST_BYTE_COUNT_REGISTER),
            ];
            row(MatrixRow {
                asked_hertz: hertz,
                card_hertz,
                blocks,
                result,
                microseconds,
                maximum_fill: watch.maximum_fill,
                full_reads: watch.full_reads,
                after,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use test_and_set_lock::SpinLock;

    use super::*;

    #[cfg(feature = "storage_read_matrix")]
    /// `QueueWatch` is what says whether the VisionFive 2's queue filled: its peak and full count must come from
    /// `STATUS_REGISTER` alone, count every full read, and start again at `clear`.
    #[test_case]
    fn the_watch_counts_status_fill_and_nothing_else() {
        /// `STATUS_REGISTER` reads `status`; every other register reads all ones.
        struct Fixed {
            status: u32,
        }
        impl RegisterWindowAndClock for Fixed {
            fn read(&mut self, o: u32) -> u32 {
                if o == STATUS_REGISTER {
                    self.status
                } else {
                    u32::MAX
                }
            }
            fn write(&mut self, _: u32, _: u32) {}
            fn now_microseconds(&mut self) -> u64 {
                0
            }
        }
        // FIFO count in bits 29:17, the full flag in bit 3.
        let mut w = QueueWatch::new(Fixed { status: 5 << 17 });
        w.read(RAW_INTERRUPT_STATUS_REGISTER);
        assert_eq!((w.maximum_fill, w.full_reads), (0, 0));
        w.read(STATUS_REGISTER);
        assert_eq!((w.maximum_fill, w.full_reads), (5, 0));
        let mut w = QueueWatch::new(Fixed {
            status: (128 << 17) | STATUS_QUEUE_FULL,
        });
        w.read(STATUS_REGISTER);
        w.read(STATUS_REGISTER);
        assert_eq!((w.maximum_fill, w.full_reads), (128, 2));
        w.clear();
        assert_eq!((w.maximum_fill, w.full_reads), (0, 0));
    }

    /// The pattern, worked by hand for a few bytes:
    /// `i * 31 ^ logical_block_address * 7 ^ 0x5a ^ i >> 8`, each in eight bits. The `i >> 8` term is
    /// what makes a sector's two halves differ.
    #[test_case]
    fn the_write_pattern_is_the_formula_and_its_halves_differ() {
        assert_eq!(scratch_pattern_byte(0, 0), 0x5a);
        assert_eq!(scratch_pattern_byte(0, 1), 31 ^ 0x5a);
        assert_eq!(scratch_pattern_byte(1, 0), 7 ^ 0x5a);
        assert_eq!(scratch_pattern_byte(3, 5), 155 ^ 21 ^ 0x5a);
        assert_eq!(scratch_pattern_byte(0, 256), 0x5a ^ 1);
        // Where the high term and the rest share a bit, it still XORs rather than ORs.
        assert_eq!(scratch_pattern_byte(0, 257), 31 ^ 0x5a ^ 1);
        assert!(
            (0..256)
                .map(|i| scratch_pattern_byte(9, i))
                .ne((256..512).map(|i| scratch_pattern_byte(9, i)))
        );
    }

    /// The failure prints a sentence naming the block.
    #[test_case]
    fn the_read_failure_names_its_block() {
        use core::fmt::Write;
        struct Text([u8; 128], usize);
        impl Write for Text {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                self.0[self.1..self.1 + s.len()].copy_from_slice(s.as_bytes());
                self.1 += s.len();
                Ok(())
            }
        }
        let mut t = Text([0; 128], 0);
        write!(
            t,
            "{}",
            ReadOnlyProbeFailure::Read(7, BlockTransferError::NoBlocks)
        )
        .unwrap();
        assert_eq!(
            &t.0[..t.1],
            b"reading block 7 failed: the buffer holds no block".as_slice()
        );
    }
    /// Sectors on the fake card: a 4 KiB card. The partition starts at sector 4, so the scratch
    /// range is sectors 1 to 3.
    const FAKE_SECTORS: usize = 8;
    const FAKE_BYTES: usize = FAKE_SECTORS * BLOCK_BYTES;
    const GAP_FIRST: u32 = 1;
    const GAP_COUNT: u32 = 3;
    const GAP_BYTES: usize = GAP_COUNT as usize * BLOCK_BYTES;

    /// Everything these tests hold that is sized in blocks: the card and the buffers the steps
    /// under test take. In a static, because the suite runs on the boot stack and the unoptimized
    /// build copies a value at every move, so on the stack these would be held several times over
    /// (`stack::report_high_water` holds the limit).
    struct Buffers {
        sectors: [u8; FAKE_BYTES],
        write_buffer: [u8; GAP_BYTES],
        original: [u8; GAP_BYTES + BLOCK_BYTES],
        scratch: [u8; GAP_BYTES + BLOCK_BYTES],
    }

    static BUFFERS: SpinLock<Buffers> = SpinLock::new(Buffers {
        sectors: [0; FAKE_BYTES],
        write_buffer: [0; GAP_BYTES],
        original: [0; GAP_BYTES + BLOCK_BYTES],
        scratch: [0; GAP_BYTES + BLOCK_BYTES],
    });

    /// What a buffer holds before a step fills it, a value no fake card holds: a
    /// gap's bytes are all zero or all odd.
    const STALE: u8 = 0xa6;

    /// Run `body` with `BUFFERS` to itself. The suite runs one test at a time, so a second holder
    /// is a bug in these tests and fails the one that asked.
    fn with_buffers(body: impl FnOnce(&mut Buffers)) {
        let mut buffers = BUFFERS
            .try_lock()
            .expect("two tests want the fake card's buffers");
        buffers.original.fill(STALE);
        buffers.scratch.fill(STALE);
        body(&mut buffers);
    }

    /// What the fake card holds before a test: odd (so never zero) and different for each sector,
    /// except sector 0, which is the master boot record, and the gap of a `blank` card, which is zero.
    fn original_byte(lba: usize, i: usize, blank: bool) -> u8 {
        let gap = (GAP_FIRST as usize..(GAP_FIRST + GAP_COUNT) as usize).contains(&lba);
        match lba {
            0 => table_sector(4)[i],
            _ if gap && blank => 0,
            _ => ((lba * 13 + i * 7) as u8) | 1,
        }
    }

    /// Sector 0 with one FAT32 partition starting at `start`.
    fn table_sector(start: u32) -> [u8; BLOCK_BYTES] {
        let mut s = [0u8; BLOCK_BYTES];
        s[446 + 4] = 0x0b;
        s[446 + 8..446 + 12].copy_from_slice(&start.to_le_bytes());
        s[446 + 12..446 + 16].copy_from_slice(&1000u32.to_le_bytes());
        s[510] = 0x55;
        s[511] = 0xaa;
        s
    }

    /// **A fake controller with a card behind it**: just the registers the polled data path of
    /// `HostController` reads and writes (the command, the responses, the raw interrupt status, the
    /// queue), `CMD13`, `CMD17`, `CMD18`, `CMD24` and `CMD25`, and a card that is an array. It
    /// answers identification as a standard-capacity SD card of `FAKE_SECTORS` sectors, addressed
    /// in bytes, because only the driver makes a `Card`. It is not the crate's simulator and models
    /// no timing or error bits beyond the faults. The faults are
    /// the ones the write test must report: a data command whose response carries an error, a write
    /// the card accepts and drops, and a write that lands with one sector damaged.
    struct FakeCard<'a> {
        sectors: &'a mut [u8; FAKE_BYTES],
        now: u64,
        control: u32,
        raw_interrupt_status: u32,
        byte_count: u32,
        argument: u32,
        /// `RESP0` to `RESP3`: a short response is word 0.
        response: [u32; 4],
        read_at: usize,
        read_end: usize,
        write_at: usize,
        write_length: usize,
        write_received: usize,
        write_buffer: &'a mut [u8; GAP_BYTES],
        /// Commands the host started, and how many were data commands and how many of those wrote.
        commands: usize,
        data_commands: usize,
        writes: usize,
        /// The lowest and one past the highest sector a write command landed on.
        written: Option<(usize, usize)>,
        /// The data command (counted from 0, reads and writes together) whose response carries an
        /// error in its status.
        fail_data_command: Option<usize>,
        /// The write command (counted from 0) the card accepts and discards.
        drop_write: Option<usize>,
        /// The write command, and the sector it holds, that lands with its first byte inverted.
        corrupt_write: Option<(usize, usize)>,
        /// `TMOUT`, as the host last wrote it.
        timeout: u32,
        /// The card's `CURRENT_STATE`, which `CMD13` reports.
        card_state: u32,
        /// `CMD12` the host started.
        stops: usize,
        /// The card does not leave the sending-data state on `CMD12`.
        ignores_stop: bool,
        /// A data read timeout shorter than the card's access time has no effect.
        timeout_ignored: bool,
        /// On a data read timeout the controller sends its own `CMD12`, as it does after a
        /// multi-block transfer that ends, and reports it answered.
        automatic_stop_on_timeout: bool,
        /// `STATUS` reads that show `DAT0` busy after each write lands.
        busy_reads: u32,
        busy_left: u32,
    }

    impl<'a> FakeCard<'a> {
        const COMMAND_START: u32 = 1 << 31;
        const CONTROL: u32 = 0x000;
        const BYTE_COUNT: u32 = 0x020;
        const ARGUMENT: u32 = 0x028;
        const COMMAND: u32 = 0x02c;
        const RESPONSE_0: u32 = 0x030;
        const RESPONSE_3: u32 = 0x03c;
        const RAW_INTERRUPT_STATUS: u32 = 0x044;
        const VERSION: u32 = 0x06c;
        const HARDWARE_CONFIGURATION: u32 = 0x070;
        /// Where the version in `VERSION` puts the queue.
        const QUEUE: u32 = 0x200;
        const COMMAND_DONE: u32 = 1 << 2;
        const TRANSFER_OVER: u32 = 1 << 3;
        const TRANSMIT_REQUEST: u32 = 1 << 4;
        const RECEIVE_REQUEST: u32 = 1 << 5;
        const AUTOMATIC_STOP_DONE: u32 = 1 << 14;
        const DATA_READ_TIMEOUT: u32 = 1 << 9;
        /// The card's access time, in card clocks: a data read timeout shorter than this fires.
        const ACCESS_CLOCKS: u32 = 100;
        /// An error bit in a response, one `sd::read_blocks` and `write_blocks` refuse.
        const STATUS_ERROR: u32 = 1 << 31;
        /// `ACMD41`'s answer: powered up (bit 31), no high-capacity bit, so a standard-capacity
        /// card addressed in bytes.
        const OPERATION_CONDITIONS: u32 = 1 << 31 | 0x00ff_8000;
        /// A version 1 CSD, `RESP0` first: `READ_BL_LEN` (bits 83:80) 9, `C_SIZE` (bits 73:62) 1
        /// and `C_SIZE_MULT` (bits 49:47) 0, so (1 + 1) * 2^2 = 8 blocks of 512 bytes.
        const CARD_SPECIFIC_DATA: [u32; 4] = [0, 1 << 30, 9 << 16, 0];

        fn new(
            sectors: &'a mut [u8; FAKE_BYTES],
            write_buffer: &'a mut [u8; GAP_BYTES],
            blank_gap: bool,
        ) -> FakeCard<'a> {
            for (at, b) in sectors.iter_mut().enumerate() {
                *b = original_byte(at / BLOCK_BYTES, at % BLOCK_BYTES, blank_gap);
            }
            FakeCard {
                sectors,
                now: 0,
                control: 0,
                raw_interrupt_status: 0,
                byte_count: 0,
                argument: 0,
                response: [0; 4],
                read_at: 0,
                read_end: 0,
                write_at: 0,
                write_length: 0,
                write_received: 0,
                write_buffer,
                commands: 0,
                data_commands: 0,
                writes: 0,
                written: None,
                fail_data_command: None,
                drop_write: None,
                corrupt_write: None,
                timeout: WORKING_TIMEOUT,
                card_state: TRANSFER_STATE,
                stops: 0,
                ignores_stop: false,
                timeout_ignored: false,
                automatic_stop_on_timeout: false,
                busy_reads: 0,
                busy_left: 0,
            }
        }

        /// Every sector is what `new` put there.
        fn is_untouched(&self, blank_gap: bool) -> bool {
            self.sectors
                .iter()
                .enumerate()
                .all(|(at, &b)| b == original_byte(at / BLOCK_BYTES, at % BLOCK_BYTES, blank_gap))
        }

        fn start_command(&mut self, index: u32) {
            self.commands += 1;
            self.raw_interrupt_status = Self::COMMAND_DONE;
            self.response = match index {
                // `CMD8` echoes the check pattern; `ACMD41` reports powered up.
                8 => [self.argument, 0, 0, 0],
                41 => [Self::OPERATION_CONDITIONS, 0, 0, 0],
                // `CMD3` gives relative card address 1; `CMD9` the CSD. `CMD2`'s CID is zeros.
                3 => [1 << 16, 0, 0, 0],
                9 => Self::CARD_SPECIFIC_DATA,
                13 => [self.card_state << 9, 0, 0, 0],
                _ => [0; 4],
            };
            if index == 12 {
                self.stops += 1;
                if !self.ignores_stop {
                    self.card_state = TRANSFER_STATE;
                }
            }
            let (n, data) = (self.data_commands, matches!(index, 17 | 18 | 24 | 25));
            if data {
                self.data_commands += 1;
                if self.fail_data_command == Some(n) {
                    self.response[0] = Self::STATUS_ERROR;
                }
            }
            // A standard-capacity card: the argument is a byte address.
            let at = self.argument as usize;
            match index {
                18 if self.timeout >> 8 < Self::ACCESS_CLOCKS && !self.timeout_ignored => {
                    // No block arrives in time: the card is left sending, unless stopped.
                    self.read_at = at;
                    self.read_end = at;
                    self.card_state = 5;
                    self.raw_interrupt_status |= Self::DATA_READ_TIMEOUT;
                    if self.automatic_stop_on_timeout {
                        self.raw_interrupt_status |= Self::AUTOMATIC_STOP_DONE;
                        self.card_state = TRANSFER_STATE;
                    }
                }
                17 | 18 => {
                    self.read_at = at;
                    self.read_end = at + self.byte_count as usize;
                }
                24 | 25 => {
                    self.write_at = at;
                    self.write_length = self.byte_count as usize;
                    self.write_received = 0;
                }
                _ => {}
            }
        }

        fn receive_word(&mut self, word: u32) {
            let at = self.write_received;
            self.write_buffer[at..at + 4].copy_from_slice(&word.to_le_bytes());
            self.write_received += 4;
            if self.write_received < self.write_length {
                return;
            }
            let n = self.writes;
            self.writes += 1;
            let first = self.write_at / BLOCK_BYTES;
            let count = self.write_length / BLOCK_BYTES;
            if self.drop_write != Some(n) {
                self.sectors[self.write_at..self.write_at + self.write_length]
                    .copy_from_slice(&self.write_buffer[..self.write_length]);
                if let Some((w, sector)) = self.corrupt_write
                    && w == n
                    && (first..first + count).contains(&sector)
                {
                    self.sectors[sector * BLOCK_BYTES] ^= 0xff;
                }
            }
            self.written = Some(match self.written {
                None => (first, first + count),
                Some((low, high)) => (low.min(first), high.max(first + count)),
            });
            self.raw_interrupt_status |= Self::TRANSFER_OVER | Self::AUTOMATIC_STOP_DONE;
            self.busy_left = self.busy_reads;
        }
    }

    impl RegisterWindowAndClock for FakeCard<'_> {
        fn read(&mut self, offset: u32) -> u32 {
            let reading = self.read_at < self.read_end;
            let writing = self.write_received < self.write_length;
            match offset {
                Self::CONTROL => self.control,
                Self::RESPONSE_0..=Self::RESPONSE_3 => {
                    self.response[((offset - Self::RESPONSE_0) / 4) as usize]
                }
                Self::RAW_INTERRUPT_STATUS => {
                    self.raw_interrupt_status
                        | if reading { Self::RECEIVE_REQUEST } else { 0 }
                        | if writing { Self::TRANSMIT_REQUEST } else { 0 }
                }
                // The queue count in bits 29:17: the words left to read, and none held when writing.
                STATUS_REGISTER => {
                    let busy = if self.busy_left > 0 {
                        self.busy_left -= 1;
                        STATUS_DATA_BUSY
                    } else {
                        0
                    };
                    ((((self.read_end - self.read_at) / 4) as u32) << 17) | busy
                }
                Self::VERSION => 0x240a,
                // A 32-bit queue.
                Self::HARDWARE_CONFIGURATION => 1 << 7,
                Self::QUEUE => {
                    let b = &self.sectors[self.read_at..self.read_at + 4];
                    let word = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    self.read_at += 4;
                    if self.read_at == self.read_end {
                        self.raw_interrupt_status |=
                            Self::TRANSFER_OVER | Self::AUTOMATIC_STOP_DONE;
                    }
                    word
                }
                _ => 0,
            }
        }

        fn write(&mut self, offset: u32, value: u32) {
            match offset {
                // The reset bits clear themselves.
                Self::CONTROL => self.control = value & !0b111,
                Self::BYTE_COUNT => self.byte_count = value,
                Self::ARGUMENT => self.argument = value,
                TIMEOUT_REGISTER => self.timeout = value,
                Self::RAW_INTERRUPT_STATUS => self.raw_interrupt_status &= !value,
                Self::COMMAND if value & Self::COMMAND_START != 0 => {
                    self.start_command(value & 0x3f);
                }
                Self::QUEUE => self.receive_word(value),
                _ => {}
            }
        }

        fn now_microseconds(&mut self) -> u64 {
            self.now += 1;
            self.now
        }
    }

    /// A controller over `fake` with a 128-word queue, and the card the driver identified behind
    /// it: `FAKE_SECTORS` sectors, four data lines. The command count starts again at zero after
    /// identification, so a test counts only the commands the step under test sent.
    fn host_over(fake: FakeCard<'_>) -> (HostController<FakeCard<'_>>, Card) {
        let (mut host, _) = HostController::new(fake, 50_000_000, Some(128)).unwrap();
        let card = sd::identify(&mut host, BusWidth::Four).unwrap();
        assert_eq!(card.blocks(), FAKE_SECTORS as u64);
        assert_eq!(card.bus_width(), BusWidth::Four);
        host.registers_mut().commands = 0;
        (host, card)
    }

    /// The table of the card `FakeCard::new` makes.
    fn table() -> Option<MasterBootRecord> {
        MasterBootRecord::parse(&table_sector(4))
    }

    /// Run the write test over `fake` with the first `GAP_BYTES` of each buffer, exactly the range,
    /// stale beforehand.
    fn write_test<'a>(
        fake: FakeCard<'a>,
        original: &mut [u8],
        scratch: &mut [u8],
    ) -> (ScratchWriteVerdict, FakeCard<'a>) {
        original.fill(STALE);
        scratch.fill(STALE);
        let (mut host, card) = host_over(fake);
        let verdict = run_scratch_write_test(
            &mut host,
            &card,
            table().as_ref(),
            &mut original[..GAP_BYTES],
            &mut scratch[..GAP_BYTES],
        );
        (verdict, host.into_registers())
    }

    /// A sector with no table in it.
    fn no_table() -> Option<MasterBootRecord> {
        MasterBootRecord::parse(&[0u8; BLOCK_BYTES])
    }

    /// A table whose first partition starts at sector 1.
    fn first_at_sector_one() -> Option<MasterBootRecord> {
        MasterBootRecord::parse(&table_sector(1))
    }

    /// A protective table.
    fn protective() -> Option<MasterBootRecord> {
        let mut sector = table_sector(2048);
        sector[446 + 4] = 0xee;
        MasterBootRecord::parse(&sector)
    }

    /// The test must write nothing when it has no gap: not with no table, not with a first
    /// partition at sector 1, and not with a protective table. It must also send no command at all.
    #[test_case]
    fn a_card_with_no_gap_is_refused_and_not_written() {
        with_buffers(|b| {
            for make_table in [no_table as fn() -> _, first_at_sector_one, protective] {
                let (mut host, card) =
                    host_over(FakeCard::new(&mut b.sectors, &mut b.write_buffer, false));
                let table = make_table();
                let verdict = run_scratch_write_test(
                    &mut host,
                    &card,
                    table.as_ref(),
                    &mut b.original[..GAP_BYTES],
                    &mut b.scratch[..GAP_BYTES],
                );
                let fake = host.into_registers();
                assert_eq!(verdict, ScratchWriteVerdict::Refused);
                assert_eq!(fake.commands, 0);
                assert!(fake.is_untouched(false));
            }
        });
    }

    /// The timed read says which block it stopped at: the start of the command that failed.
    #[test_case]
    fn the_timed_read_says_which_block_it_could_not_read() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.fail_data_command = Some(3);
            let (mut host, card) = host_over(fake);
            let failed = timed_read(&mut host, &card, 0, &mut b.original[..2 * BLOCK_BYTES], 16);
            assert!(matches!(
                failed,
                Err(ReadOnlyProbeFailure::Read(
                    6,
                    BlockTransferError::Status { .. }
                ))
            ));
            // Nothing is read once a command failed.
            assert_eq!(host.into_registers().data_commands, 4);
        });
    }

    /// The timed read stops before the card's end, and reads nothing with no buffer.
    #[test_case]
    fn the_timed_read_stops_at_the_card_end_and_an_empty_buffer_reads_nothing() {
        with_buffers(|b| {
            let (mut host, card) =
                host_over(FakeCard::new(&mut b.sectors, &mut b.write_buffer, false));
            // From sector 2, three commands of three sectors would pass the end; two fit.
            let (blocks, _) = timed_read(
                &mut host,
                &card,
                2,
                &mut b.original[..3 * BLOCK_BYTES],
                1000,
            )
            .unwrap();
            assert_eq!(blocks, 6);
            let (blocks, _) = timed_read(&mut host, &card, 0, &mut [], 1000).unwrap();
            assert_eq!(blocks, 0);
            assert_eq!(host.into_registers().data_commands, 2);
        });
    }

    /// A buffer shorter than the range is refused before any command goes out, for
    /// either buffer; a longer one is fine.
    #[test_case]
    fn the_write_test_refuses_buffers_too_small_for_its_range_before_touching_the_card() {
        with_buffers(|b| {
            for (original_len, scratch_len) in
                [(GAP_BYTES - BLOCK_BYTES, GAP_BYTES), (GAP_BYTES, 0)]
            {
                let (mut host, card) =
                    host_over(FakeCard::new(&mut b.sectors, &mut b.write_buffer, false));
                let verdict = run_scratch_write_test(
                    &mut host,
                    &card,
                    table().as_ref(),
                    &mut b.original[..original_len],
                    &mut b.scratch[..scratch_len],
                );
                assert_eq!(verdict, ScratchWriteVerdict::BufferTooShort);
                let fake = host.into_registers();
                assert_eq!(fake.commands, 0);
                assert!(fake.is_untouched(false));
            }
        });
    }

    /// Whichever of the five commands fails, the verdict names its phase and the error. The data
    /// commands in order: 0 reads the original, 1 writes the pattern, then one read of each
    /// sector, then the write of the original and its read back.
    #[test_case]
    fn the_write_test_names_the_phase_that_failed() {
        with_buffers(|b| {
            let count = GAP_COUNT as usize;
            let ordinals = [0, 1, 2, 2 + count, 3 + count];
            for (phase, ordinal) in ordinals.into_iter().enumerate() {
                let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
                fake.fail_data_command = Some(ordinal);
                let (verdict, fake) = write_test(fake, &mut b.original, &mut b.scratch);
                assert!(
                    matches!(
                        verdict,
                        ScratchWriteVerdict::Failed(p, BlockTransferError::Status { .. }) if usize::from(p) == phase
                    ),
                    "phase {phase}: {verdict:?}"
                );
                if phase == 0 {
                    // The original could not be read, so nothing may be written over it.
                    assert_eq!(fake.writes, 0);
                }
                if phase != 3 {
                    // Every other failure still puts the original back, or never changed it.
                    assert!(fake.is_untouched(false), "phase {phase}");
                }
            }
        });
    }

    /// A card that drops the pattern is a pattern mismatch at the first sector, and the original
    /// is still put back; one that drops the restore is a restore mismatch, and says so.
    #[test_case]
    fn a_card_that_drops_writes_is_a_pattern_mismatch_and_one_that_drops_the_restore_says_so() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.drop_write = Some(0);
            let (verdict, fake) = write_test(fake, &mut b.original, &mut b.scratch);
            assert_eq!(
                verdict,
                ScratchWriteVerdict::PatternMismatch(u64::from(GAP_FIRST))
            );
            assert!(fake.is_untouched(false));

            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.drop_write = Some(1);
            let (verdict, _) = write_test(fake, &mut b.original, &mut b.scratch);
            assert_eq!(
                verdict,
                ScratchWriteVerdict::RestoreMismatch(u64::from(GAP_FIRST))
            );
        });
    }

    /// When the restore is dropped, what the card is left holding is the pattern, and in each
    /// sector it is that sector's own, not one block repeated.
    #[test_case]
    fn the_pattern_left_behind_is_each_sectors_own() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.drop_write = Some(1);
            let (_, fake) = write_test(fake, &mut b.original, &mut b.scratch);
            for s in 0..GAP_COUNT as usize {
                let lba = GAP_FIRST as usize + s;
                let sector = &fake.sectors[lba * BLOCK_BYTES..(lba + 1) * BLOCK_BYTES];
                assert!(
                    sector
                        .iter()
                        .enumerate()
                        .all(|(i, &b)| b == scratch_pattern_byte(lba as u64, i)),
                    "sector {lba}"
                );
            }
        });
    }

    /// A sector that lands damaged is named by its own address, whether the damage is in the
    /// pattern or in the restore.
    #[test_case]
    fn a_mismatch_names_its_own_sector() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.corrupt_write = Some((0, 2));
            let (verdict, fake) = write_test(fake, &mut b.original, &mut b.scratch);
            assert_eq!(verdict, ScratchWriteVerdict::PatternMismatch(2));
            assert!(fake.is_untouched(false));

            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.corrupt_write = Some((1, 3));
            let (verdict, _) = write_test(fake, &mut b.original, &mut b.scratch);
            assert_eq!(verdict, ScratchWriteVerdict::RestoreMismatch(3));
        });
    }

    /// Longer buffers than the range are used by their first bytes; the verdict reports whether the
    /// gap was all zero; and the writes land only in the gap, which is put back exactly.
    #[test_case]
    fn the_write_test_takes_long_buffers_and_reports_a_blank_gap() {
        with_buffers(|b| {
            for blank in [false, true] {
                let (mut host, card) =
                    host_over(FakeCard::new(&mut b.sectors, &mut b.write_buffer, blank));
                let verdict = run_scratch_write_test(
                    &mut host,
                    &card,
                    table().as_ref(),
                    &mut b.original,
                    &mut b.scratch,
                );
                assert_eq!(
                    verdict,
                    ScratchWriteVerdict::Verified(GAP_FIRST, GAP_COUNT, blank)
                );
                let fake = host.into_registers();
                assert_eq!(fake.written, Some((1, 4)));
                assert!(fake.is_untouched(blank));
            }
        });
    }

    /// `CURRENT_STATE` is bits 12:9, whatever is around it, and the names are the specification's.
    #[test_case]
    fn the_card_state_is_bits_12_to_9() {
        assert_eq!(card_state_from_status(4 << 9), TRANSFER_STATE);
        assert_eq!(card_state_from_status(0xfdf9_8008 | 5 << 9 | 1 << 8), 5);
        assert_eq!(card_state_from_status(u32::MAX), 15);
        assert_eq!(card_state_from_status(0x1ff), 0);
        assert_eq!(card_state_name(4), "tran");
        assert_eq!(card_state_name(5), "data");
        assert_eq!(card_state_name(6), "rcv");
        assert_eq!(card_state_name(7), "prg");
        assert_eq!(card_state_name(15), "reserved");
    }

    /// The median is the middle sample, or the mean of the middle two rounded down, whatever the
    /// order and however large the samples; no samples, no summary.
    #[test_case]
    fn the_summary_is_minimum_median_and_maximum() {
        assert_eq!(summarize(&mut []), None);
        let s = |minimum, median, maximum| {
            Some(Summary {
                minimum,
                median,
                maximum,
            })
        };
        assert_eq!(summarize(&mut [7]), s(7, 7, 7));
        assert_eq!(summarize(&mut [9, 1, 5]), s(1, 5, 9));
        assert_eq!(summarize(&mut [8, 1, 4, 3]), s(1, 3, 8));
        assert_eq!(summarize(&mut [2, 1]), s(1, 1, 2));
        assert_eq!(
            summarize(&mut [u64::MAX, u64::MAX - 1]),
            s(u64::MAX - 1, u64::MAX - 1, u64::MAX)
        );
    }

    /// Only an injected failure followed by the transfer state and a matching read is recovered; a
    /// read that did not fail is never a pass, whatever followed it.
    #[test_case]
    fn the_recovery_verdict_needs_all_three() {
        use RecoveryVerdict::*;
        assert_eq!(recovery_verdict(true, Some(4), Some(true)), Recovered);
        assert_eq!(recovery_verdict(true, Some(5), Some(true)), NotRecovered);
        assert_eq!(recovery_verdict(true, Some(6), Some(true)), NotRecovered);
        assert_eq!(recovery_verdict(true, Some(4), Some(false)), NotRecovered);
        assert_eq!(recovery_verdict(true, None, Some(true)), NotRecovered);
        assert_eq!(recovery_verdict(true, Some(4), None), NotRecovered);
        assert_eq!(recovery_verdict(false, Some(4), Some(true)), NotInjected);
        assert_eq!(recovery_verdict(false, None, None), NotInjected);
    }

    /// A busy equal to the deadline is within it, one past is not; a failed restore outranks
    /// everything, and an unmeasured write claims nothing.
    #[test_case]
    fn the_busy_verdict_compares_with_the_deadline() {
        use BusyVerdict::*;
        let d = 1_000_000;
        assert_eq!(
            busy_verdict(Some(d), d, true),
            WithinDefault {
                largest: d,
                deadline: d
            }
        );
        assert_eq!(
            busy_verdict(Some(0), d, true),
            WithinDefault {
                largest: 0,
                deadline: d
            }
        );
        assert_eq!(
            busy_verdict(Some(d + 1), d, true),
            ExceedsDefault {
                largest: d + 1,
                deadline: d
            }
        );
        assert_eq!(busy_verdict(None, d, true), NotMeasured);
        assert_eq!(busy_verdict(Some(1), d, false), RestoreFailed);
        assert_eq!(busy_verdict(None, d, false), RestoreFailed);
        assert_eq!(hundredths_of_percent(12_345, d), 123);
        assert_eq!(hundredths_of_percent(d, d), 10_000);
        assert_eq!(hundredths_of_percent(1, 0), 0);
        assert_eq!(hundredths_of_percent(u64::MAX, 1), u64::MAX);
    }

    /// The watch notes the last queue write before `DTO`, the first `DTO` and `ACD`, and the first
    /// release after `DTO`; it counts `CMD12` starts but not clock updates; `arm` forgets it all.
    #[test_case]
    fn the_transfer_watch_times_the_end_of_a_transfer() {
        /// A window whose `RINTSTS` and `STATUS` the test sets, with a clock of ten per reading.
        struct Script {
            raw_interrupt_status: u32,
            status: u32,
            now: u64,
        }
        impl RegisterWindowAndClock for Script {
            fn read(&mut self, o: u32) -> u32 {
                match o {
                    RAW_INTERRUPT_STATUS_REGISTER => self.raw_interrupt_status,
                    STATUS_REGISTER => self.status,
                    _ => 0,
                }
            }
            fn write(&mut self, _: u32, _: u32) {}
            fn now_microseconds(&mut self) -> u64 {
                self.now += 10;
                self.now
            }
        }
        let mut w = TransferWatch::new(
            Script {
                raw_interrupt_status: 0,
                status: 0,
                now: 0,
            },
            0x100,
        );
        w.arm();
        // Released before any `DTO` counts for nothing.
        w.read(STATUS_REGISTER);
        assert_eq!(w.sample(), None);
        w.write(0x100, 1); // 10
        w.write(0x17c, 1); // 20: the last word
        w.inner.status = STATUS_DATA_BUSY;
        w.inner.raw_interrupt_status = RAW_INTERRUPT_DATA_TRANSFER_OVER;
        w.read(RAW_INTERRUPT_STATUS_REGISTER); // 30
        w.read(RAW_INTERRUPT_STATUS_REGISTER); // not the first: no reading
        w.write(0x100, 1); // after `DTO`: not a data word
        w.read(STATUS_REGISTER); // busy
        w.inner.raw_interrupt_status |= RAW_INTERRUPT_AUTOMATIC_COMMAND_DONE;
        w.read(RAW_INTERRUPT_STATUS_REGISTER); // 40
        w.inner.status = 0;
        w.read(STATUS_REGISTER); // 50: released
        w.read(STATUS_REGISTER); // not the first
        assert_eq!(
            w.sample(),
            Some(BusySample {
                after_last_word: 30,
                after_transfer_over: 20,
                after_automatic_stop: Some(10),
            })
        );
        w.write(COMMAND_REGISTER, COMMAND_START | 12);
        w.write(
            COMMAND_REGISTER,
            COMMAND_START | COMMAND_UPDATE_CLOCK_REGISTERS_ONLY | 12,
        );
        w.write(COMMAND_REGISTER, COMMAND_START | 13);
        w.write(COMMAND_REGISTER, 12);
        assert_eq!(w.stops_started(), 1);
        w.arm();
        assert_eq!((w.sample(), w.stops_started()), (None, 0));
    }

    /// A polled controller over `fake` behind a watch, not yet identified: the steps identify.
    fn watched(fake: FakeCard<'_>) -> HostController<TransferWatch<FakeCard<'_>>> {
        HostController::new(
            TransferWatch::new(fake, FakeCard::QUEUE),
            50_000_000,
            Some(128),
        )
        .unwrap()
        .0
    }

    /// The recovery step against the fake card, reading four blocks from block 0.
    fn recovery_over(
        fake: FakeCard<'_>,
        b1: &mut [u8],
        b2: &mut [u8],
    ) -> (Result<RecoveryReport, RecoveryStepFailure>, u32, usize, u32) {
        let mut host = watched(fake);
        let r = run_recovery_step(
            &mut host,
            4,
            0,
            &mut b1[..4 * BLOCK_BYTES],
            &mut b2[..4 * BLOCK_BYTES],
        );
        let fake = host.into_registers().inner;
        assert!(fake.is_untouched(false));
        assert_eq!(fake.writes, 0);
        (r, fake.timeout, fake.stops, fake.card_state)
    }

    /// The injected timeout fails the read with `DataTimeout`; the driver stops the card itself,
    /// which ends in the transfer state, the blocks read the same, and the working timeout is back.
    #[test_case]
    fn the_recovery_step_recovers_a_card_the_driver_stops() {
        with_buffers(|b| {
            let fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            let (r, timeout, stops, _) = recovery_over(fake, &mut b.original, &mut b.scratch);
            let r = r.unwrap();
            assert!(matches!(
                r.injected,
                Err(BlockTransferError::Host(HostError::DataTimeout { .. }))
            ));
            assert_eq!((r.stops_sent, stops), (1, 1));
            assert!(!r.automatic_stop_done);
            assert_eq!(r.status.map(card_state_from_status), Ok(TRANSFER_STATE));
            assert_eq!(r.read_again, Ok(true));
            assert_eq!(r.blocks, 4);
            assert_eq!(r.verdict, RecoveryVerdict::Recovered);
            assert_eq!(timeout, WORKING_TIMEOUT);
        });
    }

    /// A card left sending is not recovered, whatever the read after says.
    #[test_case]
    fn the_recovery_step_reports_a_card_left_sending() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.ignores_stop = true;
            let (r, timeout, _, state) = recovery_over(fake, &mut b.original, &mut b.scratch);
            let r = r.unwrap();
            assert_eq!(r.status.map(card_state_from_status), Ok(5));
            assert_eq!(state, 5);
            assert_eq!(r.verdict, RecoveryVerdict::NotRecovered);
            assert_eq!(timeout, WORKING_TIMEOUT);
        });
    }

    /// A read the injection did not fail is NOT-INJECTED, never a pass.
    #[test_case]
    fn the_recovery_step_never_passes_a_read_that_did_not_fail() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.timeout_ignored = true;
            let (r, timeout, stops, _) = recovery_over(fake, &mut b.original, &mut b.scratch);
            let r = r.unwrap();
            assert_eq!(r.injected, Ok(()));
            assert_eq!(r.read_again, Ok(true));
            assert_eq!(stops, 0);
            assert_eq!(r.verdict, RecoveryVerdict::NotInjected);
            assert_eq!(timeout, WORKING_TIMEOUT);
        });
    }

    /// When the controller's own `CMD12` was answered, the driver sends none, and the card is
    /// still recovered.
    #[test_case]
    fn the_recovery_step_counts_no_driver_stop_after_an_automatic_one() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.automatic_stop_on_timeout = true;
            let (r, _, stops, _) = recovery_over(fake, &mut b.original, &mut b.scratch);
            let r = r.unwrap();
            assert!(r.automatic_stop_done);
            assert_eq!((r.stops_sent, stops), (0, 0));
            assert_eq!(r.verdict, RecoveryVerdict::Recovered);
        });
    }

    /// Buffers of one block are refused before anything is injected.
    #[test_case]
    fn the_recovery_step_needs_two_blocks() {
        with_buffers(|b| {
            let mut host = watched(FakeCard::new(&mut b.sectors, &mut b.write_buffer, false));
            let r = run_recovery_step(
                &mut host,
                4,
                0,
                &mut b.original[..BLOCK_BYTES],
                &mut b.scratch,
            );
            assert_eq!(r, Err(RecoveryStepFailure::TooFewBlocks));
            assert_eq!(host.into_registers().inner.timeout, WORKING_TIMEOUT);
        });
    }

    /// The busy step against the fake card, with every buffer byte stale beforehand.
    fn busy_over<'a>(
        fake: FakeCard<'a>,
        original: &mut [u8],
        scratch: &mut [u8],
        deadline: u64,
    ) -> (BusyReport, FakeCard<'a>) {
        original.fill(STALE);
        scratch.fill(STALE);
        let mut host = watched(fake);
        let r = run_busy_step(&mut host, 4, original, scratch, deadline);
        (r, host.into_registers().inner)
    }

    /// Eight writes of each kind, every one measured, only inside the gap, and the gap put back
    /// exactly; the busy the card shows lengthens what the step measures.
    #[test_case]
    fn the_busy_step_times_sixteen_writes_and_puts_the_gap_back() {
        with_buffers(|b| {
            let mut medians = [0; 2];
            for (busy, median) in [0u32, 50].into_iter().zip(&mut medians) {
                let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
                fake.busy_reads = busy;
                let (r, fake) = busy_over(fake, &mut b.original, &mut b.scratch, 1_000_000);
                assert_eq!(r.range, (GAP_FIRST, GAP_COUNT));
                assert_eq!(r.failure, None);
                assert_eq!(r.restore, Ok(()));
                assert_eq!(
                    (r.single.taken, r.multiple.taken),
                    (BUSY_SAMPLES, BUSY_SAMPLES)
                );
                assert_eq!((r.single.sectors, r.multiple.sectors), (1, GAP_COUNT));
                assert!(
                    r.multiple
                        .samples
                        .iter()
                        .all(|s| s.after_automatic_stop.is_some())
                );
                assert!(matches!(
                    r.verdict,
                    BusyVerdict::WithinDefault {
                        deadline: 1_000_000,
                        ..
                    }
                ));
                // Sixteen timed writes and the restore.
                assert_eq!(fake.writes, 2 * BUSY_SAMPLES + 1);
                assert_eq!(fake.written, Some((1, 4)));
                assert!(fake.is_untouched(false));
                *median = r
                    .single
                    .summarize(|s| Some(s.after_last_word))
                    .unwrap()
                    .median;
            }
            assert!(medians[1] > medians[0], "{medians:?}");
        });
    }

    /// A busy past the deadline given is EXCEEDS-DEFAULT, and the gap is still put back.
    #[test_case]
    fn the_busy_step_reports_a_busy_past_the_deadline() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.busy_reads = 20;
            let (r, fake) = busy_over(fake, &mut b.original, &mut b.scratch, 5);
            assert!(matches!(
                r.verdict,
                BusyVerdict::ExceedsDefault { deadline: 5, .. }
            ));
            assert!(fake.is_untouched(false));
        });
    }

    /// A timed write that fails stops the timing, claims nothing, and the gap is still put back.
    /// Data commands: the table, the original, then the timed writes.
    #[test_case]
    fn the_busy_step_restores_after_a_failed_write() {
        with_buffers(|b| {
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.fail_data_command = Some(4);
            let (r, fake) = busy_over(fake, &mut b.original, &mut b.scratch, 1_000_000);
            assert!(matches!(
                r.failure,
                Some(BusyStepFailure::Write(
                    1,
                    2,
                    BlockTransferError::Status { .. }
                ))
            ));
            assert_eq!(r.restore, Ok(()));
            assert_eq!(r.verdict, BusyVerdict::NotMeasured);
            assert!(fake.is_untouched(false));
        });
    }

    /// With no gap before the first partition, or no table, the step reads the table and writes
    /// nothing; nor does it when the original cannot be read.
    #[test_case]
    fn the_busy_step_writes_nothing_without_a_gap_or_the_original() {
        with_buffers(|b| {
            for sector_zero in [[0u8; BLOCK_BYTES], table_sector(1)] {
                let fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
                fake.sectors[..BLOCK_BYTES].copy_from_slice(&sector_zero);
                let (r, fake) = busy_over(fake, &mut b.original, &mut b.scratch, 1_000_000);
                assert_eq!(r.failure, Some(BusyStepFailure::Refused));
                assert_eq!(r.restore, Err(ScratchWriteVerdict::Refused));
                assert_eq!(r.verdict, BusyVerdict::NotMeasured);
                assert_eq!((fake.writes, fake.data_commands), (0, 1));
            }
            let mut fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.fail_data_command = Some(1);
            let (r, fake) = busy_over(fake, &mut b.original, &mut b.scratch, 1_000_000);
            assert!(matches!(r.failure, Some(BusyStepFailure::ReadOriginal(_))));
            assert_eq!(fake.writes, 0);
            assert!(fake.is_untouched(false));
        });
    }
}
