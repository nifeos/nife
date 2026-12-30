//! The JH7110's clock and reset generator, the kernel's own volatile half: what the kernel's PCI
//! Express root port and its watchdog need to turn their clocks on.
//!
//! The `jh7110_clock_and_reset` crate owns the offsets, bit positions, bring-up plan and device-tree
//! query, host-tested and pointer-free. This walks a plan it is handed against a window it is handed
//! and reports what the hardware said. It reaches into no kernel global (§4 (kernel shape)). Every
//! device a userspace driver serves asks the clock and reset server instead
//! (`user::jh7110_clock_and_reset_service`); the kernel keeps this walk for what it brings up
//! before that server exists: the PCI Express root port (milestone 163 (the JH7110's PCIe root
//! complex)), and its own watchdog (milestone 593 (a wedged kernel resets itself)), which the
//! soak's supervisor pets from the kernel. See nifeos/record:notes/jh7110-clock-and-reset.md.
//!
//! # SAFETY
//!
//! [`bring_up`] stores inside whatever window it is given, and the pure crate's fallback can name
//! `0x1023_0000` on a machine with nothing there. The caller must establish that the machine is a
//! JH7110 first; `memory::jh7110_clock_and_reset` records a region only when the tree names a CRG
//! or a JH7110 TRNG, and `memory::jh7110_pci_express` and `memory::jh7110_watchdog` only when the
//! tree names their own nodes, so QEMU's `virt` never reaches this driver.

use jh7110_clock_and_reset::{
    CLOCK_ENABLE, ClockWord, Domain, Plan, Step, WindowLocation, is_deasserted,
};
use memory_address_kinds::PhysicalMemoryAddress;

use crate::arch::mmu::phys_to_virt;

/// How many `EnableClock` steps a report keeps words for. Two is what the TRNG needs; four is
/// slack for the next device, and a plan with more simply stops recording rather than growing the
/// report, which is what [`BringUpReport::truncated`] says out loud.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset`, which no longer holds it, with
/// [`BringUpReport`]; considered: keeping the crate's spelling.
pub const MAXIMUM_RECORDED_CLOCKS: usize = 4;

/// What the hardware said, in enough detail that a log of it is diagnosable without a second trip
/// to the machine.
///
/// **The `before` words are the load-bearing ones.** If the clocks read back already enabled and
/// the reset already released, then a gated clock or a held reset was not the cause, and an
/// all-zero TRNG register window has some other one. That is the outcome a first
/// bring-up most needs to be able to tell apart, and only a before-and-after can tell it.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset`, which no longer holds it, since
/// [`bring_up`] is its one writer; considered: keeping the crate's spelling, and the clock and
/// reset server's `Counts`, which the wire's summary fixes the shape of and which keeps no words.
#[derive(Clone, Copy, Debug, Default)]
pub struct BringUpReport {
    /// Each `EnableClock` step's word as it read *before* anything was written, in plan order.
    pub clock_before: [u32; MAXIMUM_RECORDED_CLOCKS],
    /// The same words read back *after* the enable bit was stored.
    pub clock_after: [u32; MAXIMUM_RECORDED_CLOCKS],
    /// How many entries of the two arrays above are meaningful.
    pub clocks: usize,
    /// True when the plan had more clock steps than [`MAXIMUM_RECORDED_CLOCKS`]. They were still
    /// performed; only the recording stopped.
    pub truncated: bool,
    /// The reset-assert word as it read *before* the plan's last `DeassertReset` step wrote it.
    /// Zero when the plan had none, which [`BringUpReport::had_reset`] distinguishes from a real zero.
    pub reset_assert_before: u32,
    /// The same word read back after the step's bit was cleared.
    pub reset_assert_after: u32,
    /// The status word as the poll last saw it. A set bit means out of reset; see
    /// [`is_deasserted`], whose doc records why that sense is the opposite of what the name
    /// suggests.
    pub reset_status_after: u32,
    /// True when the plan contained a `DeassertReset` at all, so a reader can tell "no reset in
    /// this plan" from "a reset whose registers all read zero".
    pub had_reset: bool,
    /// True when the status word said the line was out of reset before the poll gave up.
    pub released: bool,
    /// How many status reads the deassert took. A count equal to the caller's poll limit means the
    /// line never came out.
    pub polls: u32,
    /// Steps whose identifier this domain rejected, whose word is outside the window, or whose
    /// parent is too wide for the field, which would mean the plan, the domain and the window
    /// disagree: a programming error or a bad tree, not a hardware condition. Nonzero here
    /// invalidates the rest.
    pub rejected: usize,
    /// How many `DeassertReset` steps the plan took. The fields above describe the last of them;
    /// this and [`BringUpReport::resets_released`] cover a plan with more than one (`gmac0`'s
    /// has two).
    pub resets: u32,
    /// How many of those read as released before the poll gave up.
    pub resets_released: u32,
    /// The last `SelectParent` step's clock word before it was written, and
    /// [`BringUpReport::select_parent_after`] the word read back. Both zero when the plan had none, which
    /// [`BringUpReport::had_select_parent`] distinguishes.
    pub select_parent_before: u32,
    /// See [`BringUpReport::select_parent_before`].
    pub select_parent_after: u32,
    /// True when the plan contained a `SelectParent`.
    pub had_select_parent: bool,
}

impl BringUpReport {
    /// **Did every reset step read as released?** True for a plan with none.
    ///
    /// Name: provisional. Moved with the type; considered: keeping the crate's spelling.
    #[must_use]
    #[cfg_attr(not(any(soak_watchdog, test)), allow(dead_code))] // only the soak reads it
    pub fn all_resets_are_released(&self) -> bool {
        self.resets_released == self.resets
    }

    /// **Did every clock this plan named read its enable bit back?** A clock that does not is a
    /// window with nothing behind it, or a base address that is not this controller.
    ///
    /// Name: provisional. Moved with the type; considered: keeping the crate's spelling.
    #[must_use]
    #[cfg_attr(not(any(soak_watchdog, test)), allow(dead_code))] // only the soak reads it
    pub fn has_clocks_running(&self) -> bool {
        self.clocks > 0
            && self.clock_after[..self.clocks]
                .iter()
                .all(|&w| ClockWord::from_bits(w).is_enabled())
    }

    /// **Was the device already up before this ran?** True when every recorded clock was enabled
    /// and, if the plan had a reset, the plan's last reset was already released. A plan with two
    /// resets is judged by the last alone; [`BringUpReport::all_resets_are_released`] counts them
    /// all. See the type's own doc for why this is the question a first bring-up asks first.
    ///
    /// Name: provisional. Moved with the type; considered: keeping the crate's spelling.
    #[must_use]
    pub fn was_already_up(&self) -> bool {
        let clocks = self.clocks > 0
            && self.clock_before[..self.clocks]
                .iter()
                .all(|&w| ClockWord::from_bits(w).is_enabled());
        clocks && (!self.had_reset || self.reset_assert_before & self.reset_mask() == 0)
    }

    /// The bit the reset step used, recoverable from the two assert words. Zero when there was no
    /// reset step or when the bit was already clear, which is why `was_already_up` reads the
    /// before-word rather than trusting this alone.
    const fn reset_mask(&self) -> u32 {
        self.reset_assert_before ^ self.reset_assert_after
    }
}

/// How many times [`bring_up`] reads the status word before giving up on a deassert.
///
/// An iteration count, not a duration, because no calibrated delay exists this early (Linux polls
/// with a 1000 µs timeout); recorded in `nifeos/record:notes/jh7110-clock-and-reset.md`'s `BUGS`. A million reads
/// is far longer than the hardware needs and far shorter than a hung boot.
const POLL_LIMIT: u32 = 1_000_000;

/// Run `plan` against the clock-and-reset window at `location`, through the direct map. `domain`
/// and `location` are the plan's own, by their type. An identifier past the domain's end, or a word
/// that is not whole inside the window, counts as `rejected` rather than storing. Idempotent, since
/// firmware may have done some of it.
///
/// # Safety
///
/// `location`'s whole window must be mapped device-typed in the direct map and belong to a JH7110
/// clock-and-reset generator (see the module's `SAFETY`).
pub unsafe fn bring_up<D>(
    location: &WindowLocation<D>,
    domain: &Domain<D>,
    plan: Plan<'_, D>,
) -> BringUpReport {
    let mut report = BringUpReport::default();

    for step in plan.steps() {
        match *step {
            Step::EnableClock(index) => {
                let Some(address) = domain.clock_physical_address(location, index) else {
                    report.rejected += 1;
                    continue;
                };
                let reg = phys_to_virt(PhysicalMemoryAddress::new(address)).get() as *mut u32;
                // SAFETY: the window is device-mapped per this function's contract, and
                // `clock_physical_address` returned `Some`, so the word is aligned and whole in it.
                let before = unsafe { core::ptr::read_volatile(reg) };
                // SAFETY: as above. A read-modify-write of a word this controller dedicates to
                // one clock, so there is no neighbouring field to preserve beyond what the
                // read already carries.
                unsafe { core::ptr::write_volatile(reg, before | CLOCK_ENABLE) };
                // SAFETY: as above. Read back rather than assumed: a window with nothing behind
                // it accepts the store and reads zero, and that is the case this exists to catch.
                let after = unsafe { core::ptr::read_volatile(reg) };
                if report.clocks < MAXIMUM_RECORDED_CLOCKS {
                    report.clock_before[report.clocks] = before;
                    report.clock_after[report.clocks] = after;
                    report.clocks += 1;
                } else {
                    report.truncated = true;
                }
            }
            Step::SelectParent { clock, parent } => {
                let Some(address) = domain.clock_physical_address(location, clock) else {
                    report.rejected += 1;
                    continue;
                };
                let reg = phys_to_virt(PhysicalMemoryAddress::new(address)).get() as *mut u32;
                // SAFETY: as `EnableClock`: a mapped device window per this function's contract,
                // and `clock_physical_address` found the word whole inside it.
                let before = unsafe { core::ptr::read_volatile(reg) };
                // A parent wider than the multiplexer field is refused and nothing is stored.
                let Ok(word) = ClockWord::from_bits(before).with_parent(parent) else {
                    report.rejected += 1;
                    continue;
                };
                // SAFETY: as above. A read-modify-write of this clock's own word, replacing only
                // the parent field (`ClockWord::with_parent`), so the enable bit and divider are
                // kept.
                unsafe { core::ptr::write_volatile(reg, word.to_bits()) };
                // SAFETY: as above; read back, for `EnableClock`'s reason.
                report.select_parent_after = unsafe { core::ptr::read_volatile(reg) };
                report.select_parent_before = before;
                report.had_select_parent = true;
            }
            Step::DeassertReset(id) => {
                let Some(bit) = domain.reset_bit_physical_addresses(location, id) else {
                    report.rejected += 1;
                    continue;
                };
                let assert = phys_to_virt(PhysicalMemoryAddress::new(bit.assert_physical_address))
                    .get() as *mut u32;
                let status = phys_to_virt(PhysicalMemoryAddress::new(bit.status_physical_address))
                    .get() as *const u32;
                // SAFETY: the window is device-mapped per this function's contract, and
                // `reset_bit_physical_addresses` returned `Some`, so both words are whole inside it.
                let before = unsafe { core::ptr::read_volatile(assert) };
                // SAFETY: as above. A read-modify-write, and it must be one: this word holds up
                // to 32 resets and clobbering it would release or hold every other line in the
                // domain. Two programs write it: this walk, whose callers (the PCI Express
                // root port's bring-up and the soak's watchdog) both run on the boot thread, and
                // the clock and reset server, which stores only while it answers a call and whose
                // every caller is a starter on that same boot thread (`user::jh7110_clock_and_reset_service`). The boot thread is in one of
                // the two at a time, so the read and the write cannot be separated by another
                // writer.
                unsafe { core::ptr::write_volatile(assert, before & !bit.mask) };
                let mut polls = 0;
                let mut seen;
                loop {
                    // SAFETY: as above; a read of the status word inside the window.
                    seen = unsafe { core::ptr::read_volatile(status) };
                    polls += 1;
                    if is_deasserted(seen, bit.mask) || polls >= POLL_LIMIT {
                        break;
                    }
                }
                // SAFETY: as above.
                report.reset_assert_after = unsafe { core::ptr::read_volatile(assert) };
                report.reset_assert_before = before;
                report.reset_status_after = seen;
                report.released = is_deasserted(seen, bit.mask);
                report.polls = polls;
                report.had_reset = true;
                report.resets += 1;
                report.resets_released += u32::from(report.released);
            }
            // A step this driver predates is never stored through; the report says it was refused.
            _ => report.rejected += 1,
        }
    }

    report
}

/// The report's questions, moved here from `jh7110_clock_and_reset` with the type. Pure logic over
/// plain words: nothing here touches a register.
#[cfg(test)]
mod tests {
    use super::*;

    /// The TRNG's reset line in the system top group, the bit these reports are about.
    const RESET_BIT: u32 =
        jh7110_clock_and_reset::SYSTEM_TOP_GROUP_RESET_SECURITY_ADVANCED_HIGH_PERFORMANCE_BUS
            .index();

    #[test_case]
    fn a_report_of_zeros_is_not_a_report_of_success() {
        // This is the shape of a first bring-up on a VisionFive 2, one level up: a window with nothing behind it accepts
        // every store and reads back zero, so `has_clocks_running` must be false on the *after*
        // words rather than on the fact that the writes returned.
        let dead = BringUpReport {
            clocks: 2,
            had_reset: true,
            ..BringUpReport::default()
        };
        assert!(!dead.has_clocks_running());
        assert!(!dead.was_already_up());
        assert!(!dead.released);
    }

    #[test_case]
    fn a_report_with_no_clock_steps_claims_nothing() {
        // `clocks: 0` must not read as "all zero of my clocks are running", which is what a bare
        // `.iter().all()` would say. A plan that enabled nothing has proven nothing.
        assert!(!BringUpReport::default().has_clocks_running());
        assert!(!BringUpReport::default().was_already_up());
    }

    #[test_case]
    fn clocks_running_does_not_imply_already_up_while_the_reset_is_still_asserted() {
        // Every existing "clocks true" fixture also has the reset already released, so the
        // `!self.had_reset || ...` clause in `was_already_up` never gets to matter: had_reset is
        // true and the release check is true, and deleting the `!` leaves that OR true either
        // way. Force the reset bit still SET in `reset_assert_before` (not yet deasserted) so the
        // real answer is false and only the reset half of the OR can produce it.
        let clocked_but_held = BringUpReport {
            clock_before: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
            clock_after: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
            clocks: 2,
            had_reset: true,
            reset_assert_before: 1 << RESET_BIT,
            reset_assert_after: 0,
            ..BringUpReport::default()
        };
        assert!(clocked_but_held.has_clocks_running());
        assert!(
            !clocked_but_held.was_already_up(),
            "the reset bit was still asserted before this ran"
        );
    }

    #[test_case]
    fn an_unrelated_bit_in_the_before_word_does_not_defeat_the_release_check() {
        // Complements the test above: here the target reset bit IS already clear (so the real
        // answer is true), but `reset_assert_before` carries an unrelated bit the mask does not
        // cover. `&` ignores it; `|` does not, which is what this catches.
        let released_with_noise = BringUpReport {
            clock_before: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
            clock_after: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
            clocks: 2,
            had_reset: true,
            reset_assert_before: 0x8000,
            reset_assert_after: 0x8000 ^ (1 << RESET_BIT),
            ..BringUpReport::default()
        };
        assert_eq!(released_with_noise.reset_mask(), 1 << RESET_BIT);
        assert!(
            released_with_noise.was_already_up(),
            "the target bit was already clear; the noise bit must not matter"
        );
    }

    #[test_case]
    fn reset_mask_recovers_the_bit_that_changed_between_the_two_assert_words() {
        let r = BringUpReport {
            reset_assert_before: 0b1010,
            reset_assert_after: 0b0010,
            ..BringUpReport::default()
        };
        assert_eq!(
            r.reset_mask(),
            0b1000,
            "the bit that differs, not 0 or 1 or their union"
        );
    }

    #[test_case]
    fn the_firmware_having_already_done_it_is_a_distinguishable_outcome() {
        // The one result that would refute the premise that the clocks were gated: the clocks were
        // already on and the reset already released before anything here ran, so the TRNG's zeros have
        // some other cause. A log of a bring-up has to be able to say this, which is why the report
        // keeps `before` words at all.
        let up = BringUpReport {
            clock_before: [CLOCK_ENABLE | 4, CLOCK_ENABLE | 4, 0, 0],
            clock_after: [CLOCK_ENABLE | 4, CLOCK_ENABLE | 4, 0, 0],
            clocks: 2,
            had_reset: true,
            reset_assert_before: 0,
            reset_assert_after: 0,
            reset_status_after: 1 << RESET_BIT,
            released: true,
            polls: 1,
            ..BringUpReport::default()
        };
        assert!(up.has_clocks_running());
        assert!(up.was_already_up());
    }

    #[test_case]
    fn a_device_this_run_actually_started_is_not_reported_as_already_up() {
        let started = BringUpReport {
            clock_before: [0, 0, 0, 0],
            clock_after: [CLOCK_ENABLE, CLOCK_ENABLE, 0, 0],
            clocks: 2,
            had_reset: true,
            reset_assert_before: 1 << RESET_BIT,
            reset_assert_after: 0,
            reset_status_after: 1 << RESET_BIT,
            released: true,
            polls: 3,
            ..BringUpReport::default()
        };
        assert!(started.has_clocks_running());
        assert!(!started.was_already_up(), "this run is what turned it on");
    }

    /// `all_resets_are_released` compares the two counts, so a plan with one reset that read back still
    /// asserted is not released, and a plan with no reset step is (vacuously) released.
    #[test_case]
    fn all_resets_are_released_counts_the_released_against_the_planned() {
        assert!(BringUpReport::default().all_resets_are_released());
        let one_of_two = BringUpReport {
            resets: 2,
            resets_released: 1,
            ..BringUpReport::default()
        };
        assert!(!one_of_two.all_resets_are_released());
        let both = BringUpReport {
            resets: 2,
            resets_released: 2,
            ..BringUpReport::default()
        };
        assert!(both.all_resets_are_released());
    }
}
