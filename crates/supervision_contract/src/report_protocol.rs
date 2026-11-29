//! **The report protocol.** Every process in the tree holds a `WRITE` view of one report endpoint and
//! says what happened on it; the tree's parent is the receiver (the progenitor on a real boot, the
//! kernel's `authority_tests` in a test). Mirrored in kernel/src/user.rs (`authority_tests`), the
//! same way the net client's selectors are.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

/// init dropped its construction authority. `w1` = 1 if using the dropped budget then failed,
/// `w2` = the negated error code (1 = `NoSuchSlot`: the slot is empty, there is nothing to name).
///
/// Name: ratified 2026-10-18 (calef: "Progenitors numbers are ratified."), replacing `REPORT_INIT_DROPPED`.
pub const REPORT_CONSTRUCTION_AUTHORITY_DROPPED: u64 = 1;
/// A sub-server instance ran. `w1` = which attempt it is (0 = the original, 1+ = a restart).
pub const REPORT_SERVER_RAN: u64 = 2;
/// The sub-server's supervisor saw one of its children die. `w1` = the child's label (one of
/// [`SUB_SERVER_LABELS`](crate::SUB_SERVER_LABELS)) as the kernel delivered it with the death message, `w2` = the event
/// (fault or exit). `root_supervisor` reports its own children's deaths under the same kind, with
/// the tid in `w1`, because it labels nobody. *(The label in `w1` is milestone 105 (the two forks)'s; it
/// was the tid until then.)*
pub const REPORT_SUP_SAW_DEATH: u64 = 3;
/// The supervisor's retry budget ran out; its policy is to stop. `w1` = restarts attempted.
pub const REPORT_SUP_GAVE_UP: u64 = 4;
/// Something in the tree could not be built. `w1` = a stage code, so a broken tree is debuggable
/// rather than silent.
pub const REPORT_FAILED: u64 = 9;
