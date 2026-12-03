//! radon's SD/MMC block server: `file_system_contract::block` over the JH7110's `DesignWare` Mobile
//! Storage Host Controller, from EL0 (milestone 53 (the board's own peripherals: network and
//! storage on real silicon); nifeos/record:notes/designware-mobile-storage.md). The driver is the crate of the
//! same name; this file is its register window and serve loop. It holds only what
//! `kernel/src/user/designware_mobile_storage_service.rs` gives it: the controller's register page
//! (the kernel ungates the shared clock generator, §86 (whether an NVMe driver can leave the
//! kernel)) and the transfer region, both where the startup page says they are, the request
//! (slot 0) and readiness (slot 1) endpoints, and the card's window, clock, width and FIFO depth.
//! No DMA, but that page holds `BUS_MODE_REGISTER` and `DBADDR` and the JH7110 has no IOMMU, so it
//! is as confined as its own code, the position of milestone 261 (the NVMe driver leaves the kernel).

//! Name: ratified 2026-10-17 (calef, a program-naming session). Kept, paired with its crate as
//! `non_volatile_memory_express` is. He considered `designware_sd_storage` and `sd_and_emmc_storage`,
//! then answered "`designware_mobile_storage`". Refused those two (against the crate's name).

//! # BUGS
//!
//! - **Only the storage bench starts it.** A bench boot on radon has read and written through it,
//!   so the kernel service's `PROVEN_ON_SILICON` is true, but no path of the booted system calls
//!   the service's `start` (§260 (radon's block server serves a USB drive)).
//! - **One request at a time**, polled, one `CMD18` or `CMD25` per request.
//! - **`FLUSH` asks the card for its status** and counts; an SD card at default speed has no cache
//!   this driver turned on, so there is nothing else to flush.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68 (code-quality gates: one
// lint policy)'s ratchet tracks (DECISIONS §107 (`missing_docs` moves to `workspace.lints.rust`, opt-out rather than opt-in)):
// each `[[bin]]` is its own crate root with one `_start`.
#![allow(missing_docs)]
#![no_main]

use designware_mobile_storage::host_controller::{HostController, RegisterWindowAndClock};
use designware_mobile_storage::sd::{self, BusWidth, Card};
use designware_mobile_storage::{command as c, registers};
use driver_process_contract::designware_mobile_storage::Handoff;
use file_system_contract::block;
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::{exit, receive_request, reply, send};

/// The request endpoint.
const REQ: u64 = 0;
/// The readiness endpoint, sent on once.
const READY: u64 = 1;

/// Readiness words that are not [`file_system_contract::start_conventions::READY`]: which step failed.
const STEP_BAD_HANDOFF: u64 = 1;
const STEP_CONTROLLER: u64 = 2;
const STEP_IDENTIFY: u64 = 3;
const STEP_WINDOW: u64 = 4;
const STEP_FIRST_READ: u64 = 5;

/// `EIO`, `EINVAL`, `EROFS`.
const EIO: i32 = 5;
const EINVAL: i32 = 22;
const EROFS: i32 = 30;

/// The controller's first page, device-typed, where the startup page says the spawner mapped it.
// SAFETY: the spawner (`designware_mobile_storage_service`) lists this page and maps it
// device-typed before `_start` runs.
static REGISTERS: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::designware_mobile_storage::REGISTER_KIND,
        PAGE_BYTES,
    )
};

/// The request buffer, `block::TRANSFER_BLOCKS` pages.
// SAFETY: the spawner lists this window and maps all of it read/write before `_start` runs.
static TRANSFER: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::designware_mobile_storage::TRANSFER_KIND,
        block::MAXIMUM_TRANSFER_BYTES as u64,
    )
};

/// A window from the startup page, as a bounds-checked [`MappedWindow`] of the length its static
/// declares.
fn mapped(window: &StartupWindow) -> MappedWindow {
    // SAFETY: each `StartupWindow` here was declared on the spawner's promise that it maps the
    // window read/write for the life of the process, which is what `MappedWindow::new` asks.
    unsafe { MappedWindow::new(window.virtual_address(), window.length_bytes()) }
}

/// The controller's first page, as the kernel mapped it.
struct Page;

impl RegisterWindowAndClock for Page {
    fn read(&mut self, offset: u32) -> u32 {
        debug_assert!(offset < registers::USED_REGISTER_WINDOW_BYTES);
        mapped(&REGISTERS).read_volatile::<u32>(u64::from(offset))
    }

    fn write(&mut self, offset: u32, value: u32) {
        debug_assert!(offset < registers::USED_REGISTER_WINDOW_BYTES);
        mapped(&REGISTERS).write_volatile::<u32>(u64::from(offset), value);
    }

    fn now_microseconds(&mut self) -> u64 {
        user_mode_runtime::monotonic_nanoseconds() / 1000
    }
}

fn transfer() -> &'static mut [u8] {
    // SAFETY: this process is single-threaded, so this is the only reference to the buffer at a
    // time.
    unsafe { mapped(&TRANSFER).as_mut_slice() }
}

user_mode_runtime::program_entry!(start);

fn start(arg0: u64, arg1: u64, arg2: u64) -> ! {
    let Some(h) = Handoff::unpack([arg0, arg1, arg2]) else {
        send(READY, STEP_BAD_HANDOFF, arg0, 0);
        exit();
    };
    let Ok((mut host, _)) = HostController::new(
        Page,
        h.card_interface_unit_hertz,
        Some(u32::from(h.queue_depth)),
    ) else {
        send(READY, STEP_CONTROLLER, 0, 0);
        exit();
    };
    // The slot's data lines from the device tree. `Handoff::unpack` already refused a count other
    // than 1, 4 or 8, so the fallback to one line is never taken.
    let bus_width = BusWidth::from_lines(h.bus_width).unwrap_or(BusWidth::One);
    let Ok(card) = sd::identify(&mut host, bus_width) else {
        send(READY, STEP_IDENTIFY, 0, 0);
        exit();
    };
    if h.window.first.saturating_add(h.window.sectors) > card.blocks() {
        send(READY, STEP_WINDOW, card.blocks(), 0);
        exit();
    }
    // Read the window's first block before saying ready, `non_volatile_memory_express`'s
    // discipline: ready means a client that asks will be answered.
    let first = transfer_blocks(&mut host, &card, &h, 0, 1, false);
    let report = if first >= 0 {
        file_system_contract::start_conventions::READY
    } else {
        STEP_FIRST_READ
    };
    send(
        READY,
        report,
        h.window.sectors * sd::BLOCK_BYTES as u64,
        card.blocks(),
    );
    serve(host, card, h)
}

/// Move `count` blocks from window block `block` through the transfer region. The `blk` answer:
/// the block count, or a negated errno.
fn transfer_blocks(
    host: &mut HostController<Page>,
    card: &Card,
    h: &Handoff,
    block: u64,
    count: usize,
    write: bool,
) -> i64 {
    let Some(lba) = h.window.translate(block, count as u64) else {
        return file_system_contract::error::word(EINVAL);
    };
    if write && !h.window.writable {
        return file_system_contract::error::word(EROFS);
    }
    // The transfer region is whole pages, so whole 512-byte blocks.
    let buf = transfer()[..count * block::BLOCK_BYTES]
        .as_chunks_mut::<{ sd::BLOCK_BYTES }>()
        .0;
    let r = if write {
        sd::write_blocks(host, card, lba, buf)
    } else {
        sd::read_blocks(host, card, lba, buf)
    };
    match r {
        Ok(()) => count as i64,
        Err(_) => file_system_contract::error::word(EIO),
    }
}

/// The serve loop: one endpoint, one wait point, forever.
fn serve(mut host: HostController<Page>, card: Card, h: Handoff) -> ! {
    let mut flushes = 0i64;
    loop {
        let req = receive_request(REQ);
        let (w0, block) = (req.w0, req.w1);
        let Some(reply_capability) = req.delivered.into_reply() else {
            continue;
        };
        // Refused, as every block server here refuses: the packing can spell more blocks than the
        // shared region holds, and a clamped transfer would return fewer than asked without saying so.
        let Some(count) = block::request_block_count(w0) else {
            reply(
                reply_capability,
                file_system_contract::error::word(EINVAL) as u64,
                0,
            );
            continue;
        };
        let r0 = match block::operation(w0) {
            block::Operation::READ => transfer_blocks(&mut host, &card, &h, block, count, false),
            block::Operation::WRITE => transfer_blocks(&mut host, &card, &h, block, count, true),
            block::Operation::GET_SIZE_BYTES => (h.window.sectors * sd::BLOCK_BYTES as u64) as i64,
            // An SD card's block is 512 bytes (SDHC and SDXC fix it there), the unit it writes.
            block::Operation::GET_LOGICAL_BLOCK_BYTES => sd::BLOCK_BYTES as i64,
            block::Operation::FLUSH => {
                let status = host.send_command(&c::Command::new(
                    c::SEND_STATUS,
                    u32::from(card.relative_card_address()) << 16,
                    c::Response::R1,
                ));
                match status {
                    Ok(r) if r[0] & designware_mobile_storage::card::R1_ERROR_MASK == 0 => {
                        flushes += 1;
                        flushes
                    }
                    _ => file_system_contract::error::word(EIO),
                }
            }
            _ => file_system_contract::error::word(EINVAL),
        };
        reply(reply_capability, r0 as u64, 0);
    }
}

user_mode_runtime::panic_handler!();
