//! Feature `force_lockup`: try to set `LFSR_LOCKUP` by seeding the block from words the hart
//! writes, and if it sets, measure what clears it. It answers the open question of release review
//! 1049, whether a reseed clears the flag.
//!
//! What is from a source and what is a guess. The crate's register names, citing the technical
//! reference manual, give `CTRL` command 3 (nonce reseed), the `SEED0..SEED7` words, `STAT` bit 2
//! reflecting `SMODE.NONCE_MODE`, and `ISTAT` bit 4; Linux's `jh7110-trng.c` puts `NONCE_MODE` at
//! `SMODE` bit 2. That command 3 wants `NONCE_MODE` set first, that an all-zero seed leaves the
//! shift register all zero rather than being whitened on the way in, and that clearing
//! `MISSION_MODE` changes either, are guesses. The variants below try them both ways.
//!
//! Name: provisional.

use jh7110_entropy::registers::{
    INTERRUPT_STATUS_REGISTER, MODE_REGISTER, SEED_0_REGISTER, STATUS_MODE_REGISTER,
};
use jh7110_entropy::{
    CONTROL_COMMAND_GENERATE, CONTROL_COMMAND_NONCE_RESEED, CONTROL_COMMAND_RESEED,
    INTERRUPT_STATUS_DOCUMENTED_BITS_MASK,
    INTERRUPT_STATUS_LINEAR_FEEDBACK_SHIFT_REGISTER_LOCKUP as LOCKUP,
    INTERRUPT_STATUS_RANDOM_NUMBER_READY as READY, INTERRUPT_STATUS_SEED_DONE as SEED_DONE,
    MODE_256_BIT_OUTPUT, STATUS_MODE_MISSION_MODE,
};

use crate::checks::{RESET_HOLD_MICROSECONDS, Run};
use crate::console::record;
use crate::device::ResetLine;
use crate::machine::ticks;

/// `SMODE.NONCE_MODE`, bit 2 (Linux `STARFIVE_SMODE_NONCE_MODE`); the crate names only the `STAT`
/// copy.
const STATUS_MODE_NONCE_MODE: u32 = 1 << 2;
/// Generations watched for the flag after a nonce seed: about two seconds on the board.
const WATCHED_GENERATIONS: u32 = 100_000;

#[derive(Clone, Copy)]
struct Variant {
    name: &'static str,
    seed: [u32; 8],
    nonce_mode: bool,
    mission_mode: bool,
}

const fn variant(name: &'static str, seed: u32, nonce_mode: bool, mission_mode: bool) -> Variant {
    Variant {
        name,
        seed: [seed; 8],
        nonce_mode,
        mission_mode,
    }
}

const VARIANTS: [Variant; 7] = [
    variant("zeros", 0, true, true),
    // The same again: equal output shows the seed words took effect.
    variant("zeros_again", 0, true, true),
    variant("ones", u32::MAX, true, true),
    variant("low_bit", 1, true, true),
    variant("zeros_test_mode", 0, true, false),
    variant("zeros_without_nonce_mode", 0, false, true),
    variant("ones_test_mode", u32::MAX, true, false),
];

fn show(run: &mut Run, variant: &str, step: &str) {
    let status = run.status();
    let interrupt_status = run.trng.read(INTERRUPT_STATUS_REGISTER);
    let mode = run.trng.read(MODE_REGISTER);
    let status_mode = run.trng.read(STATUS_MODE_REGISTER);
    record(format_args!(
        "lockup_state variant={variant} step={step} stat={status:#010x} istat={interrupt_status:#010x} mode={mode:#010x} smode={status_mode:#010x} lockup={}",
        u32::from(interrupt_status & LOCKUP != 0),
    ));
}

/// Writes `command` and polls `ISTAT` for `done`, for one second.
fn issue(run: &mut Run, command: u32, done: u32) -> bool {
    run.trng.acknowledge(done);
    run.trng.command(command);
    let start = ticks();
    while run.trng.read(INTERRUPT_STATUS_REGISTER) & done == 0 {
        if ticks() - start > run.hertz {
            return false;
        }
    }
    run.wait_idle();
    true
}

/// Puts the block back to its reset state and selects 256-bit output.
fn restart(run: &mut Run, line: &ResetLine) {
    for assert in [true, false] {
        let word = run.trng.line_read(line, false);
        let word = if assert {
            word | line.mask
        } else {
            word & !line.mask
        };
        run.trng.line_write(line, word);
        let start = ticks();
        while ticks() - start < (run.hertz * RESET_HOLD_MICROSECONDS / 1_000_000).max(1) {}
    }
    run.trng.write(MODE_REGISTER, MODE_256_BIT_OUTPUT);
}

/// One generation, printing the eight words; the first word, or `None` on a timeout.
fn generate(run: &mut Run, variant: &str, step: &str) -> Option<u32> {
    let done = issue(run, CONTROL_COMMAND_GENERATE, READY);
    let w = run.trng.random_numbers();
    record(format_args!(
        "lockup_rand variant={variant} step={step} ready={} words={:08x},{:08x},{:08x},{:08x},{:08x},{:08x},{:08x},{:08x}",
        u32::from(done),
        w[0],
        w[1],
        w[2],
        w[3],
        w[4],
        w[5],
        w[6],
        w[7],
    ));
    show(run, variant, step);
    done.then_some(w[0])
}

/// Resets, seeds from `v`, and generates. Answers whether the flag set, and the first output word.
fn attempt(run: &mut Run, line: &ResetLine, v: &Variant) -> (bool, Option<u32>) {
    restart(run, line);
    show(run, v.name, "after_reset");
    let mut status_mode = run.trng.read(STATUS_MODE_REGISTER);
    if v.nonce_mode {
        status_mode |= STATUS_MODE_NONCE_MODE;
    }
    if !v.mission_mode {
        status_mode &= !STATUS_MODE_MISSION_MODE;
    }
    run.trng.write(STATUS_MODE_REGISTER, status_mode);
    for (i, word) in v.seed.iter().enumerate() {
        run.trng.write(SEED_0_REGISTER + 4 * i as u32, *word);
    }
    let first = run.trng.read(SEED_0_REGISTER);
    let last = run.trng.read(SEED_0_REGISTER + 28);
    record(format_args!(
        "lockup_seed variant={} wrote={:#010x} read_first={first:#010x} read_last={last:#010x}",
        v.name, v.seed[0],
    ));
    show(run, v.name, "before_nonce_reseed");
    run.trng.acknowledge(INTERRUPT_STATUS_DOCUMENTED_BITS_MASK);
    let done = issue(run, CONTROL_COMMAND_NONCE_RESEED, SEED_DONE);
    record(format_args!(
        "lockup_nonce_reseed variant={} seed_done={}",
        v.name,
        u32::from(done)
    ));
    show(run, v.name, "after_nonce_reseed");
    let word = generate(run, v.name, "generate_1");
    generate(run, v.name, "generate_2");
    let mut generations = 0;
    while generations < WATCHED_GENERATIONS
        && run.trng.read(INTERRUPT_STATUS_REGISTER) & LOCKUP == 0
        && issue(run, CONTROL_COMMAND_GENERATE, READY)
    {
        generations += 1;
    }
    let set = run.trng.read(INTERRUPT_STATUS_REGISTER) & LOCKUP != 0;
    record(format_args!(
        "lockup_watch variant={} generations={generations} lockup={}",
        v.name,
        u32::from(set)
    ));
    (set, word)
}

fn flag(run: &mut Run) -> bool {
    run.trng.read(INTERRUPT_STATUS_REGISTER) & LOCKUP != 0
}

/// Takes the block out of nonce and test mode, so a following reseed is the driver's own.
fn leave_nonce_mode(run: &mut Run) {
    let status_mode = run.trng.read(STATUS_MODE_REGISTER);
    run.trng.write(
        STATUS_MODE_REGISTER,
        (status_mode & !STATUS_MODE_NONCE_MODE) | STATUS_MODE_MISSION_MODE,
    );
}

enum Recovery {
    Clears,
    DoesNotClear,
    NotForcedAgain,
    ReseedTimedOut,
    GenerationTimedOut,
}

impl Recovery {
    fn result(self) -> &'static str {
        match self {
            Recovery::Clears => "FORCED_RESEED_CLEARS",
            Recovery::DoesNotClear => "FORCED_RESEED_DOES_NOT_CLEAR",
            Recovery::NotForcedAgain => "NOT_FORCED_AGAIN",
            Recovery::ReseedTimedOut => "RESEED_TIMED_OUT",
            Recovery::GenerationTimedOut => "GENERATION_TIMED_OUT",
        }
    }
}

/// The flag is set: force it afresh three times and try a reseed alone, an acknowledgement alone,
/// and the driver's order (acknowledge, reseed, check). Answers which outcome followed.
fn recovery(run: &mut Run, line: &ResetLine, v: &Variant) -> Recovery {
    leave_nonce_mode(run);
    let done = issue(run, CONTROL_COMMAND_RESEED, SEED_DONE);
    let kept = flag(run);
    record(format_args!(
        "lockup_recovery method=reseed_without_ack seed_done={} lockup_after={}",
        u32::from(done),
        u32::from(kept)
    ));
    show(run, v.name, "reseed_without_ack");

    let (set, _) = attempt(run, line, v);
    run.trng.acknowledge(LOCKUP);
    let at_once = flag(run);
    generate(run, v.name, "ack_only");
    record(format_args!(
        "lockup_recovery method=ack_only forced={} lockup_at_once={} lockup_after_generate={}",
        u32::from(set),
        u32::from(at_once),
        u32::from(flag(run))
    ));

    let (set, _) = attempt(run, line, v);
    leave_nonce_mode(run);
    run.trng.acknowledge(LOCKUP);
    let done = issue(run, CONTROL_COMMAND_RESEED, SEED_DONE);
    let after_reseed = flag(run);
    let generated = generate(run, v.name, "driver_order").is_some();
    let after_generate = flag(run);
    record(format_args!(
        "lockup_recovery method=ack_then_reseed forced={} seed_done={} lockup_after_reseed={} generated={} lockup_after_generate={}",
        u32::from(set),
        u32::from(done),
        u32::from(after_reseed),
        u32::from(generated),
        u32::from(after_generate)
    ));
    if !set {
        Recovery::NotForcedAgain
    } else if !done {
        Recovery::ReseedTimedOut
    } else if !generated {
        Recovery::GenerationTimedOut
    } else if !after_reseed && !after_generate {
        Recovery::Clears
    } else {
        Recovery::DoesNotClear
    }
}

pub(crate) fn run(run: &mut Run) {
    let Some(line) = ResetLine::entropy() else {
        record(format_args!("lockup_verdict result=NOT_RUN reason=no_line"));
        return;
    };
    let mut zeros = [None; 2];
    let mut forced = None;
    for (i, v) in VARIANTS.iter().enumerate() {
        let (set, word) = attempt(run, &line, v);
        if i < 2 {
            zeros[i] = word;
        }
        if set {
            forced = Some(*v);
            break;
        }
    }
    match forced {
        Some(v) => {
            let outcome = recovery(run, &line, &v);
            record(format_args!(
                "lockup_verdict result={} variant={}",
                outcome.result(),
                v.name
            ));
        }
        None => {
            let honored = zeros[0].is_some() && zeros[0] == zeros[1];
            record(format_args!(
                "lockup_verdict result={}",
                if honored {
                    "NOT_FORCED_SEED_HONORED"
                } else {
                    "NOT_FORCED_SEED_UNCONFIRMED"
                }
            ));
        }
    }
    restart(run, &line);
    show(run, "end", "restored");
}
