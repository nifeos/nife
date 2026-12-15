//! **The USB host probe** (milestone 1209 (the USB host crate runs on silicon)): enumerate every
//! device on the machine's xHCI controller, hubs descended, run the host crate's parsers and plans
//! over what they answer, and log the bytes and the results for fixtures.
//!
//! The kernel's `usb_host_probe` feature starts it in place of the USB keyboard driver and prints
//! what it sends. It is in no shipped image.
//!
//! # Its whole authority
//!
//! The USB keyboard driver's: the controller's interrupt (unused; this program polls), an attach
//! endpoint (unused), a report endpoint for its text, the key repeat timer and its notification
//! (`WRITE` on each, both unused), and the register and work pages. The IOMMU confines the
//! controller's DMA.
//!
//! # What it never does
//!
//! A control transfer takes a `Permitted` and a bulk `OUT` transfer a `CommandBytes`, whose
//! makers and their tests are in `components::usb_host_probe`: no storage command but `INQUIRY`, no
//! 1200 baud, no control line change, no serial-number text.
//!
//! # BUGS
//!
//! - A `SuperSpeed` hub's descriptor is read and the hub is not descended: the host crate has no
//!   parser for it and no `SET_HUB_DEPTH`. Its USB 2 half is a device of its own, and is.
//! - The kernel waits for the end of the text, so a probe that dies holds the boot.
//! - Ten seconds of keyboard or mouse reports are read whether or not anybody is there.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

#![no_std]
// A program entry point, not library surface (DECISIONS §107 (`missing_docs` moves to
// `workspace.lints.rust`)).
#![allow(missing_docs)]
#![no_main]

mod device;
mod host;
mod output;
mod walk;

use driver_process_contract::extensible_host_controller_interface::Handoff;

use crate::host::Host;
use crate::output::line;

user_mode_runtime::program_entry!(start);

// Index exception (2026-12-03): the program's entry point, which only names its modules' work.
fn start(arg0: u64, arg1: u64, arg2: u64) -> ! {
    // Word 2 carries the settle wait in microseconds for the probe (lane/ultra-settle-ladder);
    // `Handoff::unpack` requires it to be zero, so pass zero there and the value to `bring_up`.
    let settle_microseconds = u32::try_from(arg2).unwrap_or(0);
    match Handoff::unpack([arg0, arg1, 0]).map(|h| Host::bring_up(h, settle_microseconds)) {
        Some(Ok(mut host)) => walk::walk_controller(&mut host),
        Some(Err((step, detail))) => line!("controller refused: {step:?} {detail:#x}"),
        None => line!("controller refused: not a handoff"),
    }
    output::end();
    user_mode_runtime::exit();
}

user_mode_runtime::panic_handler!();
