//! **Quieting a virtio function granted direct, before the process that will drive it is built.**
//!
//! A mediated device is reset by the kernel when its driver's thread is removed. A device granted
//! direct has no such moment: the driver held the registers as a mapping, and only its builder
//! still holds a name for them. So the builder resets the function before every build, the first
//! one included, and refuses the build when it cannot. FreeBSD's `virtio_pci_modern` resets the
//! function the same way before it negotiates (`vtpci_modern_reset`, `sys/dev/virtio/pci`): status
//! zero, then a poll until it reads zero.
//!
//! The data pages of the direct memory access run are left as they are. A client's queued write may
//! already be in them, and zeroing would put zeros on the disk.
//!
//! Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.

use driver_process_contract::device_hand_off::{MINIMUM_RECORD_BYTES, read_hand_off};
use driver_process_contract::virtual_io::MAXIMUM_REGISTER_PAGES;
use moho_abi::address_space::{MAP_READ_ONLY, MAP_READ_WRITE};
use moho_abi::layout::{PAGE_BYTES, RUNTIME_WINDOWS, Window, assert_disjoint};
use user_mode_runtime::{
    address_space_layout_into, address_space_remove_page, capability_delete, interrupt_acknowledge,
    revoke_page_frame, slice_page_frame, yield_now,
};

/// Where the builder maps the register run while it resets. The same at each reset, so the page
/// tables are charged once.
const REGISTERS: Window = RUNTIME_WINDOWS.window(
    memory_address_kinds::VirtualCpuAddress::new(0x2800_0000),
    MAXIMUM_REGISTER_PAGES as u64 * PAGE_BYTES,
);

/// Where it maps the device handoff record.
const RECORD: Window =
    RUNTIME_WINDOWS.page(memory_address_kinds::VirtualCpuAddress::new(0x2800_8000));

/// Where it maps the first page of the direct memory access run.
const RINGS: Window =
    RUNTIME_WINDOWS.page(memory_address_kinds::VirtualCpuAddress::new(0x2800_9000));

const _: () = assert_disjoint(&[REGISTERS, RECORD, RINGS]);

/// **The pages a builder's own address space spends on these windows, once**: they lie in one
/// 2 MiB span, so at most one page table at each of the three levels below the root. The kernel,
/// which does not link this crate, copies it as `DEVICE_RESET_TABLE_PAGES` in
/// `kernel/src/user/progenitor_boot.rs`; change both together.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub const TABLE_PAGES: u64 = 3;

/// The byte offset of `device_status` in the common configuration (virtio 1.2 section 4.1.4.3).
const DEVICE_STATUS_OFFSET_BYTES: u64 = 0x14;

/// How many times the status is read back, yielding between reads, before the reset is given up.
/// A function needs a handful.
const RESET_POLLS: u32 = 100_000;

/// **The capabilities a reset works through**, as slots of the builder's.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
#[derive(Clone, Copy, Debug)]
pub struct DirectDevice {
    /// The builder's own address space, with `WRITE`. Its region pays for the tables
    /// ([`TABLE_PAGES`]).
    pub own_space: u64,
    /// The device's interrupt, with `READ`.
    pub interrupt: u64,
    /// The `DeviceFrame` run over the register window, with `READ`, `WRITE` and `GRANT`.
    pub registers: u64,
    /// How many pages that run spans.
    pub register_pages: u32,
    /// The direct memory access run, with `READ`, `WRITE` and `GRANT`.
    pub direct_memory_access: u64,
    /// The device handoff record's page frame, with `READ`.
    pub record: u64,
}

/// **A device that could not be taken back and left quiet**: a step of [`reset`] was refused, or
/// the function did not come back from reset.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResetRefused;

/// **Take the device back from whoever drove it and leave it quiet**: every other mapping of its
/// registers and every other name for them gone, the function reset, its interrupt unmasked, its
/// ring page zero. `Err` when any step was refused or the function did not come back from reset,
/// and then nothing may be built on it. Nothing stays mapped in the builder unless an
/// unmap was refused.
///
/// The revoke comes first, so the driver this replaces cannot touch the function while it resets.
/// The interrupt is acknowledged because a driver that died between its wait and its
/// acknowledgement left it masked, and it stays masked until someone does.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub fn reset(device: &DirectDevice) -> Result<(), ResetRefused> {
    if device.register_pages as usize > MAXIMUM_REGISTER_PAGES
        || revoke_page_frame(device.registers) != 0
    {
        return Err(ResetRefused);
    }
    let quiet = with_mapped(
        device.own_space,
        RECORD.start().get(),
        (device.record, MAP_READ_ONLY, 1),
        || {
            with_mapped(
                device.own_space,
                REGISTERS.start().get(),
                (
                    device.registers,
                    MAP_READ_WRITE,
                    u64::from(device.register_pages),
                ),
                || write_status_zero(device.register_pages),
            )
        },
    );
    if quiet && interrupt_acknowledge(device.interrupt) == 0 && zero_the_rings(device) {
        Ok(())
    } else {
        Err(ResetRefused)
    }
}

/// Run `body` with a frame capability mapped in `space`, `(slot, mode, pages)`, and unmap it after.
/// `false` when the map, the body or any unmap failed.
fn with_mapped(
    space: u64,
    at: u64,
    (slot, mode, pages): (u64, u64, u64),
    body: impl FnOnce() -> bool,
) -> bool {
    if address_space_layout_into(space, at, slot, mode) != 0 {
        return false;
    }
    let done = body();
    let mut removed = true;
    for page in 0..pages {
        removed &= address_space_remove_page(space, at + page * PAGE_BYTES) == 0;
    }
    done && removed
}

/// Write zero to the function's status and wait until it reads back zero, which it does once every
/// queue has stopped (virtio 1.2 section 4.1.4.3.2). The common configuration's place comes from
/// the record, checked against the run.
fn write_status_zero(register_pages: u32) -> bool {
    // SAFETY: the caller mapped the record read-only at RECORD for this call, and the kernel wrote
    // it whole before granting it.
    let record = unsafe {
        core::slice::from_raw_parts(RECORD.start().get() as *const u8, MINIMUM_RECORD_BYTES)
    };
    let Ok(hand_off) = read_hand_off(record) else {
        return false;
    };
    if !hand_off.fits(register_pages) {
        return false;
    }
    let status = (REGISTERS.start().get() + u64::from(hand_off.common) + DEVICE_STATUS_OFFSET_BYTES)
        as *mut u8;
    // SAFETY: `fits` puts the whole common configuration inside the run the caller mapped
    // read-write at REGISTERS, and the status is one byte of it. The revoke left no other mapping.
    unsafe { status.write_volatile(0) };
    for _ in 0..RESET_POLLS {
        // SAFETY: as above.
        if unsafe { status.read_volatile() } == 0 {
            return true;
        }
        yield_now();
    }
    false
}

/// Zero the first page of the direct memory access run: the rings, the request headers and the
/// status bytes, so the next driver starts from what a fresh grant holds.
fn zero_the_rings(device: &DirectDevice) -> bool {
    let page = slice_page_frame(device.direct_memory_access, 0, 1);
    if page < 0 {
        return false;
    }
    let page = page as u64;
    let zeroed = with_mapped(
        device.own_space,
        RINGS.start().get(),
        (page, MAP_READ_WRITE, 1),
        || {
            // SAFETY: mapped read-write at RINGS for this call, one page, and the device, which is
            // reset, writes none of it.
            unsafe {
                core::ptr::write_bytes(RINGS.start().get() as *mut u8, 0, PAGE_BYTES as usize);
            }
            true
        },
    );
    capability_delete(page);
    zeroed
}
