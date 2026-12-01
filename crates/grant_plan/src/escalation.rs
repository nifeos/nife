//! **The two-tier interrupt escalation policy**: what the shell does at each step of watching a foreground job for `^C`.
//!
//! The crate root re-exports every public item.
//!
//! Name: provisional (milestone 842 (the grant-plan crate root is split along its seams), 2026-10-11), as are its sibling modules' names.

// ---- the two-tier interrupt escalation policy ----

/// What the shell should do this step of watching a foreground job for `^C`.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[non_exhaustive]
pub enum InterruptAction {
    /// Nothing this step.
    None,
    /// Deliver the cooperative interrupt: ask the job to stop itself (the first tier).
    Cooperative,
    /// Tear the job down: it did not stop when asked (the forcible tier).
    Forcible,
}

/// Polls the shell waits for a cooperative exit after the first `^C` before it escalates on a
/// timeout. This is the shell-side timeout: a job that ignores the
/// cooperative signal is still torn down without needing a second keystroke. In polls (the shell's
/// own watch loop iterations), not wall time, so it is deterministic and testable without a clock.
///
/// Name: ratified 2026-11-20 (UTC).
pub const COOPERATIVE_GRACE_POLLS: u32 = 200;

/// The two-tier escalation policy, as a small state machine the shell drives while a foreground job
/// runs. It holds where `^C` routing lives: in the shell, in userspace, because job control is the
/// shell's knowledge. Pure logic, host-tested, so the counts and the grace window
/// are pinned without an emulator.
///
/// The shell feeds it two events: [`on_interrupt`](Escalation::on_interrupt) when it observes a
/// fresh `^C`, and [`on_poll`](Escalation::on_poll) each watch-loop iteration. The first `^C` asks
/// the job to stop ([`InterruptAction::Cooperative`]); a second `^C`, or the grace window elapsing with no
/// clean exit, tears it down ([`InterruptAction::Forcible`]). After a forcible decision the machine is spent
/// and returns [`InterruptAction::None`].
///
/// # Examples
///
/// ```
/// use grant_plan::{COOPERATIVE_GRACE_POLLS, Escalation, InterruptAction};
///
/// let mut escalation = Escalation::new();
/// assert_eq!(escalation.on_poll(), InterruptAction::None, "no ^C yet");
/// assert_eq!(escalation.on_interrupt(), InterruptAction::Cooperative);
/// // The job ignores the request: the grace window runs out and the shell tears it down.
/// for _ in 1..COOPERATIVE_GRACE_POLLS {
///     assert_eq!(escalation.on_poll(), InterruptAction::None);
/// }
/// assert_eq!(escalation.on_poll(), InterruptAction::Forcible);
/// assert!(escalation.is_spent());
/// ```
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Escalation {
    interrupts: u32,
    grace_left: u32,
    coop_sent: bool,
    done: bool,
}

impl Escalation {
    /// A fresh escalation, with no interrupt seen yet.
    ///
    /// Name: provisional.
    pub fn new() -> Self {
        Escalation {
            interrupts: 0,
            grace_left: 0,
            coop_sent: false,
            done: false,
        }
    }

    /// A fresh `^C` was observed. The first asks the job to stop and arms the grace window; a second
    /// (while the same job is still foreground) escalates to a forcible teardown.
    ///
    /// Name: provisional.
    pub fn on_interrupt(&mut self) -> InterruptAction {
        if self.done {
            return InterruptAction::None;
        }
        self.interrupts += 1;
        if self.interrupts == 1 {
            self.coop_sent = true;
            self.grace_left = COOPERATIVE_GRACE_POLLS;
            InterruptAction::Cooperative
        } else {
            self.done = true;
            InterruptAction::Forcible
        }
    }

    /// A poll of the watch loop with no new `^C`. Once the cooperative signal is out, the grace window
    /// counts down; when it reaches zero the job is torn down even without a second `^C`, so a job
    /// that ignores the cooperative signal does not hang the prompt forever. The name is
    /// provisional.
    ///
    /// Name: provisional.
    pub fn on_poll(&mut self) -> InterruptAction {
        if self.done || !self.coop_sent {
            return InterruptAction::None;
        }
        self.grace_left = self.grace_left.saturating_sub(1);
        if self.grace_left == 0 {
            self.done = true;
            InterruptAction::Forcible
        } else {
            InterruptAction::None
        }
    }

    /// Whether the policy has reached a forcible teardown (the shell stops watching after this).
    ///
    /// Name: provisional.
    #[must_use]
    pub fn is_spent(&self) -> bool {
        self.done
    }
}

impl Default for Escalation {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(kani)]
mod verification;

#[cfg(test)]
mod tests;
