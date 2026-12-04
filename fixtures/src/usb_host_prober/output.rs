//! Text to the kernel.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

use core::fmt::{self, Write};

use driver_process_contract::network_bench_report::{Report, TEXT_BYTES};

/// Capability slot 2, by convention with `kernel/src/user/usb_keyboard_service.rs`.
const REPORT: u64 = 2;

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
        $crate::output::say(|out| writeln!(out, "usb-probe: {}", format_args!($($argument)*)))
    };
}
pub(crate) use line;

/// Tell the kernel there is no more text.
pub(crate) fn end() {
    let [a, b, c] = Report::End {
        server_follows: false,
    }
    .pack();
    user_mode_runtime::send(REPORT, a, b, c);
}
