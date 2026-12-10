//! What the kernel and the EL0 SD/MMC block server agree on: where the spawner maps the server's
//! two windows (the server reads them from the startup page), the part of the card it may serve, and the three spawn words that say so. The server
//! (`components/src/designware_mobile_storage.rs`) answers `moho_abi::block`, the four
//! verbs the virtio and NVMe block servers answer, so the FS server cannot tell which disk it has.
//! Its blocks are 4096 bytes; the card's are 512. A request names blocks inside a window the kernel
//! chose at spawn, never a card address, and [`Window::translate`] is the one place a block becomes
//! a sector; a Kani harness proves no request reaches outside it. Which window radon's filesystem
//! gets is a fact two programs must agree on, so an architect's call (`designware_mobile_storage`'s
//! BUGS and the block of milestone 53 (the board's own peripherals: network and storage on real
//! silicon)).
//!
//! Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone-cuts, after the crate it
//! serves; the module was `designware_mobile_storage::serve` until the process layout left that
//! crate.

use moho_abi::block;
use startup_page_contract::WindowKind;

/// Where the spawner maps the controller's first page, device-typed, and lists it on the startup
/// page, where the server reads it.
///
/// Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone-cuts. It was the
/// driver crate's `REGISTER_VA`, renamed to spell out the address as `nifeos/record:design/naming.md` asks.
pub const REGISTER_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
    .start()
    .get();
/// Where the spawner maps the transfer region the server shares with its client,
/// [`block::TRANSFER_BLOCKS`] pages, and lists it on the startup page, where the server reads it.
///
/// Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone-cuts. It was the
/// driver crate's `TRANSFER_VA`, renamed to spell out the address as `nifeos/record:design/naming.md` asks.
pub const TRANSFER_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0070_0000))
    .start()
    .get();

/// [`REGISTER_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/startup-page-spawners.
pub const REGISTER_KIND: WindowKind = WindowKind(8);
/// [`TRANSFER_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/startup-page-spawners.
pub const TRANSFER_KIND: WindowKind = WindowKind(9);

/// Card sectors in one `blk` block. An SD card's sector is 512 bytes, fixed by the SD specification.
///
/// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
/// crate, where the name had no block.
pub const SECTORS_PER_BLOCK: u64 = (block::BLOCK_BYTES as u64) / 512;

/// **The part of the card a server may touch**, in card sectors.
///
/// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
/// crate, where the name had no block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// The first sector.
    pub first: u64,
    /// How many sectors. A whole number of `blk` blocks; [`Handoff::unpack`] refuses anything else.
    pub sectors: u64,
    /// Whether `WRITE` is served. A read-only window answers it `EROFS`.
    pub writable: bool,
}

impl Window {
    /// How many `blk` blocks the window holds.
    ///
    /// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
    /// crate, where the name had no block.
    #[must_use]
    pub const fn blocks(&self) -> u64 {
        self.sectors / SECTORS_PER_BLOCK
    }

    /// **The first card sector of `count` blocks from `block`**, or `None` if any of them is
    /// outside the window (or `count` is 0).
    ///
    /// ```
    /// use driver_process_contract::designware_mobile_storage::Window;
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
}

/// The spawn words' tag, so a server handed some other program's words refuses them.
///
/// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
/// crate, where the name had no block.
pub const ROLE: u64 = 0x5d17;

/// **Everything the server is told at spawn**: the window, and the three facts about the slot the
/// controller needs that the server cannot read for itself.
///
/// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
/// crate, where the name had no block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handoff {
    /// The part of the card to serve.
    pub window: Window,
    /// The `ciu` clock's rate.
    pub card_interface_unit_hertz: u32,
    /// The slot's bus width: 1, 4 or 8.
    pub bus_width: u8,
    /// The FIFO's depth in words, 1 to 255.
    #[doc(alias = "fifo")]
    pub queue_depth: u8,
}

/// The spawn word's four shifted fields share no bit (the role above bit 48, the queue depth at
/// 40:47, the writable bit at 39, the bus width at 32:35; the clock rate below needs no assertion,
/// a `u32` cannot reach bit 32), which the compiler checks here; the mutation exclusion for
/// [`Handoff::pack`] names this constant. The constant-assertion lint is off on purpose: the
/// assertion is constant by construction, and the compiler checking it is its job.
///
/// Name: provisional, minted 2026-10-28 (UTC) by lane/954-remaining-crates.
#[allow(clippy::assertions_on_constants, clippy::eq_op)]
pub const THE_SPAWN_WORD_FIELDS_SHARE_NO_BIT: () = assert!(
    (ROLE << 48) + (0xffu64 << 40) + (1 << 39) + (0xf << 32)
        == (ROLE << 48) | (0xffu64 << 40) | (1 << 39) | (0xf << 32)
);

impl Handoff {
    /// The three spawn words: `[ROLE << 48 | queue_depth << 40 | writable << 39 | bus_width << 32
    /// | card_interface_unit_hertz, first, sectors]`.
    ///
    /// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
    /// crate, where the name had no block.
    #[must_use]
    pub const fn pack(&self) -> [u64; 3] {
        [
            ROLE << 48
                | (self.queue_depth as u64) << 40
                | (self.window.writable as u64) << 39
                | ((self.bus_width & 0xf) as u64) << 32
                | self.card_interface_unit_hertz as u64,
            self.window.first,
            self.window.sectors,
        ]
    }

    /// **The handoff `pack` made, or `None`**: a wrong tag, a bus width that is not 1, 4 or 8, a
    /// zero clock or FIFO, an empty window, a window that is not whole blocks, or one whose end
    /// does not fit in 64 bits.
    ///
    /// Name: provisional, carried 2026-10-25 (UTC) by lane crates-stand-alone-cuts from the driver
    /// crate, where the name had no block.
    #[must_use]
    pub const fn unpack(words: [u64; 3]) -> Option<Handoff> {
        let [w0, first, sectors] = words;
        let bus_width = ((w0 >> 32) & 0x7f) as u8;
        let h = Handoff {
            window: Window {
                first,
                sectors,
                writable: (w0 >> 39) & 1 == 1,
            },
            card_interface_unit_hertz: w0 as u32,
            bus_width,
            queue_depth: (w0 >> 40) as u8,
        };
        let ok = w0 >> 48 == ROLE
            && matches!(bus_width, 1 | 4 | 8)
            && h.card_interface_unit_hertz != 0
            && h.queue_depth != 0
            && sectors != 0
            && sectors % SECTORS_PER_BLOCK == 0
            && first.checked_add(sectors).is_some();
        if ok { Some(h) } else { None }
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handoff_round_trips_and_nothing_else_unpacks() {
        let h = Handoff {
            window: Window {
                first: 2048,
                sectors: 1 << 20,
                writable: true,
            },
            card_interface_unit_hertz: 50_000_000,
            bus_width: 4,
            queue_depth: 32,
        };
        assert_eq!(Handoff::unpack(h.pack()), Some(h));
        let ro = Handoff {
            window: Window {
                writable: false,
                ..h.window
            },
            ..h
        };
        assert_eq!(Handoff::unpack(ro.pack()), Some(ro));
        let [w0, a, b] = h.pack();
        assert_eq!(Handoff::unpack([w0 ^ 1 << 48, a, b]), None);
        assert_eq!(Handoff::unpack([w0, a, b - 1]), None);
        assert_eq!(Handoff::unpack([w0, a, 0]), None);
        assert_eq!(Handoff::unpack([w0, u64::MAX, b]), None);
        let three = Handoff { bus_width: 3, ..h };
        assert_eq!(Handoff::unpack(three.pack()), None);
    }

    #[test]
    fn a_blk_block_is_eight_card_sectors() {
        assert_eq!(SECTORS_PER_BLOCK, 8);
        let w = Window {
            first: 0,
            sectors: 16,
            writable: true,
        };
        assert_eq!(w.blocks(), 2);
        assert_eq!(w.translate(0, 0), None);
        assert_eq!(w.translate(u64::MAX, 2), None);
    }
}
