//! **Asking the host to terminate, `x86_64`.** The test harness's exit path, through QEMU's
//! `isa-debug-exit` device: a write to its I/O port ends the guest with status `(value << 1) | 1`.
//!
//! Every status that device produces is odd, so success is reported as host status **3** (a write
//! of 1), and `helpers/qemu-runner-x86_64.sh` maps it back. Both halves name the number, because
//! getting it backwards makes a failing suite pass. See nifeos/record:notes/semihosting.md.
//!
//! Under the `coverage` feature the same module carries the coverage file channel, a framed
//! profile stream written to the `isa-debugcon` port `coverage_wire::X86_64_COVERAGE_PORT` (0xe9),
//! which `helpers/qemu-runner-x86_64.sh` attaches only under coverage. The exit is still
//! `isa-debug-exit`.
//!
//! # BUGS
//!
//! - A real machine has no `isa-debug-exit`, so a test build there falls through to the halt loop.
//! - A real machine has no `isa-debugcon` either, so a coverage build there writes its profile
//!   stream to an unclaimed port.

use core::arch::asm;

// Everything below is reachable only from the test harness and the test-mode panic arm, both
// `cfg(test)`, exactly as on the other two architectures.

/// The harness's success code. **Three, not zero**, because `isa-debug-exit` can only produce odd
/// statuses; see the module header.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) const EXIT_SUCCESS: u32 = 3;
/// The harness's failure code (any status that is not [`EXIT_SUCCESS`]).
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub(crate) const EXIT_FAILURE: u32 = 1;

/// The `isa-debug-exit` device's I/O port, as `helpers/qemu-runner-x86_64.sh` places it
/// (`iobase=0xf4`). Not a fixed address in the machine: it is where we put the device, and the two
/// files have to agree.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
const DEBUG_EXIT_PORT: u16 = 0xf4;

/// Terminate the QEMU guest with `code`. [`EXIT_SUCCESS`] is a clean exit; anything else fails the
/// run.
///
/// The value written is `code >> 1` so that the status QEMU reports is `code` itself: the device
/// computes `(written << 1) | 1`, so writing 1 yields 3 and writing 0 yields 1. That arithmetic
/// lives here rather than at the call sites, which name only the two constants above.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn exit(code: u32) -> ! {
    // A coverage build writes its counters to the host first, on every exit path: the failing
    // runs are the ones whose coverage a reader most wants. See kernel/src/coverage.rs.
    #[cfg(feature = "coverage")]
    crate::coverage::dump();

    // SAFETY: a write to the port `helpers/qemu-runner-x86_64.sh` attached `isa-debug-exit` to. The
    // write terminates the guest, so nothing after it runs.
    unsafe { super::port::out8(DEBUG_EXIT_PORT, (code >> 1) as u8) };

    // The device terminates the guest; if it somehow does not (a real machine, or a runner that did
    // not attach it), stop rather than run on.
    loop {
        // SAFETY: halt until the next interrupt is always safe.
        unsafe { asm!("hlt", options(nomem, nostack)) };
    }
}

/// Write `bytes` to the debug console port as part of the framed coverage profile stream.
#[cfg(feature = "coverage")]
fn write_to_host(bytes: &[u8]) {
    for &byte in bytes {
        // SAFETY: port 0xe9 is the `isa-debugcon` device `helpers/qemu-runner-x86_64.sh` attaches
        // under coverage, and this write is a byte of the framed profile stream.
        unsafe { super::port::out8(coverage_wire::X86_64_COVERAGE_PORT, byte) };
    }
}

/// A record of the host coverage stream, written to the debug console port. Needs QEMU's
/// `isa-debugcon` at `coverage_wire::X86_64_COVERAGE_PORT`.
#[cfg(feature = "coverage")]
pub(crate) struct HostFile(());

#[cfg(feature = "coverage")]
impl HostFile {
    /// Start a record named by the last component of `path`, which is NUL-terminated.
    pub(crate) fn create(path: &'static str) -> Option<Self> {
        let path = path.strip_suffix('\0')?;
        let name = path.rsplit('/').next().unwrap_or(path);
        let header = coverage_wire::encode_record_header(name, &mut [0u8; 132])?;
        write_to_host(header);
        Some(Self(()))
    }

    /// Write all of `bytes` as one chunk of the record. True unless the length cannot be framed.
    pub(crate) fn write(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let Some(header) = coverage_wire::chunk_header(bytes.len()) else {
            return false;
        };
        write_to_host(&header);
        write_to_host(bytes);
        true
    }
}

#[cfg(feature = "coverage")]
impl Drop for HostFile {
    fn drop(&mut self) {
        write_to_host(&0u32.to_le_bytes());
    }
}
