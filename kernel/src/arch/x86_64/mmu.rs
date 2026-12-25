//! **The MMU, `x86_64`.** `page_tables` owns the level walk and `page_tables::x86_64::Ia32e` the
//! entry format; this module names `CR3`, the direct map, and where this machine's devices are.
//!
//! Two kernel bases, unlike aarch64 and RISC-V: `code-model: kernel` pins the image at
//! [`KERNEL_VA_BASE`] (PML4[511]), so the direct map of physical memory has PML4 slots of its own,
//! at [`direct_map_base`], drawn at boot from a window below the image (`layout.rs` has the table).
//! `boot.s` installs the direct map's entry before the first Rust instruction, so
//! [`phys_to_virt`] means one thing for the machine's whole life, and [`initialize`] drops the boot
//! identity map. See nifeos/record:notes/x86-port/kernel-page-tables.md, which holds the design and
//! the detail of each BUGS entry.

//! # BUGS
//!
//! - RAM is mapped in the largest leaf that fits, without reading the MTRRs.
//! - `mmu::initialize` allocates its tables below 4 GiB, so RAM that starts above 4 GiB faults.
//! - `CR4.PGE` is off, so every `mov cr3` drops the kernel's translations too.
//! - `CR4.PCIDE` is off, so [`flush_asid`] flushes everything; turning it on needs `INVPCID` first.
//! - The cacheable fill follows the firmware map only while it is contiguous.
//! - An aperture firmware also reports as usable RAM panics, naming both ranges, on purpose.
//! - The direct map reaches 2 TiB ([`DIRECT_MAP_BYTES`]). RAM past it goes unused, with a line at
//!   boot saying so.
//! - A loader module past 2 TiB (the initial ramdisk, the boot file) is left out, with a line
//!   naming it, and the boot goes on without it. RAM and firmware reservations are clipped; a PCI
//!   BAR and the TCO registers are refused where they map.
//! - A device register window the boot cannot reach stops the boot: an IOMMU unit's past 2 TiB
//!   panics in `map_everything`, naming it, and a PCI configuration window or an APIC above 4 GiB
//!   faults earlier, under the boot map.
//! - A screen whose aperture ends above 4 GiB is left out, since the boot map stops there; such a
//!   machine boots with the serial console alone, and one with no serial port boots dark.
//! - Without `RDRAND`, the direct map's place is drawn from the time-stamp counter alone, which
//!   is weak; the boot says so.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::x86_64::Ia32e;
use page_tables::{Flags, Half, MapError, Mapper, PAGE_SIZE, PageSize, PageTable};

// The `x86_64` modules the children name as `super::isa` and the like. Imported here so that a
// path written when this code lived in `mmu.rs` still means what it meant: the children's `super`
// is this module, and these are what it would have reached.
use super::{
    ap_boot, current_sp, discovery, instructions, interrupt_controller, isa, machine, segments,
};
use crate::memory;

/// This architecture's page-table format. Portable code names it as `arch::mmu::Format`.
pub type Format = Ia32e;

// **Every type and function of `mmu` lives in a child named for it**, and this file is the index
// (§282 (when a file is split, the parent becomes an index)). `Format` stays: the arch contract's
// one alias, a single line. Each child takes `use super::*` and is re-exported whole, so every
// `arch::mmu::` path a caller names still resolves, and `map_tests` keeps its path. Cut by lane
// `maintainer/last-three-over-2000` (2026-10-12 UTC), which brought this file under §266 (a Rust
// source file stays under 2,000 lines).
mod layout;
pub use layout::*;
mod kernel_map;
pub use kernel_map::*;
mod shootdown;
pub use shootdown::*;
mod claims;
use claims::*;
mod memory_mapped_io_window;
pub use memory_mapped_io_window::*;
mod fine_map;
use fine_map::*;
mod image_bounds;
pub use image_bounds::*;
mod user_space;
pub use user_space::*;
mod device_windows;
pub use device_windows::*;

#[cfg(test)]
mod map_tests;
