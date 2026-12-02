//! **A mediated `NOTIFY` against a direct doorbell** (milestone 1062 (the device control planes
//! leave the kernel) step 7): the same driver role reads the same blocks off the PCIe disk on each
//! grant, and six rows report what the grant costs. Only `script/bench --virtual-io` builds it in;
//! never gated. See nifeos/record:notes/benchmarks/kernel-bench-harness.md.
//!
//! - `virtual_io_post_{mediated,direct}`: per request, from writing its descriptors to the return
//!   of its doorbell: the `NOTIFY` system call, which validates the chain and copies it to the
//!   shadow ring, against a barrier and one store. Exact under icount.
//! - `virtual_io_read_{mediated,direct}`: per 512-byte read, start to completion, waiting on the
//!   interrupt.
//! - `virtual_io_poll_{mediated,direct}`: the same reads, polling the used ring instead.
//!
//! The read and poll rows wait on the device, whose timing is not on the instruction clock, so
//! they come from `--release`, plain TCG on the wall clock. Each row is `<ticks> <reads>`.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by milestone/1062-direct-notify-measurement, for
//! the module, the file and the six rows.

use super::*;
use crate::user::virtual_io_service;

// BUGS: on a mediated grant an interrupt-driven read waits milliseconds for its wakeup (about
// 8 ms on aarch64 and riscv64, 4 ms on x86_64), against about 0.2 ms on a direct grant. Polled,
// the grants read alike, so the delay lies between the device's interrupt and the driver's WAIT
// returning; its cause is not found. The poll rows are the grants' throughput.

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
        let [polled, polled_reads, ..] = sched::ipc_receive(report);
        if polled & 0xFFFF_0000_0000_0000 == 0xDEAD_0000_0000_0000 {
            println!("bench-probe: the {grant} driver's polled pass reported {polled:#x}; no rows");
            return;
        }
        println!("bench: virtual_io_poll_{grant} {polled} {polled_reads}");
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
