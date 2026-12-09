//! The timer's decision core for §147 (a timer a userspace service cannot hold): one armed
//! deadline per timer, the cached earliest deadline the tick compares against, and the expiry walk.
//!
//! The cached earliest is never later than any armed deadline; it may be earlier, which costs one
//! walk that fires nothing. See `notes/inter-process-communication.md` ("The timer").
//!
//! Name: ratified 2026-11-21 (UTC).

//! # Examples
//!
//! ```
//! use inter_process_communication::timer::{ArmVerdict, ExpiryPass, ExpiryStep, Timer, lowered, NEVER};
//!
//! // Two timers, each signaling a different (notification, bits) target.
//! let mut a: Timer<(u64, u64)> = Timer::new();
//! let mut b: Timer<(u64, u64)> = Timer::new();
//! let mut cached = NEVER;
//!
//! // Arm both at time 100. A deadline in the future is pending; the cache moves down to meet it.
//! assert_eq!(a.arm(150, (7, 0b01), 100), ArmVerdict::Pending);
//! cached = lowered(cached, 150);
//! assert_eq!(b.arm(120, (7, 0b10), 100), ArmVerdict::Pending);
//! cached = lowered(cached, 120);
//! assert_eq!(cached, 120);
//!
//! // A deadline already passed fires at once instead of waiting for a tick.
//! let mut c: Timer<(u64, u64)> = Timer::new();
//! assert_eq!(c.arm(90, (8, 1), 100), ArmVerdict::DueNow((8, 1)));
//! assert!(!c.is_armed());
//!
//! // The tick at 130 is due (130 >= 120). One pass fires b and only b, and recomputes the cache:
//! // a's 150 is the earliest deadline left. `ExpiryPass` shows the loop a kernel runs.
//! let mut pass = ExpiryPass::new(130);
//! assert_eq!(pass.step([&mut a, &mut b].into_iter().enumerate()), ExpiryStep::Fired((7, 0b10)));
//! let rest = [&mut a, &mut b].into_iter().enumerate().skip(pass.resume_at());
//! assert_eq!(pass.step(rest), ExpiryStep::Finished(Some(150)));
//!
//! // Re-arming replaces the old deadline: the old one can never fire.
//! a.arm(500, (7, 0b01), 130);
//! assert_eq!(a.expire(150), None);
//! // And a cancel reports whether it stopped anything.
//! assert!(a.cancel());
//! assert!(!a.cancel());
//! ```

/// "No deadline" in the cache word: the value a kernel stores for the cached earliest when nothing is
/// armed, so the cache fits one atomic word. [`Timer::deadline`] and [`earliest`] answer `None`
/// instead, so a timer armed at exactly this value still reads as armed.
///
/// Name: ratified 2026-11-21 (UTC).
pub const NEVER: u64 = u64::MAX;

/// What [`Timer::arm`] decided.
///
/// Name: ratified 2026-11-21 (UTC), with its variants. The `Verdict` suffix gives all five operation enums one
/// shape, and is the word this crate's prose already uses for what an operation decided. Refused:
/// `ArmOutcome` and keeping the bare name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmVerdict<T> {
    /// The deadline is in the future: armed, and the caller lowers the cache with [`lowered`].
    Pending,
    /// The deadline is at or before `now`: nothing was armed, and the caller signals `T` at once
    /// rather than a tick late.
    DueNow(T),
}

/// **One timer**: at most one pending deadline, and what to signal when it passes. `T` is the
/// kernel's (notification name, bits) pair; this module never looks inside it.
///
/// Name: ratified 2026-11-21 (UTC).
#[derive(Debug, Clone, Copy)]
pub struct Timer<T: Copy> {
    armed: Option<(u64, T)>,
}

impl<T: Copy> Default for Timer<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy> Timer<T> {
    /// A timer with nothing armed.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub const fn new() -> Self {
        Timer { armed: None }
    }

    /// Arm for `deadline`, replacing whatever was pending; a replaced deadline can never fire.
    /// Returns [`ArmVerdict::DueNow`] without arming when `deadline` is at or before `now`.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn arm(&mut self, deadline: u64, target: T, now: u64) -> ArmVerdict<T> {
        if deadline <= now {
            self.armed = None;
            ArmVerdict::DueNow(target)
        } else {
            self.armed = Some((deadline, target));
            ArmVerdict::Pending
        }
    }

    /// **Disarm.** `true` if a deadline was pending and now never will fire; `false` if nothing
    /// was armed (never armed, already fired, or already canceled). A caller that gets `false`
    /// back knows the signal, if any, has already been sent.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn cancel(&mut self) -> bool {
        self.armed.take().is_some()
    }

    /// **Fire if due**: `Some(target)` and disarmed when the deadline is at or before `now`,
    /// otherwise `None` and untouched. Fires at most once per arm.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn expire(&mut self, now: u64) -> Option<T> {
        match self.armed {
            Some((deadline, target)) if deadline <= now => {
                self.armed = None;
                Some(target)
            }
            _ => None,
        }
    }

    /// The pending deadline, or `None` when nothing is armed.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn deadline(&self) -> Option<u64> {
        self.armed.map(|(d, _)| d)
    }

    /// Whether a deadline is pending.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn is_armed(&self) -> bool {
        self.armed.is_some()
    }
}

/// **The cache after arming `deadline`**: never raised, only lowered. Called under the same lock
/// as the arm, so the cache and the timers never disagree for anyone who holds it.
///
/// Name: ratified 2026-11-21 (UTC).
pub fn lowered(cached: u64, deadline: u64) -> u64 {
    cached.min(deadline)
}

/// **Whether the tick must walk.** The one comparison per idle tick `nifeos/record:notes/timed-wait.md` priced.
///
/// Name: ratified 2026-11-21 (UTC).
pub fn is_due(cached: u64, now: u64) -> bool {
    now >= cached
}

/// **One expiry pass**: every due timer fired and the cache recomputed, reading each timer once.
///
/// The kernel cannot signal while it holds an iterator over its timer table, so a pass runs in
/// steps. [`ExpiryPass::step`] walks from [`ExpiryPass::resume_at`], fires the first due timer it
/// meets and returns its target; the kernel signals it, then steps again from just past it. The
/// last step returns the earliest deadline still armed, folded in as the pass went, so no second
/// walk recomputes the cache.
///
/// The bound: over a whole pass, each timer is read once and fired at most once, so `n` timers cost
/// `n` reads and at most `n` signals, however many are due. A walk that restarts from the first
/// timer after each firing reads `n(n+1)/2` when all `n` are due.
///
/// ```
/// use inter_process_communication::timer::{ExpiryPass, ExpiryStep, NEVER, Timer};
///
/// let mut timers = [Timer::new(), Timer::new(), Timer::new()];
/// timers[0].arm(10, 'a', 0);
/// timers[1].arm(90, 'b', 0);
/// timers[2].arm(10, 'c', 0);
/// let (mut pass, mut fired) = (ExpiryPass::new(10), Vec::new());
/// let cached = loop {
///     // Each step starts where the last one stopped; signal between steps, not inside one.
///     let rest = timers.iter_mut().enumerate().skip(pass.resume_at());
///     match pass.step(rest) {
///         ExpiryStep::Fired(target) => fired.push(target),
///         ExpiryStep::Finished(earliest) => break earliest.unwrap_or(NEVER),
///     }
/// };
/// assert_eq!((fired, cached), (vec!['a', 'c'], 90));
/// ```
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
#[derive(Debug, Clone, Copy)]
pub struct ExpiryPass {
    now: u64,
    resume_at: usize,
    earliest: Option<u64>,
}

/// What one [`ExpiryPass::step`] did.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear, with its variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpiryStep<T> {
    /// A due timer fired and is disarmed: the caller signals `T`, then steps again.
    Fired(T),
    /// No due timer is left. The pass is over, and this is the earliest deadline still armed, or
    /// `None` when nothing is, which a kernel stores as [`NEVER`].
    Finished(Option<u64>),
}

impl ExpiryPass {
    /// A pass at `now` that has read nothing yet.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
    pub const fn new(now: u64) -> Self {
        ExpiryPass {
            now,
            resume_at: 0,
            earliest: None,
        }
    }

    /// The position the next step starts from: 0 at first, then one past the timer the last step
    /// fired. The caller's iterator for [`ExpiryPass::step`] starts here.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
    pub fn resume_at(&self) -> usize {
        self.resume_at
    }

    /// **One step**: walk `timers`, each with its position, in ascending order from
    /// [`ExpiryPass::resume_at`], and fire the first due one. A timer that is not due has its
    /// deadline folded into the pass's earliest, so it is never read again in this pass.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/timer-expiry-linear.
    pub fn step<'a, T: Copy + 'a>(
        &mut self,
        timers: impl Iterator<Item = (usize, &'a mut Timer<T>)>,
    ) -> ExpiryStep<T> {
        for (position, t) in timers {
            debug_assert!(
                position >= self.resume_at,
                "a step started before resume_at"
            );
            if let Some(target) = t.expire(self.now) {
                self.resume_at = position + 1;
                return ExpiryStep::Fired(target);
            }
            if let Some(d) = t.deadline() {
                self.earliest = Some(self.earliest.map_or(d, |e| e.min(d)));
            }
        }
        ExpiryStep::Finished(self.earliest)
    }
}

/// **The cache, recomputed exactly**: the earliest pending deadline, or `None` when nothing is
/// armed, which a kernel stores as [`NEVER`]. An [`ExpiryPass`] computes the same value as it
/// fires; this is the same answer for a caller that holds the timers as one set.
///
/// Name: ratified 2026-11-21 (UTC).
pub fn earliest<'a, T: Copy + 'a>(timers: impl Iterator<Item = &'a Timer<T>>) -> Option<u64> {
    timers.filter_map(Timer::deadline).min()
}

/// Machine-checked proofs of the timer arithmetic, over three timers: enough for "the first due
/// timer is not the only due timer" and "a due timer sits between two that are not", which are the
/// orders a walk can get wrong.
#[cfg(kani)]
mod verification {
    use super::*;

    type T3 = [Timer<u8>; 3];

    /// Three timers in an arbitrary state: each armed at a symbolic deadline or not, with a target
    /// equal to its index so a firing says which timer it was.
    fn any_timers() -> T3 {
        let mut ts = [Timer::new(), Timer::new(), Timer::new()];
        for (i, t) in ts.iter_mut().enumerate() {
            if kani::any() {
                t.armed = Some((kani::any(), i as u8));
            }
        }
        ts
    }

    fn cache_is_sound(ts: &T3, cached: u64) -> bool {
        ts.iter().all(|t| t.deadline().is_none_or(|d| cached <= d))
    }

    /// A whole expiry pass over `ts` at `now`, stepped as the kernel steps it: each step's iterator
    /// starts at `resume_at`. Calls `on_fire` with each target, and returns the earliest deadline
    /// the pass reported and how many timers it read.
    fn run_pass(ts: &mut T3, now: u64, mut on_fire: impl FnMut(u8)) -> (Option<u64>, usize) {
        let mut pass = ExpiryPass::new(now);
        let mut reads = 0;
        loop {
            let timers = ts
                .iter_mut()
                .enumerate()
                .skip(pass.resume_at())
                .inspect(|_| reads += 1);
            match pass.step(timers) {
                ExpiryStep::Fired(target) => on_fire(target),
                ExpiryStep::Finished(earliest) => return (earliest, reads),
            }
        }
    }

    /// **The cache is never later than an armed deadline**, across every operation the kernel
    /// performs on it: arm (and lower), cancel (and leave it), or walk (and recompute), starting
    /// from any sound cache, which includes a stale-low one a cancel left behind.
    /// Falsification: replayable `crates/inter_process_communication/falsifications/timer.verification.the_cache_is_never_later_than_an_armed_deadline.patch`
    #[kani::proof]
    #[kani::unwind(5)]
    fn the_cache_is_never_later_than_an_armed_deadline() {
        let mut ts = any_timers();
        let mut cached: u64 = kani::any();
        kani::assume(cache_is_sound(&ts, cached));
        let i: usize = kani::any();
        kani::assume(i < 3);
        let now: u64 = kani::any();
        match kani::any::<u8>() {
            0 => {
                let deadline: u64 = kani::any();
                if ts[i].arm(deadline, i as u8, now) == ArmVerdict::Pending {
                    cached = lowered(cached, deadline);
                }
            }
            1 => {
                ts[i].cancel();
            }
            _ => {
                if is_due(cached, now) {
                    cached = run_pass(&mut ts, now, |_| {}).0.unwrap_or(NEVER);
                }
            }
        }
        assert!(cache_is_sound(&ts, cached));
    }

    /// **A walk fires exactly the due timers, each once, and leaves none due.** A timer whose
    /// deadline is at or before `now` fires; one after it is untouched, deadline and all. The pass
    /// ends with the exact earliest deadline left. And a tick the cache calls not due really has
    /// nothing due, so skipping the walk skips nothing.
    /// Falsification: replayable `crates/inter_process_communication/falsifications/timer.verification.a_walk_fires_exactly_the_due_timers.patch`
    #[kani::proof]
    #[kani::unwind(5)]
    fn a_walk_fires_exactly_the_due_timers() {
        let mut ts = any_timers();
        let before = ts;
        let now: u64 = kani::any();
        let cached = earliest(ts.iter()).unwrap_or(NEVER);
        let mut fired = [false; 3];
        let (left, _) = run_pass(&mut ts, now, |target| {
            let k = target as usize;
            assert!(!fired[k], "a timer fired twice in one walk");
            fired[k] = true;
        });
        assert_eq!(left, earliest(ts.iter()));
        for k in 0..3 {
            let due = before[k].deadline().is_some_and(|d| d <= now);
            assert_eq!(fired[k], due);
            if !due {
                assert_eq!(ts[k].deadline(), before[k].deadline());
            }
            assert!(!ts[k].deadline().is_some_and(|d| d <= now));
        }
        if !is_due(cached, now) {
            assert!(!fired.iter().any(|&f| f));
        }
    }

    /// **An expiry pass reads each timer once**, however many are due: the bound that keeps the
    /// kernel's tick linear in the timer count. A walk that restarts from the first timer after
    /// each firing reads up to six times here and fails this.
    /// Falsification: replayable `crates/inter_process_communication/falsifications/timer.verification.an_expiry_pass_reads_each_timer_once.patch`
    #[kani::proof]
    #[kani::unwind(5)]
    fn an_expiry_pass_reads_each_timer_once() {
        let mut ts = any_timers();
        let now: u64 = kani::any();
        let (_, reads) = run_pass(&mut ts, now, |_| {});
        assert_eq!(reads, 3, "a pass reads each timer once");
    }

    /// **A canceled or re-armed timer never fires its old deadline.** Arm for `d1` with target
    /// 1, then either cancel or re-arm for `d2` with target 2; at any later `now` the timer yields
    /// target 1 never, and target 2 exactly when `d2` has passed.
    /// Falsification: replayable `crates/inter_process_communication/falsifications/timer.verification.a_canceled_or_rearmed_timer_never_fires_stale.patch`
    #[kani::proof]
    fn a_canceled_or_rearmed_timer_never_fires_stale() {
        let mut t: Timer<u8> = Timer::new();
        let (d1, t0): (u64, u64) = (kani::any(), kani::any());
        kani::assume(d1 > t0);
        assert_eq!(t.arm(d1, 1, t0), ArmVerdict::Pending);
        let rearm: bool = kani::any();
        let d2: u64 = kani::any();
        let t1: u64 = kani::any();
        let arm2 = if rearm {
            Some(t.arm(d2, 2, t1))
        } else {
            assert!(t.cancel());
            None
        };
        let now: u64 = kani::any();
        let got = t.expire(now);
        assert!(got != Some(1));
        match arm2 {
            Some(ArmVerdict::Pending) => assert_eq!(got.is_some(), d2 <= now),
            Some(ArmVerdict::DueNow(x)) => {
                assert_eq!(x, 2);
                assert!(d2 <= t1);
                assert_eq!(got, None);
            }
            None => assert_eq!(got, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deadline_exactly_now_is_due_now_rather_than_a_tick_late() {
        let mut t: Timer<u8> = Timer::new();
        assert_eq!(t.arm(100, 9, 100), ArmVerdict::DueNow(9));
        assert!(!t.is_armed());
        assert_eq!(t.deadline(), None);
    }

    #[test]
    fn a_stale_low_cache_costs_one_walk_and_is_then_exact() {
        let mut a: Timer<u8> = Timer::new();
        let mut cached = NEVER;
        a.arm(50, 1, 0);
        cached = lowered(cached, 50);
        assert!(a.cancel());
        a.arm(80, 1, 0);
        cached = lowered(cached, 80);
        assert_eq!(cached, 50, "a cancel does not raise the cache");
        assert!(is_due(cached, 60));
        let mut pass = ExpiryPass::new(60);
        let ExpiryStep::Finished(left) = pass.step([&mut a].into_iter().enumerate()) else {
            panic!("nothing is due at 60");
        };
        cached = left.unwrap_or(NEVER);
        assert_eq!(cached, 80);
        assert!(!is_due(cached, 60));
    }

    #[test]
    fn several_timers_due_in_one_tick_all_fire() {
        let mut ts = [Timer::new(), Timer::new(), Timer::new()];
        ts[0].arm(10, 0u8, 0);
        ts[1].arm(30, 1, 0);
        ts[2].arm(20, 2, 0);
        let (fired, left, reads) = run_pass(&mut ts, 25);
        assert_eq!(fired, vec![0, 2]);
        assert_eq!(left, Some(30));
        assert_eq!(left, earliest(ts.iter()));
        assert_eq!(reads, 3);
    }

    /// A whole pass over `ts` at `now`, stepped as the kernel steps it: each step starts at
    /// `resume_at`. The targets fired, the earliest deadline the pass reported, and how many timers
    /// it read.
    fn run_pass<T: Copy>(ts: &mut [Timer<T>], now: u64) -> (Vec<T>, Option<u64>, usize) {
        let mut pass = ExpiryPass::new(now);
        let (mut fired, mut reads) = (Vec::new(), 0);
        loop {
            let timers = ts
                .iter_mut()
                .enumerate()
                .skip(pass.resume_at())
                .inspect(|_| reads += 1);
            match pass.step(timers) {
                ExpiryStep::Fired(t) => fired.push(t),
                ExpiryStep::Finished(left) => return (fired, left, reads),
            }
        }
    }

    /// **The trigger of the quadratic walk**: every timer the kernel can hold, armed to one
    /// deadline. The pass fires them all in order and reads each timer once, 1,024 reads. A walk
    /// that restarts from the first timer after each firing, then walks again for the cache, reads
    /// 526,848.
    #[test]
    fn a_thousand_timers_at_one_deadline_cost_one_read_each() {
        const TIMERS: usize = 1024;
        let mut ts: Vec<Timer<u16>> = (0..TIMERS).map(|_| Timer::new()).collect();
        for (i, t) in ts.iter_mut().enumerate() {
            assert_eq!(t.arm(100, i as u16, 0), ArmVerdict::Pending);
        }
        let (fired, left, reads) = run_pass(&mut ts, 100);
        assert_eq!(fired, (0..TIMERS as u16).collect::<Vec<_>>());
        assert_eq!(left, None);
        assert_eq!(reads, TIMERS);
    }

    /// The same bound with the due timers spread among ones that are not: the earliest left is the
    /// smallest pending deadline, and each timer is still read once.
    #[test]
    fn a_pass_folds_the_earliest_left_into_its_one_walk() {
        let mut ts: Vec<Timer<u16>> = (0..64).map(|_| Timer::new()).collect();
        for (i, t) in ts.iter_mut().enumerate() {
            if i % 3 != 2 {
                t.arm(if i % 3 == 0 { 50 } else { 200 + i as u64 }, i as u16, 0);
            }
        }
        let (fired, left, reads) = run_pass(&mut ts, 50);
        assert_eq!(fired, (0..64).step_by(3).collect::<Vec<_>>());
        assert_eq!(left, Some(201));
        assert_eq!(left, earliest(ts.iter()));
        assert_eq!(reads, 64);
    }

    /// The pending-ness accessor follows the slot: armed after a future arm, not after a cancel or
    /// after the deadline fires.
    #[test]
    fn is_armed_follows_the_slot() {
        let mut t: Timer<u8> = Timer::new();
        assert!(!t.is_armed());
        assert_eq!(t.arm(100, 1, 0), ArmVerdict::Pending);
        assert!(t.is_armed());
        assert_eq!(t.expire(100), Some(1));
        assert!(!t.is_armed());
        t.arm(200, 2, 0);
        assert!(t.cancel());
        assert!(!t.is_armed());
    }

    /// A timer armed at the cache word's "no deadline" value still reads as armed, and a set of
    /// timers with nothing armed has no earliest deadline at all.
    #[test]
    fn a_deadline_at_the_last_tick_is_distinct_from_none() {
        let mut t: Timer<u8> = Timer::new();
        assert_eq!(earliest([&t].into_iter()), None);
        assert_eq!(t.arm(NEVER, 1, 0), ArmVerdict::Pending);
        assert_eq!(t.deadline(), Some(NEVER));
        assert_eq!(earliest([&t].into_iter()), Some(NEVER));
        assert!(t.cancel());
        assert_eq!(t.deadline(), None);
    }
}
