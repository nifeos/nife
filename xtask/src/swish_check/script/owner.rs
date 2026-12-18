//! **The owner's console** (DECISIONS §221): suspending and resuming an identity, vouching
//! for a local build, and the rollback that takes the vouch away.
//!
//! Cut from the table in `script.rs` verbatim by milestone 900 (the swish-check script
//! splits by topic before it crosses the ceiling).
//!
//! Name: provisional (milestone 900's lane, 2026-10-15 UTC).

use super::*;

/// **What `vouch <file>` asks before it records a generation** (decision 339, F3 A): the manifest's
/// asks in the same words `jig install` prints, then one yes. Through the closing space for the
/// reason the install question gives.
const VOUCH_QUESTION: &str = "grant these and vouch? [y/N] ";

/// The owner's-console rows of [`SWISH_CHECK_SCRIPT`], in table order.
pub(super) const LINES: &[Line] = &[
    // **The owner suspends and resumes an identity** (milestone 152 (durable delegation), calef's
    // §108 (disabling credentials kills the durable session) ruling of 2026-09-26). `user` edits `login_contract::SUSPENDED_LIST` at this prompt's
    // root, the file service's, in the format `login` reads at a login and at start-up; the kernel
    // suite's `login_tests` prove what it does with it. Here: the
    // two verbs answer, the file is where `login` looks, and a malformed line changes nothing.
    line(0, "user suspend alice", &["suspended alice"]),
    line(0, "ls", &["suspended"]),
    line(0, "user resume alice", &["resumed alice"]),
    line(
        0,
        "user delete alice",
        &["user suspend <name> | user resume <name>"],
    ),
    // **The owner vouches for a local build** (DECISIONS §221 (the boot prompt is the owner's
    // console), ruling 1). `installed/unvouched` is the fresh build the D2 lines above ran on the
    // ruling's endowment (slots 0, 1 and 2). Vouching writes a generation that lists its digest,
    // so the same bytes are now judged vouched, on the manifest note they carry (milestone 597
    // (a program carries its manifest in an ELF note)). The witness's note asks for the network,
    // entropy and the process domain, and the vouch grants what the note asks (decision 339), so
    // vouched it holds all three. A rollback takes the vouch away and the census is D2's again:
    // unvouched, the note's asks grant nothing and the bytes run.
    asked(
        0,
        "vouch installed/unvouched",
        (VOUCH_QUESTION, "y"),
        &[
            "installed/unvouched asks for:",
            "reaches the network (connects out)",
            "grant these and vouch? [y/N] y\n",
            "vouched; generation 4 is live",
        ],
    ),
    line(
        0,
        "caps installed/unvouched",
        &["provenance: vouched by the owner in activation generation 4 (digest sha256:"],
    ),
    // **A vouch claims no name** (§229 B2): the entry is found by the bytes' digest and never by
    // the name it was recorded under, so the bare word reaches nothing.
    line(0, "unvouched", &["no such program"]),
    line(
        0,
        crate::disk::INSTALLED_UNVOUCHED,
        &[
            "network: REACHED (slot 10 answered)",
            "entropy: REACHED (slot 9 answered)",
            "domain: REACHED (slot 7 answered)",
            "reboot: refused (no capability at slot 13)",
            "slots held: 0 7 9 10\n",
        ],
    ),
    line(1, "jig rollback", &["rolled back; generation 3 is live"]),
    line(
        0,
        "caps installed/unvouched",
        &["provenance: unvouched (digest sha256:"],
    ),
    line(
        1,
        crate::disk::INSTALLED_UNVOUCHED,
        &["slots held: 0 1 2\n"],
    ),
];
