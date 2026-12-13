//! The crate's host tests.
//!
//! Name: provisional, minted 2026-10-20 (UTC) by milestone/593-radon-watchdog.

use jh7110_clock_and_reset::ResetId;

use super::*;

const RADON: &[u8] = include_bytes!("../tests/fixtures/jh7110-watchdog-radon.dtb");
const MAINLINE: &[u8] = include_bytes!("../tests/fixtures/jh7110-watchdog-mainline.dtb");
const QEMU_RISCV64_VIRT: &[u8] = include_bytes!("../tests/fixtures/qemu-riscv64-virt.dtb");

/// The binding radon's firmware uses is not the upstream one, and its clocks and resets come from
/// two different provider nodes. Missing either would leave the watchdog unfound or gated.
#[test]
fn radons_vendor_node_gives_the_window_and_all_four_lines_through_clkgen_and_rstgen() {
    let tree = device_tree_blob::DeviceTreeBlob::from_bytes(RADON).unwrap();
    let found = discover(&tree).unwrap().unwrap();
    assert_eq!((found.base, found.size_bytes), (0x1307_0000, 0x1_0000));
    assert_eq!(found.compatible, COMPATIBLE_VENDOR);
    assert_eq!(
        found.clocks_and_resets.plan().steps(),
        &[
            Step::EnableClock(ClockId::new(123)),
            Step::EnableClock(ClockId::new(122)),
            Step::DeassertReset(ResetId::new(109)),
            Step::DeassertReset(ResetId::new(110)),
        ]
    );
    assert_eq!(found.clocks_and_resets.skipped, 0);
    assert!(!found.clocks_and_resets.truncated);
}

#[test]
fn mainlines_node_names_the_same_lines_through_syscrg() {
    let tree = device_tree_blob::DeviceTreeBlob::from_bytes(MAINLINE).unwrap();
    let found = discover(&tree).unwrap().unwrap();
    assert_eq!(found.base, 0x1307_0000);
    assert_eq!(found.compatible, COMPATIBLE_MAINLINE);
    assert_eq!(
        found.clocks_and_resets.plan().steps(),
        &[
            Step::EnableClock(ClockId::new(122)),
            Step::EnableClock(ClockId::new(123)),
            Step::DeassertReset(ResetId::new(109)),
            Step::DeassertReset(ResetId::new(110)),
        ]
    );
}

/// A step of another domain and a fifth SYS step are never stored, and each is said.
#[test]
fn a_step_of_another_domain_is_skipped_and_a_fifth_step_is_truncated() {
    use jh7110_clock_and_reset::Error;
    let system = |n| Ok(DeviceSpecifier::System(Step::EnableClock(ClockId::new(n))));
    let always_on = Ok(DeviceSpecifier::AlwaysOn(Step::EnableClock(ClockId::new(
        1,
    ))));
    let list: [Result<_, Error<()>>; 5] = [system(1), always_on, system(2), system(3), system(4)];
    let found = ClocksAndResets::from_specifiers(list.into_iter()).unwrap();
    assert_eq!(found.plan().steps().len(), 4);
    assert_eq!((found.skipped, found.truncated), (1, false));

    let five = (1..=5).map(system);
    let found = ClocksAndResets::from_specifiers::<()>(five).unwrap();
    assert_eq!(
        found.plan().steps(),
        (1..=4)
            .map(|n| Step::EnableClock(ClockId::new(n)))
            .collect::<Vec<_>>()
    );
    assert_eq!((found.skipped, found.truncated), (0, true));
}

/// No constant fallback: the soak must say NOT ARMED here rather than store to `0x1307_0000`.
#[test]
fn qemus_virt_board_has_no_watchdog_and_nothing_is_invented() {
    let tree = device_tree_blob::DeviceTreeBlob::from_bytes(QEMU_RISCV64_VIRT).unwrap();
    assert_eq!(discover(&tree).unwrap(), None);
}

/// **A watchdog whose `clocks` are not whole specifiers is passed over, not armed**: nothing the
/// list says is trusted. The fixture's list is cut by its last cell, a no-operation token in its
/// place.
#[test]
fn a_watchdog_with_a_partial_clock_list_is_passed_over() {
    let mut blob = MAINLINE.to_vec();
    let at = blob
        .windows(16)
        .position(|w| w[..4] == [0, 0, 0, 16] && w[12..16] == [0, 0, 0, 122])
        .expect("the fixture lists two clocks");
    blob[at + 3] = 12;
    blob[at + 20..at + 24].copy_from_slice(&[0, 0, 0, 4]);
    let tree = device_tree_blob::DeviceTreeBlob::from_bytes(&blob).unwrap();
    assert_eq!(discover(&tree).unwrap(), None);
}

/// A write before the unlock is silently dropped by the block, and a sequence that ends
/// unlocked leaves the timer open to any stray store.
#[test]
fn every_sequence_unlocks_first_and_locks_last() {
    for seq in [
        &arm_sequence(7)[..],
        &pet_sequence()[..],
        &disarm_sequence()[..],
    ] {
        assert_eq!(seq[0], UNLOCK);
        assert_eq!(seq[seq.len() - 1], RELOCK);
        assert!(
            !seq[1..seq.len() - 1]
                .iter()
                .any(|a| matches!(a, Access::Write { offset: LOCK, .. }))
        );
    }
}

#[test]
fn arming_stops_the_timer_before_loading_and_starts_it_last_with_reset_already_on() {
    let seq = arm_sequence(0x1234);
    let at = |want: Access| seq.iter().position(|&a| a == want).unwrap();
    let stop = at(Access::Clear {
        offset: CONTROL,
        mask: CONTROL_ENABLE,
    });
    let reset_on = at(Access::Set {
        offset: CONTROL,
        mask: CONTROL_RESET_ENABLE,
    });
    let clear = at(CLEAR_INTERRUPT);
    let load = at(Access::Write {
        offset: LOAD,
        value: 0x1234,
    });
    let start = at(Access::Set {
        offset: CONTROL,
        mask: CONTROL_ENABLE,
    });
    // A stale interrupt left set would make the very first zero the resetting one.
    assert!(stop < clear && clear < load && load < start);
    assert!(reset_on < start);
}

/// The offsets, key and control bits as NetBSD's `jh7110_wdt.c` (revision 1.1) and Arm's `SP805`
/// manual give them: only a literal here pins them, since every sequence reads the constants.
#[test]
fn register_layout_matches_the_driver_and_the_arm_manual() {
    assert_eq!(
        (LOAD, VALUE, CONTROL, INTERRUPT_CLEAR, WDOGMIS, LOCK),
        (0x000, 0x004, 0x008, 0x00c, 0x014, 0xc00)
    );
    assert_eq!(UNLOCK_KEY, 0x1acc_e551);
    assert_eq!((CONTROL_ENABLE, CONTROL_RESET_ENABLE), (1, 2));
}

#[test]
fn a_pet_clears_the_interrupt_so_a_first_expiry_does_not_carry_into_a_reset() {
    assert_eq!(pet_sequence()[1], CLEAR_INTERRUPT);
}

/// The clear alone reloads the counter from `LOAD` (`SP805`), so a pet writes nothing else, and
/// above all not `LOAD`, which `arm_sequence` alone sets.
#[test]
fn a_pet_is_the_unlock_the_clear_and_the_relock_and_nothing_else() {
    assert_eq!(pet_sequence(), [UNLOCK, CLEAR_INTERRUPT, RELOCK]);
}

#[test]
fn sixty_seconds_is_two_counts_of_thirty_at_the_oscillator() {
    let load = load_for(60, CORE_CLOCK_HERTZ).unwrap();
    assert_eq!(load, 720_000_000);
    assert_eq!(reset_after_tenths(load, CORE_CLOCK_HERTZ), 600);
}

#[test]
fn the_longest_reset_is_about_357_seconds_and_longer_is_refused() {
    assert_eq!(maximum_reset_after_seconds(CORE_CLOCK_HERTZ), 357);
    assert!(load_for(357, CORE_CLOCK_HERTZ).is_some());
    assert_eq!(load_for(358, CORE_CLOCK_HERTZ), None);
    assert_eq!(load_for(0, CORE_CLOCK_HERTZ), None);
}

/// The failure the measurement exists for: a gated core clock reads a frozen count, and arming
/// it would print ARMED over a timer that can never fire.
#[test]
fn a_halted_or_reloaded_counter_measures_zero_and_is_refused() {
    assert_eq!(measured_hertz(5_000, 5_000, 400_000, 4_000_000), 0);
    assert_eq!(measured_hertz(5_000, 6_000, 400_000, 4_000_000), 0);
    assert!(!rate_agrees(0, CORE_CLOCK_HERTZ));
}

/// A rate past `u64::MAX` saturates; truncating it to 64 bits would answer a small, wrong rate.
#[test]
fn a_rate_past_the_largest_answers_the_largest() {
    assert_eq!(measured_hertz(u32::MAX, 0, 1, u64::MAX), u64::MAX);
    assert_eq!(measured_hertz(2, 0, 1, 1 << 63), u64::MAX);
}

#[test]
fn a_counter_on_the_oscillator_agrees_and_one_on_half_of_it_does_not() {
    // 100 ms of radon's 4 MHz timer.
    let at = |ticks: u32| measured_hertz(720_000_000, 720_000_000 - ticks, 400_000, 4_000_000);
    assert_eq!(at(2_400_000), 24_000_000);
    assert!(rate_agrees(at(2_400_000), CORE_CLOCK_HERTZ));
    assert!(rate_agrees(at(2_350_000), CORE_CLOCK_HERTZ));
    assert!(!rate_agrees(at(1_200_000), CORE_CLOCK_HERTZ));
}

/// Comparing a sequence against `RELOCK` cannot catch a `RELOCK` that writes the key itself,
/// which would leave the watchdog unlocked after every sequence.
#[test]
fn relocking_writes_something_other_than_the_key() {
    let Access::Write { offset, value } = disarm_sequence()[2] else {
        panic!("the last access is not a store");
    };
    assert_eq!(offset, LOCK);
    assert_ne!(value, UNLOCK_KEY);
}

/// `SP805`'s `INTEN` at bit 0 and `RESEN` at bit 1, as NetBSD's `jh7110_wdt.c` has them. With the
/// reset bit wrong, the arm sequence sets nothing that resets and the wedge is never recovered.
#[test]
fn the_control_bits_put_enable_at_bit_0_and_reset_at_bit_1() {
    assert_eq!((CONTROL_ENABLE, CONTROL_RESET_ENABLE), (0b01, 0b10));
}

/// At a 1 Hz clock, `2 * u32::MAX` seconds is exactly a full register.
#[test]
fn the_largest_count_the_register_holds_is_accepted() {
    let full = 2 * u64::from(u32::MAX);
    assert_eq!(load_for(full, 1), Some(u32::MAX));
    assert_eq!(load_for(full + 2, 1), None);
}

/// A counter on a faster clock than the count assumes resets early, before the soak has stalled.
#[test]
fn a_counter_running_fast_is_refused_too() {
    assert!(!rate_agrees(2 * CORE_CLOCK_HERTZ, CORE_CLOCK_HERTZ));
    assert!(!rate_agrees(
        CORE_CLOCK_HERTZ + CORE_CLOCK_HERTZ / 10,
        CORE_CLOCK_HERTZ
    ));
}
