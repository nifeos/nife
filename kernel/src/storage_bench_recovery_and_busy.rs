//! The storage bench's two steps from the outside review of `designware_mobile_storage`, written
//! over any `RegisterWindowAndClock` so the kernel's unit-test image runs them against the fake card
//! in `storage_bench_fake_card`, as `storage_bench_steps` does for the probe and the write test.
//! [`run_recovery_step`] forces a failed multi-block read, puts the working settings back, asks the
//! card its state and reads the same blocks again; it sends no command that writes.
//! [`run_busy_step`] times the busy after single-block and multi-block writes, only inside
//! `MasterBootRecord::scratch_sector_range`'s range, and puts the range back as the write test does.
//! Both time and count through [`TransferWatch`], a register window that changes nothing it passes
//! through. Only `storage_bench.rs` (riscv64, behind the `storage_bench` feature) calls them outside
//! a test.
//!
//! Name: provisional. The module holds the recovery step and the busy step, so it is named for them.

use designware_mobile_storage::command::{self, Command, Response};
use designware_mobile_storage::host_controller::{
    Deadlines, Error as HostError, HostController, RegisterWindowAndClock,
};
use designware_mobile_storage::sd::{
    self, BLOCK_BYTES, BlockTransferError, Card, InitializationError,
};
use master_boot_record::MasterBootRecord;

use crate::storage_bench_steps::{
    MAXIMUM_SCRATCH_SECTORS, RAW_INTERRUPT_STATUS_REGISTER, STATUS_REGISTER, ScratchWriteVerdict,
    maximum_bus_width, restore_scratch, scratch_pattern_byte,
};

// The registers and fields below are the ones these steps read, and the one they write, that the
// driver does not export. Each is from the register map of the Synopsys DesignWare Cores Mobile
// Storage Host databook, with OpenBSD's `sys/dev/fdt/dwmmc.c` spelling first. The recovery step
// writes `TMOUT` to force its failed read and writes it back; every other one is only read.

/// **Data transfer over** (OpenBSD's `SDMMC_RINTSTS_DTO`, `RINTSTS` bit 3): the data phase ended.
pub(crate) const RAW_INTERRUPT_DATA_TRANSFER_OVER: u32 = 1 << 3;

/// **Automatic command done** (OpenBSD's `SDMMC_RINTSTS_ACD`, `RINTSTS` bit 14): the `CMD12` the
/// controller sends itself after a multi-block transfer was answered.
pub(crate) const RAW_INTERRUPT_AUTOMATIC_COMMAND_DONE: u32 = 1 << 14;

/// **Data busy** (OpenBSD's `SDMMC_STATUS_DATA_BUSY`, `STATUS` bit 9): the card holds `DAT0` low.
pub(crate) const STATUS_DATA_BUSY: u32 = 1 << 9;

/// **Command Register** (OpenBSD's `SDMMC_CMD`, offset `0x02c`): writing it with the start bit
/// (31) set sends the command in bits 5:0, or with bit 21 set only loads new clock settings.
pub(crate) const COMMAND_REGISTER: u32 = 0x02c;
/// The start bit of [`COMMAND_REGISTER`] (OpenBSD's `SDMMC_CMD_START`).
pub(crate) const COMMAND_START: u32 = 1 << 31;
/// The update-clock-only bit of [`COMMAND_REGISTER`] (OpenBSD's `SDMMC_CMD_UPDATE_CLOCK_ONLY`).
pub(crate) const COMMAND_UPDATE_CLOCK_REGISTERS_ONLY: u32 = 1 << 21;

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
        read_again.ok(),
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

/// **One write's busy**, in microseconds.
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
/// (sector 0) to find the scratch range, reads what that range holds into `original`, then writes
/// the scratch pattern [`BUSY_SAMPLES`] times one sector at a time (`CMD24`, walking the range) and
/// [`BUSY_SAMPLES`] times the whole range at once (`CMD25`), timing each write's busy with the
/// [`TransferWatch`] as [`BusySample`] describes. It ends as the scratch write test does: the
/// original written back and read back into `scratch` and compared. Nothing outside
/// `MasterBootRecord::scratch_sector_range` is written, and nothing at all before the original
/// is read.
///
/// `original` and `scratch` hold at least [`MAXIMUM_SCRATCH_SECTORS`] blocks. `default_deadline`
/// is the busy deadline the verdict compares with, the driver's default; the step runs with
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
    report.failure = busy_step_into(&mut report, host, bus_width, original, scratch).err();
    let largest = if report.failure.is_none() {
        report.single.samples[..report.single.taken]
            .iter()
            .chain(&report.multiple.samples[..report.multiple.taken])
            .map(|s| s.after_last_word)
            .max()
    } else {
        None
    };
    // `Refused` is the restore's starting value and means nothing was written, so nothing needed
    // putting back; the restore itself never returns it.
    let restored = matches!(report.restore, Ok(()) | Err(ScratchWriteVerdict::Refused));
    report.verdict = busy_verdict(largest, default_deadline, restored);
    report
}

/// **The busy step's body**, filling `report` in place rather than moving it, so the frame stays
/// under the kernel's guard page in an unoptimized build. The partition table is read into the
/// first block of `original`, which then holds what the scratch range held. Restores whenever it
/// wrote, whatever happened, before it returns the write's failure.
fn busy_step_into<R: RegisterWindowAndClock>(
    report: &mut BusyReport,
    host: &mut HostController<TransferWatch<R>>,
    bus_width: u8,
    original: &mut [u8],
    scratch: &mut [u8],
) -> Result<(), BusyStepFailure> {
    let card = sd::identify(host, maximum_bus_width(bus_width))
        .map_err(BusyStepFailure::Initialization)?;
    let original = original.as_chunks_mut::<BLOCK_BYTES>().0;
    let scratch = scratch.as_chunks_mut::<BLOCK_BYTES>().0;
    let Some(table) = original.first_mut() else {
        return Err(BusyStepFailure::BufferTooShort);
    };
    sd::read_blocks(host, &card, 0, core::slice::from_mut(table))
        .map_err(BusyStepFailure::ReadTable)?;
    let (first, count) = MasterBootRecord::parse(table)
        .and_then(|m| m.scratch_sector_range(MAXIMUM_SCRATCH_SECTORS))
        .ok_or(BusyStepFailure::Refused)?;
    report.range = (first, count);
    report.multiple.sectors = count;
    let blocks = count as usize;
    if original.len() < blocks || scratch.len() < blocks {
        return Err(BusyStepFailure::BufferTooShort);
    }
    if count < 2 {
        return Err(BusyStepFailure::TooFewSectors);
    }
    let logical_block_address = u64::from(first);
    let (original, scratch) = (&mut original[..blocks], &mut scratch[..blocks]);
    sd::read_blocks(host, &card, logical_block_address, original)
        .map_err(BusyStepFailure::ReadOriginal)?;
    for (s, block) in scratch.iter_mut().enumerate() {
        for (i, b) in block.iter_mut().enumerate() {
            *b = scratch_pattern_byte(logical_block_address + s as u64, i);
        }
    }
    let mut deadlines = Deadlines::default();
    deadlines.busy_microseconds = BUSY_STEP_DEADLINE_MICROSECONDS;
    deadlines.data_microseconds = BUSY_STEP_DEADLINE_MICROSECONDS;
    host.set_deadlines(deadlines);

    let mut written = Ok(());
    for i in 0..BUSY_SAMPLES {
        written = timed_write(
            host,
            &card,
            logical_block_address,
            scratch,
            &mut report.single,
            i % blocks,
            1,
        );
        if written.is_err() {
            break;
        }
    }
    if written.is_ok() {
        for _ in 0..BUSY_SAMPLES {
            written = timed_write(
                host,
                &card,
                logical_block_address,
                scratch,
                &mut report.multiple,
                0,
                blocks,
            );
            if written.is_err() {
                break;
            }
        }
    }
    // Whatever happened, put back what was there.
    report.restore = restore_scratch(host, &card, logical_block_address, original, scratch);
    host.set_deadlines(Deadlines::default());
    written
}

/// **One timed write** of `n` blocks of `scratch` from block `at`, its busy added to `series`.
fn timed_write<R: RegisterWindowAndClock>(
    host: &mut HostController<TransferWatch<R>>,
    card: &Card,
    logical_block_address: u64,
    scratch: &[[u8; BLOCK_BYTES]],
    series: &mut BusySeries,
    at: usize,
    n: usize,
) -> Result<(), BusyStepFailure> {
    host.registers_mut().arm();
    sd::write_blocks(
        host,
        card,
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_bench_fake_card::*;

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
