//! **The session ledger**: one record for each root session, holding its ceiling in pages and what
//! it has charged against it, and the boot table that gives each kind of session its ceiling.
//! The spawn service holds the ledger for the life of the boot. This step only keeps it: no
//! request is charged and no region moves, so every boot that ran before runs the same.
//!
//! Rulings (2026-12-12 UTC): fork 1 A, provisional, maintainer: a build-time table in this crate,
//! one row for each kind of session, whose sum the boot checks against the pool, with today's
//! arithmetic as the defaults. Fork 8 A: no raise, so a ceiling is fixed for the session's life.
//!
//! Today's arithmetic, as the table's defaults:
//! - The console's ceiling is the size of the shell's budget (`split_shell_budget`), a rule
//!   ([`Ceiling::ShellBudget`]) and not a number, because the machine's memory decides it.
//! - A graphical terminal session's ceiling is [`GRAPHICAL_TERMINAL_SESSION_PAGES`], what one
//!   session is built from today. Its row counts only on a boot that can launch one.
//! - The pool the sum is checked against is the remainder pool plus the console's budget, because
//!   J6 of nifeos/nife#4824 returns that budget to the pool. The check asks whether a graphical
//!   session fits beside the console in what the boot leaves to sessions.
//!
//! J5 to J8 of nifeos/nife#4824 begin charging the ledger.
//!
//! # BUGS
//! - Until J6, the console's budget is split before the remainder pool and is counted as part of
//!   the pool, so the check promises nothing the boot does not already hold.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-ceilings.

use super::children::GRAPHICAL_TERMINAL_SESSION_PAGES;

/// A kind of session the boot gives a ceiling to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum RootSession {
    /// The boot's shell and everything it runs.
    Console,
    /// A `graphical_terminal` session.
    GraphicalTerminal,
}

/// How a row of the table states its ceiling.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Ceiling {
    /// The size of the shell's budget, known only once the boot has split it.
    ShellBudget,
    /// A fixed count of pages.
    Pages(u64),
}

/// **The boot ceiling table**: one row for each kind of root session.
pub(super) const ROOT_CEILINGS: [(RootSession, Ceiling); 2] = [
    (RootSession::Console, Ceiling::ShellBudget),
    (
        RootSession::GraphicalTerminal,
        Ceiling::Pages(GRAPHICAL_TERMINAL_SESSION_PAGES),
    ),
];

/// The table's sum exceeds the pool, or overflows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct OverPool {
    /// The sum of the ceilings; `u64::MAX` when it overflowed.
    pub(super) ceilings: u64,
    /// The pool it was checked against.
    pub(super) pool: u64,
}

/// A charge that would pass the ceiling.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct AtCeiling {
    /// Pages still free under the ceiling.
    pub(super) left: u64,
    /// Pages the charge asked for.
    pub(super) asked: u64,
}

#[derive(Clone, Copy, Debug)]
struct Record {
    ceiling: u64,
    charged: u64,
}

/// **The ledger**: a record for each [`RootSession`] the boot has, none for one it does not.
#[derive(Clone, Copy, Debug)]
pub(super) struct SessionLedger {
    console: Option<Record>,
    graphical_terminal: Option<Record>,
}

impl SessionLedger {
    fn slot(&mut self, session: RootSession) -> &mut Option<Record> {
        match session {
            RootSession::Console => &mut self.console,
            RootSession::GraphicalTerminal => &mut self.graphical_terminal,
        }
    }

    fn record(&self, session: RootSession) -> Option<Record> {
        match session {
            RootSession::Console => self.console,
            RootSession::GraphicalTerminal => self.graphical_terminal,
        }
    }

    /// `session`'s ceiling in pages, `None` when this boot has no such session.
    pub(super) fn ceiling(&self, session: RootSession) -> Option<u64> {
        self.record(session).map(|record| record.ceiling)
    }

    /// What `session` has charged, `None` when this boot has no such session.
    #[cfg_attr(not(test), allow(dead_code))] // J5 of nifeos/nife#4824 reads it.
    pub(super) fn charged(&self, session: RootSession) -> Option<u64> {
        self.record(session).map(|record| record.charged)
    }

    /// Charge `pages` to `session`, refusing with [`AtCeiling`] when that passes its ceiling.
    /// A session the boot does not have has a ceiling of 0.
    #[cfg_attr(not(test), allow(dead_code))] // J5 of nifeos/nife#4824 calls it.
    pub(super) fn charge(&mut self, session: RootSession, pages: u64) -> Result<(), AtCeiling> {
        let Some(record) = self.slot(session) else {
            return Err(AtCeiling {
                left: 0,
                asked: pages,
            });
        };
        let left = record.ceiling - record.charged;
        if pages > left {
            return Err(AtCeiling { left, asked: pages });
        }
        record.charged += pages;
        Ok(())
    }

    /// Return `pages` to `session`, saturating at 0.
    #[cfg_attr(not(test), allow(dead_code))] // J5 of nifeos/nife#4824 calls it.
    pub(super) fn release(&mut self, session: RootSession, pages: u64) {
        if let Some(record) = self.slot(session) {
            record.charged = record.charged.saturating_sub(pages);
        }
    }
}

/// **Resolve `table` into a ledger and check its sum against `pool_pages`.** A `ShellBudget` row
/// is `shell_budget_pages`; a `GraphicalTerminal` row is skipped when `graphical` is false.
/// Refuses with [`OverPool`] when the sum exceeds the pool or overflows.
pub(super) fn resolve(
    table: &[(RootSession, Ceiling)],
    shell_budget_pages: u64,
    graphical: bool,
    pool_pages: u64,
) -> Result<SessionLedger, OverPool> {
    let mut ledger = SessionLedger {
        console: None,
        graphical_terminal: None,
    };
    let mut sum = 0u64;
    for &(session, ceiling) in table {
        if session == RootSession::GraphicalTerminal && !graphical {
            continue;
        }
        let pages = match ceiling {
            Ceiling::ShellBudget => shell_budget_pages,
            Ceiling::Pages(pages) => pages,
        };
        let Some(next) = sum.checked_add(pages) else {
            return Err(OverPool {
                ceilings: u64::MAX,
                pool: pool_pages,
            });
        };
        sum = next;
        *ledger.slot(session) = Some(Record {
            ceiling: pages,
            charged: 0,
        });
    }
    if sum > pool_pages {
        return Err(OverPool {
            ceilings: sum,
            pool: pool_pages,
        });
    }
    Ok(ledger)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: [(RootSession, Ceiling); 2] = [
        (RootSession::Console, Ceiling::ShellBudget),
        (RootSession::GraphicalTerminal, Ceiling::Pages(648)),
    ];

    #[test]
    fn the_console_only() {
        let ledger = resolve(&TABLE, 1000, false, 1000).unwrap();
        assert_eq!(ledger.ceiling(RootSession::Console), Some(1000));
        assert_eq!(ledger.charged(RootSession::Console), Some(0));
    }

    #[test]
    fn both_rows() {
        let ledger = resolve(&TABLE, 1000, true, 5000).unwrap();
        assert_eq!(ledger.ceiling(RootSession::Console), Some(1000));
        assert_eq!(ledger.ceiling(RootSession::GraphicalTerminal), Some(648));
        assert_eq!(ledger.charged(RootSession::GraphicalTerminal), Some(0));
    }

    #[test]
    fn a_sum_equal_to_the_pool_is_accepted() {
        assert!(resolve(&TABLE, 1000, true, 1648).is_ok());
    }

    #[test]
    fn one_page_over_is_refused_with_both_figures() {
        let refused = resolve(&TABLE, 1000, true, 1647).unwrap_err();
        assert_eq!(
            refused,
            OverPool {
                ceilings: 1648,
                pool: 1647
            }
        );
    }

    #[test]
    fn an_overflowing_row_is_refused() {
        let table = [
            (RootSession::Console, Ceiling::Pages(u64::MAX)),
            (RootSession::GraphicalTerminal, Ceiling::Pages(1)),
        ];
        let refused = resolve(&table, 0, true, u64::MAX).unwrap_err();
        assert_eq!(refused.ceilings, u64::MAX);
    }

    #[test]
    fn a_charge_stops_at_the_ceiling() {
        let mut ledger = resolve(&TABLE, 10, false, 10).unwrap();
        assert_eq!(ledger.charge(RootSession::Console, 10), Ok(()));
        assert_eq!(ledger.charged(RootSession::Console), Some(10));
        assert_eq!(
            ledger.charge(RootSession::Console, 1),
            Err(AtCeiling { left: 0, asked: 1 })
        );
    }

    #[test]
    fn a_release_returns_to_zero_and_saturates() {
        let mut ledger = resolve(&TABLE, 10, false, 10).unwrap();
        ledger.charge(RootSession::Console, 7).unwrap();
        ledger.release(RootSession::Console, 7);
        assert_eq!(ledger.charged(RootSession::Console), Some(0));
        ledger.release(RootSession::Console, 3);
        assert_eq!(ledger.charged(RootSession::Console), Some(0));
    }

    #[test]
    fn a_session_the_boot_does_not_have_answers_none() {
        let mut ledger = resolve(&TABLE, 10, false, 10).unwrap();
        assert_eq!(ledger.ceiling(RootSession::GraphicalTerminal), None);
        assert_eq!(ledger.charged(RootSession::GraphicalTerminal), None);
        assert_eq!(
            ledger.charge(RootSession::GraphicalTerminal, 1),
            Err(AtCeiling { left: 0, asked: 1 })
        );
    }
}
