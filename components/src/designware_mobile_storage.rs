//! radon's SD/MMC block server: `moho_abi::block` over the JH7110's `DesignWare` Mobile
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

//! The unbadged endpoint serves the kernel spawn window and the `DATA_PARTITION_BADGE` endpoint
//! serves the Moho data partition bounded by that window; no file server is wired to the SD card
//! yet, so only the storage bench (unbadged) starts it today.
//!
//! # BUGS
//!
//! - **Only the storage bench starts it.** A bench boot on radon has read and written through it,
//!   so the kernel service's `PROVEN_ON_SILICON` is true, but no path of the booted system calls
//!   the service's `start` (§260 (radon's block server serves a USB drive)).
//! - **One request at a time**, polled, one `CMD18` or `CMD25` per request.
//! - **`FLUSH` asks the card for its status** and counts; an SD card at default speed has no cache
//!   this driver turned on, so there is nothing else to flush.
//! - No test runs the lookup or the marked endpoint of this server: the tests of the shared
//!   functions in `block_server_window` are the only cover. The lookup runs only when the spawn
//!   window starts at card block 0, and no starter gives such a window today, so the marked
//!   endpoint answers `BadState` on every current boot.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68 (code-quality gates: one
// lint policy)'s ratchet tracks (DECISIONS §107 (`missing_docs` moves to `workspace.lints.rust`, opt-out rather than opt-in)):
// each `[[bin]]` is its own crate root with one `_start`.
#![allow(missing_docs)]
#![no_main]

use components::block_server_window::{
    data_partition_window, window_for_badge, window_size_bytes_i64,
};
use designware_mobile_storage::host_controller::{HostController, RegisterWindowAndClock};
use designware_mobile_storage::sd::{self, BusWidth, Card};
use designware_mobile_storage::{command as c, registers};
use driver_process_contract::designware_mobile_storage::Handoff;
use moho_abi::block;
use moho_abi::service_error::Code;
use partition_window::{TABLE_BLOCKS, Window};
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::{exit, receive_request, reply, send};

/// The request endpoint.
const REQ: u64 = 0;
/// The readiness endpoint, sent on once.
const READY: u64 = 1;

/// Readiness words that are not [`caretaker_start_conventions::READY`]: which step failed.
const STEP_BAD_HANDOFF: u64 = 1;
const STEP_CONTROLLER: u64 = 2;
const STEP_IDENTIFY: u64 = 3;
const STEP_WINDOW: u64 = 4;
const STEP_FIRST_READ: u64 = 5;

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

/// The partition table buffer, in `.bss`.
static mut TABLE: [u8; TABLE_BLOCKS * block::BLOCK_BYTES] = [0; TABLE_BLOCKS * block::BLOCK_BYTES];

/// The partition table buffer.
///
/// # Safety
/// This program has one thread and cannot be given a second, so there is no second reference.
/// Taking the raw pointer first is what `static_mut_refs` asks for.
fn table() -> &'static mut [u8] {
    let p = &raw mut TABLE;
    // SAFETY: see above.
    unsafe { &mut *p }
}

program_coverage::program_entry!(start);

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
    let first = transfer_blocks(&mut host, &card, h.window, 0, 1, false);
    let report = if first >= 0 {
        caretaker_start_conventions::READY
    } else {
        STEP_FIRST_READ
    };
    // Read the card's first sectors by PIO into the private table buffer when the spawn window
    // covers them, so the marked endpoint can serve the Moho data partition; a read error leaves
    // the marked endpoint refused, not the whole card served.
    let table_bytes = TABLE_BLOCKS * block::BLOCK_BYTES;
    let data_window: Option<Window> =
        if h.window.first == 0 && h.window.sectors >= (table_bytes / sd::BLOCK_BYTES) as u64 {
            let chunks = table()[..table_bytes]
                .as_chunks_mut::<{ sd::BLOCK_BYTES }>()
                .0;
            match sd::read_blocks(&mut host, &card, 0, chunks) {
                Ok(()) => data_partition_window(
                    &table()[..],
                    sd::BLOCK_BYTES,
                    card.blocks().saturating_mul(sd::BLOCK_BYTES as u64),
                    h.window,
                ),
                Err(_) => None,
            }
        } else {
            None
        };
    send(
        READY,
        report,
        h.window.sectors * sd::BLOCK_BYTES as u64,
        card.blocks(),
    );
    serve(host, card, h, data_window)
}

/// Move `count` blocks from window block `block` through the transfer region. The `blk` answer:
/// the block count, or a negated errno.
fn transfer_blocks(
    host: &mut HostController<Page>,
    card: &Card,
    window: Window,
    block: u64,
    count: usize,
    write: bool,
) -> i64 {
    let Some(lba) = window.translate(block, count as u64) else {
        return Code::InvalidInput.word();
    };
    if write && !window.writable {
        return Code::ReadOnlyFilesystem.word();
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
        Err(_) => Code::InputOutputError.word(),
    }
}

/// The serve loop: one endpoint, one wait point, forever.
fn serve(mut host: HostController<Page>, card: Card, h: Handoff, data_window: Option<Window>) -> ! {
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
            reply(reply_capability, Code::InvalidInput.word() as u64, 0);
            continue;
        };
        let window = match window_for_badge(req.badge, h.window, data_window) {
            Ok(window) => window,
            Err(code) => {
                reply(reply_capability, code.word() as u64, 0);
                continue;
            }
        };
        let r0 = match block::operation(w0) {
            block::Operation::READ => {
                transfer_blocks(&mut host, &card, window, block, count, false)
            }
            block::Operation::WRITE => {
                transfer_blocks(&mut host, &card, window, block, count, true)
            }
            block::Operation::GET_SIZE_BYTES => window_size_bytes_i64(window),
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
                    _ => Code::InputOutputError.word(),
                }
            }
            _ => Code::UnknownOperation.word(),
        };
        reply(reply_capability, r0 as u64, 0);
    }
}

user_mode_runtime::panic_handler!();
