//! **A mapped register window**: a device's registers reached through the virtual range a
//! physical range was mapped to, with every access bounds-checked and aligned.
//!
//! A driver holds a [`MappedRegisterWindow`] built once from the physical range of the device's
//! registers and the mapped base the kernel gave that range. The mapped base stays private and has
//! no accessor, so the driver reaches a register only through
//! [`MappedRegisterWindow::read_volatile`] and [`MappedRegisterWindow::write_volatile`], never by
//! handing a bare address around. This serves the two rulings of 2027-01-02 (UTC) on
//! nifeos/nife#5564: a register address is a `memory_address_kinds::PhysicalMemoryAddress`, and a
//! driver reaches registers through a register-window type made from a physical range when it is
//! mapped.

//! # Examples
//!
//! ```rust
//! use mapped_register_window::MappedRegisterWindow;
//! use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
//!
//! let mut storage = [0u64; 4];
//! // SAFETY: `storage` is a live stack array of 32 bytes, writable for the window's life, and
//! // the physical address is a placeholder because this example never maps anything.
//! let window = unsafe {
//!     MappedRegisterWindow::new(
//!         PhysicalMemoryAddress::new(0x1000_0000),
//!         VirtualCpuAddress::new(storage.as_mut_ptr() as u64),
//!         32,
//!     )
//! };
//!
//! window.write_volatile::<u32>(0, 0x1234_5678);
//! window.write_volatile::<u64>(8, 0x0123_4567_89AB_CDEF);
//! assert_eq!(window.read_volatile::<u32>(0), 0x1234_5678);
//! assert_eq!(window.read_volatile::<u64>(8), 0x0123_4567_89AB_CDEF);
//!
//! let upper_half = window.sub_window(8, 8);
//! assert_eq!(upper_half.read_volatile::<u64>(0), 0x0123_4567_89AB_CDEF);
//! ```

//! An access past the end panics instead of touching memory outside the window:
//!
//! ```should_panic
//! # use mapped_register_window::MappedRegisterWindow;
//! # use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
//! # let mut storage = [0u64; 4];
//! # let window = unsafe {
//! #     MappedRegisterWindow::new(
//! #         PhysicalMemoryAddress::new(0x1000_0000),
//! #         VirtualCpuAddress::new(storage.as_mut_ptr() as u64),
//! #         32,
//! #     )
//! # };
//! window.read_volatile::<u32>(32); // one past the last valid u32, deliberately
//! ```

//! # BUGS
//!
//! - Accesses are native-endian. A register whose bytes a device defines in another byte order is
//!   the caller's to swap.
//! - The window performs no barrier or ordering. Ordering a store before a doorbell, or a status
//!   read before a payload read, stays the caller's, with whatever barrier that device needs.
//! - The window carries no arrays and no value wider than 64 bits: [`RegisterValue`] is implemented
//!   for `u8`, `u16`, `u32` and `u64` only.
//!
//! Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window; considered
//! `RegisterWindow` (taken by `driver_process_contract::virtual_io::RegisterWindow`, a page plan and
//! not an accessor), `IoMem` (Asterinas's name, and `mem` is spelled out in this tree) and
//! `RegisterBlock` (names the hardware block, not the mapping).

#![cfg_attr(not(test), no_std)]

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

mod sealed {
    /// The seal: only this crate names it, so only this crate implements [`super::RegisterValue`].
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
    pub trait Sealed {}
    impl Sealed for u8 {}
    impl Sealed for u16 {}
    impl Sealed for u32 {}
    impl Sealed for u64 {}
}

/// **A plain integer a register window can carry**: every bit pattern is a valid value, so a read
/// of bytes a device wrote cannot produce an invalid one. Sealed: only `u8`, `u16`, `u32` and `u64`
/// implement it, and nothing outside this crate can.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
pub trait RegisterValue: sealed::Sealed + Copy {}
impl RegisterValue for u8 {}
impl RegisterValue for u16 {}
impl RegisterValue for u32 {}
impl RegisterValue for u64 {}

/// **A device's registers through the mapped range of their physical addresses.** Built once from
/// the physical range and the mapped base, with every access bounds-checked against `length_bytes`
/// and aligned to the value's type. The mapped base is private and has no accessor.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
#[derive(Clone, Copy)]
pub struct MappedRegisterWindow {
    physical_address: PhysicalMemoryAddress,
    mapped_base: VirtualCpuAddress,
    length_bytes: u64,
}

impl MappedRegisterWindow {
    /// A window of `length_bytes` bytes at `mapped_base`, mapping the physical range at
    /// `physical_address`.
    ///
    /// # Safety
    ///
    /// The range `mapped_base .. mapped_base + length_bytes` must be mapped device memory for as
    /// long as the window is used, and `physical_address` must be the physical range it maps.
    ///
    /// # Panics
    ///
    /// Panics if `physical_address` plus `length_bytes` or `mapped_base` plus `length_bytes`
    /// overflows `u64`.
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
    pub const unsafe fn new(
        physical_address: PhysicalMemoryAddress,
        mapped_base: VirtualCpuAddress,
        length_bytes: u64,
    ) -> Self {
        assert!(
            physical_address.get().checked_add(length_bytes).is_some(),
            "MappedRegisterWindow: physical address plus length overflows u64"
        );
        assert!(
            mapped_base.get().checked_add(length_bytes).is_some(),
            "MappedRegisterWindow: mapped base plus length overflows u64"
        );
        Self {
            physical_address,
            mapped_base,
            length_bytes,
        }
    }

    /// The physical address of the window's first byte.
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
    pub const fn physical_address(&self) -> PhysicalMemoryAddress {
        self.physical_address
    }

    /// The window's length in bytes.
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
    pub const fn length_bytes(&self) -> u64 {
        self.length_bytes
    }

    /// **The `length_bytes` bytes at `offset`**, a window inside this one. Panics if they would run
    /// past this window. The sub-window keeps the same safety contract by construction.
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
    pub fn sub_window(&self, offset: u64, length_bytes: u64) -> MappedRegisterWindow {
        self.check(offset, length_bytes);
        MappedRegisterWindow {
            physical_address: self.physical_address.checked_add(offset).expect(
                "sub-window offset lies inside the window, so the physical address cannot overflow",
            ),
            mapped_base: VirtualCpuAddress::new(self.mapped_base.get() + offset),
            length_bytes,
        }
    }

    /// Panics if `offset .. offset + size` would fall outside the window, naming the access.
    fn check(&self, offset: u64, size: u64) {
        assert!(
            offset
                .checked_add(size)
                .is_some_and(|end| end <= self.length_bytes),
            "MappedRegisterWindow: offset {offset:#x}, size {size}, is outside the {}-byte window",
            self.length_bytes
        );
    }

    /// Panics if the address `offset` bytes into the window is not a multiple of `align`.
    fn check_aligned(&self, offset: u64, align: u64) {
        assert!(
            self.mapped_base
                .get()
                .wrapping_add(offset)
                .is_multiple_of(align),
            "MappedRegisterWindow: offset {offset:#x} is not {align}-byte aligned"
        );
    }

    /// Read a [`RegisterValue`] at byte offset `offset`, bounds-checked against the window.
    ///
    /// # Panics
    ///
    /// If the access runs past the window, or `offset` is not aligned to `T`'s alignment.
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
    #[doc(alias = "read")]
    pub fn read_volatile<T: RegisterValue>(&self, offset: u64) -> T {
        self.check(offset, core::mem::size_of::<T>() as u64);
        self.check_aligned(offset, core::mem::align_of::<T>() as u64);
        // SAFETY: `mapped_base + offset .. + size_of::<T>()` is inside the range `new`'s caller
        // promised was mapped, and the bounds check above keeps it inside `length_bytes`; the
        // alignment check above makes the pointer valid for `T`. Volatile: a device may change the
        // register out from under an ordinary read.
        unsafe { core::ptr::read_volatile((self.mapped_base.get() + offset) as *const T) }
    }

    /// Write a [`RegisterValue`] at byte offset `offset`, bounds-checked against the window.
    ///
    /// # Panics
    ///
    /// As [`read_volatile`](Self::read_volatile).
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5564-mmio-register-window.
    #[doc(alias = "write")]
    pub fn write_volatile<T: RegisterValue>(&self, offset: u64, value: T) {
        self.check(offset, core::mem::size_of::<T>() as u64);
        self.check_aligned(offset, core::mem::align_of::<T>() as u64);
        // SAFETY: as `read_volatile`'s.
        unsafe { core::ptr::write_volatile((self.mapped_base.get() + offset) as *mut T, value) }
    }
}

#[cfg(test)]
mod tests {
    use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

    use super::MappedRegisterWindow;

    /// Eight aligned words of ordinary memory, and a window over them.
    fn window(storage: &mut [u64; 8]) -> MappedRegisterWindow {
        // SAFETY: `storage` is live for the test and is 64 bytes of writable memory, and the
        // physical address is arbitrary because these tests never map anything.
        unsafe {
            MappedRegisterWindow::new(
                PhysicalMemoryAddress::new(0x1000_0000),
                VirtualCpuAddress::new(storage.as_mut_ptr() as u64),
                64,
            )
        }
    }

    #[test]
    fn integers_round_trip_at_every_width() {
        let mut storage = [0u64; 8];
        let w = window(&mut storage);
        w.write_volatile::<u8>(1, 0xAB);
        w.write_volatile::<u16>(2, 0xBEEF);
        w.write_volatile::<u32>(4, 0xDEAD_BEEF);
        w.write_volatile::<u64>(8, 0x0123_4567_89AB_CDEF);
        assert_eq!(w.read_volatile::<u8>(1), 0xAB);
        assert_eq!(w.read_volatile::<u16>(2), 0xBEEF);
        assert_eq!(w.read_volatile::<u32>(4), 0xDEAD_BEEF);
        assert_eq!(w.read_volatile::<u64>(8), 0x0123_4567_89AB_CDEF);
    }

    #[test]
    #[should_panic(expected = "outside the 64-byte window")]
    fn an_access_past_the_end_panics() {
        let mut storage = [0u64; 8];
        window(&mut storage).read_volatile::<u64>(60);
    }

    #[test]
    #[should_panic(expected = "outside the 64-byte window")]
    fn an_offset_that_wraps_panics() {
        let mut storage = [0u64; 8];
        window(&mut storage).read_volatile::<u8>(u64::MAX);
    }

    #[test]
    #[should_panic(expected = "not 4-byte aligned")]
    fn an_access_at_an_odd_offset_panics() {
        let mut storage = [0u64; 8];
        window(&mut storage).read_volatile::<u32>(2);
    }

    #[test]
    fn a_sub_window_is_checked_against_its_own_length() {
        let mut storage = [0u64; 8];
        let w = window(&mut storage);
        let inner = w.sub_window(16, 8);
        inner.write_volatile::<u64>(0, 7);
        assert_eq!(w.read_volatile::<u64>(16), 7);
        let caught = std::panic::catch_unwind(|| inner.read_volatile::<u8>(8));
        assert!(caught.is_err());
    }
}
