//! radon's entropy bring-up bench boot, behind `entropy_bring_up_bench`, riscv64 only: the board
//! run milestone 1231 (`jh7110_clock_and_reset` carries out a bring-up plan) asks for.
//!
//! [`run`] replaces the hand-over. It holds the TRNG's reset asserted, walks `ENTROPY_BRING_UP`
//! with the crate's `bring_up` through a [`RegisterAccess`] over the STG window `mmu::initialize`
//! maps, reads 32 bytes with `jh7110_entropy`, prints a `verdict` line and halts. The kernel's own
//! walker is not used or changed.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/1231-trng-bring-up-bench. Considered
//! `trng_bring_up_bench` and `clock_walk_bench`.
//!
//! Asserting the reset is a deliberate exception to §304 (who may turn a device off): the line
//! also resets the crypto engine and PL080 DMA. A walk from a held reset is the only proof a walk
//! wrote anything; nothing in nife drives those neighbors, and this boot never hands over.
//! `tools/jh7110_entropy_board_check` asserts the same line. Never build it into a hand-over image.
//!
//! # BUGS
//! - The two clocks stay as firmware left them, so the walk may find them enabled.
//! - Every bound is a count of reads, not a duration, as both crates take it.

use jh7110_clock_and_reset::{
    ENTROPY_BRING_UP, RegisterAccess, SYSTEM_TOP_GROUP,
    SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS, Step, SystemTopGroup,
    WindowLocation, is_deasserted,
};
use memory_address_kinds::PhysicalMemoryAddress;

use crate::arch::mmu::phys_to_virt;
use crate::{arch, println};

/// The most status reads the walk makes after each reset's write: the kernel's own walker's
/// `POLL_LIMIT`, so the two answer the same question.
const MAXIMUM_STATUS_READS: u32 = 1_000_000;

/// The most reads of the status word while waiting for the asserted line to read held.
const MAXIMUM_HOLD_READS: u32 = 1_000_000;

/// How long the line stays held before the walk, in microseconds: the board check's
/// `RESET_HOLD_MICROSECONDS`.
const HOLD_MICROSECONDS: u64 = 10;

/// `jh7110_entropy`'s poll bound for each wait: the entropy service's `POLL_TRIES`.
const ENTROPY_POLL_BOUND: u32 = 100_000;

/// Bytes of the TRNG window this boot maps and touches: one page covers every register
/// `jh7110_entropy::registers` names.
pub(crate) const TRNG_MAPPED_BYTES: u64 = 0x1000;

/// The STG window, reached through the direct map. Every offset the walk passes was checked whole
/// inside the window by [`every_step_is_inside`] before the walk ran.
struct SystemTopGroupWindow(WindowLocation<SystemTopGroup>);

impl RegisterAccess<SystemTopGroup> for SystemTopGroupWindow {
    fn read(&mut self, offset: u32) -> u32 {
        let address = phys_to_virt(PhysicalMemoryAddress::new(
            self.0.base_physical_address() + u64::from(offset),
        ))
        .get();
        // SAFETY: `mmu::initialize` maps the whole STG window device-typed (its step 6b), and
        // `every_step_is_inside` found each word this walk touches whole inside it. One volatile
        // 32-bit read meets the trait's contract.
        unsafe { core::ptr::read_volatile(address as *const u32) }
    }

    fn write(&mut self, offset: u32, value: u32) {
        let address = phys_to_virt(PhysicalMemoryAddress::new(
            self.0.base_physical_address() + u64::from(offset),
        ))
        .get();
        // SAFETY: as `read`. The boot thread is the only writer of this window in a measurement
        // boot, so the walk's read and write of a shared assert word are not separated.
        unsafe { core::ptr::write_volatile(address as *mut u32, value) }
    }
}

/// The TRNG's first page, reached through the direct map.
struct TrngWindow(u64);

impl jh7110_entropy::sequence::RegisterAccess for TrngWindow {
    fn read(&mut self, offset: u32) -> u32 {
        // SAFETY: `mmu::initialize` maps this page device-typed in this build (its step 6g), and
        // `jh7110_entropy::registers` names nothing past 0x68, inside it.
        unsafe {
            core::ptr::read_volatile(
                phys_to_virt(PhysicalMemoryAddress::new(self.0 + u64::from(offset))).get()
                    as *const u32,
            )
        }
    }

    fn write(&mut self, offset: u32, value: u32) {
        // SAFETY: as `read`.
        unsafe {
            core::ptr::write_volatile(
                phys_to_virt(PhysicalMemoryAddress::new(self.0 + u64::from(offset))).get()
                    as *mut u32,
                value,
            );
        }
    }
}

/// Does every word `ENTROPY_BRING_UP` touches lie whole inside `location`? A step this boot does
/// not know answers no.
fn every_step_is_inside(location: &WindowLocation<SystemTopGroup>) -> bool {
    ENTROPY_BRING_UP.steps().iter().all(|step| match *step {
        Step::EnableClock(clock) | Step::SelectParent { clock, .. } => SYSTEM_TOP_GROUP
            .clock_physical_address(location, clock)
            .is_some(),
        Step::DeassertReset(reset) => SYSTEM_TOP_GROUP
            .reset_bit_physical_addresses(location, reset)
            .is_some(),
        _ => false,
    })
}

/// Print the walk's words before it runs: each clock word, and the reset's assert and status.
fn print_words(label: &str, window: &mut SystemTopGroupWindow) {
    for step in ENTROPY_BRING_UP.steps() {
        match *step {
            Step::EnableClock(clock) => {
                if let Some(offset) = SYSTEM_TOP_GROUP.clock_offset(clock) {
                    println!(
                        "entropy-bring-up-bench: {label} clock {} word {:#010x}",
                        clock.index(),
                        window.read(offset)
                    );
                }
            }
            Step::DeassertReset(reset) => {
                if let Some(bit) = SYSTEM_TOP_GROUP.reset_bit(reset) {
                    let status = window.read(bit.status_offset);
                    println!(
                        "entropy-bring-up-bench: {label} reset {} assert {:#010x} status {status:#010x} released {}",
                        reset.index(),
                        window.read(bit.assert_offset),
                        u8::from(is_deasserted(status, bit.mask))
                    );
                }
            }
            _ => {}
        }
    }
}

/// Assert the TRNG's reset line and wait for its status bit to read held. The module's doc says
/// why this boot may. `true` when the line reads held.
fn hold_in_reset(window: &mut SystemTopGroupWindow) -> bool {
    let reset = SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS;
    let Some(bit) = SYSTEM_TOP_GROUP.reset_bit(reset) else {
        return false;
    };
    let before = window.read(bit.assert_offset);
    // The word carries 31 other lines: write back what was read with only this bit set.
    window.write(bit.assert_offset, before | bit.mask);
    let mut reads = 0;
    let mut status = 0;
    while reads < MAXIMUM_HOLD_READS {
        status = window.read(bit.status_offset);
        reads += 1;
        if !is_deasserted(status, bit.mask) {
            break;
        }
    }
    let held = !is_deasserted(status, bit.mask);
    println!(
        "entropy-bring-up-bench: hold reset {} assert_before {before:#010x} status {status:#010x} reads {reads} held {}",
        reset.index(),
        u8::from(held)
    );
    let start = arch::timer::now();
    let ticks = HOLD_MICROSECONDS * arch::timer::frequency() / 1_000_000;
    while arch::timer::now().wrapping_sub(start) < ticks {
        core::hint::spin_loop();
    }
    held
}

/// Run the bring-up and the read, print the verdict, and never come back.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/1231-trng-bring-up-bench, the name every
/// measurement boot's entry takes.
pub fn run() -> ! {
    println!();
    println!("entropy-bring-up-bench: start");
    // The archive's `jh7110_entropy` program is never run here. Measuring it runs the same chain
    // every measurement boot runs, so this pair is sealed like theirs and the card check passes.
    let measured = crate::trust::require_program("jh7110_entropy").is_some();
    println!(
        "entropy-bring-up-bench: archive jh7110_entropy measured {}",
        u8::from(measured)
    );
    let verdict = bring_up_and_read();
    println!("entropy-bring-up-bench: verdict {verdict}");
    println!("entropy-bring-up-bench: done, halting.");
    arch::halt(arch::HaltReason::measurement_boot());
}

/// Everything [`run`] does before its verdict; the verdict line's text after `verdict `.
fn bring_up_and_read() -> &'static str {
    let Some(location) = crate::memory::jh7110_clock_and_reset() else {
        return "SKIPPED: the tree names no JH7110 STG clock-and-reset window";
    };
    let Some(trng) = crate::user::entropy_service::jh7110_trng_device() else {
        return "SKIPPED: the tree names no JH7110 TRNG";
    };
    println!(
        "entropy-bring-up-bench: stg window {:#x}+{:#x} from_tree {} trng {:#x} status_okay {}",
        location.base_physical_address(),
        location.size_bytes(),
        u8::from(location.is_from_tree()),
        trng.registers_physical_address,
        u8::from(trng.status_okay)
    );
    if !every_step_is_inside(&location) {
        return "FAILED: a step of ENTROPY_BRING_UP is outside the STG window";
    }
    let mut window = SystemTopGroupWindow(location);
    print_words("found", &mut window);
    if !hold_in_reset(&mut window) {
        return "FAILED: the TRNG's reset line did not read held";
    }
    print_words("held", &mut window);

    let start = arch::timer::now();
    let walk = jh7110_clock_and_reset::bring_up(
        &SYSTEM_TOP_GROUP,
        ENTROPY_BRING_UP,
        &mut window,
        MAXIMUM_STATUS_READS,
    );
    let ticks = arch::timer::now().wrapping_sub(start);
    println!(
        "entropy-bring-up-bench: walk {walk:?} maximum_status_reads {MAXIMUM_STATUS_READS} ticks {ticks} frequency {}",
        arch::timer::frequency()
    );
    if let Err(refused) = walk {
        println!("entropy-bring-up-bench: walk stopped: {refused}");
    }
    print_words("after", &mut window);
    let Ok(up) = walk else {
        return "FAILED: the walk stopped";
    };
    if up.was_already_up() {
        return "FAILED: the walk found the TRNG already up, so the hold did not take";
    }

    let mut device = TrngWindow(trng.registers_physical_address);
    if let Err(e) = jh7110_entropy::sequence::bring_up(&mut device, ENTROPY_POLL_BOUND) {
        println!("entropy-bring-up-bench: entropy bring_up {e:?}");
        return "FAILED: jh7110_entropy's bring-up";
    }
    let bytes = match jh7110_entropy::sequence::generate(&mut device, ENTROPY_POLL_BOUND) {
        Ok(bytes) => bytes,
        Err(e) => {
            println!("entropy-bring-up-bench: entropy generate {e:?}");
            return "FAILED: jh7110_entropy's generation";
        }
    };
    crate::print!("entropy-bring-up-bench: bytes ");
    for b in bytes {
        crate::print!("{b:02x}");
    }
    println!();
    // A dead window reads one word everywhere; 32 equal bytes is that, not entropy.
    if bytes.iter().all(|&b| b == bytes[0]) {
        return "FAILED: 32 equal bytes";
    }
    "PASS: bring_up answered BringUp from a held reset, and jh7110_entropy read 32 bytes"
}
