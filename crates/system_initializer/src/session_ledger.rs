//! **Each session's ledger page, rewritten before the jobs that carry it** (nifeos/nife#4824, fork 9a,
//! ruled D on 2026-12-13 (UTC)): [`LedgerSource`] is what the service keeps for one session, and
//! [`Service::write_ledger`] writes the figures. A child file of [`spawn_loop`](crate::spawn_loop), not
//! a module of its own, for the reason that module's header gives.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.

use super::*;

/// **One session's ledger page, as the spawn service holds it** (nifeos/nife#4824, fork 9a): the
/// frame it writes the figures into, and the capability on the session's budget it asks
/// `MemoryRegion::USAGE` of. The budget is the full-rights capability the service already held when
/// it built the session: there is no primitive that narrows a capability within this service's own
/// table, so it is kept whole and used only to ask `USAGE`, which needs `ENUMERATE` alone.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
#[derive(Clone, Copy)]
pub(super) struct LedgerSource {
    pub(super) frame: u64,
    pub(super) budget: u64,
}

impl Service<'_> {
    /// **Write the ledger page of the session whose request carries `badge`** (nifeos/nife#4824,
    /// fork 9a): `0` is the boot shell, and [`spawn_protocol::shell_request_badge`] of a label is
    /// that isolated child. Asks the session's budget each `MemoryRegion::USAGE` record and writes
    /// the answers into the session's frame through a scratch mapping, which is given up at once.
    /// When the budget refuses any record, or the scratch window will not map, nothing is written
    /// and a reader sees the last figures.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub(super) fn write_ledger(&self, badge: u64) {
        let source = if badge == 0 {
            self.c.shell_ledger
        } else {
            self.spawn.child_of(badge).and_then(|route| route.ledger)
        };
        let Some(LedgerSource { frame, budget }) = source else {
            return;
        };
        let Some(ledger) = spawn_protocol::ledger_page::Ledger::from_usage(|record| {
            user_mode_runtime::memory_region_usage(budget, record)
        }) else {
            return;
        };
        let Ok(ours) = process_builder::map_scratch(frame, true, self.c.own_ut) else {
            return;
        };
        // SAFETY: `ours` is a page `map_scratch` mapped read/write just above, so it is page-aligned
        // and holds `WORDS` words, and nothing else in this process points into it.
        let page = unsafe {
            core::slice::from_raw_parts_mut(
                ours as usize as *mut u64,
                spawn_protocol::ledger_page::WORDS,
            )
        };
        ledger.write(page);
        process_builder::give_up_own_page(ours);
    }
}
