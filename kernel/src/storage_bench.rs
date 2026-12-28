//! radon's storage bench boot, behind the `storage_bench` feature, riscv64 only (name
//! provisional).
//!
//! [`run`] replaces the hand-over: for the microSD slot and then the eMMC socket it reports the
//! clocks, the controller and the card as found (for an eMMC, its `EXT_CSD` fields and raw bytes
//! too) before it reads a block, then runs the read-only probe and a timed read (and,
//! only in a `NIFE_STORAGE_BENCH_WRITE=scratch` build, the scratch write test on the microSD slot),
//! repeats them through the IDMAC and the EL0 block server, and prints a `storage-bench:` verdict.
//! After the verdict, so neither can hide it, it runs two steps from milestone 1050
//! (`designware_mobile_storage`: the outside review's findings land before its first release):
//! the recovery step (P1-1) on every slot where a card answered, which prints
//! `storage-bench: recovery` lines, and in a write build the busy step (P1-2) on the microSD
//! slot, which prints `storage-bench: busy` lines. Then it halts, unless the `storage_bench_self_reset` feature resets the board. See
//! nifeos/record:notes/bench-boots.md and nifeos/record:notes/designware-mobile-storage.md.

//! # BUGS
//! - The booted system has no block device on radon yet; this boot picks its own window.
//! - It re-initializes the card U-Boot booted from, so it halts rather than hand the card back,
//!   unless `storage_bench_self_reset` resets the board and U-Boot starts the card over.
//! - The eMMC socket is probed read-only, always: the recovery step runs there, the busy step
//!   never does, so an eMMC's busy durations are not measured.
//! - The busy step measures the polled FIFO path only, from the driver's own polls, so each figure
//!   is late by up to one poll; `review::BusySample` says what the method cannot separate.
//! - The EL0 block server step is refused, and the boot says so on a `disk: REFUSED` line, unless
//!   the kernel command line carries `nife.unconfined=designware_mobile_storage` (§86 (whether an
//!   NVMe driver can leave the kernel)). No boot script `script/board-image` writes carries it,
//!   since that word is the owner's alone; the owner adds it to `bootargs` at the U-Boot prompt.

use designware_mobile_storage::host_controller::{
    HostController, Identity, RegisterWindowAndClock,
};
use designware_mobile_storage::internal_direct_memory_access::{
    DirectMemoryAccessRegion, InternalDirectMemoryAccess, NewEngineErrorKind,
};
use designware_mobile_storage::sd::{
    self, BLOCK_BYTES, BlockTransferError, BusWidth, Card, CardKind, InitializationError,
};
use machine_discovery::jh7110::designware_mobile_storage::Slot;
use machine_discovery::unconfined_direct_memory_access::Refusal;
use memory_address_kinds::PhysicalMemoryAddress;

use crate::designware_mobile_storage::{Region, Window};
use crate::storage_bench_steps::{
    self as bench, ReadOnlyProbeFailure, ReadOnlyProbeReport, ScratchWriteVerdict,
};
use crate::{arch, println, storage_bench_recovery_and_busy as review};

/// Whether this build carries the scratch write test: `NIFE_STORAGE_BENCH_WRITE=scratch` at build
/// time, and nothing else, so a card is never written by a build that did not ask in so many words.
const WRITE_TEST: bool = match option_env!("NIFE_STORAGE_BENCH_WRITE") {
    Some(v) => is_scratch(v.as_bytes()),
    None => false,
};

/// `v == b"scratch"`, in a `const` context, where string comparison is not yet allowed.
const fn is_scratch(v: &[u8]) -> bool {
    matches!(v, b"scratch")
}

/// The timed read's length: 8 MiB, long enough that a polled read at default speed takes about a
/// second, short enough that a slow card does not stall the boot.
const TIMED_BLOCKS: u64 = 16_384;
/// Pages in the timed read's buffer: 64 KiB, 128 blocks per `CMD18`.
const READ_PAGES: usize = 16;

/// Run the probe on both slots, print the verdict, and never come back.
pub fn run() -> ! {
    #[cfg(feature = "storage_bench_self_reset")]
    let watchdog = self_reset::arm();
    println!();
    println!(
        "storage-bench: milestone 53 storage bench boot, {} build, {} Hz counter. {}",
        if cfg!(debug_assertions) {
            "DEBUG"
        } else {
            "release"
        },
        arch::timer::frequency(),
        if WRITE_TEST {
            "WRITE TEST BUILT IN: the microSD card's pre-partition gap only."
        } else {
            "Read-only build: nothing on any card is written."
        },
    );
    let (verdict, emmc) = match crate::memory::jh7110_storage() {
        None => (Outcome::NotDescribed, None),
        Some(slots) => {
            let sd = slots[1].map_or(Outcome::NotDescribed, |s| probe(&s, WRITE_TEST));
            let emmc = if let Some(s) = slots[0] {
                Some(probe(&s, false))
            } else {
                println!("storage-bench: slot 0 (eMMC socket): not in the device tree");
                None
            };
            (sd, emmc)
        }
    };
    print_verdict(&verdict);
    #[cfg(feature = "storage_bench_self_reset")]
    self_reset::pet(watchdog.as_ref());
    // The review's steps run after the verdict line, so a failure in them cannot hide it. The
    // kernel takes each controller back: `probe` is done with it, and the EL0 server that drove
    // the microSD one is idle, since this boot thread was its only client and calls it no more.
    if let Some(slots) = crate::memory::jh7110_storage() {
        if let Some(s) = slots[1] {
            recovery(&s, &verdict);
            #[cfg(feature = "storage_bench_self_reset")]
            self_reset::pet(watchdog.as_ref());
            if WRITE_TEST {
                busy(&s, &verdict);
                #[cfg(feature = "storage_bench_self_reset")]
                self_reset::pet(watchdog.as_ref());
            }
        }
        if let (Some(s), Some(o)) = (slots[0], emmc.as_ref()) {
            recovery(&s, o);
        }
    }
    #[cfg(feature = "storage_read_matrix")]
    if let Some(slots) = crate::memory::jh7110_storage()
        && let Some(sd) = slots[1]
    {
        #[cfg(feature = "storage_bench_self_reset")]
        if let Some(dog) = &watchdog {
            dog.disarm();
        }
        read_matrix(&sd);
        println!(
            "storage-matrix: THIS BUILD RESETS THE BOARD when the matrix is done, so a netbooted \
             bench can fetch its next image."
        );
        let refused = crate::reboot::cold_reset("storage-matrix:");
        println!(
            "storage-matrix: every reset route was refused ({})",
            crate::reboot::reason_name(refused)
        );
    }
    #[cfg(feature = "storage_bench_self_reset")]
    {
        println!("storage-bench: THIS BUILD RESETS THE BOARD now that it is done.");
        let refused = crate::reboot::cold_reset("storage-bench:");
        println!(
            "storage-bench: every reset route was refused ({}); the watchdog resets only when it was not disarmed for the read matrix",
            crate::reboot::reason_name(refused)
        );
    }
    println!("storage-bench: done, halting.");
    arch::halt(arch::HaltReason::measurement_boot());
}

/// How the microSD slot's probe ended: decided where each step ends, so the verdict line cannot
/// claim more than the step that produced it.
#[derive(Debug)]
enum Outcome {
    /// No JH7110 SD/MMC controller in the tree, or no microSD one.
    NotDescribed,
    /// No clock and reset server runs, so nothing was touched.
    NoClockServer,
    /// A clock did not read back enabled, or the reset did not release.
    ClocksDown,
    /// The controller refused its FIFO width: `HCON`'s raw width field.
    Controller(u32),
    /// The kernel had no pages for a buffer.
    NoMemory,
    /// Identification stopped: no card, or a card that did not finish.
    NoCard(InitializationError),
    /// A read failed: the block and the error.
    ReadFailed(u64, BlockTransferError),
    /// Read-only, and every polled read succeeded: the timed rate in KiB/s, and the IDMAC phase.
    ReadOk(u64, Dma),
    /// Read, then the scratch write test: the rate, the test's verdict, and the IDMAC phase.
    Written(u64, ScratchWriteVerdict, Dma),
    /// The kernel's own probe passed and the EL0 block server's did not.
    El0(El0),
}

/// How the IDMAC phase ended.
#[derive(Debug)]
enum Dma {
    /// No pages for the region or the buffers: nothing ran.
    NoMemory,
    /// The region was refused before anything was written.
    Refused(NewEngineErrorKind),
    /// A read failed, polled (the reference) or through the IDMAC.
    Failed(ReadOnlyProbeFailure),
    /// The timed read's rate in KiB/s, whether the first 64 KiB matched the polled read, and in a
    /// write build the scratch write test through the IDMAC.
    Read(u64, bool, Option<ScratchWriteVerdict>),
}

impl Dma {
    /// Whether the IDMAC did everything this build asked of it.
    fn passed(&self) -> bool {
        matches!(
            self,
            Dma::Read(
                _,
                true,
                None | Some(ScratchWriteVerdict::Verified(..) | ScratchWriteVerdict::Refused)
            )
        )
    }
}

impl core::fmt::Display for Dma {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Dma::Read(kibibytes_per_second, true, None) => {
                write!(f, "IDMAC READ-OK {kibibytes_per_second} KiB/s")
            }
            Dma::Read(kibibytes_per_second, true, Some(ScratchWriteVerdict::Verified(..))) => {
                write!(
                    f,
                    "IDMAC READ-OK {kibibytes_per_second} KiB/s, IDMAC WRITE-VERIFIED"
                )
            }
            Dma::Read(kibibytes_per_second, true, Some(ScratchWriteVerdict::Refused)) => {
                write!(f, "IDMAC READ-OK {kibibytes_per_second} KiB/s")
            }
            Dma::Read(kibibytes_per_second, false, _) => {
                write!(
                    f,
                    "IDMAC FAILED: {kibibytes_per_second} KiB/s but the bytes differ from the polled read"
                )
            }
            Dma::Read(_, true, Some(v)) => write!(f, "IDMAC FAILED: write test {v:?}"),
            Dma::NoMemory => write!(f, "IDMAC FAILED: no pages for its region or buffers"),
            Dma::Refused(e) => write!(f, "IDMAC FAILED: region refused, {e:?}"),
            Dma::Failed(e) => write!(f, "IDMAC FAILED: {e:?}"),
        }
    }
}

fn print_verdict(o: &Outcome) {
    match o {
        Outcome::ReadOk(kibibytes_per_second, dma) => println!(
            "storage-bench: verdict {} {kibibytes_per_second} KiB/s, {dma}, EL0 block server served",
            if dma.passed() {
                "READ-OK"
            } else {
                "FAILED: polled READ-OK"
            },
        ),
        Outcome::El0(e) => println!("storage-bench: verdict FAILED: EL0 block server {e:?}"),
        Outcome::Written(
            kibibytes_per_second,
            ScratchWriteVerdict::Verified(first, count, blank),
            dma,
        ) => println!(
            "storage-bench: verdict {} {kibibytes_per_second} KiB/s, WRITE-VERIFIED sectors {first}..{} (were {}), restored, {dma}, EL0 block server served",
            if dma.passed() {
                "READ-OK"
            } else {
                "FAILED: polled READ-OK"
            },
            first + count,
            if *blank { "zero" } else { "not zero" },
        ),
        Outcome::Written(kibibytes_per_second, ScratchWriteVerdict::Refused, dma) => println!(
            "storage-bench: verdict READ-OK {kibibytes_per_second} KiB/s, WRITE-REFUSED: no gap before the first partition, {dma}"
        ),
        Outcome::Written(_, v, _) => println!("storage-bench: verdict FAILED: write test {v:?}"),
        Outcome::NotDescribed => {
            println!("storage-bench: verdict SKIPPED: the tree describes no microSD controller");
        }
        Outcome::NoCard(e) => println!("storage-bench: verdict NO-CARD: {e:?}"),
        Outcome::Controller(width_field) => println!(
            "storage-bench: verdict FAILED: controller FIFO width field {width_field}, not 32-bit"
        ),
        Outcome::ReadFailed(lba, e) => {
            println!("storage-bench: verdict FAILED: read of block {lba}: {e:?}");
        }
        other => println!("storage-bench: verdict FAILED: {other:?}"),
    }
}

/// Print one line about slot `i`, prefixed the same way every time.
macro_rules! say {
    ($slot:expr, $($arg:tt)*) => {
        println!(
            "storage-bench: slot {} ({}): {}",
            $slot.index,
            $slot.board_role(),
            format_args!($($arg)*)
        )
    };
}

/// Bring the slot's card clock to the tree's rate through the clock and reset server, and return
/// the rate it really runs at. When the server refuses, the tree's rate is returned and printed as
/// unchecked.
fn card_clock(slot: &Slot) -> u32 {
    use crate::user::jh7110_clock_and_reset_service as clock;
    let base = slot.registers_physical_address;
    let before = clock::read_clock(base, 1);
    match clock::set_rate(base, u64::from(slot.card_interface_unit_hertz)) {
        Some(Ok(hertz)) => {
            say!(
                slot,
                "card clock: {:#010x} -> {:#010x}, {} Hz (the tree asks {} Hz)",
                before.unwrap_or(0),
                clock::read_clock(base, 1).unwrap_or(0),
                hertz,
                slot.card_interface_unit_hertz
            );
            u32::try_from(hertz).unwrap_or(slot.card_interface_unit_hertz)
        }
        refused => {
            say!(
                slot,
                "card clock: the clock and reset server answered {:?}, so its rate is the tree's {} Hz, unchecked",
                refused,
                slot.card_interface_unit_hertz
            );
            slot.card_interface_unit_hertz
        }
    }
}

/// Print what the device tree says of the slot, and that a `bus-width` no card bus has is not used.
fn print_slot(slot: &Slot) {
    say!(
        slot,
        "{:#x}+{:#x}, compatible {}, status {}, bus-width {}, fifo-depth {:?}, ciu {} Hz, interrupt {:?}",
        slot.registers_physical_address,
        slot.registers_size_bytes,
        core::str::from_utf8(slot.compatible).unwrap_or("?"),
        if slot.status_okay { "okay" } else { "disabled" },
        slot.bus_width,
        slot.queue_depth_words,
        slot.card_interface_unit_hertz,
        slot.interrupt,
    );
    if BusWidth::from_lines(slot.bus_width).is_none() {
        say!(
            slot,
            "bus-width {} is not 1, 4 or 8 lines: running the card at one line",
            slot.bus_width
        );
    }
}

fn probe(slot: &Slot, write: bool) -> Outcome {
    print_slot(slot);

    let Some(brought) =
        crate::user::jh7110_clock_and_reset_service::bring_up(slot.registers_physical_address)
    else {
        say!(
            slot,
            "no clock and reset server runs; not touching the controller"
        );
        return Outcome::NoClockServer;
    };
    let clock = |index| {
        crate::user::jh7110_clock_and_reset_service::read_clock(
            slot.registers_physical_address,
            index,
        )
        .unwrap_or(0)
    };
    let (bus, card) = (clock(0), clock(1));
    say!(
        slot,
        "clocks {:#010x} {:#010x} (dividers {} {}) through the clock and reset server: {:?}, clocks {}/{} running, resets {}/{} released, already up {}",
        bus,
        card,
        jh7110_clock_and_reset::ClockWord::from_bits(bus).divider(),
        jh7110_clock_and_reset::ClockWord::from_bits(card).divider(),
        brought.status,
        brought.summary.clocks_running,
        brought.summary.clocks_in_plan,
        brought.summary.resets_released,
        brought.summary.resets_in_plan,
        brought.summary.already_up,
    );
    if !brought.is_up() {
        return Outcome::ClocksDown;
    }

    let ciu_hertz = card_clock(slot);

    // SAFETY: step 10 of `mmu::initialize` mapped this slot's first page from the same
    // `memory::jh7110_storage` answer, and this boot thread is the only thing that drives it.
    let window = unsafe { Window::new(slot.registers_physical_address) };
    let (mut host, id) = match HostController::new(window, ciu_hertz, slot.queue_depth_words) {
        Ok(h) => h,
        Err(e) => {
            say!(slot, "controller refused: {e:?}");
            return Outcome::Controller(e.width_field());
        }
    };
    print_identity(
        slot,
        &id,
        bench::queue_depth_words(slot.queue_depth_words, id.queue_threshold()),
    );

    // What the card is goes out before any block is read, so a read that fails cannot hide it.
    let card = match bench::identify_card(&mut host, slot.bus_width) {
        Err(e) => {
            say!(slot, "identification stopped: {e:?}");
            return Outcome::NoCard(e);
        }
        Ok(card) => card,
    };
    print_card(slot, &mut host, &card);

    let Some(buf) = pages(READ_PAGES) else {
        return Outcome::NoMemory;
    };
    let r = match bench::run_read_only_probe(&mut host, card, buf, TIMED_BLOCKS) {
        Err(ReadOnlyProbeFailure::Read(lba, e)) => {
            say!(slot, "read of block {lba} failed: {e:?}");
            // The card byte count counts bytes card to FIFO and the host byte count FIFO to CPU:
            // the CPU ahead of the card is an underrun, the card ahead with a full FIFO is an
            // overrun.
            let r = host.registers_mut();
            let (status, tcb, tbb) = (
                r.read(bench::STATUS_REGISTER),
                r.read(bench::TRANSFERRED_CARD_BYTE_COUNT_REGISTER),
                r.read(bench::TRANSFERRED_HOST_BYTE_COUNT_REGISTER),
            );
            say!(
                slot,
                "at the failure: STATUS {status:#x} (FIFO holds {} words) TCBCNT {tcb} TBBCNT {tbb}",
                bench::queue_count(status)
            );
            return Outcome::ReadFailed(lba, e);
        }
        Ok(r) => r,
    };
    print_read(slot, &r);
    let outcome = write_and_idmac(slot, host, &id, &r, write);
    // The kernel is done with this controller: `through_idmac` took `host` and stopped the IDMAC,
    // and from here the EL0 server drives it.
    if slot.index == 1 {
        let el0 = through_el0(slot, &r, write);
        say!(slot, "EL0 block server: {el0:?}");
        if el0 != El0::Served
            && !matches!(
                outcome,
                Outcome::Written(_, ScratchWriteVerdict::Refused, _)
            )
        {
            return Outcome::El0(el0);
        }
    }
    outcome
}

/// **The probe's last kernel steps**: in a write build the scratch write test, polled, then the
/// IDMAC phase, which takes the host. The outcome carries both.
fn write_and_idmac(
    slot: &Slot,
    mut host: HostController<Window>,
    id: &Identity,
    r: &ReadOnlyProbeReport,
    write: bool,
) -> Outcome {
    let verdict = if write {
        let (Some(a), Some(b)) = (pages(1), pages(1)) else {
            return Outcome::NoMemory;
        };
        let v =
            bench::run_scratch_write_test(&mut host, &r.card, r.master_boot_record.as_ref(), a, b);
        say!(slot, "scratch write test: {v:?}");
        Some(v)
    } else {
        None
    };
    let dma = through_idmac(slot, host, id, r, write);
    say!(slot, "{dma}");
    let kibibytes_per_second = kibibytes_per_second(r.timed_blocks, r.timed_microseconds);
    match verdict {
        Some(v) => Outcome::Written(kibibytes_per_second, v, dma),
        None => Outcome::ReadOk(kibibytes_per_second, dma),
    }
}

/// How the EL0 phase ended.
#[derive(Debug, PartialEq, Eq)]
enum El0 {
    /// Every check passed: the server came up, served reads of the right bytes, refused what it
    /// must refuse, and (in a write build) wrote, read back and restored its one block.
    Served,
    /// The archive has no `designware_mobile_storage` program.
    NoProgram,
    /// The partition table gives no window to serve.
    NoWindow,
    /// The service refused to start.
    NotStarted,
    /// The server's readiness message said a step failed: its words.
    NotReady(u64, u64, u64),
    /// A request came back wrong: which check, and the server's answer.
    Wrong(&'static str, i64),
}

/// The same card through the EL0 block server, called the way the FS server calls one.
///
/// A read-only build serves the first partition and checks block 0, `EROFS` and `EINVAL`; a
/// `write` build serves the scratch range and round-trips one block. See nifeos/record:notes/bench-boots.md.
fn through_el0(slot: &Slot, r: &ReadOnlyProbeReport, write: bool) -> El0 {
    use moho_abi::block;

    use crate::user::designware_mobile_storage_service as service;

    say!(
        slot,
        "EL0 block server: starting it (PROVEN_ON_SILICON is {}; this boot is the proof the booted system waits for)",
        service::PROVEN_ON_SILICON
    );
    let Some(image) = crate::trust::require_program("designware_mobile_storage") else {
        return El0::NoProgram;
    };
    let Some(mbr) = r.master_boot_record else {
        return El0::NoWindow;
    };
    let Some(window) = el0_window(&mbr, write) else {
        return El0::NoWindow;
    };
    let w = match service::start(image, slot, window) {
        Ok(w) => w,
        Err(service::NotStarted::NotAdmitted(why)) => {
            let board = crate::unconfined_device::recorded_board_name();
            match why {
                Refusal::NoOwnerOptIn => say!(
                    slot,
                    "EL0 block server: the DMA gate refused it ({why:?}); the owner's word is nife.unconfined=designware_mobile_storage"
                ),
                Refusal::NoBenchProof => say!(
                    slot,
                    "EL0 block server: the DMA gate refused it ({why:?}); no bench proof names this board (identified: {board}), so the owner's word does not help"
                ),
            }
            return El0::NotStarted;
        }
        Err(_) => return El0::NotStarted,
    };
    let ready = crate::sched::ipc_receive(w.ready);
    if ready[0] != caretaker_start_conventions::READY {
        return El0::NotReady(ready[0], ready[1], ready[2]);
    }
    let call = |operation, block| {
        let request = block::request(operation, 1).expect("one block is in range");
        crate::sched::ipc_call(w.request, [request, block])[0] as i64
    };
    // SAFETY: the service allocated these pages for the server and its one client, which this boot
    // thread now is; the direct map covers them, and the server touches them only inside a call.
    let shared = unsafe {
        core::slice::from_raw_parts_mut(
            crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(w.transfer_phys)).get()
                as *mut u8,
            block::BLOCK_BYTES,
        )
    };
    if call(block::Operation::GET_SIZE_BYTES, 0) != (window.sectors * BLOCK_BYTES as u64) as i64 {
        return El0::Wrong("GET_SIZE_BYTES", call(block::Operation::GET_SIZE_BYTES, 0));
    }
    let past = window.sectors / 8;
    let got = call(block::Operation::READ, past);
    if got != moho_abi::service_error::Code::InvalidInput.word() {
        return El0::Wrong("READ past the window is EINVAL", got);
    }
    let got = call(block::Operation::READ, 0);
    if got != 1 {
        return El0::Wrong("READ block 0", got);
    }
    if !write {
        return read_only_checks(&call, shared, r);
    }
    write_cycle_checks(&call, shared, window)
}

/// The window the EL0 server serves: the scratch range in a write build, else the first used
/// partition, rounded down to whole blocks. `None` when the card has neither.
fn el0_window(
    mbr: &master_boot_record::MasterBootRecord,
    write: bool,
) -> Option<driver_process_contract::designware_mobile_storage::Window> {
    use driver_process_contract::designware_mobile_storage::Window;

    let window = if write {
        match mbr.scratch_logical_block_range(bench::MAXIMUM_SCRATCH_SECTORS) {
            Some((first, 8)) => Window {
                first: u64::from(first),
                sectors: 8,
                writable: true,
            },
            _ => return None,
        }
    } else {
        let p = mbr
            .entries
            .iter()
            .find(|e| e.is_used() && e.logical_block_count >= 8)?;
        Window {
            first: u64::from(p.first_logical_block_address),
            sectors: u64::from(p.logical_block_count) & !7,
            writable: false,
        }
    };
    Some(window)
}

/// A read-only build's checks: block 0 is the boot sector the kernel read, and a WRITE is refused.
fn read_only_checks(
    call: &impl Fn(moho_abi::block::Operation, u64) -> i64,
    shared: &[u8],
    r: &ReadOnlyProbeReport,
) -> El0 {
    use moho_abi::block;

    if shared[510..512] != [0x55, 0xaa] || shared[82..90] != r.file_system_type {
        return El0::Wrong("block 0 is the boot sector the kernel read", 0);
    }
    let got = call(block::Operation::WRITE, 0);
    if got != moho_abi::service_error::Code::ReadOnlyFilesystem.word() {
        return El0::Wrong("WRITE to a read-only window is EROFS", got);
    }
    El0::Served
}

/// A write build's checks: overwrite the window's one block, read it back, restore the original
/// and read that back, then flush.
fn write_cycle_checks(
    call: &impl Fn(moho_abi::block::Operation, u64) -> i64,
    shared: &mut [u8],
    window: driver_process_contract::designware_mobile_storage::Window,
) -> El0 {
    use moho_abi::block;

    let mut original = [0u8; block::BLOCK_BYTES];
    original.copy_from_slice(shared);
    for (i, b) in shared.iter_mut().enumerate() {
        *b = bench::scratch_pattern_byte(window.first + (i / BLOCK_BYTES) as u64, i % BLOCK_BYTES)
            ^ 0xff;
    }
    let got = call(block::Operation::WRITE, 0);
    if got != 1 {
        return El0::Wrong("WRITE block 0", got);
    }
    shared.fill(0);
    let got = call(block::Operation::READ, 0);
    let intact = shared.iter().enumerate().all(|(i, &b)| {
        b == bench::scratch_pattern_byte(window.first + (i / BLOCK_BYTES) as u64, i % BLOCK_BYTES)
            ^ 0xff
    });
    shared.copy_from_slice(&original);
    let restored = call(block::Operation::WRITE, 0);
    if got != 1 || !intact {
        return El0::Wrong("the written block read back", got);
    }
    if restored != 1 {
        return El0::Wrong("WRITE the original back", restored);
    }
    shared.fill(0);
    let got = call(block::Operation::READ, 0);
    if got != 1 || shared[..] != original[..] {
        return El0::Wrong("the original read back", got);
    }
    let flushed = call(block::Operation::FLUSH, 0);
    if flushed != 1 {
        return El0::Wrong("FLUSH counts", flushed);
    }
    El0::Served
}

fn print_identity(slot: &Slot, id: &Identity, depth: u32) {
    say!(
        slot,
        "VERID {:#010x} HCON {:#010x} USRID {:#x} (FIFO at {:#x}, {:?} bytes wide, {} words deep, 64-bit DMA {}), CDETECT {:#x}",
        id.version_id(),
        id.hardware_configuration(),
        id.user_id(),
        bench::queue_offset(id.version_id()),
        bench::queue_width_bytes(id.hardware_configuration()),
        depth,
        bench::uses_64_bit_direct_memory_access(id.hardware_configuration()),
        id.card_detect(),
    );
    say!(
        slot,
        "as the firmware left it: CTRL {:#x} PWREN {:#x} CLKDIV {:#x} CLKENA {:#x} CTYPE {:#x}",
        id.control(),
        id.power_enable(),
        id.clock_divider(),
        id.clock_enable(),
        id.card_type(),
    );
}

/// Print what identification found, and for an eMMC the `EXT_CSD` fields and raw bytes, before the
/// probe reads any block. The raw CID and CSD words go out in the driver's own word order beside
/// the decoded identification, so the fields the driver does not expose stay readable from the
/// transcript. `CDETECT` is read again here, raw, with the card identified, so a transcript shows
/// whether the line follows the card. The `EXT_CSD` fields and bytes are the register that
/// identification read, which the driver keeps on the card; the bench issues no second read, so the
/// line carries no `R1` status word.
fn print_card(slot: &Slot, host: &mut HostController<Window>, c: &Card) {
    let card_id = c.card_id();
    let name = card_id
        .name
        .map(|b| if b.is_ascii_graphic() { b } else { b'.' });
    say!(
        slot,
        "card {:?}, manufacturer {:#04x} \"{}\" serial {:#010x}, {} blocks ({} MiB), {}-addressed, {}-bit at {} Hz, OCR {:#010x}",
        c.kind(),
        card_id.manufacturer,
        core::str::from_utf8(&name).unwrap_or("?"),
        card_id.serial,
        c.blocks(),
        c.blocks() * BLOCK_BYTES as u64 / (1 << 20),
        if c.is_block_addressed() {
            "block"
        } else {
            "byte"
        },
        c.bus_width().lines(),
        c.clock_hertz(),
        c.operation_conditions(),
    );
    let (card_id_raw, card_specific_data_raw) = (c.card_id_raw(), c.card_specific_data_raw());
    say!(
        slot,
        "CID raw {:#010x} {:#010x} {:#010x} {:#010x}, CSD raw {:#010x} {:#010x} {:#010x} {:#010x}, RCA {:#06x}",
        card_id_raw[0],
        card_id_raw[1],
        card_id_raw[2],
        card_id_raw[3],
        card_specific_data_raw[0],
        card_specific_data_raw[1],
        card_specific_data_raw[2],
        card_specific_data_raw[3],
        c.relative_card_address(),
    );
    let card_detect = host.registers_mut().read(bench::CARD_DETECT_REGISTER);
    say!(
        slot,
        "card detect after identification: CDETECT {:#x} says {}",
        card_detect,
        if bench::is_card_present(card_detect) {
            "present"
        } else {
            "absent"
        },
    );
    if c.kind() != CardKind::MultimediaCard {
        return;
    }
    say!(
        slot,
        "an eMMC answered; this boot reads it and never writes it"
    );
    if let (Some(fields), Some(register)) = (
        c.extended_card_specific_data(),
        c.extended_card_specific_data_raw(),
    ) {
        say!(
            slot,
            "EXT_CSD: SEC_COUNT {} ({} MiB), EXT_CSD_REV {}, DEVICE_TYPE {:#04x}, BUS_WIDTH {} ({}), HS_TIMING {}, PARTITION_CONFIG {:#04x}, BOOT_SIZE_MULT {} ({} KiB per boot partition), RPMB_SIZE_MULT {}",
            fields.sector_count(),
            bench::extended_card_specific_data_capacity_mebibytes(fields.sector_count()),
            fields.revision(),
            fields.device_type(),
            fields.bus_width(),
            bench::extended_card_specific_data_bus_width_mode(fields.bus_width()),
            fields.high_speed_timing(),
            fields.partition_configuration(),
            fields.boot_size_multiplier(),
            u32::from(fields.boot_size_multiplier()) * 128,
            fields.replay_protected_size_multiplier(),
        );
        print_extended_card_specific_data_bytes(slot, register);
    } else {
        say!(slot, "EXT_CSD: the card carries no register");
    }
}

/// Print one `EXT_CSD` register as sixteen lines of thirty-two lowercase hex bytes, the register
/// that identification read and the driver keeps on the card. The decoded fields on the line above
/// come from the same bytes.
fn print_extended_card_specific_data_bytes(slot: &Slot, register: &[u8; BLOCK_BYTES]) {
    for (index, chunk) in register.chunks(32).enumerate() {
        crate::print!(
            "storage-bench: slot {} ({}): EXT_CSD bytes {}..{}: ",
            slot.index,
            slot.board_role(),
            index * 32,
            index * 32 + chunk.len(),
        );
        for (at, byte) in chunk.iter().enumerate() {
            if at > 0 {
                crate::print!(" ");
            }
            crate::print!("{byte:02x}");
        }
        println!();
    }
}

fn print_read(slot: &Slot, r: &ReadOnlyProbeReport) {
    match r.master_boot_record {
        None if r.signature_without_table => say!(
            slot,
            "sector 0 ends 55aa, but a used partition entry starts past the card's end ({} blocks): no partition table",
            r.card.blocks()
        ),
        None => say!(slot, "sector 0 carries no MBR signature"),
        Some(m) => {
            for (i, e) in m.entries.iter().enumerate().filter(|(_, e)| e.is_used()) {
                say!(
                    slot,
                    "partition {}: type {:#04x}, sectors {}..{}",
                    i + 1,
                    e.kind,
                    e.first_logical_block_address,
                    u64::from(e.first_logical_block_address) + u64::from(e.logical_block_count),
                );
            }
            say!(
                slot,
                "first partition's boot sector: signature {}, type field \"{}\"",
                if r.partition_boot_signature {
                    "55aa"
                } else {
                    "absent"
                },
                core::str::from_utf8(&r.file_system_type).unwrap_or("?"),
            );
            say!(
                slot,
                "scratch range a write test would use: {:?}",
                m.scratch_logical_block_range(bench::MAXIMUM_SCRATCH_SECTORS)
            );
        }
    }
    say!(
        slot,
        "timed read: {} blocks in {} us, {} KiB/s ({} blocks per command, polled FIFO)",
        r.timed_blocks,
        r.timed_microseconds,
        kibibytes_per_second(r.timed_blocks, r.timed_microseconds),
        READ_PAGES * 4096 / BLOCK_BYTES,
    );
}

fn kibibytes_per_second(blocks: u64, microseconds: u64) -> u64 {
    (blocks * BLOCK_BYTES as u64 * 1_000_000)
        .checked_div(microseconds)
        .unwrap_or(0)
        / 1024
}

/// The same card through the IDMAC: the polled host reads the partition's first 64 KiB as the
/// reference, then `bench::internal_direct_memory_access_read` reads those blocks and the same 8
/// MiB, and a write build runs the scratch write test. One descriptor page and `READ_PAGES` data
/// pages, as the polled read.
fn through_idmac(
    slot: &Slot,
    mut host: HostController<Window>,
    id: &Identity,
    r: &ReadOnlyProbeReport,
    write: bool,
) -> Dma {
    let first = r.timed_from;
    let (Some(reference), Some(buf)) = (pages(READ_PAGES), pages(READ_PAGES)) else {
        return Dma::NoMemory;
    };
    if let Err(e) = sd::read_blocks(
        &mut host,
        &r.card,
        first,
        reference.as_chunks_mut::<BLOCK_BYTES>().0,
    ) {
        return Dma::Failed(ReadOnlyProbeFailure::Read(first, e));
    }
    let Some(region) = Region::allocate(1 + READ_PAGES) else {
        return Dma::NoMemory;
    };
    say!(
        slot,
        "IDMAC region at {:#x}, {} bytes",
        region.direct_memory_access_bus_address().get(),
        region.size_bytes(),
    );
    let idmac = match InternalDirectMemoryAccess::new(region, id) {
        Ok(i) => i,
        Err(e) => return Dma::Refused(e.kind()),
    };
    let mut host = host.with_internal_direct_memory_access(idmac);
    let report = match bench::internal_direct_memory_access_read(
        &mut host,
        r,
        reference,
        buf,
        TIMED_BLOCKS,
    ) {
        Ok(report) => report,
        Err(e) => {
            let w = host.registers_mut();
            say!(
                slot,
                "IDMAC read failed: {e:?}; IDSTS {:#x} DSCADDR {:#x} BUFADDR {:#x} STATUS {:#x} TCBCNT {}",
                w.read(bench::INTERNAL_DIRECT_MEMORY_ACCESS_STATUS_REGISTER),
                w.read(bench::CURRENT_DESCRIPTOR_PHYSICAL_ADDRESS_REGISTER),
                w.read(bench::CURRENT_BUFFER_PHYSICAL_ADDRESS_REGISTER),
                w.read(bench::STATUS_REGISTER),
                w.read(bench::TRANSFERRED_CARD_BYTE_COUNT_REGISTER),
            );
            return Dma::Failed(e);
        }
    };
    let kibibytes_per_second = kibibytes_per_second(report.timed_blocks, report.timed_microseconds);
    say!(
        slot,
        "timed read: {} blocks in {} us, {kibibytes_per_second} KiB/s ({} blocks per command, IDMAC); the first {} KiB {} the polled read",
        report.timed_blocks,
        report.timed_microseconds,
        READ_PAGES * 4096 / BLOCK_BYTES,
        READ_PAGES * 4,
        if report.matches {
            "match"
        } else {
            "DIFFER FROM"
        },
    );
    let verdict = if write {
        let (Some(a), Some(b)) = (pages(1), pages(1)) else {
            return Dma::NoMemory;
        };
        let v =
            bench::run_scratch_write_test(&mut host, &r.card, r.master_boot_record.as_ref(), a, b);
        say!(slot, "scratch write test through the IDMAC: {v:?}");
        Some(v)
    } else {
        None
    };
    Dma::Read(kibibytes_per_second, report.matches, verdict)
}

/// Whether the probe got as far as a card that answered identification.
const fn reached_card(o: &Outcome) -> bool {
    matches!(
        o,
        Outcome::ReadFailed(..) | Outcome::ReadOk(..) | Outcome::Written(..) | Outcome::El0(..)
    )
}

/// Print one line of the recovery step about slot `i`, prefixed the same way every time.
macro_rules! say_recovery {
    ($slot:expr, $($arg:tt)*) => {
        println!(
            "storage-bench: recovery slot {} ({}): {}",
            $slot.index,
            $slot.board_role(),
            format_args!($($arg)*)
        )
    };
}

/// A fresh polled controller over the slot, with its card clock set again and a
/// [`review::TransferWatch`] between it and the window, for one of the review's steps; `None`, said
/// with `say`, when the controller refuses.
fn watched_host(
    slot: &Slot,
    say: impl FnOnce(core::fmt::Arguments<'_>),
) -> Option<HostController<review::TransferWatch<Window>>> {
    let ciu_hertz = card_clock(slot);
    // SAFETY: as `probe`'s window: the same mapped page, and this boot thread alone drives it now.
    let window = unsafe { Window::new(slot.registers_physical_address) };
    // The queue offset is set once the controller's `VERID` is known; nothing writes the queue
    // before then.
    match HostController::new(
        review::TransferWatch::new(window, 0x200),
        ciu_hertz,
        slot.queue_depth_words,
    ) {
        Ok((mut host, id)) => {
            host.registers_mut()
                .set_queue_offset(bench::queue_offset(id.version_id()));
            Some(host)
        }
        Err(e) => {
            say(format_args!("the controller refused: {e:?}"));
            None
        }
    }
}

/// **The recovery step (P1-1)** on `slot`, read-only, where the probe reached a card: a multi-block
/// read forced to fail in its data phase, then the card's state and a read of the same blocks.
/// `review::run_recovery_step` says how the failure is forced.
fn recovery(slot: &Slot, probed: &Outcome) {
    if let Outcome::NoCard(e) = probed {
        say_recovery!(slot, "verdict NO-CARD, skipped ({e:?})");
        return;
    }
    if !reached_card(probed) {
        say_recovery!(
            slot,
            "verdict NOT-INJECTED: the probe reached no card, so the step did not run"
        );
        return;
    }
    let Some(mut host) = watched_host(slot, |a| say_recovery!(slot, "verdict NOT-INJECTED: {a}"))
    else {
        return;
    };
    let (Some(reference), Some(again)) = (pages(1), pages(1)) else {
        say_recovery!(slot, "verdict NOT-INJECTED: no pages for the buffers");
        return;
    };
    let r = match review::run_recovery_step(&mut host, slot.bus_width, 0, reference, again) {
        Ok(r) => r,
        Err(e) => {
            say_recovery!(
                slot,
                "verdict NOT-INJECTED: stopped before the injection, {e:?}"
            );
            return;
        }
    };
    say_recovery!(
        slot,
        "injected a data read timeout of 1 card clock into CMD18 of {} blocks from block 0: {:?}; automatic CMD12 answered {}, CMD12 sent by the driver {}",
        r.blocks,
        r.injected,
        if r.automatic_stop_done { "yes" } else { "no" },
        r.stops_sent,
    );
    match r.status {
        Ok(s) => say_recovery!(
            slot,
            "after: CMD13 status {s:#010x}, state {} ({})",
            review::card_state_from_status(s),
            review::card_state_name(review::card_state_from_status(s)),
        ),
        Err(e) => say_recovery!(slot, "after: CMD13 failed, {e:?}"),
    }
    match r.read_again {
        Ok(true) => say_recovery!(
            slot,
            "read again: blocks 0..{} match the read before the injection",
            r.blocks
        ),
        Ok(false) => say_recovery!(
            slot,
            "read again: blocks 0..{} DIFFER FROM the read before the injection",
            r.blocks
        ),
        Err(e) => say_recovery!(slot, "read again: failed, {e:?}"),
    }
    say_recovery!(
        slot,
        "verdict {}",
        match r.verdict {
            review::RecoveryVerdict::Recovered => "RECOVERED",
            review::RecoveryVerdict::NotRecovered => "NOT-RECOVERED",
            review::RecoveryVerdict::NotInjected => "NOT-INJECTED",
        }
    );
}

/// The automatic `CMD12` figures of a busy line: whether one was sent, then min, median and max.
struct AutomaticStop(bool, u64, u64, u64);

impl core::fmt::Display for AutomaticStop {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self(true, a, m, z) => write!(f, "{a}/{m}/{z} us"),
            Self(false, ..) => f.write_str("none sent"),
        }
    }
}

/// **The busy step (P1-2)** on the microSD slot, in a write build only, where the probe reached
/// a card: timed writes inside the scratch range, then the range put back and read back.
fn busy(slot: &Slot, probed: &Outcome) {
    use designware_mobile_storage::host_controller::Deadlines;

    let deadline = Deadlines::default().busy_microseconds;
    if !reached_card(probed) {
        println!(
            "storage-bench: busy verdict NOT-MEASURED: the probe reached no card, so the step did not run"
        );
        return;
    }
    let Some(mut host) = watched_host(slot, |a| {
        println!("storage-bench: busy verdict NOT-MEASURED: {a}");
    }) else {
        return;
    };
    let (Some(original), Some(scratch)) = (pages(1), pages(1)) else {
        println!("storage-bench: busy verdict NOT-MEASURED: no pages for the buffers");
        return;
    };
    let b = review::run_busy_step(&mut host, slot.bus_width, original, scratch, deadline);
    let (first, count) = b.range;
    // No range means nothing was written; the stopped-short line says why.
    if count != 0 {
        println!(
            "storage-bench: busy sectors {first}..{}, {} writes of each kind, polled FIFO; microseconds to the first STATUS read with DAT0 released",
            first + count,
            review::BUSY_SAMPLES,
        );
    }
    let triple =
        |s: Option<review::Summary>| s.map_or((0, 0, 0), |s| (s.minimum, s.median, s.maximum));
    for (command, series) in [("CMD24", &b.single), ("CMD25", &b.multiple)] {
        // A kind with no write measured has no figures to print; the stopped-short line says why.
        if series.taken == 0 {
            continue;
        }
        let (a, m, z) = triple(series.summarize(|s| Some(s.after_last_word)));
        let (ta, tm, tz) = triple(series.summarize(|s| Some(s.after_transfer_over)));
        let (sa, sm, sz) = triple(series.summarize(|s| s.after_automatic_stop));
        println!(
            "storage-bench: busy {command} {} sector{} x{}: min/median/max after the last word {a}/{m}/{z} us, after DTO {ta}/{tm}/{tz} us, after the automatic CMD12 {}; busy deadline {deadline} us",
            series.sectors,
            if series.sectors == 1 { "" } else { "s" },
            series.taken,
            AutomaticStop(series.sectors > 1, sa, sm, sz),
        );
    }
    if let Some(f) = b.failure {
        println!("storage-bench: busy stopped short: {f:?}");
    }
    match b.restore {
        Ok(()) => println!(
            "storage-bench: busy restore: sectors {first}..{} written back and read back intact",
            first + count
        ),
        Err(ScratchWriteVerdict::Refused) => {
            println!("storage-bench: busy restore: nothing was written, so nothing to restore");
        }
        Err(v) => println!("storage-bench: busy restore FAILED: {v:?}"),
    }
    match b.verdict {
        review::BusyVerdict::WithinDefault { largest, deadline } => {
            let h = review::hundredths_of_percent(largest, deadline);
            println!(
                "storage-bench: busy verdict WITHIN-DEFAULT: the largest, {largest} us, is {}.{:02}% of the {deadline} us busy deadline",
                h / 100,
                h % 100
            );
        }
        review::BusyVerdict::ExceedsDefault { largest, deadline } => println!(
            "storage-bench: busy verdict EXCEEDS-DEFAULT: the largest, {largest} us, is past the {deadline} us busy deadline"
        ),
        review::BusyVerdict::NotMeasured => println!("storage-bench: busy verdict NOT-MEASURED"),
        review::BusyVerdict::RestoreFailed => {
            println!("storage-bench: busy verdict FAILED: the scratch range was not restored");
        }
    }
}

/// `count` zeroed, contiguous pages as a byte slice, leaked: this boot halts.
fn pages(count: usize) -> Option<&'static mut [u8]> {
    let frame = crate::memory::alloc_contiguous_zeroed(count)?;
    let va = crate::arch::mmu::phys_to_virt(frame.physical_address()).get() as *mut u8;
    // SAFETY: the allocator handed out `count` contiguous pages that nothing else owns, and the
    // direct map covers all of RAM; nothing frees them, because the boot ends in a halt.
    Some(unsafe { core::slice::from_raw_parts_mut(va, count * 4096) })
}

/// The multi-block read diagnosis: the same `CMD18` at each card clock and length
/// (`bench::read_matrix`), with the tree's FIFO depth and again trusting `STATUS` up to 128 words.
/// Each row says how full the FIFO got, to tell whether a full FIFO is what ends in a data CRC
/// error. Read-only, after the probe, whose clock bring-up it relies on.
#[cfg(feature = "storage_read_matrix")]
fn read_matrix(slot: &Slot) {
    use bench::QueueWatch;
    let Some(buf) = pages(READ_PAGES) else {
        println!("storage-matrix: no pages for a buffer");
        return;
    };
    let ciu_hertz = card_clock(slot);
    let first = 2048;
    for depth in [slot.queue_depth_words, Some(128)] {
        // SAFETY: as `probe`'s window: the same mapped page, and this boot thread alone drives it.
        let window = unsafe { Window::new(slot.registers_physical_address) };
        let Ok((mut host, id)) = HostController::new(QueueWatch::new(window), ciu_hertz, depth)
        else {
            println!("storage-matrix: controller refused");
            return;
        };
        let used = bench::queue_depth_words(depth, id.queue_threshold());
        let done = bench::read_matrix(&mut host, slot.bus_width, first, buf, |r| {
            println!(
                "storage-matrix: depth {used} card {} Hz (asked {}) blocks {}: {:?} in {} us, \
                 FIFO peak {} words, full on {} STATUS reads; after: STATUS {:#x} RINTSTS {:#x} \
                 TCBCNT {} TBBCNT {}",
                r.card_hertz,
                r.asked_hertz,
                r.blocks,
                r.result,
                r.microseconds,
                r.maximum_fill,
                r.full_reads,
                r.after[0],
                r.after[1],
                r.after[2],
                r.after[3],
            );
        });
        if let Err(e) = done {
            println!("storage-matrix: depth {used}: identification stopped: {e:?}");
        }
    }
}

/// The watchdog over an unattended bench. Each step ends in a pet, so a step that hangs resets the
/// board `HANG_SECONDS` later. The read matrix runs longer than that, so it disarms first.
#[cfg(feature = "storage_bench_self_reset")]
mod self_reset {
    use memory_address_kinds::PhysicalMemoryAddress;

    use crate::drivers::jh7110_watchdog::Jh7110Watchdog;
    use crate::println;

    const HANG_SECONDS: u64 = 300;

    pub(super) fn arm() -> Option<Jh7110Watchdog> {
        let armed = try_arm();
        if armed.is_none() {
            println!("storage-bench: watchdog NOT ARMED; a hang waits for a person.");
        } else {
            println!("storage-bench: watchdog armed, {HANG_SECONDS} s per step.");
        }
        armed
    }

    fn try_arm() -> Option<Jh7110Watchdog> {
        let (found, sys) = crate::memory::jh7110_watchdog()?;
        // SAFETY: `memory::initialize` recorded this window from a tree naming the watchdog, and
        // `mmu` mapped it device-typed; the plan's identifiers were bounded when it was built.
        let report = unsafe {
            crate::drivers::jh7110_clock_and_reset::bring_up(
                &sys,
                &jh7110_clock_and_reset::SYSTEM,
                found.clocks_and_resets().plan(),
            )
        };
        if report.rejected != 0 || !report.has_clocks_running() || !report.all_resets_are_released()
        {
            return None;
        }
        let load =
            jh7110_watchdog::load_for(HANG_SECONDS, jh7110_watchdog::CORE_CLOCK_HERTZ).ok()?;
        let base = crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(
            found.base_physical_address(),
        ))
        .get() as usize;
        // SAFETY: as above, and `bring_up` has just started its clocks and released its resets.
        let mut dog = unsafe { Jh7110Watchdog::new(base) };
        dog.arm(load);
        let before = dog.ticks_left();
        let start = crate::arch::timer::now();
        while crate::arch::timer::now() - start < crate::arch::timer::frequency() / 10 {}
        let after = dog.ticks_left();
        (after < before).then_some(dog)
    }

    pub(super) fn pet(dog: Option<&Jh7110Watchdog>) {
        if let Some(dog) = dog {
            dog.pet();
        }
    }
}
