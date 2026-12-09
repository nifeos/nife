//! **Holding one kernel timer to [`Server::commit_deadline`](crate::Server::commit_deadline)**:
//! what a serving loop does to its timer after each request and each wake-up, so the timer fires
//! at the deadline, runs only while something is uncommitted, and is armed again after it fires.
//!
//! The loop owns the timer and the clock; this only decides. A deadline is in the monotonic
//! nanoseconds the server is given, and the loop converts it to the counter's ticks when it arms.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-commit-wakeup-notification.

/// **What to do to the timer.**
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-commit-wakeup-notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerChange {
    /// Nothing: the timer is already armed at the deadline, or nothing is armed and nothing is
    /// due.
    Keep,
    /// Arm it at this deadline, which replaces any deadline it holds.
    Arm(u64),
    /// Cancel it: nothing is uncommitted any more.
    Cancel,
}

/// **The deadline the timer was last armed at**, or none.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-commit-wakeup-notification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitTimer {
    armed: Option<u64>,
}

impl CommitTimer {
    /// A timer that is not armed.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-commit-wakeup-notification.
    #[must_use]
    pub const fn new() -> Self {
        Self { armed: None }
    }

    /// **What to do so the timer holds `deadline`**, the server's
    /// [`commit_deadline`](crate::Server::commit_deadline) now, assuming the loop does it. An idle
    /// server's `None` arms nothing.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-commit-wakeup-notification.
    pub fn follow(&mut self, deadline: Option<u64>) -> TimerChange {
        let change = match (self.armed, deadline) {
            (armed, deadline) if armed == deadline => TimerChange::Keep,
            (_, Some(deadline)) => TimerChange::Arm(deadline),
            (Some(_), None) => TimerChange::Cancel,
            (None, None) => TimerChange::Keep,
        };
        self.armed = deadline;
        change
    }

    /// **The timer holds no deadline**: it fired, or the kernel refused the arm. The next
    /// [`follow`](Self::follow) arms it again if anything is still due, so a wake-up that found
    /// its deadline moved, or an arm that failed, is not the last.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-commit-wakeup-notification.
    pub fn disarmed(&mut self) {
        self.armed = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{CommitTimer, TimerChange};

    /// An idle server arms nothing, however often it is asked.
    #[test]
    fn an_idle_server_arms_nothing() {
        let mut timer = CommitTimer::new();
        for _ in 0..3 {
            assert_eq!(timer.follow(None), TimerChange::Keep);
        }
    }

    /// A deadline arms once, a later request under the same deadline changes nothing, and the
    /// commit that clears it cancels.
    #[test]
    fn a_deadline_arms_once_and_its_commit_cancels() {
        let mut timer = CommitTimer::new();
        assert_eq!(timer.follow(Some(10)), TimerChange::Arm(10));
        assert_eq!(timer.follow(Some(10)), TimerChange::Keep);
        assert_eq!(timer.follow(None), TimerChange::Cancel);
        assert_eq!(timer.follow(None), TimerChange::Keep);
    }

    /// A refused commit moves the deadline, and the timer follows it.
    #[test]
    fn a_moved_deadline_arms_again() {
        let mut timer = CommitTimer::new();
        assert_eq!(timer.follow(Some(10)), TimerChange::Arm(10));
        assert_eq!(timer.follow(Some(25)), TimerChange::Arm(25));
    }

    /// After a wake-up or a refused arm the timer holds nothing, so a deadline still due arms it
    /// again, the same deadline included, and one that was committed needs no cancel.
    #[test]
    fn after_it_is_disarmed_a_due_deadline_arms_again() {
        let mut timer = CommitTimer::new();
        assert_eq!(timer.follow(Some(10)), TimerChange::Arm(10));
        timer.disarmed();
        assert_eq!(timer.follow(Some(10)), TimerChange::Arm(10));
        timer.disarmed();
        assert_eq!(timer.follow(None), TimerChange::Keep);
    }
}
