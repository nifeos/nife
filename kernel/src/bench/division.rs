//! **The round-trip division boot** (nifeos/nife#5611): in one boot, the unit costs, the message
//! rows under each variant of the switch fence, and the same two user-mode rows with the marks
//! armed. `helpers/round_trip_division.py` reads the log. See `crate::round_trip_division`.
//!
//! Under `script/bench` a cycle is an instruction, so the numbers say nothing about hardware.
//!
//! Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.

use core::sync::atomic::AtomicU8;

use super::*;
use crate::arch::{interrupts, mmu, pmu};
use crate::round_trip_division::{self as marks, Mark, SwitchFence};

/// Turns of each unit cost's loop.
const UNIT_TURNS: u64 = 10_000;
/// Turns of the two page-touching loops.
const TOUCH_TURNS: u64 = 1_000;
/// Passes over every variant.
const PASSES: u64 = 5;
/// Passes of the marked rows and of `behind_the_yielder`.
const SHORT_PASSES: u64 = 3;
/// Yields that outlast what `ctx_switch_el0`'s peer has left of its 14,096.
const DRAIN_YIELDS: u64 = 20_000;

/// 32 consecutive 4 KiB pages of the kernel image.
#[repr(C, align(4096))]
struct Pages([[AtomicU8; 4096]; 32]);
static PAGES: Pages = Pages([const { [const { AtomicU8::new(0) }; 4096] }; 32]);

/// One volatile read in each page of [`PAGES`].
fn touch_pages() {
    for page in &PAGES.0 {
        // SAFETY: a byte of a static that nothing writes.
        unsafe { core::ptr::read_volatile(page[0].as_ptr()) };
    }
}

/// The cycles `turns` calls of `f` take, with interrupts masked.
fn cycles_of(turns: u64, mut f: impl FnMut()) -> u64 {
    let was_enabled = interrupts::disable();
    let start = pmu::read_cycle();
    for turn in 0..turns {
        core::hint::black_box(turn);
        f();
    }
    let cycles = pmu::read_cycle().wrapping_sub(start);
    interrupts::restore(was_enabled);
    cycles
}

fn print_unit(name: &str, cycles: u64, turns: u64) {
    println!("division-unit: {name} {cycles} {turns}");
}

fn unit(name: &str, turns: u64, f: impl FnMut()) {
    print_unit(name, cycles_of(turns, f), turns);
}

/// Print each unit cost. The armed mark is disarmed as soon as its turns end, or every later row
/// would be a marked one.
fn unit_costs() {
    unit("empty", UNIT_TURNS, || {});
    unit("interrupts_disable_restore", UNIT_TURNS, || {
        let was_enabled = interrupts::disable();
        interrupts::restore(was_enabled);
    });
    unit("tables_lock", UNIT_TURNS, sched::take_and_drop_tables_lock);
    unit("satp_rewrite", UNIT_TURNS, mmu::time_unit_satp_rewrite);
    unit("fence_full", UNIT_TURNS, mmu::time_unit_fence_full);
    unit(
        "fence_user_only",
        UNIT_TURNS,
        mmu::time_unit_fence_user_only,
    );
    unit("mark_off", UNIT_TURNS, || marks::mark(Mark::Calibrate));
    marks::arm_for_calibration();
    let armed = cycles_of(UNIT_TURNS, || marks::mark(Mark::Calibrate));
    marks::disarm();
    print_unit("mark_armed", armed, UNIT_TURNS);
    unit("pages_touched", TOUCH_TURNS, touch_pages);
    unit("pages_touched_after_fence", TOUCH_TURNS, || {
        mmu::time_unit_fence_full();
        touch_pages();
    });
}

/// `ctx_switch_el0`, then enough yields that its peer has exited: left running, the peer adds its
/// switches to the next user-mode row.
fn ctx_switch_el0_and_drain() {
    ctx_switch_el0();
    for _ in 0..DRAIN_YIELDS {
        sched::yield_now();
    }
}

/// Run `row` with `fence` in force, and put the shipping switch back.
fn run_under(fence: SwitchFence, row: fn()) {
    marks::set_switch_fence(fence);
    row();
    marks::set_switch_fence(SwitchFence::AsShipped);
}

/// Run `row` with the marks armed after `skip` entries for `entries` more, and print what they saw.
fn run_marked(fence: SwitchFence, skip: u64, entries: u64, row: fn()) {
    marks::arm(skip, entries);
    run_under(fence, row);
    if marks::is_complete() {
        marks::print_edges();
    } else {
        println!("division: marks incomplete");
        marks::disarm();
    }
}

/// Print the division and halt. Never returns.
///
/// `user_only` runs only when the ASID tag is trusted or 0 bits wide: with a narrower tag two spaces
/// can share one, and a fence of one tag would not keep them apart. The `behind_the_yielder` passes
/// keep the order of the ordinary bench boot, the peer still running into `ipc_rtt_el0`. A marked
/// window skips at least twice the 64 warm-up iterations (which make 256 and 192 entries; it skips
/// 512 and 510), ends inside the 5,000 timed ones and holds 4,000 round trips.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
pub(super) fn division() -> ! {
    println!();
    println!("bench: cntfrq {}", crate::arch::timer::frequency());
    if let Some(why) = el0_cycle_counter_refusal() {
        println!("division: refused ({why})");
        finish();
    }
    let asid_bits = mmu::asid_bits();
    let trusted = mmu::asid_tagging_is_trusted();
    println!("division: asid_bits {asid_bits} trusted {trusted}");
    let user_only = trusted || asid_bits == 0;
    if !user_only {
        println!("division: user_only unavailable");
    }
    cycles_per_tick();
    unit_costs();

    let variants = [
        SwitchFence::AsShipped,
        SwitchFence::Full,
        SwitchFence::FullTwice,
        SwitchFence::UserOnly,
    ];
    let runs = |fence: SwitchFence| user_only || fence != SwitchFence::UserOnly;
    let rows: [fn(); 5] = [
        ipc_rtt,
        call_reply,
        ctx_switch_el0_and_drain,
        ipc_rtt_el0,
        call_reply_el0,
    ];
    for k in 0..PASSES {
        for fence in variants.into_iter().filter(|&f| runs(f)) {
            println!("division: run={k} variant={} marks=off", fence.name());
            for row in rows {
                run_under(fence, row);
            }
            if fence == SwitchFence::AsShipped {
                run_under(fence, null_system_call_el0);
            }
        }
    }
    for k in 0..SHORT_PASSES {
        println!("division: run={k} variant=behind_the_yielder marks=off");
        ctx_switch_el0();
        ipc_rtt_el0();
    }
    for k in 0..SHORT_PASSES {
        for fence in [SwitchFence::AsShipped, SwitchFence::UserOnly] {
            if !runs(fence) {
                continue;
            }
            println!("division: run={k} variant={} marks=on", fence.name());
            run_marked(fence, 512, 16_000, ipc_rtt_el0);
            run_marked(fence, 510, 12_000, call_reply_el0);
        }
    }

    cycles_per_tick();
    println!("division: done");
    finish();
}

fn finish() -> ! {
    println!("bench: done");
    crate::arch::halt(crate::arch::HaltReason::measurement_boot());
}
