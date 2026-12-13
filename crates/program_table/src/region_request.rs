//! **A shell asks the spawn service for a job's region** (nifeos/nife#4784, J5): the request's words
//! and the at-ceiling refusal. Re-exported by [`spawn_protocol`](crate::spawn_protocol), where
//! callers read them.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-region-request.

/// **Not a spawn: the shell asks for a region for a job** (nifeos/nife#4784, J5). Word 0 is the page
/// count, word 1 is zero, and the rest of word 2 is zero. The progenitor answers on the asker's
/// result endpoint with one message. On a grant that message is `(SPAWN_OK, pages, 0)`, followed by
/// one capability, the region itself with every right. On a refusal it is [`at_ceiling`] or
/// `(SPAWN_FAILED, 0, 0)`. Bit 50 is `LEDGER_BIT` in nifeos/nife#4838 (J1), so this one is 51.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-region-request.
const REGION_BIT: u64 = 1 << 51;

/// **The "region" request for `pages` pages** (`REGION_BIT`): the three words the shell sends to
/// ask the spawn service for a job's region.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-region-request.
#[must_use]
pub const fn region_request(pages: u64) -> (u64, u64, u64) {
    (pages, 0, REGION_BIT)
}

/// **The page count a region request asks for, if this first message is one.** The progenitor asks
/// it right after [`released_label`](crate::spawn_protocol::released_label) and before [`activation`](crate::spawn_protocol::activation) and [`wiring`](crate::spawn_protocol::wiring), because under the
/// bit no other bit of word 2 means anything.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-region-request.
#[must_use]
pub const fn region_request_pages(w0: u64, w2: u64) -> Option<u64> {
    if w2 & REGION_BIT != 0 { Some(w0) } else { None }
}

/// **The progenitor's refusal of a region past the session's memory ceiling** (fork 6 A,
/// 2026-12-12). Word 1 is the pages left under the ceiling, and word 2 is the pages asked. It is
/// distinct from [`SPAWN_NO_MEMORY`](crate::spawn_protocol::SPAWN_NO_MEMORY): there the caller's region ran out while an image was laid, and
/// here the ceiling refused the region before anything was split. Nothing is split. Twenty-three
/// below `u64::MAX`, for [`JOB_FAULTED`](crate::spawn_protocol::JOB_FAULTED)'s reason.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-region-request.
pub const SPAWN_AT_CEILING: u64 = u64::MAX - 23;

/// **The three words of [`SPAWN_AT_CEILING`]**: the word, then the pages left, then the pages asked.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-region-request.
#[must_use]
pub const fn at_ceiling(left: u64, asked: u64) -> (u64, u64, u64) {
    (SPAWN_AT_CEILING, left, asked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spawn_protocol::{Activation, Wiring, activation_request, release, request};

    /// A region request carries its page count and is told apart by its bit.
    #[test]
    fn a_region_request_round_trips() {
        let (w0, w1, w2) = region_request(384);
        assert_eq!(region_request_pages(w0, w2), Some(384));
        assert_eq!(w1, 0);
    }

    /// Nothing else is a region request, so the progenitor's test of it never takes a spawn.
    #[test]
    fn no_other_request_is_a_region_request() {
        let (w0, _, w2) = release(5);
        assert_eq!(region_request_pages(w0, w2), None);
        let (w0, _, w2) = activation_request(Activation::Install, 100);
        assert_eq!(region_request_pages(w0, w2), None);
        let all = Wiring {
            interruptible: true,
            sink: true,
            source: true,
            diagnostics: true,
            directory_grant: true,
            second_directory_grant: true,
            screen: true,
            image: true,
            run_unvouched: true,
            program_arguments: true,
            nameset: true,
            machine: true,
            graphics: true,
            keyboard: true,
            held: true,
            shell_child: true,
            ledger: true,
        };
        let (w0, _, w2) = request(3, 2, 64, all);
        assert_eq!(region_request_pages(w0, w2), None);
    }

    /// The ceiling refusal carries the pages left, then the pages asked.
    #[test]
    fn the_at_ceiling_words_carry_left_then_asked() {
        assert_eq!(at_ceiling(120, 384), (SPAWN_AT_CEILING, 120, 384));
    }
}
