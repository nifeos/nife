//! Fatal risk 6's bench boot, behind the `disk_throughput` feature (name provisional).
//!
//! [`run`] replaces the hand-over: it preflights the two night-of conditions (the DMAR scope that
//! owns the NVMe, and an LBA size this driver serves), measures a confined EL0 NVMe driver's write,
//! flush and read throughput one command at a time, prints one `disk-throughput:` verdict and
//! halts. It writes to the disk. See nifeos/record:notes/bench-boots.md and nifeos/record:notes/risk-6-bench-evening.md.

//! # BUGS
//! - It writes: [`WINDOW_BLOCKS`] blocks 1 MiB into the namespace are overwritten.
//! - The client is in the kernel, so the figure leaves out a client process's cost.
//! - Sequential only, one pass, no warm-up and no repeats.

use driver_process_contract::non_volatile_memory_express::BringUpError;
use file_system_contract::block;

use crate::non_volatile_memory_express::{Absent, BLOCK_SIZE};
use crate::user::non_volatile_memory_express_service::{self as service, Wiring};
use crate::{arch, println};

/// Where the written window starts, in 4096-byte blocks: 1 MiB in, clear of a GPT's primary header
/// and table (LBA 0..34 at 512 bytes) should the disk ever carry one again.
const WINDOW_START: u64 = 256;

/// How many blocks the write and read phases each move: 64 MiB, or as much of the namespace past
/// [`WINDOW_START`] as there is. Large enough that a phase takes tens of milliseconds on silicon,
/// small enough that TCG finishes it in seconds.
const WINDOW_BLOCKS: u64 = 16_384;

/// How many `GET_SIZE_BYTES` round trips the IPC floor is timed over. `GET_SIZE_BYTES` touches no device, so this is
/// the rendezvous and the two context switches alone.
const FLOOR_CALLS: u64 = 2_000;

/// Run the preflight and the measurement, print the verdict, and never come back.
pub fn run() -> ! {
    println!();
    println!("disk-throughput: fatal risk 6 bench boot (milestone 261). WRITES to the NVMe disk.");
    println!(
        "disk-throughput: preflight first; a skip is not a pass. {} build, {} Hz counter.",
        // A debug build's figures understate the driver, so the photograph says which.
        if cfg!(debug_assertions) {
            "DEBUG"
        } else {
            "release"
        },
        arch::timer::frequency(),
    );
    let verdict = measure();
    println!("disk-throughput: verdict {verdict}");
    println!("disk-throughput: done, halting.");
    arch::halt(arch::HaltReason::measurement_boot());
}

/// The verdict line's text. Kept as strings built at the one place each is decided, so the
/// preflight and the verdict cannot disagree about what was checked.
enum Verdict {
    ConfinedAtRate {
        read: u64,
        write: u64,
        unit: crate::iommu::Scope,
    },
    Unconfined {
        read: u64,
        write: u64,
    },
    Skipped(&'static str),
    Failed(&'static str),
}

impl core::fmt::Display for Verdict {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Verdict::ConfinedAtRate { read, write, unit } => write!(
                f,
                "CONFINED-AT-RATE: read {read} B/s, write {write} B/s, EL0 driver; {unit}"
            ),
            Verdict::Unconfined { read, write } => write!(
                f,
                "UNCONFINED: read {read} B/s, write {write} B/s, but nothing this kernel \
                 programmed translates this device's DMA. Not risk 6's answer."
            ),
            Verdict::Skipped(why) => write!(f, "SKIPPED: {why}. Not a pass."),
            Verdict::Failed(why) => write!(f, "FAILED: {why}"),
        }
    }
}

/// The NVMe server's image, measured through `trust::require_program` as the progenitor would
/// have; a refusal halts with `MEASURED BOOT REFUSED`. Returns why when the archive has none. See
/// nifeos/record:notes/bench-boots.md.
fn measured_server() -> Result<&'static [u8], &'static str> {
    const NAME: &str = "non_volatile_memory_express";
    let image = crate::trust::require_program(NAME)
        .ok_or("no non_volatile_memory_express program in the initial ramdisk")?;
    let hex = measured_boot::hex(&measured_boot::sha256(image));
    println!(
        "disk-throughput: measured    {NAME} sha256 {}.. matches the table this kernel vouches for",
        core::str::from_utf8(&hex[..16]).unwrap_or("?"),
    );
    Ok(image)
}

fn measure() -> Verdict {
    let image = match measured_server() {
        Ok(image) => image,
        Err(why) => return Verdict::Failed(why),
    };
    let disk = match bring_up(image) {
        Ok(disk) => disk,
        Err(verdict) => return verdict,
    };
    let confined = print_lba_preflight(&disk);

    let total = disk.size_bytes / BLOCK_SIZE as u64;
    if total <= WINDOW_START + 1 {
        return Verdict::Failed("the namespace is too small for the window");
    }
    let count = WINDOW_BLOCKS.min(total - WINDOW_START);

    let (read, write) = match time_window(&disk, count) {
        Ok(ticks) => ticks,
        Err(verdict) => return verdict,
    };

    let (read, write) = (
        rate(count * BLOCK_SIZE as u64, read),
        rate(count * BLOCK_SIZE as u64, write),
    );
    if confined {
        Verdict::ConfinedAtRate {
            read,
            write,
            unit: disk.scope,
        }
    } else {
        Verdict::Unconfined { read, write }
    }
}

/// Start the NVMe server and wait for it to come up; a missing, refused or failed controller is
/// the verdict instead.
fn bring_up(image: &'static [u8]) -> Result<Wiring, Verdict> {
    let disk = match service::ensure_or_why(image) {
        Ok(disk) => disk,
        Err(Absent::NoController) => {
            println!(
                "disk-throughput: preflight 1/2 dmar scope : FAIL  no NVMe controller on the bus"
            );
            return Err(Verdict::Skipped("no NVMe controller on the bus"));
        }
        Err(Absent::Refused {
            rid,
            why:
                BringUpError::UnsupportedNamespace {
                    logical_block_size_shift: lba_shift,
                    blocks,
                },
        }) => {
            // No server, so no wiring; the requester id still answers the scope.
            print_scope(rid, crate::iommu::scope_of(rid));
            println!(
                "disk-throughput: preflight 2/2 lba size   : FAIL  {}-byte lbas ({blocks} of them): \
                 4096-byte blocks need 512, 1024, 2048 or 4096 (blocks_per 1..=8)",
                1u64.checked_shl(lba_shift as u32).unwrap_or(0),
            );
            return Err(Verdict::Skipped(
                "the namespace's lba size gives no blocks_per in 1..=8",
            ));
        }
        Err(Absent::NotAdmitted { rid, why }) => {
            print_scope(rid, crate::iommu::scope_of(rid));
            println!("disk-throughput: controller {rid:#06x} not admitted with no IOMMU: {why:?}");
            return Err(Verdict::Failed(
                "the controller is present, no IOMMU confines it and the DMA gate refused it",
            ));
        }
        Err(Absent::Unconfined { rid, why }) => {
            print_scope(rid, crate::iommu::scope_of(rid));
            println!("disk-throughput: controller {rid:#06x} unconfined: {why}");
            return Err(Verdict::Failed(
                "the controller is present and the IOMMU refused it (line above)",
            ));
        }
        Err(Absent::Refused { rid, why }) => {
            print_scope(rid, crate::iommu::scope_of(rid));
            println!("disk-throughput: controller {rid:#06x} failed bring-up: {why:?}");
            // Bench diagnostic (xenon, 2026-10-04): the DMA path, bridge to IOMMU.
            crate::pci::print_dma_path(rid);
            #[cfg(target_arch = "x86_64")]
            crate::arch::iommu::print_faults(rid);
            return Err(Verdict::Failed(
                "the controller is present and failed bring-up (line above)",
            ));
        }
    };
    // Bench diagnostic (xenon, 2026-10-04): the context entry the unit accepted.
    #[cfg(target_arch = "x86_64")]
    crate::arch::iommu::print_context(disk.rid);
    if let Some(report) = disk.wait_for_ready()
        && report[0] != file_system_contract::start_conventions::READY
    {
        println!(
            "disk-throughput: the server did not come up: step word {:#x}, first-read status {:#x}",
            report[0], report[2]
        );
        return Err(Verdict::Failed(
            "the EL0 server reported a failed step (line above)",
        ));
    }
    Ok(disk)
}

/// Print both preflights' lines once the server is up, and return whether the device is confined.
fn print_lba_preflight(disk: &Wiring) -> bool {
    let confined = print_scope(disk.rid, disk.scope);
    let lba = BLOCK_SIZE as u64 / disk.blocks_per as u64;
    println!(
        "disk-throughput: preflight 2/2 lba size   : PASS  {lba}-byte lbas, blocks_per {} \
         (needs 1..=8); namespace {} bytes",
        disk.blocks_per, disk.size_bytes,
    );
    if !confined {
        println!(
            "disk-throughput: measuring anyway, labelled: a rate from an untranslated device \
             answers a different question"
        );
    }
    confined
}

/// The timed phases over the window, in order: the IPC floor, the writes, the flush, and the
/// verified reads. Returns the read and write ticks.
fn time_window(disk: &Wiring, count: u64) -> Result<(u64, u64), Verdict> {
    ipc_floor(disk)?;
    let write = timed_writes(disk, count)?;
    timed_flush(disk)?;
    let read = timed_reads(disk, count)?;
    Ok((read, write))
}

/// Time `FLOOR_CALLS` SIZE round trips, the IPC path with no device on it.
fn ipc_floor(disk: &Wiring) -> Result<(), Verdict> {
    // The IPC floor: the same path with no device on it.
    let start = arch::timer::now();
    for _ in 0..FLOOR_CALLS {
        if disk.blk(block::Operation::GET_SIZE_BYTES, 0) as u64 != disk.size_bytes {
            return Err(Verdict::Failed(
                "GET_SIZE_BYTES answered the wrong size during the ipc floor",
            ));
        }
    }
    let floor = arch::timer::now().wrapping_sub(start);
    println!(
        "disk-throughput: ipc floor   {FLOOR_CALLS} GET_SIZE_BYTES round trips in {} us ({} ns each, no device)",
        microseconds(floor),
        nanoseconds(floor) / FLOOR_CALLS,
    );
    Ok(())
}

/// Time writing `count` stamped blocks across the window.
fn timed_writes(disk: &Wiring, count: u64) -> Result<u64, Verdict> {
    // Each block's first and last words are stamped with its number, the rest a fixed pattern.
    // SAFETY: the blk contract's turn-taking. A request is a CALL, so this thread holds the buffer
    // exactly while the server is not running.
    unsafe { disk.transfer_block() }.fill(0x5a);
    let start = arch::timer::now();
    for b in WINDOW_START..WINDOW_START + count {
        stamp(disk, b);
        if disk.blk(block::Operation::WRITE, b) != 0 {
            return Err(Verdict::Failed(
                "the server refused a write inside the namespace",
            ));
        }
    }
    let write = arch::timer::now().wrapping_sub(start);
    print_phase("write", count, write);
    Ok(write)
}

/// Time one FLUSH.
fn timed_flush(disk: &Wiring) -> Result<(), Verdict> {
    let start = arch::timer::now();
    let flushed = disk.blk(block::Operation::FLUSH, 0);
    let flush = arch::timer::now().wrapping_sub(start);
    if flushed < 1 {
        return Err(Verdict::Failed("the server refused a flush"));
    }
    println!(
        "disk-throughput: flush       one FLUSH in {} us",
        microseconds(flush)
    );
    Ok(())
}

/// Time reading the window back, and check every block's stamp.
fn timed_reads(disk: &Wiring, count: u64) -> Result<u64, Verdict> {
    // The stamp is clobbered first, so a read that never reached the device fails.
    let mut wrong = 0u64;
    let start = arch::timer::now();
    for b in WINDOW_START..WINDOW_START + count {
        clobber(disk);
        if disk.blk(block::Operation::READ, b) != 0 {
            return Err(Verdict::Failed(
                "the server refused a read inside the namespace",
            ));
        }
        if !is_stamped(disk, b) {
            wrong += 1;
        }
    }
    let read = arch::timer::now().wrapping_sub(start);
    print_phase("read", count, read);
    println!(
        "disk-throughput: verified    {} of {count} blocks came back stamped with their own number \
         (window {}..{} in 4096-byte blocks)",
        count - wrong,
        WINDOW_START,
        WINDOW_START + count,
    );
    if wrong != 0 {
        return Err(Verdict::Failed(
            "blocks came back from the wrong place or not at all",
        ));
    }
    Ok(read)
}

/// Print preflight 1 and say whether it passed.
fn print_scope(rid: u32, scope: crate::iommu::Scope) -> bool {
    let pass = scope.is_confining();
    println!(
        "disk-throughput: preflight 1/2 dmar scope : {}  nvme {:02x}:{:02x}.{} (rid {rid:#06x}): {scope}",
        if pass { "PASS" } else { "FAIL" },
        rid >> 8,
        (rid >> 3) & 0x1f,
        rid & 7,
    );
    pass
}

fn print_phase(what: &str, count: u64, ticks: u64) {
    println!(
        "disk-throughput: {what:<11} {count} x 4096 B in {} us = {} B/s ({} ns per block)",
        microseconds(ticks),
        rate(count * BLOCK_SIZE as u64, ticks),
        nanoseconds(ticks) / count.max(1),
    );
}

const STAMP_WORD: usize = 8;

fn stamp(disk: &Wiring, block: u64) {
    // SAFETY: as in `measure`; the server is not running while this thread holds the buffer.
    let buf = unsafe { disk.transfer_block() };
    buf[..STAMP_WORD].copy_from_slice(&block.to_le_bytes());
    buf[BLOCK_SIZE - STAMP_WORD..].copy_from_slice(&(!block).to_le_bytes());
}

fn clobber(disk: &Wiring) {
    // SAFETY: as above.
    let buf = unsafe { disk.transfer_block() };
    buf[..STAMP_WORD].fill(0xaa);
    buf[BLOCK_SIZE - STAMP_WORD..].fill(0xaa);
}

fn is_stamped(disk: &Wiring, block: u64) -> bool {
    // SAFETY: as above.
    let buf = unsafe { disk.transfer_block() };
    buf[..STAMP_WORD] == block.to_le_bytes()[..]
        && buf[BLOCK_SIZE - STAMP_WORD..] == (!block).to_le_bytes()[..]
        && buf[STAMP_WORD] == 0x5a
}

fn microseconds(ticks: u64) -> u64 {
    ticks.saturating_mul(1_000_000) / arch::timer::frequency()
}

fn nanoseconds(ticks: u64) -> u64 {
    // u128 because a 2.7 GHz counter over a minute already overflows `ticks * 1e9` in a u64.
    ((ticks as u128 * 1_000_000_000) / arch::timer::frequency() as u128) as u64
}

/// Bytes per second over `ticks`, or zero for a span too short to measure.
fn rate(bytes: u64, ticks: u64) -> u64 {
    if ticks == 0 {
        return 0;
    }
    ((bytes as u128 * arch::timer::frequency() as u128) / ticks as u128) as u64
}
