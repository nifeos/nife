//! **The construction protocol: the supervisor asks, the spawner builds.** The supervisor holds no
//! memory, so it cannot build anything; the spawner holds a budget and one program image, so it
//! cannot build anything else. Reaping is not asked here: it is on the supervision endpoint the
//! supervisor already holds (§32 (a supervisor may collect a corpse without being able to build
//! one)).
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

/// `send(req, REQ_BUILD, attempt, label)` -> `(REP_BUILT, 0, 0)` or `(REP_FAILED, 0, 0)`. The
/// spawner starts the child with `attempt` in its second argument register and stamps `label` on
/// its supervision capability (milestone 105), so the kernel hands `label` back with its death
/// message. `label` must be nonzero, because `rendezvous::BADGE` refuses zero; the child is never
/// told it.
pub const REQ_BUILD: u64 = 1;

/// **The labels `supervision_tree_parent`'s plan gives the test tree's two children, and the
/// attempt each starts at** (milestone 105, DECISIONS §148 (resolves by asking the kernel) as
/// amended 2026-10-04; name provisional). The first starts at attempt 0, which
/// `first_attempt_crasher` crashes on; the second at attempt 10, which it finishes, so a
/// supervisor that confused them would restart the wrong one. Mirrored in the kernel's
/// `authority_tests`. A real tree's labels are its parent's, in its [`crate::tree_plan::TreePlan`].
///
/// Name: provisional, milestone 105 (the two forks)'s lane, 2026-10-05 (UTC). Plural because it holds both children's labels and their
/// first attempts; `CHILD_LABELS` was considered and is less specific about whose children.
pub const SUB_SERVER_LABELS: [(u64, u64); 2] = [(0x1abe_0a01, 0), (0x1abe_0b02, 10)];

/// Reply code: the build succeeded.
pub const REP_BUILT: u64 = 1;
/// Reply code: the build failed (out of budget, a bad image, or a loader refusal).
pub const REP_FAILED: u64 = 3;
