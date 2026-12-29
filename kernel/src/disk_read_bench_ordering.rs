//! The long ordering run, behind the `disk_read_bench_ordering` feature (name provisional): 50 000
//! read commands through the I/O pair, and an audit of every completion.
//!
//! It is `disk_read_bench`'s boot with the timed phase replaced. Milestone 1058 (the outside
//! review's findings land before its first release) waits for a run on a weakly ordered host that
//! wraps both 16-entry rings thousands of times. [`run`] issues [`COMMANDS`] reads through the disk
//! tree's window, 16 commands each, and after every read checks the last 16 commands against the
//! rings, read back through the direct map: opcode `READ`, command identifier in both rings, `SQHD`,
//! `SQID`, phase tag and status. The EL0 server checks some of these itself; this audit does not
//! lean on that. Before each read it overwrites dwords 0 to 2 of every completion entry with all
//! ones (the phase tag stays), so a field the controller did not write this lap shows.
//! Read-only on the disk: the audit requires the `READ` opcode in every submission slot.
//!
//! # BUGS
//! - It writes the completion ring through the cached direct map and reads it after the device's
//!   write. Where PCIe DMA is not cache coherent, a failure could be the cache and not the driver.
//! - The audit starts from the newest command the first read leaves in the rings, so it checks that
//!   later commands follow on, not the absolute position the pair started at.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/nvme-ordering-bench.

use driver_process_contract::non_volatile_memory_express::{
    DISK_TREE_WINDOW, FIRST_TRANSFER_PAGE, IO_COMPLETION_QUEUE_PAGE, IO_QUEUE_ENTRIES, IO_QUEUE_ID,
    IO_SUBMISSION_QUEUE_PAGE,
};
use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::block;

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
        let run = disk.transfer_phys.get() - FIRST_TRANSFER_PAGE * frame;
        let at = |page: u64| {
            crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(run + page * frame)).get()
                as usize
        };
        Rings {
            submission: at(IO_SUBMISSION_QUEUE_PAGE),
            completion: at(IO_COMPLETION_QUEUE_PAGE),
        }
    }

    fn read_u32(base: usize, slot: usize, size: usize, double_word_index: usize) -> u32 {
        // SAFETY: `base` is a ring page of the data-plane run, which the direct map covers, and
        // `slot < ENTRIES` keeps the entry inside it. The server is blocked in a request this
        // thread is not making, so nothing else writes the host side of it.
        unsafe {
            core::ptr::read_volatile((base + slot * size + double_word_index * 4) as *const u32)
        }
    }

    fn submission_double_word(&self, slot: usize, double_word_index: usize) -> u32 {
        Self::read_u32(self.submission, slot, 64, double_word_index)
    }

    fn completion(&self, slot: usize) -> Entry {
        let word = |double_word_index| Self::read_u32(self.completion, slot, 16, double_word_index);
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
            for double_word_index in 0..3 {
                // SAFETY: as `read_u32`; no command is in flight, so the controller is not writing.
                unsafe {
                    core::ptr::write_volatile(
                        (self.completion + slot * 16 + double_word_index * 4) as *mut u32,
                        POISON,
                    );
                }
            }
        }
        // PAIR: none; the controller reads these words after the tail doorbell, which the EL0
        // server rings behind the blocking IPC call this thread makes next, and the call orders them.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }

    fn completion_double_word_is_poison(&self, slot: usize) -> bool {
        (0..3).any(|double_word_index| {
            Self::read_u32(self.completion, slot, 16, double_word_index) == POISON
        })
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
        if rings.completion_double_word_is_poison(slot) {
            return Err(bad("completion dwords 0..3 rewritten this lap", 0, POISON));
        }
        let expected_id = newest.command_id.wrapping_sub(back as u16);
        let sent = rings.submission_double_word(slot, 0);
        let got = rings.completion(slot);
        let checks: [(&'static str, u32, u32); 7] = [
            ("submission opcode", OPCODE_READ, sent & 0xff),
            ("submission command id", expected_id.into(), sent >> 16),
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
            ("completion SQID", IO_QUEUE_ID.into(), got.queue.into()),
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
        rings.submission_double_word(0, 0) >> 16,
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
        // PAIR: none; the server's reply to the blocking IPC call above orders its ring reads and
        // the controller's DMA writes before this thread's loads, and this fence only keeps the
        // compiler from hoisting them.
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
            rings.submission_double_word(0, 0) >> 16,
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
