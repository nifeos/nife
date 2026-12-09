//! The long ordering run, behind the `disk_read_bench_ordering` feature (name provisional): 50 000
//! read commands through the I/O pair, and an audit of every completion.
//!
//! It is `disk_read_bench`'s boot with the timed phase replaced. Milestone 1058 (the outside review's findings land before its first release)
//! waits for a run "on a weakly ordered host" long enough to wrap both rings
//! thousands of times, and a 16-entry ring wraps once per 16 commands. [`run`] issues [`COMMANDS`]
//! reads through the disk tree's window, 16 commands each (one wrap of each ring per read), and
//! after every read compares the rings with what the server submitted.
//!
//! **The audit is outside the server.** The EL0 server already refuses a completion whose command
//! identifier, queue identifier or head is wrong, and answers `EIO`. This module does not rely on
//! that: it reads the two rings back through the direct map and checks each of the last 16
//! commands itself. A value that is the same every lap (`SQHD` of a slot is always the slot plus
//! one) cannot show a stale field by itself, so before each read it overwrites dwords 0 to 2 of
//! every completion entry with all ones, leaving the phase tag (dword 3) alone. An entry that
//! still holds them afterwards was never written by the controller on this lap, however fresh its
//! phase tag looked.
//!
//! **Read-only on the disk**: the only commands are the server's `READ`s, and the submission ring
//! audit requires opcode `READ` in every slot. The only memory written is the completion ring's
//! dwords 0 to 2, while no command is in flight.
//!
//! BUGS
//! - It writes the completion ring through the kernel's cached direct map and reads it back after
//!   the device's write. On a host whose PCIe DMA is not cache coherent, a failure here could be
//!   the cache and not the driver; `disk_read_bench`'s landing check has the same exposure.
//! - The audit starts from the newest command the first read leaves in the rings, so it checks
//!   that every later command follows on, not the absolute position the pair started at.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/nvme-ordering-bench.

use driver_process_contract::non_volatile_memory_express::{
    DISK_TREE_WINDOW, FIRST_TRANSFER_PAGE, IO_COMPLETION_QUEUE_PAGE, IO_QUEUE_ENTRIES,
    IO_QUEUE_IDENTIFIER, IO_SUBMISSION_QUEUE_PAGE,
};
use file_system_contract::block;

use crate::println;
use crate::user::non_volatile_memory_express_service::Wiring;

/// How many read commands the run issues: 3125 reads of [`COMMANDS_PER_READ`], each one wrap of
/// each 16-entry ring.
pub(crate) const COMMANDS: u64 = 50_000;

/// One window-sized read is one command per block.
const COMMANDS_PER_READ: u64 = block::TRANSFER_BLOCKS as u64;

const ENTRIES: usize = IO_QUEUE_ENTRIES as usize;

/// The NVMe `READ` opcode (NVM command set, 1.4 figure 346).
const OPCODE_READ: u32 = 0x02;

/// What dwords 0 to 2 of a completion entry hold between the poison and the controller's write:
/// no real command identifier, queue identifier or head is all ones.
const POISON: u32 = u32::MAX;

/// What a clean run reports.
pub(crate) struct Clean {
    pub commands: u64,
    pub reads: u64,
    pub submission_laps: u64,
    pub completion_laps: u64,
}

/// One ring's slot as the audit sees it.
struct Entry {
    phase: bool,
    command_id: u16,
    status: u16,
    head: u16,
    queue: u16,
}

/// The two rings, read through the direct map.
struct Rings {
    submission: usize,
    completion: usize,
}

impl Rings {
    fn of(disk: &Wiring) -> Self {
        let frame = page_frames::FRAME_BYTES;
        // The data plane's run starts `FIRST_TRANSFER_PAGE` pages before window 0.
        let run = disk.transfer_phys - FIRST_TRANSFER_PAGE * frame;
        let at = |page: u64| crate::arch::mmu::phys_to_virt(run + page * frame) as usize;
        Rings {
            submission: at(IO_SUBMISSION_QUEUE_PAGE),
            completion: at(IO_COMPLETION_QUEUE_PAGE),
        }
    }

    fn dword(base: usize, slot: usize, size: usize, dword: usize) -> u32 {
        // SAFETY: `base` is a ring page of the data-plane run, which the direct map covers, and
        // `slot < ENTRIES` keeps the entry inside it. The server is blocked in a request this
        // thread is not making, so nothing else writes the host side of it.
        unsafe { core::ptr::read_volatile((base + slot * size + dword * 4) as *const u32) }
    }

    fn submission_dword(&self, slot: usize, dword: usize) -> u32 {
        Self::dword(self.submission, slot, 64, dword)
    }

    fn completion(&self, slot: usize) -> Entry {
        let word = |dword| Self::dword(self.completion, slot, 16, dword);
        let (two, three) = (word(2), word(3));
        Entry {
            phase: three >> 16 & 1 == 1,
            command_id: three as u16,
            status: (three >> 17) as u16,
            head: two as u16,
            queue: (two >> 16) as u16,
        }
    }

    /// Overwrite dwords 0 to 2 of every completion entry, leaving the phase tag in dword 3.
    fn poison_completions(&self) {
        for slot in 0..ENTRIES {
            for dword in 0..3 {
                // SAFETY: as `dword`; no command is in flight, so the controller is not writing.
                unsafe {
                    core::ptr::write_volatile(
                        (self.completion + slot * 16 + dword * 4) as *mut u32,
                        POISON,
                    );
                }
            }
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }

    fn completion_dword_is_poison(&self, slot: usize) -> bool {
        (0..3).any(|dword| Self::dword(self.completion, slot, 16, dword) == POISON)
    }
}

/// Where the newest command sits, and what its completion should look like.
struct Newest {
    /// The ring slot of the newest command.
    slot: usize,
    command_id: u16,
    /// The phase tag of the newest slot's completion; slots after it are a lap behind.
    phase: bool,
}

/// A mismatch, ready to print.
struct Mismatch {
    command: u64,
    slot: usize,
    field: &'static str,
    expected: u32,
    found: u32,
}

/// Audit the last [`COMMANDS_PER_READ`] commands against `newest`. `command` numbers the newest.
fn audit(rings: &Rings, newest: &Newest, command: u64) -> Result<(), Mismatch> {
    for back in 0..ENTRIES.min(COMMANDS_PER_READ as usize) {
        let slot = (newest.slot + ENTRIES - back) % ENTRIES;
        let bad = |field, expected: u32, found: u32| Mismatch {
            command: command - back as u64,
            slot,
            field,
            expected,
            found,
        };
        if rings.completion_dword_is_poison(slot) {
            return Err(bad("completion dwords 0..3 rewritten this lap", 0, POISON));
        }
        let expected_id = newest.command_id.wrapping_sub(back as u16);
        let sent = rings.submission_dword(slot, 0);
        let got = rings.completion(slot);
        let checks: [(&'static str, u32, u32); 7] = [
            ("submission opcode", OPCODE_READ, sent & 0xff),
            (
                "submission command id",
                expected_id.into(),
                (sent >> 16).into(),
            ),
            (
                "completion command id",
                expected_id.into(),
                got.command_id.into(),
            ),
            (
                "completion SQHD",
                ((slot + 1) % ENTRIES) as u32,
                got.head.into(),
            ),
            (
                "completion SQID",
                IO_QUEUE_IDENTIFIER.into(),
                got.queue.into(),
            ),
            ("completion status", 0, got.status.into()),
            (
                "completion phase tag",
                (newest.phase ^ (back > newest.slot)).into(),
                got.phase.into(),
            ),
        ];
        for (field, expected, found) in checks {
            if expected != found {
                return Err(bad(field, expected, found));
            }
        }
    }
    Ok(())
}

/// The newest command in the rings after the first read: the completion with the highest command
/// identifier. Identifiers count up from 1 and 50 000 is under their wrap, so highest is newest.
fn find_newest(rings: &Rings) -> Newest {
    let slot = (0..ENTRIES)
        .max_by_key(|&slot| rings.completion(slot).command_id)
        .unwrap_or(0);
    let entry = rings.completion(slot);
    Newest {
        slot,
        command_id: entry.command_id,
        phase: entry.phase,
    }
}

/// Run the audit. `Err` carries the reason after the mismatch line has been printed.
pub(crate) fn run(disk: &Wiring, total_blocks: u64) -> Result<Clean, &'static str> {
    let rings = Rings::of(disk);
    let windows = (total_blocks / COMMANDS_PER_READ).max(1);
    let read = |index: u64| {
        crate::sched::ipc_call_badged(
            disk.request,
            [
                block::request(block::Operation::READ, COMMANDS_PER_READ as usize)
                    .expect("a block count the contract packs"),
                (index % windows) * COMMANDS_PER_READ,
            ],
            DISK_TREE_WINDOW,
        )[0] as i64
    };
    // One unaudited read so every slot of both rings holds a command of this pair, then take the
    // newest as the starting point.
    if read(0) != 0 {
        return Err("the server refused the first read");
    }
    let mut newest = find_newest(&rings);
    let mut commands = COMMANDS_PER_READ;
    let reads = COMMANDS / COMMANDS_PER_READ;
    let (mut submission_laps, mut completion_laps) = (0, 0);
    let (mut seen_submission, mut seen_completion) = (
        rings.submission_dword(0, 0) >> 16,
        rings.completion(0).command_id as u32,
    );
    for index in 1..=reads {
        rings.poison_completions();
        if read(index) != 0 {
            println!(
                "disk-read-bench: ordering read {index} was refused after {commands} commands"
            );
            return Err("the server refused a read, or renewed its pair (EIO)");
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let wraps = (newest.slot as u64 + COMMANDS_PER_READ) / ENTRIES as u64;
        newest = Newest {
            slot: (newest.slot + COMMANDS_PER_READ as usize) % ENTRIES,
            command_id: newest.command_id.wrapping_add(COMMANDS_PER_READ as u16),
            phase: newest.phase ^ (wraps % 2 == 1),
        };
        commands += COMMANDS_PER_READ;
        if let Err(m) = audit(&rings, &newest, commands) {
            println!(
                "disk-read-bench: ordering MISMATCH at command {} (slot {}): {} expected {:#x}, \
                 found {:#x}",
                m.command, m.slot, m.field, m.expected, m.found,
            );
            return Err("a completion did not match the command submitted (line above)");
        }
        // Laps are counted from the rings, not from the arithmetic above: slot 0 of each ring
        // holds a different command identifier once per lap.
        let (now_submission, now_completion) = (
            rings.submission_dword(0, 0) >> 16,
            rings.completion(0).command_id as u32,
        );
        submission_laps += u64::from(now_submission != seen_submission);
        completion_laps += u64::from(now_completion != seen_completion);
        (seen_submission, seen_completion) = (now_submission, now_completion);
    }
    Ok(Clean {
        commands: commands - COMMANDS_PER_READ,
        reads,
        submission_laps,
        completion_laps,
    })
}
