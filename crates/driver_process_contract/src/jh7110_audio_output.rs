//! What the kernel and the JH7110 audio output driver agree on: where the spawner maps the
//! driver's four windows, the slots it grants, and the two spawn words. The driver
//! (`components/src/jh7110_audio_output.rs`) serves interface 28 (`moho_abi::audio_output`) over
//! the chip's pulse-width-modulation converter, fed by the chip's DMA engine from a ring in the
//! DMA region. The region is the only memory the driver points the engine at; the driver builds
//! every descriptor inside it (`jh7110_audio_output::direct_memory_access::LoopingChain`).
//!
//! Name: provisional.

use moho_abi::layout::{PAGE_BYTES, PAIR_PAGES};
use startup_page_contract::WindowKind;

/// Where the spawner maps the converter's register page, device-typed.
///
/// Name: provisional.
pub const CONVERTER_VIRTUAL_ADDRESS: u64 = PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
    .start()
    .get();
/// Where the spawner maps the DMA engine's first page, device-typed: the engine's common registers
/// and the first channel's, every register the driver touches.
///
/// Name: provisional.
pub const DIRECT_MEMORY_ACCESS_REGISTER_VIRTUAL_ADDRESS: u64 = PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0061_0000))
    .start()
    .get();
/// Pages in the DMA region: one page of descriptors, then the ring's
/// [`RING_PAGES`].
///
/// Name: provisional.
pub const DIRECT_MEMORY_ACCESS_REGION_PAGES: usize = 1 + RING_PAGES;
/// Where the ring starts in the DMA region, in bytes: the page after the descriptors. The driver
/// builds its chain there, and the audio bench boot decodes the engine's registers against it.
///
/// Name: provisional.
pub const RING_OFFSET_BYTES: u64 = PAGE_BYTES;
/// Pages the ring takes at most: `moho_abi::audio_output::MAXIMUM_RING_BYTES`.
///
/// Name: provisional.
pub const RING_PAGES: usize = moho_abi::audio_output::MAXIMUM_RING_BYTES / PAGE_BYTES as usize;
/// Where the spawner maps the DMA region, [`DIRECT_MEMORY_ACCESS_REGION_PAGES`] physically
/// contiguous pages, read/write.
///
/// Name: provisional.
pub const DIRECT_MEMORY_ACCESS_REGION_VIRTUAL_ADDRESS: u64 = PAIR_PAGES
    .window(
        memory_address_kinds::VirtualCpuAddress::new(0x0070_0000),
        DIRECT_MEMORY_ACCESS_REGION_PAGES as u64 * PAGE_BYTES,
    )
    .start()
    .get();
/// Pages in the transfer region the driver shares with its client.
///
/// Name: provisional.
pub const TRANSFER_PAGES: usize = moho_abi::audio_output::TRANSFER_BYTES / PAGE_BYTES as usize;
/// Where the spawner maps the transfer region, [`TRANSFER_PAGES`] pages, read/write.
///
/// Name: provisional.
pub const TRANSFER_VIRTUAL_ADDRESS: u64 = PAIR_PAGES
    .window(
        memory_address_kinds::VirtualCpuAddress::new(0x0080_0000),
        TRANSFER_PAGES as u64 * PAGE_BYTES,
    )
    .start()
    .get();

/// [`CONVERTER_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional.
pub const CONVERTER_KIND: WindowKind = WindowKind(31);
/// [`DIRECT_MEMORY_ACCESS_REGISTER_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional.
pub const DIRECT_MEMORY_ACCESS_REGISTER_KIND: WindowKind = WindowKind(32);
/// [`DIRECT_MEMORY_ACCESS_REGION_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional.
pub const DIRECT_MEMORY_ACCESS_REGION_KIND: WindowKind = WindowKind(33);
/// [`TRANSFER_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional.
pub const TRANSFER_KIND: WindowKind = WindowKind(34);

/// The slot the driver receives interface 28's calls on.
///
/// Name: provisional.
pub const REQUEST_SLOT: u64 = 0;
/// The slot the driver sends its one readiness message on.
///
/// Name: provisional.
pub const READY_SLOT: u64 = 1;
/// The slot of the notification bound to the driver's thread, which its poll timer signals.
///
/// Name: provisional.
pub const NOTIFICATION_SLOT: u64 = 2;
/// The slot of the driver's poll timer.
///
/// Name: provisional.
pub const TIMER_SLOT: u64 = 3;

/// **What the driver is told at spawn**: where its DMA region starts in physical memory, which
/// every address it hands the engine is built from, and the converter's core clock rate, which
/// the kernel read from the clock words and the driver turns into a sample rate.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handoff {
    /// The DMA region's first byte, physical, page-aligned.
    pub region_physical_address: u64,
    /// The converter's core clock, in hertz.
    pub core_clock_hertz: u64,
}

impl Handoff {
    /// The two spawn words: the region's physical address, then the core clock's rate.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn pack(&self) -> [u64; 2] {
        [self.region_physical_address, self.core_clock_hertz]
    }

    /// **The handoff `pack` made, or `None`**: a region that is not page-aligned or is at 0, a
    /// region whose end does not fit in 64 bits, or a clock of 0.
    ///
    /// Name: provisional.
    #[must_use]
    pub const fn unpack(words: [u64; 2]) -> Option<Handoff> {
        let [region_physical_address, core_clock_hertz] = words;
        let ok = region_physical_address != 0
            && region_physical_address % PAGE_BYTES == 0
            && region_physical_address
                .checked_add(DIRECT_MEMORY_ACCESS_REGION_PAGES as u64 * PAGE_BYTES)
                .is_some()
            && core_clock_hertz != 0;
        if ok {
            Some(Handoff {
                region_physical_address,
                core_clock_hertz,
            })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spawn_words_round_trip_and_nothing_else_unpacks() {
        let h = Handoff {
            region_physical_address: 0x4_0000_0000,
            core_clock_hertz: 12_375_000,
        };
        assert_eq!(Handoff::unpack(h.pack()), Some(h));
        assert_eq!(Handoff::unpack([0, 12_375_000]), None);
        assert_eq!(Handoff::unpack([0x4_0000_0800, 12_375_000]), None);
        assert_eq!(Handoff::unpack([0x4_0000_0000, 0]), None);
        assert_eq!(Handoff::unpack([!0xfff, 1]), None);
        // Two pages below 2^64: the region's 17 pages do not fit.
        assert_eq!(
            Handoff::unpack([0u64.wrapping_sub(2 * PAGE_BYTES), 1]),
            None
        );
    }

    #[test]
    fn the_windows_hold_the_contracts_sizes_and_do_not_overlap() {
        assert_eq!(RING_PAGES, 16);
        assert_eq!(TRANSFER_PAGES, 16);
        // The descriptors' page, then the ring, filling the region.
        assert_eq!(
            DIRECT_MEMORY_ACCESS_REGION_PAGES as u64 * PAGE_BYTES,
            RING_OFFSET_BYTES + RING_PAGES as u64 * PAGE_BYTES
        );
        let windows = [
            (CONVERTER_VIRTUAL_ADDRESS, 1),
            (DIRECT_MEMORY_ACCESS_REGISTER_VIRTUAL_ADDRESS, 1),
            (
                DIRECT_MEMORY_ACCESS_REGION_VIRTUAL_ADDRESS,
                DIRECT_MEMORY_ACCESS_REGION_PAGES as u64,
            ),
            (TRANSFER_VIRTUAL_ADDRESS, TRANSFER_PAGES as u64),
        ];
        for (n, &(start, pages)) in windows.iter().enumerate() {
            let end = start + pages * PAGE_BYTES;
            for &(other, other_pages) in &windows[..n] {
                assert!(end <= other || other + other_pages * PAGE_BYTES <= start);
            }
        }
    }
}
