//! The USB host probe's kernel half, behind the `usb_host_probe` feature: start `usb_host_prober`
//! on the xHCI controller and print the text it sends, a line at a time. See
//! nifeos/record:notes/bench-boots.md.
//!
//! # BUGS
//!
//! - A probe that dies before its end report holds the boot here. The lines before it are printed.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

use driver_process_contract::network_bench_report::Report;

use crate::user::usb_keyboard_service;

/// The longest line printed whole. A longer one is printed in pieces.
const LINE_BYTES: usize = 1024;

/// Run the probe to its end.
pub(crate) fn run(image: &'static [u8]) {
    let report = match usb_keyboard_service::spawn(image) {
        Ok(endpoints) => endpoints.report,
        Err(why) => {
            usb_keyboard_service::describe_refusal(why);
            return;
        }
    };
    let mut line = [0u8; LINE_BYTES];
    let mut used = 0;
    loop {
        let [a, b, c, ..] = crate::sched::ipc_receive(report);
        let Report::Text {
            bytes,
            length_bytes,
        } = Report::unpack([a, b, c])
        else {
            break;
        };
        for &byte in &bytes[..length_bytes] {
            if byte == b'\n' || used == LINE_BYTES {
                crate::println!(
                    "{}",
                    core::str::from_utf8(&line[..used]).unwrap_or("(not UTF-8)")
                );
                used = 0;
            }
            if byte != b'\n' {
                line[used] = byte;
                used += 1;
            }
        }
    }
    crate::xhci_port_probe::after_report();
}
