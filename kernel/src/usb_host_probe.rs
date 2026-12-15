//! The USB host probe's kernel half, behind the `usb_host_probe` feature: start `usb_host_prober`
//! on the xHCI controller and print the text it sends, a line at a time. See
//! nifeos/record:notes/bench-boots.md.
//!
//! # BUGS
//!
//! - A probe that dies before its end report holds the boot here. The lines before it are printed.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

use core::sync::atomic::{AtomicU32, Ordering};

use driver_process_contract::network_bench_report::Report;

use crate::user::usb_keyboard_service;

/// The longest line printed whole. A longer one is printed in pieces.
const LINE_BYTES: usize = 1024;

/// The default settle wait when the kernel command line does not name one: 1000 milliseconds, in microseconds.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
const DEFAULT_SETTLE_MICROSECONDS: u32 = 1_000 * 1_000;

/// The kernel command line token that names the settle wait in microseconds, e.g.
/// `usb_settle_microseconds=2000`.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
const SETTLE_TOKEN: &str = "usb_settle_microseconds=";

/// **The settle wait the bench asked for**, in microseconds, recorded at boot from the kernel
/// command line token `usb_settle_microseconds=<value>`.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
static SETTLE_MICROSECONDS: AtomicU32 = AtomicU32::new(DEFAULT_SETTLE_MICROSECONDS);

/// **Parse the settle wait in microseconds from `cmdline`**, or the default if the token is absent
/// or its value does not parse as a `u32` of ASCII digits. The token may appear anywhere in the
/// line; the value ends at the next non-digit. A value of `0` is permitted and means no wait.
///
/// Mirrors `components::usb_host_probe::settle::parse_cmdline`; the kernel cannot depend on
/// `components`, so the logic is duplicated here and held to the same tests by the components
/// suite.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
fn parse_cmdline(text: &str) -> u32 {
    let Some(start) = text.find(SETTLE_TOKEN) else {
        return DEFAULT_SETTLE_MICROSECONDS;
    };
    let rest = &text[start + SETTLE_TOKEN.len()..];
    let mut value: u32 = 0;
    let mut any = false;
    for byte in rest.bytes() {
        let Some(digit) = char::from(byte).to_digit(10) else {
            break;
        };
        any = true;
        value = value.saturating_mul(10).saturating_add(digit);
    }
    if any {
        value
    } else {
        DEFAULT_SETTLE_MICROSECONDS
    }
}

/// **Record the settle wait from the kernel command line**, once at boot.
///
/// Called from `memory::initialize_from_device_tree` (the DTB path) and
/// `arch::x86_64::machine::bring_up_memory` (the PVH path), beside `unconfined_device::record`.
/// With nothing set the value stays at the default (1000 milliseconds).
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
pub(crate) fn record(command_line: Option<&[u8]>) {
    let line = command_line.unwrap_or(b"");
    let text = core::str::from_utf8(line).unwrap_or("");
    SETTLE_MICROSECONDS.store(parse_cmdline(text), Ordering::Relaxed);
}

/// **The settle wait to use**, in microseconds.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
pub(crate) fn settle_microseconds() -> u32 {
    SETTLE_MICROSECONDS.load(Ordering::Relaxed)
}

/// Run the probe to its end.
pub(crate) fn run(image: &'static [u8]) {
    let report = match usb_keyboard_service::spawn_with_settle(image, settle_microseconds()) {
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
