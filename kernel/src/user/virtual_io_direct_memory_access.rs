//! Where a boot virtio device's DMA region records its own physical base.
//!
//! Name: provisional (milestone 872's lane, 2026-10-11 UTC; §281 (the kernel's user-mode file
//! splits into child modules of `user`)).

use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// Where [`boot_virtual_io_mmio_device`](super::device_starters), [`display_service`] and
/// [`keyboard_service`] write a DMA region's own physical base, in its first page's last eight
/// bytes (`moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`). No
/// driver's layout reaches there: entropy's rings and pool end at 0x500, `net_stack`'s rings and
/// frame buffers at 0xF00.
pub(crate) const DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET: u64 =
    moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET;
const _: () =
    assert!(DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET + 8 <= FRAME_BYTES);

/// Write the DMA region `dma`'s own physical base into its first page, at
/// [`DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`].
/// The one place every boot virtio device's region learns where it is; see that constant.
pub(crate) fn write_dma_phys(dma: u64) {
    // SAFETY: `dma` is a fresh frame the caller just allocated, direct-mapped and owned by nobody
    // else yet, and `DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET + 8` is inside
    // `FRAME_BYTES` (the assertion above), so the write stays in the frame.
    unsafe {
        core::ptr::write_unaligned(
            (mmu::phys_to_virt(PhysicalMemoryAddress::new(dma)).get() as *mut u8)
                .add(DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET as usize)
                .cast::<u64>(),
            dma,
        );
    }
}
