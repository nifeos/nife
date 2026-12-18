//! **A session's end frees what its held jobs still hold** (nifeos/nife#4824, proposal step 5,
//! fork 4 A): the release path a held job's label takes, whether the job was reaped on its own or
//! a child that ran it ended. Under fork 4 A the parent still holds the child's arena and destroys
//! it, so this module adds no verb and copies no region: the service sweeps what it filed for the
//! child's jobs.
//!
//! Name: provisional, minted 2026-12-18 (UTC) by lane/session-reclaims-arena.

use super::*;
use crate::image_request::SpawnEndpoint;

impl SpawnEndpoint {
    /// **Free everything held job `label` still holds**: its file-service window (sent `UNBIND`
    /// when a file service is there), its mounted tree's window, its due-reap mark, its resolver
    /// grants, and its installer reply endpoint. The region behind these lies in the session's
    /// arena, which the parent destroys, so nothing here deletes it.
    ///
    /// [`reaped`](SpawnEndpoint::reaped) calls it for the label being reaped, and
    /// [`forget_holdings`](SpawnEndpoint::forget_holdings) for every label the ended child held.
    /// Both run it after the holder entries are gone, and in a host test every step runs, since
    /// the pools and tables are this endpoint's own.
    ///
    /// Name: provisional, minted 2026-12-18 (UTC) by lane/session-reclaims-arena.
    pub(super) fn release_job_resources(&mut self, label: u64) {
        if let Some(w) = self.windows.reaped(label) {
            unbind(self.files, &mut self.windows, w);
        }
        self.disk_windows.reaped(label);
        self.due.reaped(label);
        self.forget_resolver(label);
        if let Some(ep) = self.clear_reply(label) {
            capability_delete(ep);
        }
    }

    /// **Take the reply endpoint filed for the installer holder labeled `label`**, and return its
    /// slot, or `None` when no entry matches. Split out of
    /// [`release_job_resources`](SpawnEndpoint::release_job_resources) so a host test can check the
    /// entry is gone without the `capability_delete` the real path follows it with.
    ///
    /// Name: provisional, minted 2026-12-18 (UTC) by lane/session-reclaims-arena.
    pub(super) fn clear_reply(&mut self, label: u64) -> Option<u64> {
        let r = self
            .replies
            .iter_mut()
            .find(|r| r.is_some_and(|(l, ..)| l == label))?;
        r.take().map(|(_, ep, _)| ep)
    }
}
