//! The doorbell bench role of the block driver: it times the doorbell and a block workload on
//! whichever grant the process holds (milestone 1062 (the device control planes leave the kernel)
//! step 7).
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1062-direct-notify-measurement.

use super::*;
/// How many block reads [`run_doorbell_bench`] times, after one untimed warm read.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1062-direct-notify-measurement.
const DOORBELL_BENCH_READS: u64 = 256;

/// **Time the doorbell path and a block workload, on whichever grant this process holds.** After
/// the handshake and one untimed read, reads `DOORBELL_BENCH_READS` blocks one at a time, each
/// to completion, cycling over the disk's first eight sectors, twice: first waking on the device's
/// interrupt, as every driver does, then polling the used ring, which takes the interrupt's wakeup
/// (the same line, WAIT and ACK on either grant) out of the time. Reports two messages in counter
/// ticks. The first is `[posting, total, reads]`: `posting` sums the time from writing a request's
/// descriptors to the return of its doorbell (the `NOTIFY` system call on a mediated grant, one
/// store on a direct one), and `total` spans the interrupt-driven loop. The second is `[polled,
/// reads, 0]`, `polled` spanning the polled loop. The kernel's bench turns them into the
/// `virtual_io_*` rows (`kernel/src/bench/virtual_io_doorbell.rs`).
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1062-direct-notify-measurement.
pub fn run_doorbell_bench(direct_memory_access_physical_address: u64) -> ! {
    initialize();
    read_block(direct_memory_access_physical_address, 0);
    let mut posting = 0;
    let start = user_mode_runtime::counter_ticks();
    for n in 0..DOORBELL_BENCH_READS {
        let before = user_mode_runtime::counter_ticks();
        let used_before = submit_block(
            direct_memory_access_physical_address,
            n % 8,
            BLOCK_REQUEST_READ,
        );
        posting += user_mode_runtime::counter_ticks() - before;
        complete_block(used_before);
    }
    let total = user_mode_runtime::counter_ticks() - start;
    send(REPORT, posting, total, DOORBELL_BENCH_READS);
    let start = user_mode_runtime::counter_ticks();
    for n in 0..DOORBELL_BENCH_READS {
        let used_before = submit_block(
            direct_memory_access_physical_address,
            n % 8,
            BLOCK_REQUEST_READ,
        );
        // Bounded, so a device that never completes reports 0xEB rather than hanging the boot.
        let moved = (0..DOORBELL_BENCH_POLLS).any(|_| {
            virtual_io_ring_barrier();
            direct_memory_access_read::<u16>(BLOCK_QUEUE.used_ring + 2) != used_before
        });
        if !moved {
            report_code(0xEB);
        }
        if block_status() != 0 {
            report_code(0xE200 | block_status() as u64);
        }
    }
    let polled = user_mode_runtime::counter_ticks() - start;
    send(REPORT, polled, DOORBELL_BENCH_READS, 0);
    exit();
}

/// How many times [`run_doorbell_bench`]'s polled pass reads the used ring before it gives a read
/// up: far past any completion QEMU takes, and short of a hung boot.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1062-direct-notify-measurement.
const DOORBELL_BENCH_POLLS: u64 = 1 << 32;
