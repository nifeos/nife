//! **The session ceilings' line in the boot transcript**: the progenitor says its ceiling table
//! fits the pool, or halts naming the sum (nifeos/nife#4839). Kept apart from `boot.rs`, which sits
//! near the 2,000-line ceiling §266 (a Rust source file stays under 2,000 lines) sets.
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-ceilings.

/// What the progenitor says when the boot ceiling table fits the pool, up to its first figure.
pub(super) const SESSION_CEILINGS_POSITIVE: &str = "session ceilings: console ";

/// What the progenitor says when the table's sum exceeds the pool, before it halts.
pub(super) const SESSION_CEILINGS_NEGATIVE: &str = "the session ceilings add up to ";

#[cfg(test)]
mod tests {
    use super::super::boot_claim_complaint;
    use super::*;

    /// A boot that says its session ceilings passes the claim; one that halts on them, or never
    /// says them, does not.
    #[test]
    fn every_boot_must_say_its_session_ceilings() {
        let complaint = |transcript: &str| {
            boot_claim_complaint(
                transcript,
                "its session ceilings",
                SESSION_CEILINGS_POSITIVE,
                SESSION_CEILINGS_NEGATIVE,
            )
        };
        assert_eq!(
            complaint(
                "progenitor: session ceilings: console 900 pages, graphical terminal 648 pages, \
                 of a 2000-page pool\n"
            ),
            None
        );
        assert!(
            complaint(
                "progenitor: the session ceilings add up to 90 pages, more than the 9-page pool;\n"
            )
            .is_some()
        );
        assert!(complaint("progenitor: nothing here\n").is_some());
    }
}
