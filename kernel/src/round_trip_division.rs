//! **The marks and switch variants of the round-trip division image** (nifeos/nife#5611): the
//! message path reads the cycle counter at fixed points, and each interval is charged to the pair
//! (previous mark, this mark), so the intervals tile the round trip, user code included. The
//! `bench::division` boot arms it and prints what it gathered, and `helpers/round_trip_division.py`
//! reads the log.
//!
//! Only the `round_trip_mark!` macro exists in every build, and it expands to nothing unless the
//! `round_trip_division` feature is on and the target is riscv64. Everything else is behind that.
//!
//! One hart with traps masked at every mark, so the counters use plain loads and stores, never
//! `fetch_add`.
//!
//! Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
//!
//! # BUGS
//!
//! - No gate runs the image.
//! - The marks add cache lines and 32 calls to a round trip of `ipc_rtt_el0`, 24 to one of
//!   `call_reply_el0`, which is why the reader compares their sum with the unmarked row.
//! - Rows with the marks off still pay the checks of the phase and the fence variant, 3 to 5
//!   percent more instructions than the ordinary bench boot under icount, so a comparison with a
//!   recorded figure carries that too.
//! - The hardware's TLB-miss counters would show the refills directly and are not read.

/// **A fixed point on the message path.** `round_trip_mark!(Entry)` records it in the division
/// image and expands to nothing anywhere else.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
macro_rules! round_trip_mark {
    ($mark:ident) => {
        #[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
        crate::round_trip_division::mark(crate::round_trip_division::Mark::$mark);
    };
}

#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

/// The points a round trip is divided at. The discriminant indexes the tables.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Mark {
    Entry,
    OperationEntered,
    AbortCheckEntered,
    AbortChecked,
    Exit,
    SwitchEntered,
    Decided,
    RootInstalled,
    GrantInstalled,
    Resumed,
    SwitchFinished,
    Calibrate,
}

/// How many marks there are.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
pub const MARKS: usize = 12;

#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
impl Mark {
    /// Every mark, in discriminant order.
    const ALL: [Mark; MARKS] = [
        Mark::Entry,
        Mark::OperationEntered,
        Mark::AbortCheckEntered,
        Mark::AbortChecked,
        Mark::Exit,
        Mark::SwitchEntered,
        Mark::Decided,
        Mark::RootInstalled,
        Mark::GrantInstalled,
        Mark::Resumed,
        Mark::SwitchFinished,
        Mark::Calibrate,
    ];

    /// The mark's name as the log prints it.
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
    pub fn name(self) -> &'static str {
        match self {
            Mark::Entry => "entry",
            Mark::OperationEntered => "operation_entered",
            Mark::AbortCheckEntered => "abort_check_entered",
            Mark::AbortChecked => "abort_checked",
            Mark::Exit => "exit",
            Mark::SwitchEntered => "switch_entered",
            Mark::Decided => "decided",
            Mark::RootInstalled => "root_installed",
            Mark::GrantInstalled => "grant_installed",
            Mark::Resumed => "resumed",
            Mark::SwitchFinished => "switch_finished",
            Mark::Calibrate => "calibrate",
        }
    }
}

/// `phase`: every mark returns at once.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
const OFF: u64 = 0;
/// `phase`: counting down the warm-up's entries.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
const SKIPPING: u64 = 1;
/// `phase`: charging intervals.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
const COUNTING: u64 = 2;

/// The whole instrument in one page, so that it costs one translation.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[repr(C, align(4096))]
struct Tables {
    /// Cycles charged to each (previous mark, this mark) pair.
    cycles: [[AtomicU64; MARKS]; MARKS],
    /// How often each pair was seen.
    count: [[AtomicU64; MARKS]; MARKS],
    /// Cycles spent between each mark's two counter reads, which no interval holds.
    inside: AtomicU64,
    phase: AtomicU64,
    /// `Entry` marks left in the current phase.
    remaining: AtomicU64,
    /// `Entry` marks the counting phase will take.
    entries: AtomicU64,
    last_mark: AtomicU64,
    last_time: AtomicU64,
}

#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
static TABLES: Tables = Tables {
    cycles: [const { [const { AtomicU64::new(0) }; MARKS] }; MARKS],
    count: [const { [const { AtomicU64::new(0) }; MARKS] }; MARKS],
    inside: AtomicU64::new(0),
    phase: AtomicU64::new(OFF),
    remaining: AtomicU64::new(0),
    entries: AtomicU64::new(0),
    last_mark: AtomicU64::new(0),
    last_time: AtomicU64::new(0),
};

#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
const _: () = assert!(core::mem::size_of::<Tables>() == 4096);

/// Record `here`, if armed. Runs with traps masked, in trap and scheduler context.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[inline(always)]
pub fn mark(here: Mark) {
    if TABLES.phase.load(Ordering::Relaxed) == OFF {
        return;
    }
    mark_armed(here);
}

#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[inline(never)]
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".text.hot.round_trip_division.mark_armed")
)]
fn mark_armed(here: Mark) {
    let now = crate::arch::pmu::read_cycle();
    let t = &TABLES;
    if t.phase.load(Ordering::Relaxed) == SKIPPING {
        if here == Mark::Entry {
            let left = t.remaining.load(Ordering::Relaxed) - 1;
            t.remaining.store(left, Ordering::Relaxed);
            if left == 0 {
                t.phase.store(COUNTING, Ordering::Relaxed);
                t.remaining
                    .store(t.entries.load(Ordering::Relaxed), Ordering::Relaxed);
                t.last_mark.store(Mark::Entry as u64, Ordering::Relaxed);
                t.last_time
                    .store(crate::arch::pmu::read_cycle(), Ordering::Relaxed);
            }
        }
        return;
    }
    let last = t.last_mark.load(Ordering::Relaxed) as usize;
    add(
        &t.cycles[last][here as usize],
        now.wrapping_sub(t.last_time.load(Ordering::Relaxed)),
    );
    add(&t.count[last][here as usize], 1);
    if here == Mark::Entry {
        let left = t.remaining.load(Ordering::Relaxed) - 1;
        t.remaining.store(left, Ordering::Relaxed);
        if left == 0 {
            t.phase.store(OFF, Ordering::Relaxed);
            return;
        }
    }
    t.last_mark.store(here as u64, Ordering::Relaxed);
    let end = crate::arch::pmu::read_cycle();
    add(&t.inside, end.wrapping_sub(now));
    t.last_time.store(end, Ordering::Relaxed);
}

/// `cell += n` with a plain load and store: one hart, traps masked.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[inline(always)]
fn add(cell: &AtomicU64, n: u64) {
    cell.store(
        cell.load(Ordering::Relaxed).wrapping_add(n),
        Ordering::Relaxed,
    );
}

#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
fn clear() {
    for row in TABLES.cycles.iter().chain(TABLES.count.iter()) {
        for cell in row {
            cell.store(0, Ordering::Relaxed);
        }
    }
    TABLES.inside.store(0, Ordering::Relaxed);
}

/// Clear the tables, skip `skip` entries, then count until `entries` more have passed. Both must be
/// at least 1.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
pub fn arm(skip: u64, entries: u64) {
    clear();
    TABLES.remaining.store(skip, Ordering::Relaxed);
    TABLES.entries.store(entries, Ordering::Relaxed);
    TABLES.phase.store(SKIPPING, Ordering::Relaxed);
}

/// Clear the tables and count at once, from `Calibrate`: the unit cost of an armed mark.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
pub fn arm_for_calibration() {
    clear();
    TABLES
        .last_mark
        .store(Mark::Calibrate as u64, Ordering::Relaxed);
    TABLES
        .last_time
        .store(crate::arch::pmu::read_cycle(), Ordering::Relaxed);
    TABLES.phase.store(COUNTING, Ordering::Relaxed);
}

/// Turn the marks off.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
pub fn disarm() {
    TABLES.phase.store(OFF, Ordering::Relaxed);
}

/// Whether the window an [`arm`] asked for has closed.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
pub fn is_complete() -> bool {
    TABLES.phase.load(Ordering::Relaxed) == OFF
}

/// Print a `division-edge:` line for each pair seen, then `division-inside:` with the cycles spent
/// inside the marks and how many marks were counted.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
pub fn print_edges() {
    let mut marks = 0;
    for from in Mark::ALL {
        for to in Mark::ALL {
            let count = TABLES.count[from as usize][to as usize].load(Ordering::Relaxed);
            if count == 0 {
                continue;
            }
            marks += count;
            crate::println!(
                "division-edge: {} {} {} {count}",
                from.name(),
                to.name(),
                TABLES.cycles[from as usize][to as usize].load(Ordering::Relaxed),
            );
        }
    }
    crate::println!(
        "division-inside: {} {marks}",
        TABLES.inside.load(Ordering::Relaxed)
    );
}

/// What `switch_user_root` does to the TLB, the variant under measurement.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SwitchFence {
    /// The shipping code path.
    AsShipped,
    /// The bare `satp` write and one full `sfence.vma`.
    Full,
    /// The bare write and two full fences.
    FullTwice,
    /// The bare write and a fence that spares the global translations.
    UserOnly,
}

#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
impl SwitchFence {
    /// The variant's name as the log prints it.
    ///
    /// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
    pub fn name(self) -> &'static str {
        match self {
            SwitchFence::AsShipped => "as_shipped",
            SwitchFence::Full => "full",
            SwitchFence::FullTwice => "full_twice",
            SwitchFence::UserOnly => "user_only",
        }
    }
}

#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
static SWITCH_FENCE: AtomicU8 = AtomicU8::new(SwitchFence::AsShipped as u8);

/// Choose the variant every later switch runs.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
pub fn set_switch_fence(fence: SwitchFence) {
    SWITCH_FENCE.store(fence as u8, Ordering::Relaxed);
}

/// The variant in force.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
#[inline(always)]
pub fn switch_fence() -> SwitchFence {
    match SWITCH_FENCE.load(Ordering::Relaxed) {
        x if x == SwitchFence::Full as u8 => SwitchFence::Full,
        x if x == SwitchFence::FullTwice as u8 => SwitchFence::FullTwice,
        x if x == SwitchFence::UserOnly as u8 => SwitchFence::UserOnly,
        _ => SwitchFence::AsShipped,
    }
}
