//! The checks, in the order the runbook numbers them, and the records each one prints.
//!
//! One boot runs them all, from the block's state as the payload finds it, through a deliberate
//! cycle of its reset line, to a capture of 40,960 generations. Each poll is bounded by one second of the `time` CSR, so a block that never
//! answers ends a check with `timeouts` counted rather than a hang. nifeos/record:notes/jh7110-entropy-board-check.md
//! lists every record and the pass criterion `results.py` applies to it.
//!
//! Name: provisional.

use device_tree_blob::{DeviceTreeBlob, ErrorKind, Node, Region};
use jh7110_entropy::registers::{
    AUTOMATIC_RESEED_AGE_REGISTER, AUTOMATIC_RESEED_REQUESTS_REGISTER,
    BUILD_CONFIGURATION_REGISTER, FEATURES_REGISTER, INTERRUPT_ENABLE_REGISTER,
    INTERRUPT_STATUS_REGISTER, MODE_REGISTER, STATUS_MODE_REGISTER, STATUS_REGISTER,
};
use jh7110_entropy::{
    COMPATIBLES, CONTROL_COMMAND_GENERATE, CONTROL_COMMAND_RESEED, GenerationOutcome,
    INTERRUPT_STATUS_AGE_ALARM, INTERRUPT_STATUS_DOCUMENTED_BITS_MASK,
    INTERRUPT_STATUS_LINEAR_FEEDBACK_SHIFT_REGISTER_LOCKUP, INTERRUPT_STATUS_RANDOM_NUMBER_READY,
    INTERRUPT_STATUS_REQUEST_ALARM, INTERRUPT_STATUS_SEED_DONE, InterruptStatus,
    MODE_256_BIT_OUTPUT, STATUS_256_BIT_OUTPUT, STATUS_GENERATING, STATUS_LAST_RESEED_MASK,
    STATUS_LAST_RESEED_SHIFT, STATUS_MISSION_MODE, STATUS_NONCE_MODE, STATUS_RESEEDING,
    STATUS_SEEDED, STATUS_SERVICE_REQUEST, Status, generation_outcome, is_status_okay,
};

use crate::console::{Hex, configure, record};
use crate::device::{ResetLine, Trng};
use crate::machine::ticks;

/// The record format's version, printed on `begin`; `results.py` refuses another.
const FORMAT: u32 = 2;
/// The crate commit the payload was built against, which `build.sh` passes in.
const CRATE_COMMIT: &str = match option_env!("BOARD_CHECK_CRATE_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};
/// Trials of each overlap scenario (check 4).
const OVERLAP_TRIALS: u32 = 1000;
/// Samples of each timing (check 6).
const GENERATE_SAMPLES: usize = 1000;
const RESEED_SAMPLES: usize = 100;
/// Generations in the long run (check 8): `BOARD_CHECK_LONG_RUN_GENERATIONS` at build time, which
/// `build.sh` passes in, or 1,048,576. A bench session that wants a longer look for `LFSR_LOCKUP`
/// raises it; the `begin` record carries the value and `results.py` judges check 8 against it.
/// Budget: on a VisionFive 2 a generation takes 6.0 microseconds from `GENERATE` to `RAND_RDY` (row
/// 6a's median, 24 ticks of the 4 MHz timebase, 2026-11-10 UTC), so 16 times the default,
/// 16,777,216 generations, takes at least 101 seconds. The driver path also reads `STAT` on each
/// poll and the eight words after, at about half a microsecond a read (check 1's reseed: 86 polls in
/// 185 ticks), which puts it nearer 12 microseconds a generation and 200 seconds for that run. The
/// `long_run` record's `ticks` measures it.
const LONG_RUN_GENERATIONS: u32 = match option_env!("BOARD_CHECK_LONG_RUN_GENERATIONS") {
    Some(text) => generations(text),
    None => 1 << 20,
};
/// Capture lines (check 9): 40,960 generations of 32 bytes is 1.25 MiB, a quarter more than the
/// mebibyte the checker requires, so a few lines the serial link damages do not sink the check.
const CAPTURE_LINES: u32 = 40_960;
/// How long the age alarm is given to latch (check 7), in seconds.
const AGE_ALARM_SECONDS: u64 = 2;

/// How long the reset cycle holds the line asserted, in microseconds of the `time` CSR.
pub(crate) const RESET_HOLD_MICROSECONDS: u64 = 10;

/// `text` as a positive decimal count of generations; a build error otherwise.
const fn generations(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut value: u32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let digit = bytes[i];
        assert!(
            digit.is_ascii_digit(),
            "BOARD_CHECK_LONG_RUN_GENERATIONS is not a decimal number"
        );
        value = match value.checked_mul(10) {
            Some(v) => match v.checked_add((digit - b'0') as u32) {
                Some(v) => v,
                None => panic!("BOARD_CHECK_LONG_RUN_GENERATIONS does not fit in 32 bits"),
            },
            None => panic!("BOARD_CHECK_LONG_RUN_GENERATIONS does not fit in 32 bits"),
        };
        i += 1;
    }
    assert!(
        value > 0,
        "BOARD_CHECK_LONG_RUN_GENERATIONS is not positive"
    );
    value
}

/// Every `STAT` bit or field the crate names; anything outside it is unnamed.
const STATUS_NAMED: u32 = STATUS_NONCE_MODE
    | STATUS_256_BIT_OUTPUT
    | STATUS_MISSION_MODE
    | STATUS_SEEDED
    | STATUS_LAST_RESEED_MASK
    | STATUS_SERVICE_REQUEST
    | STATUS_GENERATING
    | STATUS_RESEEDING;

/// How one driver-path generation ended.
enum Generated {
    Ready([u8; 32]),
    Refused(GenerationOutcome),
    Timeout,
}

/// The block, the clock, and what every `STAT` read so far has shown.
pub(crate) struct Run {
    pub(crate) trng: Trng,
    pub(crate) hertz: u64,
    status_seen: u32,
    last_reseed_values_seen: u32,
}

impl Run {
    /// Reads `STAT`, folding it into what the run has seen.
    pub(crate) fn status(&mut self) -> u32 {
        let status = self.trng.read(STATUS_REGISTER);
        self.note(status);
        status
    }

    fn note(&mut self, status: u32) {
        self.status_seen |= status;
        self.last_reseed_values_seen |= 1 << last_reseed(status);
    }

    /// A deadline one second from now, in ticks.
    fn deadline(&self) -> u64 {
        ticks() + self.hertz
    }

    /// Waits until `STAT` shows no generation and no reseed in flight, or a second passes.
    pub(crate) fn wait_idle(&mut self) -> bool {
        let deadline = self.deadline();
        while self.status() & (STATUS_GENERATING | STATUS_RESEEDING) != 0 {
            if ticks() > deadline {
                return false;
            }
        }
        true
    }

    /// Acknowledges `SEED_DONE`, asks for a reseed and polls `ISTAT` for `SEED_DONE`: whether it
    /// came, the ticks it took, and how many polls.
    fn reseed(&mut self) -> (bool, u64, u32) {
        self.trng.acknowledge(INTERRUPT_STATUS_SEED_DONE);
        let start = ticks();
        self.trng.command(CONTROL_COMMAND_RESEED);
        let mut polls = 0;
        loop {
            polls += 1;
            if self.trng.read(INTERRUPT_STATUS_REGISTER) & INTERRUPT_STATUS_SEED_DONE != 0 {
                let elapsed = ticks() - start;
                self.trng.acknowledge(INTERRUPT_STATUS_SEED_DONE);
                self.wait_idle();
                return (true, elapsed, polls);
            }
            if ticks() - start > self.hertz {
                return (false, ticks() - start, polls);
            }
        }
    }

    /// One generation the way a driver built on the crate does it: acknowledge `RAND_RDY`, write
    /// `GENERATE`, and hand each `(STAT, ISTAT)` poll to `generation_outcome` until it answers
    /// anything but `NotReady`, then acknowledge `RAND_RDY` after a `Ready`. The words are read
    /// only on a poll whose `ISTAT` shows `RAND_RDY`, since no other poll can decode to `Ready`.
    fn generate(&mut self) -> Generated {
        self.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
        self.trng.command(CONTROL_COMMAND_GENERATE);
        let deadline = self.deadline();
        loop {
            let status = self.status();
            let interrupt_status = self.trng.read(INTERRUPT_STATUS_REGISTER);
            let words = if interrupt_status & INTERRUPT_STATUS_RANDOM_NUMBER_READY != 0 {
                self.trng.random_numbers()
            } else {
                [0; 8]
            };
            match generation_outcome(
                Status::from_bits(status),
                InterruptStatus::from_bits(interrupt_status),
                words,
            ) {
                GenerationOutcome::Ready(bytes) => {
                    self.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
                    return Generated::Ready(bytes);
                }
                GenerationOutcome::NotReady if ticks() <= deadline => {}
                GenerationOutcome::NotReady => return Generated::Timeout,
                other => return Generated::Refused(other),
            }
        }
    }

    /// Writes `GENERATE` and polls `ISTAT` alone for `RAND_RDY`, the tightest loop that can time
    /// a generation: the ticks and the polls, or `None` on a timeout. Leaves `RAND_RDY` latched.
    fn timed_generate(&mut self) -> Option<(u64, u32)> {
        let start = ticks();
        self.trng.command(CONTROL_COMMAND_GENERATE);
        let mut polls = 0;
        loop {
            polls += 1;
            if self.trng.read(INTERRUPT_STATUS_REGISTER) & INTERRUPT_STATUS_RANDOM_NUMBER_READY != 0
            {
                return Some((ticks() - start, polls));
            }
            if ticks() - start > self.hertz {
                return None;
            }
        }
    }
}

/// `STAT.LAST_RESEED`'s value.
fn last_reseed(status: u32) -> u32 {
    (status & STATUS_LAST_RESEED_MASK) >> STATUS_LAST_RESEED_SHIFT
}

fn bit(value: u32, mask: u32) -> u32 {
    u32::from(value & mask != 0)
}

fn outcome_name(outcome: &GenerationOutcome) -> &'static str {
    match outcome {
        GenerationOutcome::Ready(_) => "ready",
        GenerationOutcome::Lockup => "lockup",
        GenerationOutcome::NotReady => "not_ready",
        GenerationOutcome::Unseeded => "unseeded",
        GenerationOutcome::WrongOutputWidth => "wrong_output_width",
        _ => "unknown",
    }
}

fn generated_name(generated: &Generated) -> &'static str {
    match generated {
        Generated::Ready(_) => "ready",
        Generated::Refused(outcome) => outcome_name(outcome),
        Generated::Timeout => "timeout",
    }
}

/// Prints the minimum, median, 99th percentile and maximum of `samples` under `kind`.
fn distribution(kind: &str, samples: &mut [u32], timeouts: u32, polls_median: u32) {
    samples.sort_unstable();
    let n = samples.len();
    if n == 0 {
        record(format_args!(
            "timing kind={kind} samples=0 timeouts={timeouts}"
        ));
        return;
    }
    record(format_args!(
        "timing kind={kind} samples={n} timeouts={timeouts} minimum={} median={} p99={} maximum={} polls_median={polls_median}",
        samples[0],
        samples[n / 2],
        samples[(n * 99) / 100],
        samples[n - 1],
    ));
}

/// Where the processor finds `node`'s one register block: its `reg` translated through every
/// `ranges` above it. `Ok(None)` for a node with no `reg` or with more than one entry.
fn register_window(node: &Node<'_>) -> Result<Option<Region>, device_tree_blob::Error> {
    let mut regions = node.register_regions();
    let Some(first) = regions.next() else {
        return Ok(None);
    };
    let region = first?;
    if regions.next().is_some() {
        return Ok(None);
    }
    node.translate_to_root(region).map(Some)
}

/// Whether a lookup was refused because the node sits behind a bus the tree does not translate.
fn untranslatable<T>(found: &Result<T, device_tree_blob::Error>) -> bool {
    matches!(found, Err(error) if error.kind() == ErrorKind::Untranslatable)
}

/// Point the console at the tree's `serial@10000000` node when it has one register block. `false`
/// when the node sits behind a bus the tree does not translate; the refusal is already recorded.
fn console_from_tree(tree: &DeviceTreeBlob<'_>) -> bool {
    let uart = tree
        .nodes()
        .find(|node| node.name() == b"serial@10000000")
        .map_or(Ok(None), |node| register_window(&node));
    if untranslatable(&uart) {
        // Still on the console the payload was built with, the only place this can be said.
        record(format_args!("refused reason=uart_untranslatable"));
        record(format_args!("end complete=0"));
        return false;
    }
    if let Ok(Some(window)) = uart {
        let shift = match tree.node_property(b"serial@10000000", b"reg-shift") {
            Ok(Some(&[a, b, c, d])) => u32::from_be_bytes([a, b, c, d]),
            _ => 0,
        };
        configure(window.start(), shift);
    }
    true
}

/// The tree's `/cpus` `timebase-frequency`, one cell or two; `None` when it gives neither.
fn timebase_hertz(tree: &DeviceTreeBlob<'_>) -> Option<u64> {
    match tree.node_property(b"cpus", b"timebase-frequency") {
        Ok(Some(&[a, b, c, d])) => Some(u64::from(u32::from_be_bytes([a, b, c, d]))),
        Ok(Some(&[a, b, c, d, e, f, g, h])) => Some(u64::from_be_bytes([a, b, c, d, e, f, g, h])),
        _ => None,
    }
}

/// The run stopped at a refusal it has already recorded.
struct Refused;

/// The TRNG node the tree describes.
struct FoundTrng {
    /// Its register window, in processor addresses.
    window: Region,
    /// The entry of [`COMPATIBLES`] it matched.
    compatible: &'static [u8],
    /// Whether its `status` is okay.
    status_okay: bool,
}

/// The first node of [`COMPATIBLES`] with one register block. `Err` when that node sits behind a
/// bus the tree does not translate; the refusal is already recorded.
fn trng_from_tree(tree: &DeviceTreeBlob<'_>) -> Result<Option<FoundTrng>, Refused> {
    for compatible in COMPATIBLES {
        let Some(node) = tree.find_compatible(compatible) else {
            continue;
        };
        let window = register_window(&node);
        if untranslatable(&window) {
            record(format_args!("refused reason=trng_untranslatable"));
            record(format_args!("end complete=0"));
            return Err(Refused);
        }
        if let Ok(Some(window)) = window {
            return Ok(Some(FoundTrng {
                window,
                compatible,
                status_okay: is_status_okay(node.property(b"status")),
            }));
        }
    }
    Ok(None)
}

/// Runs every check on the block the device tree at `device_tree` describes, from hart `hart`.
///
/// # BUGS
///
/// - The console falls back silently. When the tree has no `serial@10000000` node, or that node
///   holds no `reg` or more than one entry, the payload keeps writing to the address it was built
///   with, 0x1000_0000, and the record says nothing about it. A tree that moved the UART elsewhere
///   gives a run with no output rather than a refusal. Only a node the tree cannot translate is
///   refused (`refused reason=uart_untranslatable`). The lookup is by node name, not by
///   `compatible` or `/chosen`'s `stdout-path`.
pub(crate) fn run(hart: u64, device_tree: u64) {
    // SAFETY: `booti` hands the payload the device tree's physical address in `a1`, and the hart
    // runs with paging off, so the pointer is the blob. `from_pointer` checks its magic before trusting
    // its length.
    let tree = unsafe { DeviceTreeBlob::from_pointer(device_tree as *const u8) }.ok();
    let (mut hertz, mut hertz_from_tree) = (4_000_000, 0);
    if let Some(tree) = &tree {
        if !console_from_tree(tree) {
            return;
        }
        if let Some(from_tree) = timebase_hertz(tree) {
            (hertz, hertz_from_tree) = (from_tree, 1);
        }
    }
    let model = u32::from(cfg!(feature = "model"));
    record(format_args!(
        "begin format={FORMAT} model={model} crate_commit={CRATE_COMMIT} hart={hart} device_tree={device_tree:#x} tree_parsed={} timebase_hertz={hertz} timebase_from_tree={hertz_from_tree} long_run_generations={LONG_RUN_GENERATIONS}",
        u32::from(tree.is_some()),
    ));

    let found = match &tree {
        Some(tree) => match trng_from_tree(tree) {
            Ok(found) => found,
            Err(Refused) => return,
        },
        None => None,
    };
    let base = match found {
        Some(FoundTrng {
            window: region,
            compatible,
            status_okay: okay,
        }) => {
            record(format_args!(
                "window trng={:#x} size={:#x} from_tree=1 compatible={} status_okay={}",
                region.start(),
                region.size_bytes(),
                core::str::from_utf8(compatible).unwrap_or("?"),
                u32::from(okay),
            ));
            region.start()
        }
        None if model == 1 => {
            record(format_args!(
                "window trng=0x0 size=0x0 from_tree=0 compatible=model status_okay=1"
            ));
            0
        }
        None => {
            record(format_args!("refused reason=no_trng_node"));
            record(format_args!("end complete=0"));
            return;
        }
    };

    if model == 0 {
        if !clock_plan(hertz) {
            record(format_args!("end complete=0"));
            return;
        }
    } else {
        record(format_args!("clock_plan skipped=model"));
    }

    let mut run = Run {
        trng: Trng::new(base),
        hertz,
        status_seen: 0,
        last_reseed_values_seen: 0,
    };
    reset_state(&mut run);
    if !reset_cycle(&mut run) {
        record(format_args!("end complete=0"));
        return;
    }
    bring_up(&mut run);
    first_reseed(&mut run);
    two_generations(&mut run);
    // The probe leaves the block seeded by the host, so nothing after it would mean anything.
    #[cfg(feature = "force_lockup")]
    {
        crate::lockup_probe::run(&mut run);
        record(format_args!("end complete=1"));
        return;
    }
    #[cfg_attr(feature = "force_lockup", allow(unreachable_code))]
    overlap(&mut run);
    timing(&mut run);
    alarms(&mut run);
    long_run(&mut run);
    record(format_args!(
        "status_bits seen={:#010x} unnamed_seen={:#010x} last_reseed_values_seen={:#04x}",
        run.status_seen,
        run.status_seen & !STATUS_NAMED,
        run.last_reseed_values_seen,
    ));
    capture(&mut run);
    record(format_args!("end complete=1"));
}

/// Check 1's first half: ungate the TRNG's clocks and release its reset, in
/// `ENTROPY_BRING_UP`'s order, printing each word before and after. `false` if a step was refused
/// or the reset never read as released within a tenth of a second of `hertz` ticks.
fn clock_plan(hertz: u64) -> bool {
    use jh7110_clock_and_reset::{
        CLOCK_ENABLE, ENTROPY_BRING_UP, SYSTEM_TOP_GROUP, SYSTEM_TOP_GROUP_WINDOW, Step,
        is_deasserted,
    };
    let location = SYSTEM_TOP_GROUP_WINDOW.fallback();
    let mut ok = true;
    for step in ENTROPY_BRING_UP.steps() {
        match *step {
            Step::EnableClock(clock) => {
                let index = clock.index();
                let Some(address) = SYSTEM_TOP_GROUP.clock_physical_address(&location, clock)
                else {
                    record(format_args!(
                        "clock_step kind=enable index={index} refused=1"
                    ));
                    ok = false;
                    continue;
                };
                let word = address as *mut u32;
                // SAFETY: the STG window both published trees give, reached physically, and a
                // word `clock_physical_address` found inside it. A read-modify-write of a
                // word that holds this one clock, as the kernel's driver does it.
                let (before, after) = unsafe {
                    let before = core::ptr::read_volatile(word);
                    core::ptr::write_volatile(word, before | CLOCK_ENABLE);
                    (before, core::ptr::read_volatile(word))
                };
                record(format_args!(
                    "clock_step kind=enable index={index} before={before:#010x} after={after:#010x}"
                ));
                ok &= after & CLOCK_ENABLE != 0;
            }
            Step::DeassertReset(reset) => {
                let id = reset.index();
                let Some(line) = SYSTEM_TOP_GROUP.reset_bit_physical_addresses(&location, reset)
                else {
                    record(format_args!("clock_step kind=deassert id={id} refused=1"));
                    ok = false;
                    continue;
                };
                let assert = line.assert_physical_address as *mut u32;
                let status = line.status_physical_address as *const u32;
                // SAFETY: as above; `reset_bit_physical_addresses` found both words inside the window. The
                // assert word holds 32 resets, so only this line's bit is cleared.
                let (before, status_before) = unsafe {
                    let before = core::ptr::read_volatile(assert);
                    let status_before = core::ptr::read_volatile(status);
                    core::ptr::write_volatile(assert, before & !line.mask);
                    (before, status_before)
                };
                let start = ticks();
                let mut status_after;
                loop {
                    // SAFETY: as above.
                    status_after = unsafe { core::ptr::read_volatile(status) };
                    if is_deasserted(status_after, line.mask) || ticks() - start > hertz / 10 {
                        break;
                    }
                }
                let released = is_deasserted(status_after, line.mask);
                record(format_args!(
                    "clock_step kind=deassert id={id} assert_before={before:#010x} status_before={status_before:#010x} status_after={status_after:#010x} released={}",
                    u32::from(released)
                ));
                ok &= released;
            }
            _ => {
                record(format_args!("clock_step kind=unknown refused=1"));
                ok = false;
            }
        }
    }
    ok
}

/// Every register the crate names that a read cannot disturb, read in one order, printed as the
/// `key=value` tokens `reset_state` and `reset_cycle` share.
struct Registers([u32; 9]);

impl Registers {
    /// `STAT` first (folded into what the run has seen), then `ISTAT`, `MODE`, `SMODE`, `IE`,
    /// `FEATURES`, `BCONF`, `AUTO_RQSTS` and `AUTO_AGE`.
    fn read(run: &mut Run) -> Self {
        let status = run.status();
        let t = &mut run.trng;
        Registers([
            status,
            t.read(INTERRUPT_STATUS_REGISTER),
            t.read(MODE_REGISTER),
            t.read(STATUS_MODE_REGISTER),
            t.read(INTERRUPT_ENABLE_REGISTER),
            t.read(FEATURES_REGISTER),
            t.read(BUILD_CONFIGURATION_REGISTER),
            t.read(AUTOMATIC_RESEED_REQUESTS_REGISTER),
            t.read(AUTOMATIC_RESEED_AGE_REGISTER),
        ])
    }
}

impl core::fmt::Display for Registers {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let [
            stat,
            istat,
            mode,
            smode,
            ie,
            features,
            bconf,
            auto_rqsts,
            auto_age,
        ] = self.0;
        write!(
            f,
            "stat={stat:#010x} istat={istat:#010x} mode={mode:#010x} smode={smode:#010x} ie={ie:#010x} features={features:#010x} bconf={bconf:#010x} auto_rqsts={auto_rqsts:#010x} auto_age={auto_age:#010x} seeded={} last_reseed={} r256={}",
            bit(stat, STATUS_SEEDED),
            last_reseed(stat),
            bit(stat, STATUS_256_BIT_OUTPUT),
        )
    }
}

/// Checks 2 and 3's first evidence, before any write to the block: the registers as the payload
/// finds them, the first read after the bring-up plan releases the reset line. Whether these are
/// the block's reset values or something the line kept is what [`reset_cycle`] asks.
fn reset_state(run: &mut Run) {
    let registers = Registers::read(run);
    record(format_args!("reset_state {registers}"));
}

/// Check 2's reset cycle: asserts the TRNG's reset line (the one the bring-up plan released), holds
/// it `RESET_HOLD_MICROSECONDS`, releases it the way the plan's deassert step does, and prints the
/// same registers as `reset_state` in a `reset_cycle` record, with the line's words before, while
/// held and after. If `reset_state` and this record agree, the line gives the block those values;
/// if not, `reset_state` was not the reset state.
///
/// The line also resets the security block's DMA engine, which is why `jh7110_clock_and_reset`
/// offers no assert. Here nothing else runs: the payload found the line asserted, released it
/// itself moments before, and no code behind it has run since, so asserting it again interrupts no
/// transaction. The CRG words are read only, never the TRNG, while the line is held.
///
/// Refuses (`refused=1`, then `true`, so the run goes on) when the crate cannot place the line,
/// when the line does not read as released beforehand, or when it never reads as asserted, in which
/// case it still releases it. Returns `false`, ending the run, only when the line never reads as
/// released again, since every later check would then time out on a block held in reset.
fn reset_cycle(run: &mut Run) -> bool {
    use jh7110_clock_and_reset::is_deasserted;
    let Some(line) = ResetLine::entropy() else {
        record(format_args!("reset_cycle refused=1 reason=no_line"));
        return true;
    };
    let limit = run.hertz / 10;
    let assert_before = run.trng.line_read(&line, false);
    let status_before = run.trng.line_read(&line, true);
    let mask = line.mask;
    if !is_deasserted(status_before, mask) {
        record(format_args!(
            "reset_cycle refused=1 reason=not_released_before id={} mask={mask:#010x} assert_before={assert_before:#010x} status_before={status_before:#010x}",
            line.id
        ));
        return true;
    }

    run.trng.line_write(&line, assert_before | mask);
    let start = ticks();
    let mut status_held;
    loop {
        status_held = run.trng.line_read(&line, true);
        if !is_deasserted(status_held, mask) || ticks() - start > limit {
            break;
        }
    }
    let asserted = !is_deasserted(status_held, mask);
    let assert_held = run.trng.line_read(&line, false);
    let hold = (run.hertz * RESET_HOLD_MICROSECONDS / 1_000_000).max(1);
    let hold_start = ticks();
    while ticks() - hold_start < hold {}
    let held_ticks = ticks() - start;

    // As the plan's deassert step: a read-modify-write that clears only this line's bit.
    let assert_release = run.trng.line_read(&line, false);
    run.trng.line_write(&line, assert_release & !mask);
    let start = ticks();
    let mut status_after;
    loop {
        status_after = run.trng.line_read(&line, true);
        if is_deasserted(status_after, mask) || ticks() - start > limit {
            break;
        }
    }
    let released = is_deasserted(status_after, mask);
    let assert_after = run.trng.line_read(&line, false);
    let line_words = Words {
        id: line.id,
        assert_address: line.assert_physical_address,
        status_address: line.status_physical_address,
        mask,
        assert_before,
        status_before,
        assert_held,
        status_held,
        asserted,
        held_ticks,
        assert_after,
        status_after,
        released,
    };
    if !released {
        record(format_args!(
            "reset_cycle refused=1 reason=never_released {line_words}"
        ));
        return false;
    }
    if !asserted {
        record(format_args!(
            "reset_cycle refused=1 reason=never_asserted {line_words}"
        ));
        return true;
    }
    let registers = Registers::read(run);
    record(format_args!(
        "reset_cycle refused=0 {line_words} {registers}"
    ));
    true
}

/// The reset line's words through one cycle, as `reset_cycle` prints them.
struct Words {
    id: u32,
    assert_address: u64,
    status_address: u64,
    mask: u32,
    assert_before: u32,
    status_before: u32,
    assert_held: u32,
    status_held: u32,
    asserted: bool,
    held_ticks: u64,
    assert_after: u32,
    status_after: u32,
    released: bool,
}

impl core::fmt::Display for Words {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "id={} assert_address={:#x} status_address={:#x} mask={:#010x} assert_before={:#010x} status_before={:#010x} assert_held={:#010x} status_held={:#010x} asserted={} held_ticks={} assert_after={:#010x} status_after={:#010x} released={}",
            self.id,
            self.assert_address,
            self.status_address,
            self.mask,
            self.assert_before,
            self.status_before,
            self.assert_held,
            self.status_held,
            u32::from(self.asserted),
            self.held_ticks,
            self.assert_after,
            self.status_after,
            u32::from(self.released),
        )
    }
}

/// Check 2 and check 3's second half: the crate's documented bring-up, then what `ISTAT` still
/// holds after the clear and whether `STAT.R256` reads 1 after the mode write.
fn bring_up(run: &mut Run) {
    let t = &mut run.trng;
    t.write(AUTOMATIC_RESEED_AGE_REGISTER, 0);
    t.write(AUTOMATIC_RESEED_REQUESTS_REGISTER, 0);
    t.acknowledge(INTERRUPT_STATUS_DOCUMENTED_BITS_MASK);
    let residue = t.read(INTERRUPT_STATUS_REGISTER);
    let mode = t.read(MODE_REGISTER) | MODE_256_BIT_OUTPUT;
    t.write(MODE_REGISTER, mode);
    t.write(INTERRUPT_ENABLE_REGISTER, 0);
    let mode_after = t.read(MODE_REGISTER);
    let status = run.status();
    record(format_args!(
        "bring_up istat_residue={residue:#010x} mode={mode_after:#010x} stat={status:#010x} r256={}",
        bit(status, STATUS_256_BIT_OUTPUT),
    ));
}

/// Check 1's reseed: `SEED_DONE` by polling, then `STAT.SEEDED` and `LAST_RESEED`.
fn first_reseed(run: &mut Run) {
    let (done, elapsed, polls) = run.reseed();
    let status = run.status();
    record(format_args!(
        "first_reseed done={} ticks={elapsed} polls={polls} stat={status:#010x} seeded={} last_reseed={}",
        u32::from(done),
        bit(status, STATUS_SEEDED),
        last_reseed(status),
    ));
}

/// Check 1's generations: two driver-path generations, their bytes in full.
fn two_generations(run: &mut Run) {
    for index in 1..=2 {
        let start = ticks();
        let generated = run.generate();
        let elapsed = ticks() - start;
        match &generated {
            Generated::Ready(bytes) => record(format_args!(
                "generation index={index} outcome=ready ticks={elapsed} bytes={}",
                Hex(bytes)
            )),
            other => record(format_args!(
                "generation index={index} outcome={} ticks={elapsed}",
                generated_name(other)
            )),
        }
    }
}

/// Check 4: is `RAND_RDY` ever set while `STAT` reports a generation in flight? A snapshot counts
/// as `together` only when both `STAT` reads around its `ISTAT` read show `RAND_GENERATING`, and as
/// `together_loose` when either does.
fn overlap(run: &mut Run) {
    // Scenario 1: the driver path, with `RAND_RDY` acknowledged before each command.
    let (mut snapshots, mut together, mut loose, mut timeouts) = (0u64, 0u32, 0u32, 0u32);
    for _ in 0..OVERLAP_TRIALS {
        run.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
        run.trng.command(CONTROL_COMMAND_GENERATE);
        let deadline = run.deadline();
        loop {
            let s = run.trng.snapshot();
            run.note(s.status_before);
            run.note(s.status_after);
            snapshots += 1;
            let ready = s.interrupt_status & INTERRUPT_STATUS_RANDOM_NUMBER_READY != 0;
            let before = s.status_before & STATUS_GENERATING != 0;
            let after = s.status_after & STATUS_GENERATING != 0;
            together += u32::from(ready && before && after);
            loose += u32::from(ready && (before || after));
            if ready && !after {
                break;
            }
            if ticks() > deadline {
                timeouts += 1;
                break;
            }
        }
    }
    run.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
    record(format_args!(
        "overlap scenario=acknowledged trials={OVERLAP_TRIALS} snapshots={snapshots} together={together} together_loose={loose} timeouts={timeouts}"
    ));

    // Scenario 2: a second `GENERATE` written while the first's `RAND_RDY` still stands, the case
    // the crate's decoder answers `NotReady`.
    let (mut accepted, mut together, mut loose, mut changed, mut timeouts) = (0u32, 0, 0, 0, 0);
    for _ in 0..OVERLAP_TRIALS {
        if run.timed_generate().is_none() {
            timeouts += 1;
            run.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
            continue;
        }
        run.wait_idle();
        let words_before = run.trng.random_numbers();
        run.trng.command(CONTROL_COMMAND_GENERATE);
        let deadline = run.deadline();
        let mut seen_generating = false;
        let mut quiet = 0u32;
        loop {
            let s = run.trng.snapshot();
            run.note(s.status_before);
            run.note(s.status_after);
            let ready = s.interrupt_status & INTERRUPT_STATUS_RANDOM_NUMBER_READY != 0;
            let before = s.status_before & STATUS_GENERATING != 0;
            let after = s.status_after & STATUS_GENERATING != 0;
            together += u32::from(ready && before && after);
            loose += u32::from(ready && (before || after));
            if before || after {
                seen_generating = true;
                quiet = 0;
            } else {
                quiet += 1;
            }
            // Done once a generation was seen and has ended, or after 64 quiet snapshots in a row
            // with none seen, which is a block that ignored the command.
            if (seen_generating && quiet > 0) || quiet >= 64 || ticks() > deadline {
                break;
            }
        }
        accepted += u32::from(seen_generating);
        changed += u32::from(run.trng.random_numbers() != words_before);
        run.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
    }
    record(format_args!(
        "overlap scenario=stale_ready trials={OVERLAP_TRIALS} accepted={accepted} words_changed={changed} together={together} together_loose={loose} timeouts={timeouts}"
    ));
}

/// Check 6: how long a generation and a reseed take, in ticks of `timebase_hertz`, with the cost
/// of reading the clock itself.
fn timing(run: &mut Run) {
    let mut cheapest = u64::MAX;
    for _ in 0..16 {
        let a = ticks();
        let b = ticks();
        cheapest = cheapest.min(b - a);
    }
    record(format_args!("timing kind=time_read minimum={cheapest}"));

    let mut samples = [0u32; GENERATE_SAMPLES];
    let mut polls = [0u32; GENERATE_SAMPLES];
    let (mut n, mut timeouts) = (0usize, 0u32);
    for _ in 0..GENERATE_SAMPLES {
        run.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
        match run.timed_generate() {
            Some((elapsed, count)) => {
                samples[n] = u32::try_from(elapsed).unwrap_or(u32::MAX);
                polls[n] = count;
                n += 1;
            }
            None => timeouts += 1,
        }
        run.wait_idle();
    }
    run.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
    polls[..n].sort_unstable();
    let polls_median = if n > 0 { polls[n / 2] } else { 0 };
    distribution("generate", &mut samples[..n], timeouts, polls_median);

    let mut samples = [0u32; RESEED_SAMPLES];
    let mut polls = [0u32; RESEED_SAMPLES];
    let (mut n, mut timeouts) = (0usize, 0u32);
    for _ in 0..RESEED_SAMPLES {
        let (done, elapsed, count) = run.reseed();
        if done {
            samples[n] = u32::try_from(elapsed).unwrap_or(u32::MAX);
            polls[n] = count;
            n += 1;
        } else {
            timeouts += 1;
        }
    }
    polls[..n].sort_unstable();
    let polls_median = if n > 0 { polls[n / 2] } else { 0 };
    distribution("reseed", &mut samples[..n], timeouts, polls_median);
}

/// Check 7: whether `ISTAT` bits 2 and 3 latch once `AUTO_AGE` or `AUTO_RQSTS` is nonzero, and
/// what `ISTAT` holds after each clear.
fn alarms(run: &mut Run) {
    // The request-count alarm: one request allowed between reseeds, then four generations.
    run.trng.acknowledge(INTERRUPT_STATUS_DOCUMENTED_BITS_MASK);
    run.trng.write(AUTOMATIC_RESEED_REQUESTS_REGISTER, 1);
    let readback = run.trng.read(AUTOMATIC_RESEED_REQUESTS_REGISTER);
    let mut seen = 0u32;
    let mut last_reseed_values = 0u32;
    for _ in 0..4 {
        let _ = run.timed_generate();
        run.wait_idle();
        seen |= run.trng.read(INTERRUPT_STATUS_REGISTER);
        let status = run.status();
        last_reseed_values |= 1 << last_reseed(status);
        run.trng.acknowledge(INTERRUPT_STATUS_RANDOM_NUMBER_READY);
    }
    run.trng.write(AUTOMATIC_RESEED_REQUESTS_REGISTER, 0);
    run.wait_idle();
    run.trng.acknowledge(INTERRUPT_STATUS_DOCUMENTED_BITS_MASK);
    let residue = run.trng.read(INTERRUPT_STATUS_REGISTER);
    record(format_args!(
        "alarm kind=requests written=1 readback={readback:#x} latched={} istat_seen={seen:#010x} seed_done_seen={} last_reseed_values={last_reseed_values:#04x} istat_residue={residue:#010x}",
        bit(seen, INTERRUPT_STATUS_REQUEST_ALARM),
        bit(seen, INTERRUPT_STATUS_SEED_DONE),
    ));

    // The age alarm: the smallest nonzero age, then up to `AGE_ALARM_SECONDS` of polling.
    run.trng.write(AUTOMATIC_RESEED_AGE_REGISTER, 1);
    let readback = run.trng.read(AUTOMATIC_RESEED_AGE_REGISTER);
    let start = ticks();
    let mut seen = 0u32;
    let mut latched_after = 0u64;
    while ticks() - start < AGE_ALARM_SECONDS * run.hertz {
        let interrupt_status = run.trng.read(INTERRUPT_STATUS_REGISTER);
        seen |= interrupt_status;
        if interrupt_status & INTERRUPT_STATUS_AGE_ALARM != 0 {
            latched_after = ticks() - start;
            break;
        }
    }
    run.trng.write(AUTOMATIC_RESEED_AGE_REGISTER, 0);
    run.wait_idle();
    run.trng.acknowledge(INTERRUPT_STATUS_DOCUMENTED_BITS_MASK);
    let residue = run.trng.read(INTERRUPT_STATUS_REGISTER);
    let status = run.status();
    record(format_args!(
        "alarm kind=age written=1 readback={readback:#x} latched={} latched_after_ticks={latched_after} istat_seen={seen:#010x} istat_residue={residue:#010x} stat={status:#010x}",
        bit(seen, INTERRUPT_STATUS_AGE_ALARM),
    ));
    // An automatic reseed may have run; seed again so the long run starts from a known state.
    let _ = run.reseed();
}

/// Check 8: `LONG_RUN_GENERATIONS` driver-path generations, counting each outcome and the ticks
/// they took; on the first `LFSR_LOCKUP`, whether a reseed alone clears the bit and whether the next
/// generation serves. No register forces a lockup as far as the crate's sources say, so the only
/// lever is the run's length.
fn long_run(run: &mut Run) {
    let start = ticks();
    let (mut ready, mut lockups, mut unseeded, mut wrong_width, mut timeouts, mut zero) =
        (0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    let mut first_lockup = false;
    for index in 0..LONG_RUN_GENERATIONS {
        if index % (1 << 17) == 0 {
            record(format_args!("long_run_progress done={index}"));
        }
        match run.generate() {
            Generated::Ready(bytes) => {
                ready += 1;
                zero += u32::from(bytes == [0; 32]);
            }
            Generated::Refused(GenerationOutcome::Lockup) => {
                lockups += 1;
                let interrupt_status = run.trng.read(INTERRUPT_STATUS_REGISTER);
                let (done, _, _) = run.reseed();
                let after_reseed = run.trng.read(INTERRUPT_STATUS_REGISTER);
                run.trng
                    .acknowledge(INTERRUPT_STATUS_LINEAR_FEEDBACK_SHIFT_REGISTER_LOCKUP);
                let after_acknowledge = run.trng.read(INTERRUPT_STATUS_REGISTER);
                if !first_lockup {
                    first_lockup = true;
                    let next = run.generate();
                    record(format_args!(
                        "lockup index={index} istat={interrupt_status:#010x} reseed_done={} bit_after_reseed={} bit_after_acknowledge={} next_outcome={}",
                        u32::from(done),
                        bit(
                            after_reseed,
                            INTERRUPT_STATUS_LINEAR_FEEDBACK_SHIFT_REGISTER_LOCKUP
                        ),
                        bit(
                            after_acknowledge,
                            INTERRUPT_STATUS_LINEAR_FEEDBACK_SHIFT_REGISTER_LOCKUP
                        ),
                        generated_name(&next),
                    ));
                }
            }
            Generated::Refused(GenerationOutcome::Unseeded) => {
                unseeded += 1;
                let _ = run.reseed();
            }
            Generated::Refused(_) => wrong_width += 1,
            Generated::Timeout => {
                timeouts += 1;
                run.wait_idle();
            }
        }
    }
    record(format_args!(
        "long_run generations={LONG_RUN_GENERATIONS} ready={ready} all_zero={zero} lockups={lockups} unseeded={unseeded} wrong_output_width={wrong_width} timeouts={timeouts} ticks={}",
        ticks() - start,
    ));
}

/// Check 9: `CAPTURE_LINES` driver-path generations, each printed as one checksummed line, for
/// the statistics on the host.
fn capture(run: &mut Run) {
    let mut gaps = 0u32;
    for sequence in 0..CAPTURE_LINES {
        match run.generate() {
            Generated::Ready(bytes) => record(format_args!("capture {sequence} {}", Hex(&bytes))),
            other => {
                gaps += 1;
                record(format_args!(
                    "capture_gap {sequence} outcome={}",
                    generated_name(&other)
                ));
                if let Generated::Refused(_) = other {
                    let _ = run.reseed();
                    run.trng
                        .acknowledge(INTERRUPT_STATUS_LINEAR_FEEDBACK_SHIFT_REGISTER_LOCKUP);
                }
            }
        }
    }
    record(format_args!(
        "capture_end lines={CAPTURE_LINES} gaps={gaps}"
    ));
}
