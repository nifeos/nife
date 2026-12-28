//! **The part of a disk a block server may touch**, in sectors, the block arithmetic a disk driver
//! translates its client's requests through, and the lookup of the Moho data partition in a table
//! nobody has judged. One check, shared by the disk drivers, that no block a driver translates
//! leaves the window its spawner chose; and one lookup that every refusal turns into "serve
//! nothing", never "serve the whole disk".
//!
//! # BUGS
//!
//! - The backup table is never read, so a disk whose primary table is damaged is refused although
//!   its backup is good.
//! - A table whose device size differs from the disk's is accepted when the partition fits, because
//!   a disk cloned onto a larger one is not an attack.
//! - Only Non-Volatile Memory Express (NVMe) uses the lookup, and virtio and the Secure
//!   Digital (SD) card follow in nifeos/nife#5453.
//!
//! Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

#[cfg(feature = "lookup")]
mod lookup;
#[cfg(feature = "lookup")]
pub use lookup::{LookupError, TABLE_BLOCKS, find_data_partition};
use moho_abi::block;

/// A sector: 512 bytes, the unit a disk's window is measured in.
///
/// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
pub const SECTOR_BYTES: u64 = 512;

/// Sectors in one `blk` block: eight, for a 4096-byte filesystem block.
///
/// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
/// crate, where the name had no block.
pub const SECTORS_PER_BLOCK: u64 = (block::BLOCK_BYTES as u64) / SECTOR_BYTES;

// Index exception (2026-12-28): every disk driver's window type, shared by the lookup child.
/// **The part of a disk a server may touch**, in sectors.
///
/// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
/// crate, where the name had no block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// The first sector.
    pub first: u64,
    /// How many sectors. A whole number of `blk` blocks; the SD card's `Handoff::unpack` refuses
    /// anything else.
    pub sectors: u64,
    /// Whether `WRITE` is served. A read-only window answers it `EROFS`.
    pub writable: bool,
}

// Index exception (2026-12-28): the window's proved arithmetic is one shared item, not a feature.
impl Window {
    /// How many `blk` blocks the window holds.
    ///
    /// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
    /// crate, where the name had no block.
    #[must_use]
    pub const fn blocks(&self) -> u64 {
        self.sectors / SECTORS_PER_BLOCK
    }

    /// **The window's size in bytes**, saturating rather than wrapping at `u64::MAX`.
    ///
    /// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
    #[must_use]
    pub const fn size_bytes(&self) -> u64 {
        self.sectors.saturating_mul(SECTOR_BYTES)
    }

    /// **The first sector of `count` blocks from `block`**, or `None` if any of them is
    /// outside the window (or `count` is 0).
    ///
    /// ```
    /// use partition_window::Window;
    ///
    /// let w = Window { first: 2048, sectors: 64, writable: false };
    /// assert_eq!(w.translate(1, 2), Some(2056));
    /// assert_eq!(w.translate(7, 1), Some(2104));
    /// assert_eq!(w.translate(7, 2), None);
    /// ```
    ///
    /// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
    /// crate, where the name had no block.
    #[must_use]
    pub const fn translate(&self, block: u64, count: u64) -> Option<u64> {
        let Some(end) = block.checked_add(count) else {
            return None;
        };
        if count == 0 || end > self.blocks() {
            return None;
        }
        // `block * SECTORS_PER_BLOCK` is at most `sectors` here; the sum is checked so a window
        // that was never through `Handoff::unpack` still cannot wrap.
        self.first.checked_add(block * SECTORS_PER_BLOCK)
    }

    /// **The first device block of `count` filesystem blocks from `block`**, or `None` if any of
    /// them is outside the window, `count` is 0, or the window does not start on a block boundary.
    ///
    /// Name: provisional, minted 2026-12-28 (UTC) by lane/5450-installed-ext4-partition.
    #[must_use]
    pub const fn translate_to_block(&self, block: u64, count: u64) -> Option<u64> {
        match self.translate(block, count) {
            Some(sector) if sector.is_multiple_of(SECTORS_PER_BLOCK) => {
                Some(sector / SECTORS_PER_BLOCK)
            }
            _ => None,
        }
    }
}

#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests;
