//! The storage bench's steps that need no hardware of their own: the read-only probe and the
//! scratch write test, written over any `RegisterWindowAndClock`, so the kernel's unit-test image
//! runs them against a fake card on every architecture and their order of operations, which is the
//! safety argument, is tested before it is first tried on the card the board boots from.
//! [`identify_card`] identifies the card, so the bench can print what it found before anything
//! reads the card, and for an eMMC [`read_extended_card_specific_data`] reads its `EXT_CSD`.
//! [`run_read_only_probe`] then reads sector 0, parses the MBR, reads the first partition's boot
//! sector and times a sequential read from its start. None of them sends a command that writes.
//! [`run_scratch_write_test`] writes only inside `MasterBootRecord::scratch_sector_range`'s range, after reading what
//! is there: a pattern, read back, then the original, read back too. A card with no gap is refused,
//! not written. Only `storage_bench.rs` (riscv64, behind the `storage_bench` feature) calls them
//! outside a test; it imports this module as `bench`.
//!
//! Name: provisional. `bench` is the ratified word for the physical test bench (#3135), and the
//! module that holds these steps for the bench is named for that role, `storage_bench_steps`.

use designware_mobile_storage::command::{self, Command, Data, Response};
use designware_mobile_storage::host_controller::{self, HostController, RegisterWindowAndClock};
use designware_mobile_storage::internal_direct_memory_access::DirectMemoryAccessRegion;
use designware_mobile_storage::sd::{
    self, BLOCK_BYTES, BlockTransferError, BusWidth, Card, InitializationError,
};
use master_boot_record::MasterBootRecord;

/// The slot's widest bus, from the device tree's `bus-width` for it. A count no card bus has is
/// taken as one line, the width every card is identified at; the bench's transcript says so when
/// that happens.
pub(crate) fn maximum_bus_width(lines: u8) -> BusWidth {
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
pub(crate) const RAW_INTERRUPT_STATUS_REGISTER: u32 = 0x044;

/// **Card Detect Register** (OpenBSD's `SDMMC_CDETECT`, the databook's `CDETECT`, offset `0x050`):
/// bit 0 clear means a card is in the slot. The bench reads it raw for its transcript, before and
/// after identification, and [`is_card_present`] turns that reading into present or absent.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/storage-emmc-identification-log. The
/// databook's register, spelled out, as the driver's own private copy is.
#[doc(alias = "CDETECT")]
pub(crate) const CARD_DETECT_REGISTER: u32 = 0x050;

/// **FIFO full** (`STATUS_FIFO_FULL`, the databook's `fifo_full`, which `dwmmc-host` keeps): the
/// FIFO is full.
#[cfg(feature = "storage_read_matrix")]
const STATUS_QUEUE_FULL: u32 = 1 << 3;

/// **FIFO count** (OpenBSD's `SDMMC_STATUS_FIFO_COUNT`, the databook's `fifo_count`): how many FIFO
/// words are filled, bits 29:17 of `STATUS_REGISTER`.
pub(crate) const fn queue_count(status: u32) -> u32 {
    (status >> 17) & 0x1fff
}

/// **Is a card in the slot**, from a raw `CDETECT` reading: bit 0 clear means present (active
/// low, slot 0 of the databook). This is the driver's own `is_card_present` reading, taken over a
/// value the bench has already read for its transcript.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/storage-emmc-identification-log. A
/// question over the reading, as the driver's own method is named.
pub(crate) const fn is_card_present(card_detect: u32) -> bool {
    card_detect & 1 == 0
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

/// Whether every used entry of `master_boot_record` starts inside a card of `blocks` blocks. A
/// sector 0 that ends in `55 aa` and fails this is not a partition table: boot code or other data
/// sits where the entries go, as on the eMMC module radon read on 2026-12-09 (UTC), whose first
/// entry read 1948285285, the ASCII bytes "ey t". An entry that starts inside and runs past the end
/// still counts; the timed read stops at the card's end.
fn entries_start_inside(master_boot_record: &MasterBootRecord, blocks: u64) -> bool {
    master_boot_record
        .entries
        .iter()
        .filter(|e| e.is_used())
        .all(|e| u64::from(e.start) < blocks)
}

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
    /// Sector 0, parsed, if it holds an MBR whose used entries all start inside the card.
    #[doc(alias = "mbr")]
    pub master_boot_record: Option<MasterBootRecord>,
    /// Sector 0 ends in `55 aa`, but a used entry starts past the card's end, so the probe read it
    /// as no partition table and `master_boot_record` is `None`.
    ///
    /// Name: provisional. Says that the signature was there and the entries were refused.
    pub signature_without_table: bool,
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
    /// A read failed: the block and the error.
    Read(u64, BlockTransferError),
}

impl core::fmt::Display for ReadOnlyProbeFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Read(block, e) => write!(f, "reading block {block} failed: {e}"),
        }
    }
}

impl core::error::Error for ReadOnlyProbeFailure {}

/// **Identify the card** at the slot's widest bus, `bus_width` lines from the device tree. The
/// probe's first step, apart so the bench prints what it identified before it reads anything.
///
/// # Errors
///
/// The driver's [`InitializationError`] when identification fails.
///
/// Name: provisional. A verb phrase for the step it runs.
pub fn identify_card<R: RegisterWindowAndClock, D: DirectMemoryAccessRegion>(
    host: &mut HostController<R, D>,
    bus_width: u8,
) -> Result<Card, InitializationError> {
    sd::identify(host, maximum_bus_width(bus_width))
}

/// The fields of an eMMC's extended card-specific data register (`EXT_CSD`) the bench prints. Byte
/// offsets are JEDEC JESD84-B51's.
///
/// Name: provisional. The register's name spelled out, then what the value holds.
#[doc(alias = "EXT_CSD")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtendedCardSpecificDataFields {
    /// `SEC_COUNT`, bytes 212 to 215, little-endian: the sector count, the one field the driver
    /// reads.
    pub sector_count: u32,
    /// `EXT_CSD_REV`, byte 192.
    pub revision: u8,
    /// `DEVICE_TYPE`, byte 196: the bus speed modes the device supports.
    pub device_type: u8,
    /// `BUS_WIDTH`, byte 183: 0 one line, 1 four, 2 eight, 5 four double data rate, 6 eight
    /// double data rate (bits 3:0; see [`extended_card_specific_data_bus_width_mode`]).
    pub bus_width: u8,
    /// `HS_TIMING`, byte 185.
    pub high_speed_timing: u8,
    /// `PARTITION_CONFIG`, byte 179: which partition boots and which one access reaches.
    pub partition_config: u8,
    /// `BOOT_SIZE_MULT`, byte 226: each boot partition in 128 KiB units.
    pub boot_size_multiplier: u8,
    /// `RPMB_SIZE_MULT`, byte 168: the replay-protected partition in 128 KiB units.
    pub replay_protected_size_multiplier: u8,
}

impl ExtendedCardSpecificDataFields {
    /// Decode the fields from the register's 512 bytes.
    ///
    /// Name: provisional. The `from_` constructor of the standard library, named for its input.
    #[must_use]
    pub const fn from_register(r: &[u8; BLOCK_BYTES]) -> Self {
        Self {
            sector_count: u32::from_le_bytes([r[212], r[213], r[214], r[215]]),
            revision: r[192],
            device_type: r[196],
            bus_width: r[183],
            high_speed_timing: r[185],
            partition_config: r[179],
            boot_size_multiplier: r[226],
            replay_protected_size_multiplier: r[168],
        }
    }
}

/// **The capacity `sector_count` names, in mebibytes**: `sector_count` blocks of 512 bytes,
/// divided by 2^20 and rounded down, as the bench's transcript has always printed it. A count
/// under one mebibyte therefore reads as zero here, and the sector count beside it stays exact.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/storage-emmc-identification-log. The
/// register's name spelled out, then the unit spelled out.
pub(crate) const fn extended_card_specific_data_capacity_mebibytes(sector_count: u32) -> u64 {
    sector_count as u64 * BLOCK_BYTES as u64 / (1 << 20)
}

/// **The bus mode `bus_width_byte` selects**, JEDEC JESD84-B51 Table 145 read over bits 3:0 of
/// byte 183 (bit 7 is the enhanced strobe flag, bits 6:4 are reserved): 0 is 1-bit, 1 is 4-bit,
/// 2 is 8-bit, 5 is 4-bit double data rate and 6 is 8-bit double data rate. Any other low nibble
/// is reserved and reads as such; the raw byte is printed beside this, so a reserved or strobe
/// value still shows in the transcript.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/storage-emmc-identification-log. The
/// register and field spelled out, then what the value holds.
pub(crate) const fn extended_card_specific_data_bus_width_mode(bus_width_byte: u8) -> &'static str {
    match bus_width_byte & 0x0f {
        0 => "1-bit",
        1 => "4-bit",
        2 => "8-bit",
        5 => "4-bit DDR",
        6 => "8-bit DDR",
        _ => "reserved value",
    }
}

/// **Read an eMMC's `EXT_CSD`** with `CMD8` (`SEND_EXT_CSD`), a read of one 512-byte block, as
/// `sd::identify` does to size the card. The driver keeps the register's bytes to itself, so the
/// bench reads them again to print. Call only on a `CardKind::MultimediaCard` in the transfer
/// state; on an SD card `CMD8` is `SEND_IF_COND` and moves no data.
///
/// Returns the fields and the card's `R1` status word, which the bench prints beside them, since
/// an error bit there means the bytes are not the register.
///
/// # Errors
///
/// The host's error from the command or its data phase, unchanged.
///
/// Name: provisional. A verb phrase; the register's name spelled out.
pub fn read_extended_card_specific_data<R: RegisterWindowAndClock, D: DirectMemoryAccessRegion>(
    host: &mut HostController<R, D>,
    register: &mut [u8; BLOCK_BYTES],
) -> Result<(ExtendedCardSpecificDataFields, u32), host_controller::Error> {
    let command = Command::with_data(
        command::SEND_INTERFACE_CONDITION,
        0,
        Response::R1,
        Data::read(BLOCK_BYTES as u32, 1),
    );
    let r1 = host.read_data(&command, register)?;
    Ok((
        ExtendedCardSpecificDataFields::from_register(register),
        r1[0],
    ))
}

/// **The read-only probe**, on a card [`identify_card`] identified. `buffer` is the transfer buffer
/// (a whole number of blocks; the timed read moves `buffer.len()` bytes per command),
/// `timed_blocks` how many blocks to time. A sector 0 that ends in `55 aa` but whose used entries
/// do not all start inside the card is read as no partition table, and the timed read starts at
/// block 0.
///
/// # Errors
///
/// The first read that failed.
///
/// Name: ratified 2026-11-03 (UTC), #3141. The function that runs the read-only probe; a verb phrase says that it acts on the card. Renamed from `read_only`.
pub fn run_read_only_probe<R: RegisterWindowAndClock, D: DirectMemoryAccessRegion>(
    host: &mut HostController<R, D>,
    card: Card,
    buffer: &mut [u8],
    timed_blocks: u64,
) -> Result<ReadOnlyProbeReport, ReadOnlyProbeFailure> {
    let mut sector = [[0u8; BLOCK_BYTES]];
    sd::read_blocks(host, &card, 0, &mut sector).map_err(|e| ReadOnlyProbeFailure::Read(0, e))?;
    let parsed = MasterBootRecord::parse(&sector[0]);
    let signature_without_table = parsed.is_some_and(|m| !entries_start_inside(&m, card.blocks()));
    let master_boot_record = parsed.filter(|_| !signature_without_table);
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
        signature_without_table,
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
pub(crate) fn restore_scratch<R: RegisterWindowAndClock, D: DirectMemoryAccessRegion>(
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
    use super::*;
    use crate::storage_bench_fake_card::*;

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

    /// A sector 0 that ends in `55 aa` with a used entry starting past the card's end is no
    /// partition table: the probe says so, reads no block past the end, and times its read from
    /// block 0. radon's eMMC module on 2026-12-09 (UTC) held boot code whose bytes "ey t" read as a
    /// first partition at block 1948285285, and the probe asked for that block and stopped.
    #[test_case]
    fn a_signature_whose_entries_start_past_the_end_is_no_partition_table() {
        with_buffers(|b| {
            let fake = FakeCard::new(&mut b.sectors, &mut b.write_buffer, false);
            fake.sectors[..BLOCK_BYTES].copy_from_slice(&table_sector(1_948_285_285));
            let (mut host, card) = host_over(fake);
            let r = run_read_only_probe(&mut host, card, &mut b.original[..2 * BLOCK_BYTES], 4)
                .unwrap();
            assert!(r.signature_without_table);
            assert_eq!(r.master_boot_record, None);
            assert!(!r.partition_boot_signature);
            assert_eq!((r.timed_from, r.timed_blocks), (0, 4));
            // Sector 0, then two commands of the timed read, and nothing else.
            assert_eq!(host.into_registers().data_commands, 3);
        });
    }

    /// A table whose entries start inside the card stays a table, even when an entry runs past the
    /// end, as the fake card's own does (start 4, 1000 sectors, on an 8-sector card).
    #[test_case]
    fn a_table_whose_entries_start_inside_stays_a_table() {
        with_buffers(|b| {
            let (mut host, card) =
                host_over(FakeCard::new(&mut b.sectors, &mut b.write_buffer, false));
            let r = run_read_only_probe(&mut host, card, &mut b.original[..2 * BLOCK_BYTES], 4)
                .unwrap();
            assert!(!r.signature_without_table);
            assert_eq!(r.master_boot_record, table());
            assert_eq!(r.timed_from, 4);
        });
    }

    /// A raw `CDETECT` reading says a card is present exactly when bit 0 is clear, whatever the
    /// other bits hold: 0 reads present, every odd value absent, every even value present.
    ///
    /// Falsification: replayable `kernel/falsifications/storage_bench_steps.tests.is_card_present_reads_only_bit_zero_of_card_detect.patch`
    #[test_case]
    fn is_card_present_reads_only_bit_zero_of_card_detect() {
        assert!(is_card_present(0));
        assert!(!is_card_present(1));
        assert!(is_card_present(2));
        assert!(!is_card_present(3));
        assert!(is_card_present(0xffff_fffe));
        assert!(!is_card_present(u32::MAX));
    }

    /// The capacity in mebibytes is the sector count in 512 byte blocks, rounded down: nothing
    /// under 2048 sectors reaches one mebibyte, 2048 is exactly one, and the largest count a
    /// register can hold does not overflow.
    ///
    /// Falsification: replayable `kernel/falsifications/storage_bench_steps.tests.the_extended_capacity_in_mebibytes_rounds_down_at_its_boundaries.patch`
    #[test_case]
    fn the_extended_capacity_in_mebibytes_rounds_down_at_its_boundaries() {
        assert_eq!(extended_card_specific_data_capacity_mebibytes(0), 0);
        assert_eq!(extended_card_specific_data_capacity_mebibytes(1), 0);
        assert_eq!(extended_card_specific_data_capacity_mebibytes(2047), 0);
        assert_eq!(extended_card_specific_data_capacity_mebibytes(2048), 1);
        assert_eq!(extended_card_specific_data_capacity_mebibytes(2049), 1);
        assert_eq!(
            extended_card_specific_data_capacity_mebibytes(u32::MAX),
            2_097_151
        );
    }

    /// Every bus mode `BUS_WIDTH` can name, every reserved low nibble, and the enhanced strobe
    /// bit (bit 7) set over both a named mode and a reserved one: the mode follows bits 3:0.
    ///
    /// Falsification: replayable `kernel/falsifications/storage_bench_steps.tests.the_extended_bus_width_mode_follows_its_low_nibble.patch`
    #[test_case]
    fn the_extended_bus_width_mode_follows_its_low_nibble() {
        for (byte, mode) in [
            (0x00, "1-bit"),
            (0x01, "4-bit"),
            (0x02, "8-bit"),
            (0x05, "4-bit DDR"),
            (0x06, "8-bit DDR"),
            (0x80, "1-bit"),
            (0x86, "8-bit DDR"),
            (0x03, "reserved value"),
            (0x04, "reserved value"),
            (0x07, "reserved value"),
            (0x0f, "reserved value"),
            (0x87, "reserved value"),
            (0xff, "reserved value"),
        ] {
            assert_eq!(
                extended_card_specific_data_bus_width_mode(byte),
                mode,
                "byte {byte:#04x}"
            );
        }
    }

    /// The `EXT_CSD` fields come from their JESD84 byte offsets, the sector count little-endian.
    #[test_case]
    fn the_extended_card_specific_data_fields_are_read_from_their_offsets() {
        let mut r = [0u8; BLOCK_BYTES];
        r[212..216].copy_from_slice(&0x01d2_0000u32.to_le_bytes());
        r[192] = 8;
        r[196] = 0x57;
        r[183] = 2;
        r[185] = 1;
        r[179] = 0x48;
        r[226] = 32;
        r[168] = 4;
        assert_eq!(
            ExtendedCardSpecificDataFields::from_register(&r),
            ExtendedCardSpecificDataFields {
                sector_count: 0x01d2_0000,
                revision: 8,
                device_type: 0x57,
                bus_width: 2,
                high_speed_timing: 1,
                partition_config: 0x48,
                boot_size_multiplier: 32,
                replay_protected_size_multiplier: 4,
            }
        );
    }

    /// Extreme registers decode to extreme fields, with nothing read past the register: all zero
    /// is a zero sector count at the 1-bit mode, and all ones is the largest sector count, every
    /// one byte field at its largest, and a reserved bus mode.
    ///
    /// Falsification: replayable `kernel/falsifications/storage_bench_steps.tests.extreme_registers_decode_to_extreme_fields.patch`
    #[test_case]
    fn extreme_registers_decode_to_extreme_fields() {
        let zero = ExtendedCardSpecificDataFields::from_register(&[0u8; BLOCK_BYTES]);
        assert_eq!(zero.sector_count, 0);
        assert_eq!(
            extended_card_specific_data_bus_width_mode(zero.bus_width),
            "1-bit"
        );
        let ones = ExtendedCardSpecificDataFields::from_register(&[0xffu8; BLOCK_BYTES]);
        assert_eq!(ones.sector_count, u32::MAX);
        assert_eq!(
            (
                ones.revision,
                ones.device_type,
                ones.high_speed_timing,
                ones.partition_config,
                ones.boot_size_multiplier,
                ones.replay_protected_size_multiplier,
            ),
            (0xff, 0xff, 0xff, 0xff, 0xff, 0xff)
        );
        assert_eq!(
            extended_card_specific_data_bus_width_mode(ones.bus_width),
            "reserved value"
        );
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
}
