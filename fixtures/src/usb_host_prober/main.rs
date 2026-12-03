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
//! endpoint (unused), a report endpoint for its text, and the register and work pages. The IOMMU
//! confines the controller's DMA.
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

use core::fmt::{self, Write};
use core::num::NonZeroU8;

use driver_process_contract::extensible_host_controller_interface::Handoff;
use driver_process_contract::network_bench_report::{Report, TEXT_BYTES};
use extensible_host_controller_interface::context::SlotContext;
use extensible_host_controller_interface::{PortNumber, PortSpeed, context, port};
use universal_serial_bus_host::descriptor::Speed;
use universal_serial_bus_host::hub::{
    HubDescriptor, PortAction, PortConnection, PortFeature, PortProgress, clear_port_feature,
};

use crate::host::{DEVICES, Host, deadline, past, ports, sleep_milliseconds};

/// Capability slot 2, by convention with `kernel/src/user/usb_keyboard_service.rs`.
const REPORT: u64 = 2;

/// How long a hub port may take to settle, reset and recover. A hub that reports a new connection
/// at every reset would restart that without end.
const HUB_PORT_TIMEOUT_MILLISECONDS: u64 = 4000;

/// USB 2.0 section 7.1.7.5's reset recovery time, for a root port.
const RESET_RECOVERY_MILLISECONDS: u64 = 10;

/// Text on its way to the kernel, a report's worth at a time.
struct Out {
    bytes: [u8; TEXT_BYTES],
    used: usize,
}

impl Out {
    fn flush(&mut self) {
        for report in Report::text(&self.bytes[..self.used]) {
            let [a, b, c] = report.pack();
            user_mode_runtime::send(REPORT, a, b, c);
        }
        self.used = 0;
    }
}

impl Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &byte in s.as_bytes() {
            self.bytes[self.used] = byte;
            self.used += 1;
            if self.used == TEXT_BYTES {
                self.flush();
            }
        }
        Ok(())
    }
}

/// Send the kernel what `write` writes.
pub(crate) fn say(write: impl FnOnce(&mut dyn Write) -> fmt::Result) {
    let mut out = Out {
        bytes: [0; TEXT_BYTES],
        used: 0,
    };
    // `Out` refuses nothing.
    let _ = write(&mut out);
    out.flush();
}

/// A log line.
macro_rules! line {
    ($($argument:tt)*) => {
        $crate::say(|out| writeln!(out, "usb-probe: {}", format_args!($($argument)*)))
    };
}
pub(crate) use line;

/// A hub being walked, and the port to look at next.
#[derive(Clone, Copy)]
struct Walk {
    hub: HubDescriptor,
    next_port: u8,
}

/// Walk the tree below root port `n`, one device at a time at each depth.
fn walk(host: &mut Host, n: PortNumber) {
    let status = host.port_status(n);
    line!("root-port {} status {status:#010x}", n.get());
    let Some(speed) = enable_root_port(host, n) else {
        return;
    };
    let mut walks: [Option<Walk>; DEVICES] = [None; DEVICES];
    let root = SlotContext::on_root_port(speed, n, context::endpoint_index(0));
    let mut depth = 0;
    walks[0] = device::visit(host, 0, root).map(|hub| Walk { hub, next_port: 1 });
    while let Some(Walk { hub, next_port }) = walks[depth] {
        let here = host.devices[depth];
        let Some(here) = here.filter(|_| next_port <= hub.ports) else {
            // Every port was looked at, or the hub stopped answering.
            walks[depth] = None;
            host.release(depth);
            if depth == 0 {
                break;
            }
            depth -= 1;
            finish_hub_port(host, depth, walks[depth]);
            continue;
        };
        walks[depth] = Some(Walk {
            hub,
            next_port: next_port + 1,
        });
        let Some(speed) = enable_hub_port(host, depth, next_port) else {
            continue;
        };
        let Some(at) =
            here.context
                .behind_hub(here.slot, next_port, speed, context::endpoint_index(0))
        else {
            line!("device {}.{next_port} refused: too deep", here.path());
            finish_hub_port(host, depth, walks[depth]);
            continue;
        };
        walks[depth + 1] = device::visit(host, depth + 1, at).map(|hub| Walk { hub, next_port: 1 });
        if walks[depth + 1].is_some() {
            depth += 1;
        } else {
            host.release(depth + 1);
            finish_hub_port(host, depth, walks[depth]);
        }
    }
    host.release(0);
    // The controller may give a later device this one's address, so a USB 2 device stops
    // listening. A SuperSpeed device is reached by its route instead.
    if !context::is_superspeed(speed) {
        host.set_port(n, port::ENABLED);
    }
}

/// Disable the hub port last looked at, so its device's address can be given to another.
fn finish_hub_port(host: &mut Host, depth: usize, walk: Option<Walk>) {
    if let Some(port) = walk.and_then(|w| NonZeroU8::new(w.next_port - 1)) {
        let _ = device::control(host, depth, clear_port_feature(port, PortFeature::Enable));
    }
}

/// Reset root port `n` unless it is enabled already, as a `SuperSpeed` one is.
fn enable_root_port(host: &Host, n: PortNumber) -> Option<PortSpeed> {
    host.set_port(n, host.port_status(n) & port::CHANGES);
    if host.port_status(n) & port::ENABLED == 0 {
        host.set_port(n, port::RESET);
        let end = deadline(port::RESET_TIMEOUT_MILLISECONDS);
        while host.port_status(n) & port::RESET_CHANGE == 0 {
            if past(end) {
                line!("root-port {} refused: reset timed out", n.get());
                return None;
            }
            core::hint::spin_loop();
        }
        host.set_port(n, port::RESET_CHANGE);
        sleep_milliseconds(RESET_RECOVERY_MILLISECONDS);
    }
    let status = host.port_status(n);
    if status & port::ENABLED == 0 {
        line!("root-port {} refused: not enabled {status:#010x}", n.get());
        return None;
    }
    port::speed_of(status)
}

/// Run the host crate's port plan on port `number` of the hub at `depth`, logging each status it
/// reads that differs from the last.
fn enable_hub_port(host: &mut Host, depth: usize, number: u8) -> Option<PortSpeed> {
    let path = host.devices[depth]?.path();
    let mut plan = PortConnection::new(NonZeroU8::new(number)?);
    let end = deadline(HUB_PORT_TIMEOUT_MILLISECONDS);
    let mut last = [0u8; 4];
    loop {
        if past(end) {
            line!("hub-port {path} port {number} refused: timed out");
            return None;
        }
        let moved = match plan.next_action() {
            PortAction::Wait { milliseconds } => {
                sleep_milliseconds(u64::from(milliseconds));
                0
            }
            PortAction::Request(setup) => match device::control(host, depth, setup) {
                Ok(moved) => moved,
                Err(f) => {
                    line!("hub-port {path} port {number} refused: {f:?}");
                    return None;
                }
            },
        };
        let reply = host::reply(moved);
        if let Ok(status) = <[u8; 4]>::try_from(reply)
            && status != last
        {
            last = status;
            device::dump(
                path,
                components::usb_host_probe::log::Dump::PortStatus(u16::from(number)),
                reply,
            );
        }
        match plan.consume(reply) {
            Ok(PortProgress::Continue(next)) => plan = next,
            Ok(PortProgress::Enabled { speed }) => {
                line!("hub-port {path} port {number} enabled {speed:?}");
                return match speed {
                    Speed::Full => Some(PortSpeed::FULL),
                    Speed::Low => Some(PortSpeed::LOW),
                    Speed::High => Some(PortSpeed::HIGH),
                    _ => None,
                };
            }
            Ok(other) => {
                line!("hub-port {path} port {number} {other:?}");
                return None;
            }
            Err(refusal) => {
                line!("hub-port {path} port {number} refused: {refusal:?}");
                return None;
            }
        }
    }
}

user_mode_runtime::program_entry!(start);

fn start(arg0: u64, arg1: u64, arg2: u64) -> ! {
    match Handoff::unpack([arg0, arg1, arg2]).map(Host::bring_up) {
        Some(Ok(mut host)) => {
            let settled = host.settle_ports();
            let maximum = host.capabilities.maximum_ports();
            line!("controller ports {maximum} settled {settled}");
            for n in ports(maximum) {
                if host.port_status(n) & port::CONNECTED != 0 {
                    walk(&mut host, n);
                }
            }
            host.halt();
            line!("end");
        }
        Some(Err((step, detail))) => line!("controller refused: {step:?} {detail:#x}"),
        None => line!("controller refused: not a handoff"),
    }
    let [a, b, c] = Report::End {
        server_follows: false,
    }
    .pack();
    user_mode_runtime::send(REPORT, a, b, c);
    user_mode_runtime::exit();
}

user_mode_runtime::panic_handler!();
