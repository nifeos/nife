//! **The spawn service grants a console job's region** (nifeos/nife#4784, J5): the one request
//! whose answer is a region split from the console's arena.
//!
//! A child file of [`spawn_loop`](crate::spawn_loop), as [`shell_child`](crate::shell_child) is,
//! for the reason that module's header gives, and so that `spawn_loop` stays under §266 (a Rust
//! source file stays under 2,000 lines).
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-region-request.

use super::*;
use crate::session_ledger::AtCeiling;

impl Service<'_> {
    /// **Grant the console's job a region of `pages` pages** from the console's arena, or refuse.
    /// The answer goes to the asker's result endpoint, and the checks run in this order:
    /// 1. An isolated child (`badge != 0`) is refused with `SPAWN_FAILED`: its memory is the slice
    ///    its parent asked for and delegated (J7 of nifeos/nife#4824), and the child splits its
    ///    jobs from that.
    /// 2. A count of 0, or over `u32::MAX`, is refused with `SPAWN_FAILED`.
    /// 3. A request past the ceiling is refused with
    ///    [`at_ceiling`](spawn_protocol::at_ceiling): the pages left and the pages asked, with
    ///    nothing split (fork 6 A, 2026-12-12). The pages spent are the arena's `COMMITTED`
    ///    watermark (fork 3 A, 2026-12-12).
    /// 4. A split the kernel refuses is `SPAWN_FAILED`.
    ///
    /// On a grant the answer is `(SPAWN_OK, pages, 0)` and the region, with every right. The plain
    /// split is used, not [`SpawnEndpoint::split`]: no reaped message frees arena pages.
    pub(super) fn grant_region(&mut self, badge: u64, pages: u64) {
        let answer = self.spawn.answer_to(badge, self.c.result_ep);
        let failed = || (spawn_protocol::SPAWN_FAILED, 0, 0);
        // An isolated child never asks: its memory is the slice its parent asked for and
        // delegated (J7 of nifeos/nife#4824), and the child splits its jobs from that.
        if badge != 0 || pages == 0 || pages > u64::from(u32::MAX) {
            let (r0, r1, r2) = failed();
            send(answer, r0, r1, r2);
            return;
        }
        let committed = user_mode_runtime::memory_region_usage(
            self.c.console_arena,
            moho_abi::usage::COMMITTED,
        );
        if committed < 0 {
            let (r0, r1, r2) = failed();
            send(answer, r0, r1, r2);
            return;
        }
        if let Err(AtCeiling { left, asked }) =
            self.c
                .session_ledger
                .admit(RootSession::Console, committed as u64, pages)
        {
            let (r0, r1, r2) = spawn_protocol::at_ceiling(left, asked);
            send(answer, r0, r1, r2);
            return;
        }
        match memory_region_split(self.c.console_arena, pages) {
            Ok(region) => {
                send(answer, spawn_protocol::SPAWN_OK, pages, 0);
                // As `process_builder::hand_to_requester`: ours goes whether or not the send did.
                let _ = send_capability(answer, region, moho_abi::rights::ALL, 0);
                capability_delete(region);
            }
            Err(_) => {
                let (r0, r1, r2) = failed();
                send(answer, r0, r1, r2);
            }
        }
    }
}
