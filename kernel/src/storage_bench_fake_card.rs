//! **The fake card the storage bench's unit tests run against**: a fake controller with a card
//! behind it, the static buffers the steps under test take, and the helpers that set both up. Both
//! [`crate::storage_bench_steps`]'s tests and [`crate::storage_bench_recovery_and_busy`]'s tests
//! use it, so it lives beside them rather than inside either. Built only for the unit-test image.
//!
//! Name: provisional. The module holds the fake card, so it is named for it.

use designware_mobile_storage::host_controller::{HostController, RegisterWindowAndClock};
use designware_mobile_storage::sd::{self, BLOCK_BYTES, BusWidth, Card};
use test_and_set_lock::SpinLock;

use crate::storage_bench_recovery_and_busy::{
    STATUS_DATA_BUSY, TIMEOUT_REGISTER, TRANSFER_STATE, WORKING_TIMEOUT,
};
use crate::storage_bench_steps::STATUS_REGISTER;

/// Sectors on the fake card: a 4 KiB card. The partition starts at sector 4, so the scratch
/// range is sectors 1 to 3.
pub(crate) const FAKE_SECTORS: usize = 8;
pub(crate) const FAKE_BYTES: usize = FAKE_SECTORS * BLOCK_BYTES;
pub(crate) const GAP_FIRST: u32 = 1;
pub(crate) const GAP_COUNT: u32 = 3;
pub(crate) const GAP_BYTES: usize = GAP_COUNT as usize * BLOCK_BYTES;

/// Everything these tests hold that is sized in blocks: the card and the buffers the steps
/// under test take. In a static, because the suite runs on the boot stack and the unoptimized
/// build copies a value at every move, so on the stack these would be held several times over
/// (`stack::report_high_water` holds the limit).
pub(crate) struct Buffers {
    pub(crate) sectors: [u8; FAKE_BYTES],
    pub(crate) write_buffer: [u8; GAP_BYTES],
    pub(crate) original: [u8; GAP_BYTES + BLOCK_BYTES],
    pub(crate) scratch: [u8; GAP_BYTES + BLOCK_BYTES],
}

pub(crate) static BUFFERS: SpinLock<Buffers> = SpinLock::new(Buffers {
    sectors: [0; FAKE_BYTES],
    write_buffer: [0; GAP_BYTES],
    original: [0; GAP_BYTES + BLOCK_BYTES],
    scratch: [0; GAP_BYTES + BLOCK_BYTES],
});

/// What a buffer holds before a step fills it, a value no fake card holds: a
/// gap's bytes are all zero or all odd.
pub(crate) const STALE: u8 = 0xa6;

/// Run `body` with `BUFFERS` to itself. The suite runs one test at a time, so a second holder
/// is a bug in these tests and fails the one that asked.
pub(crate) fn with_buffers(body: impl FnOnce(&mut Buffers)) {
    let mut buffers = BUFFERS
        .try_lock()
        .expect("two tests want the fake card's buffers");
    buffers.original.fill(STALE);
    buffers.scratch.fill(STALE);
    body(&mut buffers);
}

/// What the fake card holds before a test: odd (so never zero) and different for each sector,
/// except sector 0, which is the master boot record, and the gap of a `blank` card, which is zero.
pub(crate) fn original_byte(lba: usize, i: usize, blank: bool) -> u8 {
    let gap = (GAP_FIRST as usize..(GAP_FIRST + GAP_COUNT) as usize).contains(&lba);
    match lba {
        0 => table_sector(4)[i],
        _ if gap && blank => 0,
        _ => ((lba * 13 + i * 7) as u8) | 1,
    }
}

/// Sector 0 with one FAT32 partition starting at `start`.
pub(crate) fn table_sector(start: u32) -> [u8; BLOCK_BYTES] {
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
pub(crate) struct FakeCard<'a> {
    pub(crate) sectors: &'a mut [u8; FAKE_BYTES],
    pub(crate) now: u64,
    pub(crate) control: u32,
    pub(crate) raw_interrupt_status: u32,
    pub(crate) byte_count: u32,
    pub(crate) argument: u32,
    /// `RESP0` to `RESP3`: a short response is word 0.
    pub(crate) response: [u32; 4],
    pub(crate) read_at: usize,
    pub(crate) read_end: usize,
    pub(crate) write_at: usize,
    pub(crate) write_length: usize,
    pub(crate) write_received: usize,
    pub(crate) write_buffer: &'a mut [u8; GAP_BYTES],
    /// Commands the host started, and how many were data commands and how many of those wrote.
    pub(crate) commands: usize,
    pub(crate) data_commands: usize,
    pub(crate) writes: usize,
    /// The lowest and one past the highest sector a write command landed on.
    pub(crate) written: Option<(usize, usize)>,
    /// The data command (counted from 0, reads and writes together) whose response carries an
    /// error in its status.
    pub(crate) fail_data_command: Option<usize>,
    /// The write command (counted from 0) the card accepts and discards.
    pub(crate) drop_write: Option<usize>,
    /// The write command, and the sector it holds, that lands with its first byte inverted.
    pub(crate) corrupt_write: Option<(usize, usize)>,
    /// `TMOUT`, as the host last wrote it.
    pub(crate) timeout: u32,
    /// The card's `CURRENT_STATE`, which `CMD13` reports.
    pub(crate) card_state: u32,
    /// `CMD12` the host started.
    pub(crate) stops: usize,
    /// The card does not leave the sending-data state on `CMD12`.
    pub(crate) ignores_stop: bool,
    /// A data read timeout shorter than the card's access time has no effect.
    pub(crate) timeout_ignored: bool,
    /// On a data read timeout the controller sends its own `CMD12`, as it does after a
    /// multi-block transfer that ends, and reports it answered.
    pub(crate) automatic_stop_on_timeout: bool,
    /// `STATUS` reads that show `DAT0` busy after each write lands.
    pub(crate) busy_reads: u32,
    pub(crate) busy_left: u32,
}

impl<'a> FakeCard<'a> {
    pub(crate) const COMMAND_START: u32 = 1 << 31;
    pub(crate) const CONTROL: u32 = 0x000;
    pub(crate) const BYTE_COUNT: u32 = 0x020;
    pub(crate) const ARGUMENT: u32 = 0x028;
    pub(crate) const COMMAND: u32 = 0x02c;
    pub(crate) const RESPONSE_0: u32 = 0x030;
    pub(crate) const RESPONSE_3: u32 = 0x03c;
    pub(crate) const RAW_INTERRUPT_STATUS: u32 = 0x044;
    pub(crate) const VERSION: u32 = 0x06c;
    pub(crate) const HARDWARE_CONFIGURATION: u32 = 0x070;
    /// Where the version in `VERSION` puts the queue.
    pub(crate) const QUEUE: u32 = 0x200;
    pub(crate) const COMMAND_DONE: u32 = 1 << 2;
    pub(crate) const TRANSFER_OVER: u32 = 1 << 3;
    pub(crate) const TRANSMIT_REQUEST: u32 = 1 << 4;
    pub(crate) const RECEIVE_REQUEST: u32 = 1 << 5;
    pub(crate) const AUTOMATIC_STOP_DONE: u32 = 1 << 14;
    pub(crate) const DATA_READ_TIMEOUT: u32 = 1 << 9;
    /// The card's access time, in card clocks: a data read timeout shorter than this fires.
    pub(crate) const ACCESS_CLOCKS: u32 = 100;
    /// An error bit in a response, one `sd::read_blocks` and `write_blocks` refuse.
    pub(crate) const STATUS_ERROR: u32 = 1 << 31;
    /// `ACMD41`'s answer: powered up (bit 31), no high-capacity bit, so a standard-capacity
    /// card addressed in bytes.
    pub(crate) const OPERATION_CONDITIONS: u32 = 1 << 31 | 0x00ff_8000;
    /// A version 1 CSD, `RESP0` first: `READ_BL_LEN` (bits 83:80) 9, `C_SIZE` (bits 73:62) 1
    /// and `C_SIZE_MULT` (bits 49:47) 0, so (1 + 1) * 2^2 = 8 blocks of 512 bytes.
    pub(crate) const CARD_SPECIFIC_DATA: [u32; 4] = [0, 1 << 30, 9 << 16, 0];

    pub(crate) fn new(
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
    pub(crate) fn is_untouched(&self, blank_gap: bool) -> bool {
        self.sectors
            .iter()
            .enumerate()
            .all(|(at, &b)| b == original_byte(at / BLOCK_BYTES, at % BLOCK_BYTES, blank_gap))
    }

    pub(crate) fn start_command(&mut self, index: u32) {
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

    pub(crate) fn receive_word(&mut self, word: u32) {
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
                    self.raw_interrupt_status |= Self::TRANSFER_OVER | Self::AUTOMATIC_STOP_DONE;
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
pub(crate) fn host_over(fake: FakeCard<'_>) -> (HostController<FakeCard<'_>>, Card) {
    let (mut host, _) = HostController::new(fake, 50_000_000, Some(128)).unwrap();
    let card = sd::identify(&mut host, BusWidth::Four).unwrap();
    assert_eq!(card.blocks(), FAKE_SECTORS as u64);
    assert_eq!(card.bus_width(), BusWidth::Four);
    host.registers_mut().commands = 0;
    (host, card)
}
