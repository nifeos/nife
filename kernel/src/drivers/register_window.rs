//! The kernel's constructor for a mapped register window: a physical range through the direct map.
//!
//! A driver hands the physical range its device's registers occupy to [`mapped`], which turns it
//! into a [`MappedRegisterWindow`] through [`crate::arch::mmu::phys_to_virt`], so the mapped base
//! never leaves the window.
//!
//! Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.

use mapped_register_window::MappedRegisterWindow;
use memory_address_kinds::PhysicalMemoryAddress;

use crate::arch::mmu::phys_to_virt;

/// **A mapped register window over the physical range at `physical_address`**, built from the
/// direct map's address for it.
///
/// # Safety
///
/// The physical range `physical_address .. physical_address + length_bytes` must be mapped in the
/// direct map for as long as the window is used, and must belong to the device the caller drives.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
pub(crate) unsafe fn mapped(
    physical_address: PhysicalMemoryAddress,
    length_bytes: u64,
) -> MappedRegisterWindow {
    let mapped_base = phys_to_virt(physical_address);
    // SAFETY: the caller's contract says the physical range is mapped in the direct map for as
    // long as the window is used, which `phys_to_virt` maps to `mapped_base`, and says the range
    // belongs to the device the caller drives.
    unsafe { MappedRegisterWindow::new(physical_address, mapped_base, length_bytes) }
}
