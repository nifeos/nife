//! **A mediated `NOTIFY` against a direct doorbell** (milestone 1062 (the device control planes
//! leave the kernel) step 7): the same driver role reads the same blocks off the PCIe disk twice,
//! once on each grant, and four rows report what the grant costs. Reported only by
//! `script/bench --virtual-io`, which builds this module in and attaches the disk on every
//! architecture; never gated. See nifeos/record:notes/benchmarks/kernel-bench-harness.md.
//!
//! - `virtual_io_post_mediated`, `virtual_io_post_direct`: per request, from writing its
//!   descriptors to the return of its doorbell. The mediated doorbell is the `NOTIFY` system call,
//!   which validates the chain and copies it to the shadow ring before it rings the device; the
//!   direct one is a barrier and one store.
//! - `virtual_io_read_mediated`, `virtual_io_read_direct`: per 512-byte read, start to completion,
//!   the interrupt and the wait included.
//!
//! Each row is `<ticks> <reads>`, the sum over the timed reads, as every row is.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by milestone/1062-direct-notify-measurement, for
//! the module, the file and the four rows.

use super::*;
use crate::user::virtual_io_service;

/// Run the doorbell bench on each grant, mediated first, or return at once when the boot has no
/// PCIe disk, no `block_driver`, or no IOMMU confining the disk (no direct grant to compare).
pub(super) fn virtual_io_doorbell() {
    let Some(image) = crate::trust::require_program("block_driver") else {
        return;
    };
    for (grant, direct) in [("mediated", false), ("direct", true)] {
        let Some((report, line)) = virtual_io_service::start_doorbell_bench(image, direct) else {
            println!("bench-probe: no {grant} grant of the PCIe disk on this boot; no rows");
            return;
        };
        let [posting, total, reads, ..] = sched::ipc_receive(report);
        if posting & 0xFFFF_0000_0000_0000 == 0xDEAD_0000_0000_0000 {
            println!("bench-probe: the {grant} driver reported {posting:#x}; no rows");
            return;
        }
        println!("bench: virtual_io_post_{grant} {posting} {reads}");
        println!("bench: virtual_io_read_{grant} {total} {reads}");
        // The driver exits after its report, and its death gives the line back; the next grant's
        // driver needs the same line, so wait for it (bounded, so a stuck driver ends the rows).
        if !interrupt_line_freed(line) {
            println!("bench-probe: the {grant} driver kept interrupt {line}; no further rows");
            return;
        }
    }
}

/// Whether `line` lost its route within two seconds of wall clock.
fn interrupt_line_freed(line: u32) -> bool {
    let deadline = crate::arch::timer::now() + 2 * crate::arch::timer::frequency();
    while crate::arch::timer::now() < deadline {
        if sched::interrupt_route(line).is_none() {
            return true;
        }
        sched::yield_now();
    }
    sched::interrupt_route(line).is_none()
}
