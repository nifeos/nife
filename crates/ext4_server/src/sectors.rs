//! **Sectors over the block capability**: an ext4 implementation reads sectors, and the block
//! capability (`file_system_contract::block`) moves whole 4,096-byte blocks. [`Sectors`] serves the
//! first from the second, and writes a sector by reading its block, changing the sector and
//! writing the whole block back.
//!
//! Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.

use file_system_contract::block;

use crate::{ErrorNumber, INPUT_OUTPUT_ERROR};

/// The sector size the server reports to the ext4 implementation when the block server cannot say
/// its device's own (`block::Operation::GET_LOGICAL_BLOCK_BYTES` answers `EINVAL`):
/// `file_system_contract::block::LOGICAL_BLOCK_BYTES`. Every read reaches the device as whole
/// blocks, so the bytes are right whatever the device's sector is. A write is not: the journal
/// counts on the device writing a logical block whole or not at all, so [`Sectors::mount`]
/// refuses every write on such a device.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub const SECTOR_BYTES: u32 = block::LOGICAL_BLOCK_BYTES as u32;

/// One block, in bytes.
const BLOCK: usize = block::BLOCK_BYTES;

/// **The block capability, as [`Sectors`] reaches it**: read one block, the device's size, and,
/// for a writable device, write one block and flush. The confined server's implementation is a
/// `block::Operation::READ` request; a host test's is a file. A read-only device keeps the defaults, which
/// answer `EROFS`.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub trait BlockDevice {
    /// Read block `index` (of [`file_system_contract::block::BLOCK_BYTES`] bytes) into `out`.
    fn read_block(&mut self, index: u64, out: &mut [u8; BLOCK]) -> Result<(), ErrorNumber>;

    /// The device's size in bytes, as `block::Operation::GET_SIZE_BYTES` answers.
    fn size_bytes(&self) -> u64;

    /// Write `data` to block `index`.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn write_block(&mut self, index: u64, data: &[u8; BLOCK]) -> Result<(), ErrorNumber> {
        let _ = (index, data);
        Err(file_system_contract::directory::EROFS)
    }

    /// Read the whole blocks from block `first` into `out`, whose length is a whole number of
    /// blocks, and at least one; `EIO` when it is not. The default reads them one [`BlockDevice::read_block`] at a
    /// time. A device that moves several blocks in one request overrides it: [`Sectors`] calls it
    /// for every run of two or more whole blocks, so a 64 KiB file read is one request, not
    /// sixteen.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-server-operation-cost.
    fn read_blocks(&mut self, first: u64, out: &mut [u8]) -> Result<(), ErrorNumber> {
        let (chunks, rest) = out.as_chunks_mut::<BLOCK>();
        if chunks.is_empty() || !rest.is_empty() {
            return Err(INPUT_OUTPUT_ERROR);
        }
        for (index, chunk) in (first..).zip(chunks) {
            self.read_block(index, chunk)?;
        }
        Ok(())
    }

    /// Write the whole blocks of `data`, whose length is a whole number of blocks, and at least
    /// one, from block `first`; `EIO` when it is not. The default writes them one [`BlockDevice::write_block`] at
    /// a time, in order, and stops at the first that fails. An override may write them in any
    /// order: nothing is durable before [`BlockDevice::flush`].
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-server-operation-cost.
    fn write_blocks(&mut self, first: u64, data: &[u8]) -> Result<(), ErrorNumber> {
        let (chunks, rest) = data.as_chunks::<BLOCK>();
        if chunks.is_empty() || !rest.is_empty() {
            return Err(INPUT_OUTPUT_ERROR);
        }
        for (index, chunk) in (first..).zip(chunks) {
            self.write_block(index, chunk)?;
        }
        Ok(())
    }

    /// Make every block written so far durable, as `block::Operation::FLUSH` does, and return the device's
    /// count of completed flushes.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        Err(file_system_contract::directory::EROFS)
    }

    /// The device's logical block size in bytes, as `block::Operation::GET_LOGICAL_BLOCK_BYTES` answers:
    /// the unit it writes whole or not at all. The default is that answer's refusal, `EINVAL`,
    /// from a block server that does not know.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/190-logical-block-size.
    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        Err(file_system_contract::directory::EINVAL)
    }
}

/// **A block device read as sectors of one size**, with the last block read kept, since an ext4
/// implementation reads its metadata a sector or two at a time.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub struct Sectors<D> {
    device: D,
    sector_size_bytes: u32,
    writable: bool,
    cached: Option<(u64, [u8; BLOCK])>,
}

impl<D: BlockDevice> Sectors<D> {
    /// Read `device` as sectors of `sector_size_bytes`, or `None` unless that is a power of two from
    /// 512 to one block.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn new(device: D, sector_size_bytes: u32) -> Option<Self> {
        valid_sector_bytes(sector_size_bytes).then_some(Sectors {
            device,
            sector_size_bytes,
            writable: true,
            cached: None,
        })
    }

    /// Ask `device` its logical block size, once, and read it as sectors of that size. A device
    /// that answers `EINVAL` does not know its size: it is read as sectors of [`SECTOR_BYTES`],
    /// and every [`Sectors::write`] and [`Sectors::flush`] answers `EROFS`, since a journal laid
    /// out in a unit the device may tear is no journal. `EIO` for an answer the contract does not
    /// allow (not a power of two from 512 to one block), and any other error as the device gave it.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/190-logical-block-size.
    pub fn mount(mut device: D) -> Result<Self, ErrorNumber> {
        let (sector_size_bytes, writable) = match device.logical_block_size_bytes() {
            Ok(bytes) if valid_sector_bytes(bytes) => (bytes, true),
            Ok(_) => return Err(INPUT_OUTPUT_ERROR),
            Err(file_system_contract::directory::EINVAL) => (SECTOR_BYTES, false),
            Err(other) => return Err(other),
        };
        Ok(Sectors {
            device,
            sector_size_bytes,
            writable,
            cached: None,
        })
    }

    /// Whether [`Sectors::write`] may reach the device: false when the device could not say its
    /// logical block size.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/190-logical-block-size.
    pub fn is_writable(&self) -> bool {
        self.writable
    }

    /// The sector size this reads in.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn sector_size_bytes(&self) -> u32 {
        self.sector_size_bytes
    }

    /// How many whole sectors the device holds.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn sectors(&self) -> u64 {
        self.device.size_bytes() / u64::from(self.sector_size_bytes)
    }

    /// Read `count` sectors from `first` into the start of `out`. `EIO` when `out` is too short
    /// or the range runs past the device, and the device's own error when a block read fails.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn read(&mut self, first: u64, count: u32, out: &mut [u8]) -> Result<(), ErrorNumber> {
        let sector = u64::from(self.sector_size_bytes);
        let length = u64::from(count) * sector;
        let start = first.checked_mul(sector).ok_or(INPUT_OUTPUT_ERROR)?;
        let end = start.checked_add(length).ok_or(INPUT_OUTPUT_ERROR)?;
        if (out.len() as u64) < length || end > self.sectors() * sector {
            return Err(INPUT_OUTPUT_ERROR);
        }
        // Each pass takes one block the range touches in part, or one run of whole blocks, so the
        // loop is bounded by the range itself. A run of two or more whole blocks is one device
        // request; a lone block goes through the kept one.
        let block = BLOCK as u64;
        let mut filled = 0;
        let mut index = start / block;
        while index < end.div_ceil(block) {
            let run = whole_run(index, start, end);
            if run >= 2 {
                let bytes = (run * block) as usize;
                self.device
                    .read_blocks(index, &mut out[filled..filled + bytes])?;
                filled += bytes;
                index += run;
                continue;
            }
            let base = index * block;
            let from = (start.max(base) - base) as usize;
            let to = (end.min(base + block) - base) as usize;
            let data = self.block(index)?;
            out[filled..filled + to - from].copy_from_slice(&data[from..to]);
            filled += to - from;
            index += 1;
        }
        Ok(())
    }

    /// Write `count` sectors from the start of `data` at `first`. A block the range covers only
    /// in part is read first and written back whole. `EIO` when `data` is too short or the range
    /// runs past the device; `EROFS` on a device that could not say its logical block size (see
    /// [`Sectors::mount`]); the device's own error, `EROFS` for a read-only one, when a block
    /// write fails. The kept block always matches the device, so a failed write leaves no stale
    /// copy behind.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn write(&mut self, first: u64, count: u32, data: &[u8]) -> Result<(), ErrorNumber> {
        if !self.writable {
            return Err(file_system_contract::directory::EROFS);
        }
        let sector = u64::from(self.sector_size_bytes);
        let length = u64::from(count) * sector;
        let start = first.checked_mul(sector).ok_or(INPUT_OUTPUT_ERROR)?;
        let end = start.checked_add(length).ok_or(INPUT_OUTPUT_ERROR)?;
        if (data.len() as u64) < length || end > self.sectors() * sector {
            return Err(INPUT_OUTPUT_ERROR);
        }
        let block = BLOCK as u64;
        let mut taken = 0;
        let mut index = start / block;
        while index < end.div_ceil(block) {
            let run = whole_run(index, start, end);
            if run >= 2 {
                let bytes = (run * block) as usize;
                let last = index + run - 1;
                if matches!(self.cached, Some((at, _)) if (index..=last).contains(&at)) {
                    self.cached = None;
                }
                self.device
                    .write_blocks(index, &data[taken..taken + bytes])?;
                let mut kept = [0u8; BLOCK];
                kept.copy_from_slice(&data[taken + bytes - BLOCK..taken + bytes]);
                self.cached = Some((last, kept));
                taken += bytes;
                index += run;
                continue;
            }
            let base = index * block;
            let from = (start.max(base) - base) as usize;
            let to = (end.min(base + block) - base) as usize;
            let mut whole = if from == 0 && to == BLOCK {
                [0u8; BLOCK]
            } else {
                *self.block(index)?
            };
            whole[from..to].copy_from_slice(&data[taken..taken + to - from]);
            taken += to - from;
            if matches!(self.cached, Some((at, _)) if at == index) {
                self.cached = None;
            }
            self.device.write_block(index, &whole)?;
            self.cached = Some((index, whole));
            index += 1;
        }
        Ok(())
    }

    /// Make every sector written so far durable, and return the device's flush count.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    pub fn flush(&mut self) -> Result<u64, ErrorNumber> {
        if !self.writable {
            return Err(file_system_contract::directory::EROFS);
        }
        self.device.flush()
    }

    /// The device, for a test that counts its reads.
    #[cfg(test)]
    pub(crate) fn device(&self) -> &D {
        &self.device
    }

    fn block(&mut self, index: u64) -> Result<&[u8; BLOCK], ErrorNumber> {
        if !matches!(self.cached, Some((at, _)) if at == index) {
            let mut data = [0u8; BLOCK];
            self.device.read_block(index, &mut data)?;
            self.cached = Some((index, data));
        }
        match &self.cached {
            Some((_, data)) => Ok(data),
            None => Err(INPUT_OUTPUT_ERROR),
        }
    }
}

/// How many whole blocks the byte range `start..end` covers from block `index` on: 0 when block
/// `index` is covered only in part.
fn whole_run(index: u64, start: u64, end: u64) -> u64 {
    let block = BLOCK as u64;
    let base = index * block;
    if base < start {
        return 0;
    }
    (end / block).saturating_sub(index)
}

/// Whether `bytes` is a sector size [`Sectors`] reads in: a power of two from 512 to one block.
fn valid_sector_bytes(bytes: u32) -> bool {
    bytes.is_power_of_two() && (512..=BLOCK as u32).contains(&bytes)
}
