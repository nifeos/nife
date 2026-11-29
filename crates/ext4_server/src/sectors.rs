//! **Sectors over the block capability**: an ext4 implementation reads sectors, and the block
//! capability (`file_system_contract::block`) moves whole 4,096-byte blocks. [`Sectors`] serves the
//! first from the second, and writes a sector by reading its block, changing the sector and
//! writing the whole block back.
//!
//! Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.

use file_system_contract::block;

use crate::{ErrorNumber, INPUT_OUTPUT_ERROR};

/// The sector size the server reports to the ext4 implementation:
/// `file_system_contract::block::LOGICAL_BLOCK_BYTES`, because the block capability does not
/// carry the device's own. Every read and write reaches the device as whole blocks, so the bytes
/// are right whatever the device's sector is, and an ext4 block of 1,024 or 2,048 bytes mounts on
/// any device. What a write cannot know is the device's unit of atomicity, which is why the
/// device's own size is wanted (see BUGS in the crate root).
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub const SECTOR_BYTES: u32 = block::LOGICAL_BLOCK_BYTES as u32;

/// One block, in bytes.
const BLOCK: usize = block::BLOCK_BYTES;

/// **The block capability, as [`Sectors`] reaches it**: read one block, the device's size, and,
/// for a writable device, write one block and flush. The confined server's implementation is a
/// `block::READ` request; a host test's is a file. A read-only device keeps the defaults, which
/// answer `EROFS`.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub trait BlockDevice {
    /// Read block `index` (of [`file_system_contract::block::BLOCK_BYTES`] bytes) into `out`.
    fn read_block(&mut self, index: u64, out: &mut [u8; BLOCK]) -> Result<(), ErrorNumber>;

    /// The device's size in bytes, as `block::GET_SIZE_BYTES` answers.
    fn size_bytes(&self) -> u64;

    /// Write `data` to block `index`.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn write_block(&mut self, index: u64, data: &[u8; BLOCK]) -> Result<(), ErrorNumber> {
        let _ = (index, data);
        Err(file_system_contract::directory::EROFS)
    }

    /// Make every block written so far durable, as `block::FLUSH` does, and return the device's
    /// count of completed flushes.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        Err(file_system_contract::directory::EROFS)
    }
}

/// **A block device read as sectors of one size**, with the last block read kept, since an ext4
/// implementation reads its metadata a sector or two at a time.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub struct Sectors<D> {
    device: D,
    sector_bytes: u32,
    cached: Option<(u64, [u8; BLOCK])>,
}

impl<D: BlockDevice> Sectors<D> {
    /// Read `device` as sectors of `sector_bytes`, or `None` unless that is a power of two from
    /// 512 to one block.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn new(device: D, sector_bytes: u32) -> Option<Self> {
        let valid = sector_bytes.is_power_of_two() && (512..=BLOCK as u32).contains(&sector_bytes);
        valid.then_some(Sectors {
            device,
            sector_bytes,
            cached: None,
        })
    }

    /// The sector size this reads in.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn sector_bytes(&self) -> u32 {
        self.sector_bytes
    }

    /// How many whole sectors the device holds.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn sectors(&self) -> u64 {
        self.device.size_bytes() / u64::from(self.sector_bytes)
    }

    /// Read `count` sectors from `first` into the start of `out`. `EIO` when `out` is too short
    /// or the range runs past the device, and the device's own error when a block read fails.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn read(&mut self, first: u64, count: u32, out: &mut [u8]) -> Result<(), ErrorNumber> {
        let sector = u64::from(self.sector_bytes);
        let length = u64::from(count) * sector;
        let start = first.checked_mul(sector).ok_or(INPUT_OUTPUT_ERROR)?;
        let end = start.checked_add(length).ok_or(INPUT_OUTPUT_ERROR)?;
        if (out.len() as u64) < length || end > self.sectors() * sector {
            return Err(INPUT_OUTPUT_ERROR);
        }
        // One pass per block the range touches, so the loop is bounded by the range itself.
        let block = BLOCK as u64;
        let mut filled = 0;
        for index in start / block..end.div_ceil(block) {
            let base = index * block;
            let from = (start.max(base) - base) as usize;
            let to = (end.min(base + block) - base) as usize;
            let data = self.block(index)?;
            out[filled..filled + to - from].copy_from_slice(&data[from..to]);
            filled += to - from;
        }
        Ok(())
    }

    /// Write `count` sectors from the start of `data` at `first`. A block the range covers only
    /// in part is read first and written back whole. `EIO` when `data` is too short or the range
    /// runs past the device; the device's own error, `EROFS` for a read-only one, when a block
    /// write fails. The kept block always matches the device, so a failed write leaves no stale
    /// copy behind.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn write(&mut self, first: u64, count: u32, data: &[u8]) -> Result<(), ErrorNumber> {
        let sector = u64::from(self.sector_bytes);
        let length = u64::from(count) * sector;
        let start = first.checked_mul(sector).ok_or(INPUT_OUTPUT_ERROR)?;
        let end = start.checked_add(length).ok_or(INPUT_OUTPUT_ERROR)?;
        if (data.len() as u64) < length || end > self.sectors() * sector {
            return Err(INPUT_OUTPUT_ERROR);
        }
        let block = BLOCK as u64;
        let mut taken = 0;
        for index in start / block..end.div_ceil(block) {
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
        }
        Ok(())
    }

    /// Make every sector written so far durable, and return the device's flush count.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    pub fn flush(&mut self) -> Result<u64, ErrorNumber> {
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
