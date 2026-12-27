//! The JH7110's watchdog for an unattended board check (feature `self_reset`): armed on entry, pet
//! on every record, and armed short when the run ends, so the board resets into its netboot script
//! whether the checks finish or hang. Both JH7110 board-check payloads depend on this crate, and the
//! kernel's storage bench self-reset builds the same `jh7110_watchdog` crate.
//!
//! A reset this way is not a power cycle. Blocks a check reads "as found" may hold what the run
//! before left, so a result that depends on reset state comes from a run after power-on.
//!
//! Name: provisional.

#![cfg_attr(not(test), no_std)]

use core::sync::atomic::{AtomicUsize, Ordering};

use jh7110_clock_and_reset::{
    CLOCK_ENABLE, SYSTEM, SYSTEM_CLOCK_WATCHDOG_TIMER_ADVANCED_PERIPHERAL_BUS,
    SYSTEM_CLOCK_WATCHDOG_TIMER_CORE, SYSTEM_RESET_WATCHDOG_TIMER_ADVANCED_PERIPHERAL_BUS,
    SYSTEM_RESET_WATCHDOG_TIMER_CORE, SYSTEM_WINDOW, Step, System,
};
use jh7110_watchdog::{Access, CORE_CLOCK_HERTZ};

/// Silence this long resets the board.
const HANG_SECONDS: u64 = 300;
/// The wait after the last record, long enough for the UART (universal asynchronous
/// receiver-transmitter) to drain.
const END_SECONDS: u64 = 2;

/// The block's window on a JH7110, and the SYS (system) clocks and resets its mainline tree node
/// names, for a tree the watchdog crate does not accept.
const FALLBACK_BASE: u64 = 0x1307_0000;
const FALLBACK_STEPS: [Step<System>; 4] = [
    Step::EnableClock(SYSTEM_CLOCK_WATCHDOG_TIMER_ADVANCED_PERIPHERAL_BUS),
    Step::EnableClock(SYSTEM_CLOCK_WATCHDOG_TIMER_CORE),
    Step::DeassertReset(SYSTEM_RESET_WATCHDOG_TIMER_ADVANCED_PERIPHERAL_BUS),
    Step::DeassertReset(SYSTEM_RESET_WATCHDOG_TIMER_CORE),
];

/// The watchdog's physical base once it is armed, zero before. Paging is off, so it is the address.
static BASE: AtomicUsize = AtomicUsize::new(0);

/// The 32-bit words the watchdog and its SYS registers live in, abstracted so the host tests can
/// back them with an in-memory window.
trait Words {
    /// Read the word at `physical_address`.
    fn read(&mut self, physical_address: u64) -> u32;
    /// Write `value` to the word at `physical_address`.
    fn write(&mut self, physical_address: u64, value: u32);
}

/// The bare-metal board's physical words: volatile accesses through paging-off addresses.
struct Board;

impl Words for Board {
    fn read(&mut self, physical_address: u64) -> u32 {
        // SAFETY: the caller names a physical device register, reached with paging off.
        unsafe { core::ptr::read_volatile(physical_address as *const u32) }
    }

    fn write(&mut self, physical_address: u64, value: u32) {
        // SAFETY: as `read`.
        unsafe { core::ptr::write_volatile(physical_address as *mut u32, value) }
    }
}

fn walk<W: Words>(words: &mut W, base: u64, sequence: &[Access]) {
    for access in sequence {
        match *access {
            Access::Write { offset, value } => words.write(base + u64::from(offset), value),
            Access::Set { offset, mask } => {
                let physical_address = base + u64::from(offset);
                let word = words.read(physical_address);
                words.write(physical_address, word | mask);
            }
            Access::Clear { offset, mask } => {
                let physical_address = base + u64::from(offset);
                let word = words.read(physical_address);
                words.write(physical_address, word & !mask);
            }
        }
    }
}

fn arm_for<W: Words>(words: &mut W, base: u64, seconds: u64) -> bool {
    let Ok(load) = jh7110_watchdog::load_for(seconds, CORE_CLOCK_HERTZ) else {
        return false;
    };
    walk(words, base, &jh7110_watchdog::arm_sequence(load));
    true
}

fn enable_and_release<W: Words>(words: &mut W, plan: &[Step<System>]) -> bool {
    let location = SYSTEM_WINDOW.fallback();
    for step in plan {
        match *step {
            Step::EnableClock(clock) => {
                let Some(physical_address) = SYSTEM.clock_physical_address(&location, clock) else {
                    return false;
                };
                let word = words.read(physical_address);
                words.write(physical_address, word | CLOCK_ENABLE);
            }
            Step::DeassertReset(reset) => {
                let Some(line) = SYSTEM.reset_bit_physical_addresses(&location, reset) else {
                    return false;
                };
                let word = words.read(line.assert_physical_address);
                words.write(line.assert_physical_address, word & !line.mask);
            }
            _ => return false,
        }
    }
    true
}

/// Arm the watchdog over `words`. Answers the source and base, or `("none", 0)`.
///
/// # Safety
///
/// `device_tree` must be the physical address of a valid device tree blob that `booti` passed in
/// `a1`, the hart must run with paging off, and the machine must be a JH7110 (or its tree name the
/// watchdog). This dereferences that address and writes the fixed SYS clock and reset registers
/// and the watchdog window its discovery answers.
unsafe fn arm_with<W: Words, F: Fn() -> u64>(
    words: &mut W,
    device_tree: u64,
    ticks: F,
) -> (&'static str, u64) {
    // SAFETY: `booti` passes the blob's physical address and paging is off; `from_pointer` checks
    // the magic before it trusts the length.
    let tree = unsafe { device_tree_blob::DeviceTreeBlob::from_pointer(device_tree as *const u8) };
    let found = tree
        .ok()
        .and_then(|t| jh7110_watchdog::discover(&t).ok().flatten());
    let (source, base, plan) = match &found {
        Some(f) => (
            "tree",
            f.base_physical_address(),
            f.clocks_and_resets().plan().steps(),
        ),
        None => ("fallback", FALLBACK_BASE, &FALLBACK_STEPS[..]),
    };
    if !enable_and_release(words, plan) {
        return ("none", 0);
    }
    if !arm_for(words, base, HANG_SECONDS) || !counting(words, base, ticks) {
        return ("none", 0);
    }
    (source, base)
}

/// Start the watchdog's clocks and arm it. Answers where the description came from, `tree` or
/// `fallback`, or `none` if the counter is not running, which leaves the run unguarded.
///
/// # Safety
///
/// `device_tree` must be the physical address of a valid device tree blob that `booti` passed in
/// `a1`, the hart must run with paging off, and the machine must be a JH7110 (or its tree name the
/// watchdog). This dereferences that address and writes the fixed SYS clock and reset registers
/// and the watchdog window its discovery answers.
///
/// Name: provisional.
pub unsafe fn arm(device_tree: u64, ticks: fn() -> u64) -> &'static str {
    let mut board = Board;
    // SAFETY: `booti` passes the device tree's physical address in `a1` and the hart runs with
    // paging off.
    let (source, base) = unsafe { arm_with(&mut board, device_tree, ticks) };
    if base != 0 {
        BASE.store(base as usize, Ordering::Relaxed);
    }
    source
}

/// Whether the count goes down, read twice about a thousand ticks of the `time` CSR (control and
/// status register) apart.
fn counting<W: Words>(words: &mut W, base: u64, ticks: impl Fn() -> u64) -> bool {
    let count = base + u64::from(jh7110_watchdog::REMAINING_COUNT_REGISTER);
    let first = words.read(count);
    let start = ticks();
    while ticks() - start < 1_000 {}
    let second = words.read(count);
    second < first
}

/// Restart the count. Nothing before `arm` succeeds.
///
/// Name: provisional.
pub fn pet() {
    let mut board = Board;
    let base = BASE.load(Ordering::Relaxed);
    if base != 0 {
        walk(&mut board, base as u64, &jh7110_watchdog::pet_sequence());
    }
}

/// The run is over: reset in `END_SECONDS`, if the watchdog was ever armed.
///
/// Name: provisional.
pub fn reset_soon() {
    let mut board = Board;
    let base = BASE.swap(0, Ordering::Relaxed);
    if base != 0 {
        arm_for(&mut board, base as u64, END_SECONDS);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use std::vec::Vec;

    use jh7110_clock_and_reset::{ClockId, ResetId};
    use jh7110_watchdog::{
        CONTROL_ENABLE, CONTROL_REGISTER, CONTROL_RESET_ENABLE, INTERRUPT_CLEAR_REGISTER,
        LOCK_REGISTER, RELOAD_COUNT_REGISTER, REMAINING_COUNT_REGISTER, UNLOCK_KEY,
    };

    use super::*;

    type Memory = Rc<RefCell<BTreeMap<u64, u32>>>;

    struct FakeWords {
        memory: Memory,
    }

    impl FakeWords {
        fn new() -> (Self, Memory) {
            let memory = Rc::new(RefCell::new(BTreeMap::new()));
            (
                Self {
                    memory: Rc::clone(&memory),
                },
                memory,
            )
        }
    }

    impl Words for FakeWords {
        fn read(&mut self, physical_address: u64) -> u32 {
            self.memory
                .borrow()
                .get(&physical_address)
                .copied()
                .unwrap_or(0)
        }

        fn write(&mut self, physical_address: u64, value: u32) {
            self.memory.borrow_mut().insert(physical_address, value);
        }
    }

    fn cells(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    fn tree_with_node(name: &[u8], properties: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut strings = Vec::new();
        let mut structure = Vec::new();
        let push = |v: &mut Vec<u8>, w: u32| v.extend_from_slice(&w.to_be_bytes());
        let pad = |v: &mut Vec<u8>| v.resize(v.len().next_multiple_of(4), 0);
        let mut property = |st: &mut Vec<u8>, key: &[u8], value: &[u8]| {
            let offset = u32::try_from(strings.len()).unwrap();
            strings.extend_from_slice(key);
            strings.push(0);
            push(st, 3);
            push(st, u32::try_from(value.len()).unwrap());
            push(st, offset);
            st.extend_from_slice(value);
            pad(st);
        };
        push(&mut structure, 1);
        push(&mut structure, 0);
        property(&mut structure, b"#address-cells", &cells(&[2]));
        property(&mut structure, b"#size-cells", &cells(&[2]));
        push(&mut structure, 1);
        structure.extend_from_slice(name);
        structure.push(0);
        pad(&mut structure);
        for (key, value) in properties {
            property(&mut structure, key, value);
        }
        for token in [2, 2, 9] {
            push(&mut structure, token);
        }
        let structure_offset = 40 + 16;
        let strings_offset = structure_offset + structure.len();
        let total = strings_offset + strings.len();
        let mut out = Vec::new();
        for word in [
            0xd00d_feed,
            total,
            structure_offset,
            strings_offset,
            40,
            17,
            16,
            0,
            strings.len(),
            structure.len(),
        ] {
            push(&mut out, u32::try_from(word).unwrap());
        }
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(&structure);
        out.extend_from_slice(&strings);
        out
    }

    fn assert_armed(memory: &Memory, base: u64, seconds: u64) {
        let memory = memory.borrow();
        let load = jh7110_watchdog::load_for(seconds, CORE_CLOCK_HERTZ).unwrap();
        assert_eq!(
            memory
                .get(&(base + u64::from(RELOAD_COUNT_REGISTER)))
                .copied(),
            Some(load)
        );
        assert_eq!(
            memory.get(&(base + u64::from(CONTROL_REGISTER))).copied(),
            Some(CONTROL_ENABLE | CONTROL_RESET_ENABLE)
        );
        assert_eq!(
            memory
                .get(&(base + u64::from(INTERRUPT_CLEAR_REGISTER)))
                .copied(),
            Some(1)
        );
        assert_eq!(
            memory.get(&(base + u64::from(LOCK_REGISTER))).copied(),
            Some(!UNLOCK_KEY)
        );
    }

    fn falling_ticks(memory: &Memory, count_physical_address: u64) -> impl Fn() -> u64 {
        let memory = Rc::clone(memory);
        let calls = Rc::new(Cell::new(0u32));
        move || {
            let call = calls.get();
            calls.set(call + 1);
            match call {
                0 => 0,
                1 => {
                    memory.borrow_mut().insert(count_physical_address, 5);
                    1_000
                }
                _ => panic!("ticks called past its expected count"),
            }
        }
    }

    #[test]
    fn walk_writes_sets_and_clears_words() {
        let (mut words, memory) = FakeWords::new();
        let base = 0x1307_0000u64;
        let write_offset = 0x10u32;
        let word_offset = 0x20u32;
        let word_physical_address = base + u64::from(word_offset);
        memory
            .borrow_mut()
            .insert(word_physical_address, 0xa5a5_00f0);
        walk(
            &mut words,
            base,
            &[Access::Write {
                offset: write_offset,
                value: 0x0000_0005,
            }],
        );
        assert_eq!(
            memory
                .borrow()
                .get(&(base + u64::from(write_offset)))
                .copied(),
            Some(0x0000_0005)
        );
        walk(
            &mut words,
            base,
            &[Access::Set {
                offset: word_offset,
                mask: 0x0000_00ff,
            }],
        );
        assert_eq!(
            memory.borrow().get(&word_physical_address).copied(),
            Some(0xa5a5_00ff)
        );
        walk(
            &mut words,
            base,
            &[Access::Clear {
                offset: word_offset,
                mask: 0x0000_0f0f,
            }],
        );
        assert_eq!(
            memory.borrow().get(&word_physical_address).copied(),
            Some(0xa5a5_00f0)
        );
    }

    #[test]
    fn arm_for_writes_the_arm_sequence_and_refuses_unusable_times() {
        let (mut words, memory) = FakeWords::new();
        let base = 0x1307_0000u64;
        assert!(!arm_for(&mut words, base, 0));
        assert!(!arm_for(&mut words, base, u64::MAX));
        assert!(memory.borrow().is_empty());
        assert!(arm_for(&mut words, base, 1));
        assert_armed(&memory, base, 1);
    }

    fn run_counting(initial: u32, after: u32, script: &[u64]) -> (bool, u32) {
        let base = 0x1307_0000u64;
        let count_physical_address = base + u64::from(REMAINING_COUNT_REGISTER);
        let (mut words, memory) = FakeWords::new();
        memory.borrow_mut().insert(count_physical_address, initial);
        let calls = Rc::new(Cell::new(0u32));
        let calls_in = Rc::clone(&calls);
        let memory_in = Rc::clone(&memory);
        let script = script.to_vec();
        let ticks = move || {
            let call = calls_in.get() as usize;
            calls_in.set((call + 1) as u32);
            if call >= script.len() {
                panic!("ticks called past its expected count");
            }
            if call + 1 == script.len() {
                memory_in.borrow_mut().insert(count_physical_address, after);
            }
            script[call]
        };
        (counting(&mut words, base, ticks), calls.get())
    }

    #[test]
    fn counting_answers_whether_the_count_falls_and_bounds_the_spin() {
        assert_eq!(run_counting(10, 5, &[0, 1_000]), (true, 2));
        assert_eq!(run_counting(10, 10, &[0, 1_000]), (false, 2));
        assert_eq!(run_counting(10, 11, &[0, 1_000]), (false, 2));
        assert_eq!(run_counting(10, 5, &[500, 1_500]), (true, 2));
        assert_eq!(run_counting(10, 5, &[500, 1_499, 1_501]), (true, 3));
    }

    #[test]
    fn enable_and_release_refuses_a_step_it_cannot_address() {
        let (mut words, memory) = FakeWords::new();
        assert!(!enable_and_release(
            &mut words,
            &[Step::EnableClock(ClockId::new(1_000_000))]
        ));
        assert!(!enable_and_release(
            &mut words,
            &[Step::DeassertReset(ResetId::new(1_000_000))]
        ));
        assert!(!enable_and_release(
            &mut words,
            &[Step::SelectParent {
                clock: ClockId::new(1),
                parent: 1,
            }]
        ));
        assert!(memory.borrow().is_empty());
    }

    #[test]
    fn arm_with_reads_the_tree() {
        let base = FALLBACK_BASE;
        let count_physical_address = base + u64::from(REMAINING_COUNT_REGISTER);
        let blob = tree_with_node(
            b"watchdog@13070000",
            &[
                (b"compatible", b"starfive,jh7110-wdt\0"),
                (b"reg", &cells(&[0, 0x1307_0000, 0, 0x1_0000])),
            ],
        );
        let (mut words, memory) = FakeWords::new();
        memory.borrow_mut().insert(count_physical_address, 10);
        let ticks = falling_ticks(&memory, count_physical_address);
        // SAFETY: the blob outlives the call and is well formed.
        let outcome = unsafe { arm_with(&mut words, blob.as_ptr() as u64, ticks) };
        assert_eq!(outcome, ("tree", base));
        assert_armed(&memory, base, HANG_SECONDS);
    }

    #[test]
    fn arm_with_reads_the_fallback() {
        let base = FALLBACK_BASE;
        let count_physical_address = base + u64::from(REMAINING_COUNT_REGISTER);
        let location = SYSTEM_WINDOW.fallback();
        let clocks = [
            SYSTEM_CLOCK_WATCHDOG_TIMER_ADVANCED_PERIPHERAL_BUS,
            SYSTEM_CLOCK_WATCHDOG_TIMER_CORE,
        ];
        let resets = [
            SYSTEM_RESET_WATCHDOG_TIMER_ADVANCED_PERIPHERAL_BUS,
            SYSTEM_RESET_WATCHDOG_TIMER_CORE,
        ];
        let seeded_clock = CLOCK_ENABLE | 0b10;
        for blob in [
            tree_with_node(b"other@0", &[(b"compatible", b"starfive,other\0")]),
            [0u8; 8].to_vec(),
        ] {
            let (mut words, memory) = FakeWords::new();
            for clock in clocks {
                let clock_physical_address =
                    SYSTEM.clock_physical_address(&location, clock).unwrap();
                memory
                    .borrow_mut()
                    .insert(clock_physical_address, seeded_clock);
            }
            for reset in resets {
                let line = SYSTEM
                    .reset_bit_physical_addresses(&location, reset)
                    .unwrap();
                memory
                    .borrow_mut()
                    .insert(line.assert_physical_address, line.mask | 0b10);
            }
            memory.borrow_mut().insert(count_physical_address, 10);
            let ticks = falling_ticks(&memory, count_physical_address);
            // SAFETY: the blob outlives the call and is well formed, or is eight zero bytes.
            let outcome = unsafe { arm_with(&mut words, blob.as_ptr() as u64, ticks) };
            assert_eq!(outcome, ("fallback", base));
            {
                let memory = memory.borrow();
                for clock in clocks {
                    let clock_physical_address =
                        SYSTEM.clock_physical_address(&location, clock).unwrap();
                    assert_eq!(
                        memory.get(&clock_physical_address).copied(),
                        Some(seeded_clock)
                    );
                }
                for reset in resets {
                    let line = SYSTEM
                        .reset_bit_physical_addresses(&location, reset)
                        .unwrap();
                    assert_eq!(
                        memory.get(&line.assert_physical_address).copied(),
                        Some(0b10)
                    );
                }
            }
            assert_armed(&memory, base, HANG_SECONDS);
        }
    }

    #[test]
    fn arm_with_refuses_a_count_that_never_falls() {
        let base = FALLBACK_BASE;
        let count_physical_address = base + u64::from(REMAINING_COUNT_REGISTER);
        let blob = tree_with_node(
            b"watchdog@13070000",
            &[
                (b"compatible", b"starfive,jh7110-wdt\0"),
                (b"reg", &cells(&[0, 0x1307_0000, 0, 0x1_0000])),
            ],
        );
        let (mut words, memory) = FakeWords::new();
        memory.borrow_mut().insert(count_physical_address, 10);
        let calls = Rc::new(Cell::new(0u32));
        let calls_in = Rc::clone(&calls);
        let ticks = move || {
            let call = calls_in.get();
            calls_in.set(call + 1);
            match call {
                0 => 0,
                1 => 1_000,
                _ => panic!("ticks called past its expected count"),
            }
        };
        // SAFETY: the blob outlives the call and is well formed.
        let outcome = unsafe { arm_with(&mut words, blob.as_ptr() as u64, ticks) };
        assert_eq!(outcome, ("none", 0));
        assert_eq!(calls.get(), 2);
        assert_eq!(
            memory.borrow().get(&count_physical_address).copied(),
            Some(10)
        );
    }

    #[test]
    fn pet_and_reset_soon_write_the_armed_window() {
        let window = [const { Cell::new(0u32) }; 1024];
        let pointer = window.as_ptr() as usize;
        BASE.store(pointer, Ordering::Relaxed);
        pet();
        assert_eq!(window[INTERRUPT_CLEAR_REGISTER as usize / 4].get(), 1);
        assert_eq!(window[LOCK_REGISTER as usize / 4].get(), !UNLOCK_KEY);
        assert_eq!(BASE.load(Ordering::Relaxed), pointer);

        window.iter().for_each(|word| word.set(0));
        reset_soon();
        assert_eq!(BASE.load(Ordering::Relaxed), 0);
        assert_eq!(
            window[RELOAD_COUNT_REGISTER as usize / 4].get(),
            jh7110_watchdog::load_for(END_SECONDS, CORE_CLOCK_HERTZ).unwrap()
        );
        assert_eq!(
            window[CONTROL_REGISTER as usize / 4].get(),
            CONTROL_ENABLE | CONTROL_RESET_ENABLE
        );
        assert_eq!(window[LOCK_REGISTER as usize / 4].get(), !UNLOCK_KEY);

        window.iter().for_each(|word| word.set(0));
        pet();
        reset_soon();
        assert!(window.iter().all(|word| word.get() == 0));
    }
}
