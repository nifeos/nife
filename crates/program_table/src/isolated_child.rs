//! **The isolated child shell on the wire** (milestone 52 (subshells without `fork`), DECISIONS
//! §160 (what a subshell copies)): what `swish -c`'s child is called, where it finds what it was
//! given, and the two badges that tell its requests and its last word from the boot shell's.
//!
//! [`spawn_protocol`](crate::spawn_protocol) re-exports every name here, and keeps them in a file
//! of their own so it stays under §266 (a Rust source file stays under 2,000 lines). Both sides of
//! the exchange read them, so they live beside the rest of the protocol and move with it.
//!
//! The pass set is here too: what a child's parent passed it (ruled 2026-12-12 (UTC),
//! nifeos/nife#4771).
//!
//! Name: provisional (milestone 52's lane, 2026-12-11 UTC).

/// **The budget an isolated child shell is split from its parent**, in pages (milestone 52,
/// DECISIONS §160 (what a subshell copies)). The parent splits it off its own untyped and delegates
/// it with every right, so the child's heap, its pipes and any `--mem` it grants come from memory
/// that is the parent's; destroying the child's subtree returns what is left.
///
/// Counted from what a shell spends the day it starts, since every page a child can reach comes out
/// of this one split: its 32 KiB heap and that heap's tables (about ten pages), the image window's
/// page tables (33, once a shell, and every page a line's arguments and grant travel on is written
/// through that window), the exit endpoint a held job reports on, and the region of a
/// directory-granted held job ([`crate::DIRECTORY_JOB_REGION_PAGES`], 98) comes to about 146. 192
/// is that with room for a redirection or a `--mem` grant. A child given less than 146 fails the
/// first line that runs a program with a directory grant, saying its budget is spent, which is
/// what a split of 128 does under QEMU.
///
/// Name: provisional.
pub const SHELL_CHILD_BUDGET_PAGES: u64 = 192;

/// **Where an isolated child shell reads the command line it was started with** (milestone 52):
/// [`SHELL_CHILD_SLOTS`]'s arguments, one `moho_abi::program_argument` page mapped read-only. The
/// value is the same address a `std` program's args page takes
/// (`std_runtime_contract::ARGS_PAGE`), so the two runtimes read a line off the same place; the
/// child is native, and this crate still owns the number here because both the shell and the spawn
/// service read it.
///
/// Name: provisional.
pub const SHELL_ARGUMENTS_PAGE: u64 = 0x1400_0000;

/// **Where an isolated child shell finds what it was given** (milestone 52, DECISIONS §160),
/// written once here because the parent, the spawn service and the child all read it.
///
/// The slots are the child's own, laid out from 0, and the service places them while it builds the
/// child: nothing the parent delegates reaches the child anywhere else. A slot missing from a build
/// is a capability the child does not hold, and it refuses the line that asked for one rather than
/// reading an empty table.
///
/// Name: provisional.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ShellChildSlots {
    /// `WRITE` on the terminal's byte sink, where everything the child prints goes
    /// ([`crate::spawn_protocol::Wiring::shell_child`]'s child has no terminal of its own).
    pub sink: u64,
    /// `WRITE` on the spawn endpoint, badged [`shell_request_badge`] of the child's label, so the
    /// service can tell whose program it is building and answer on this child's
    /// [`result`](ShellChildSlots::result).
    pub spawn: u64,
    /// `READ` on a result endpoint minted for this child: where the spawn service answers the
    /// programs the child runs, and nothing else.
    pub result: u64,
    /// The child's untyped, split from the parent's own budget ([`SHELL_CHILD_BUDGET_PAGES`]).
    pub budget: u64,
    /// `WRITE` on the caretaker that serves the directory the child stands in, with the file
    /// service's page mapped at the shell's usual window.
    pub directory: u64,
    /// `WRITE` on the spawn endpoint, badged [`shell_status_badge`] of the child's label: the one
    /// message a child sends when its line is done.
    pub status: u64,
}

/// The child's slots, as [`ShellChildSlots`] describes them.
///
/// Name: provisional.
pub const SHELL_CHILD_SLOTS: ShellChildSlots = ShellChildSlots {
    sink: 0,
    spawn: 1,
    result: 2,
    budget: 3,
    directory: 4,
    status: 5,
};

/// **The role word an isolated child shell is started with** (milestone 52): the first of its three
/// `START` words, ahead of its directory rights. The service writes it (it builds the child) and the
/// child shell reads it at `_start` to know it is a child and not the boot prompt, so it lives here,
/// beside [`SHELL_CHILD_SLOTS`], and neither side states the number alone.
///
/// Name: provisional.
pub const SHELL_CHILD_ROLE: u64 = 7;

/// **The bit that marks a badge as an isolated child shell's spawn request** (milestone 52,
/// DECISIONS §160 (what a subshell copies)). The service mints a `WRITE` copy of the spawn endpoint
/// carrying [`shell_request_badge`] of the child's label for each child it builds, and the child's
/// own program requests arrive on it. The label is below 2³², as an
/// [`installer_badge`](crate::spawn_protocol::installer_badge)'s is, and the badge is none of
/// [`UNDERTAKER_BADGE`](crate::spawn_protocol::UNDERTAKER_BADGE),
/// [`LEASE_BADGE`](crate::spawn_protocol::LEASE_BADGE),
/// [`SUPERVISION_BADGE`](crate::spawn_protocol::SUPERVISION_BADGE) or an installer's, so the
/// sender's kind is one test.
///
/// Name: provisional.
pub const SHELL_REQUEST_BADGE: u64 = 1 << 60;

/// **The bit that marks a badge as an isolated child shell's final status** (milestone 52): the one
/// message a child sends when its line is done, carrying the child shell's status code in `w0`
/// (`0` ran, `1` failed, `2` refused), after which the service answers the child's parent. Distinct
/// from [`SHELL_REQUEST_BADGE`] so the service never has to guess whether the words are a request or
/// a status.
///
/// Name: provisional.
pub const SHELL_STATUS_BADGE: u64 = 1 << 61;

/// The spawn endpoint's badge for requests from the isolated child labeled `label`.
///
/// Name: provisional.
#[must_use]
pub const fn shell_request_badge(label: u64) -> u64 {
    SHELL_REQUEST_BADGE | (label & 0xffff_ffff)
}

/// The spawn endpoint's badge for the final status of the isolated child labeled `label`.
///
/// Name: provisional.
#[must_use]
pub const fn shell_status_badge(label: u64) -> u64 {
    SHELL_STATUS_BADGE | (label & 0xffff_ffff)
}

/// **The label a child shell's request badge carries**, or `None` for a badge that is not one
/// ([`SHELL_REQUEST_BADGE`]).
///
/// Name: provisional.
#[must_use]
pub const fn shell_request_label(badge: u64) -> Option<u64> {
    if badge & SHELL_REQUEST_BADGE != 0 {
        Some(badge & 0xffff_ffff)
    } else {
        None
    }
}

/// **The label a child shell's status badge carries**, or `None` for a badge that is not one
/// ([`SHELL_STATUS_BADGE`]).
///
/// Name: provisional.
#[must_use]
pub const fn shell_status_label(badge: u64) -> Option<u64> {
    if badge & SHELL_STATUS_BADGE != 0 {
        Some(badge & 0xffff_ffff)
    } else {
        None
    }
}

/// **A directory grant from an isolated child that stands below the namespace root** (milestone 52,
/// DECISIONS §160 (what a subshell copies)). The service builds every caretaker by descending from
/// the root of the tree it holds, so a grant naming things in the child's subtree would hand the
/// job the same names in the root's: the wrong subtree, silently. Refused rather than mis-granted,
/// twelve below `u64::MAX` for [`JOB_FAULTED`](crate::spawn_protocol::JOB_FAULTED)'s reason.
/// Nothing ran.
///
/// Name: provisional.
pub const SPAWN_CHILD_BELOW_ROOT: u64 = u64::MAX - 12;

/// **The child is running, and the capability with this word is its result endpoint** (milestone 52
/// (subshells without `fork`)): the service sends it to the parent once the child starts, `WRITE`
/// only, so the parent can pass on a fault the undertaker reported on the parent's own result
/// endpoint ([`JOB_FAULTED`](crate::spawn_protocol::JOB_FAULTED)) to the child, whose job it most
/// likely was. Never a status ([`is_shell_child_answer`]), so a parent that does not take the
/// capability passes it over. Thirteen below `u64::MAX`, for
/// [`JOB_FAULTED`](crate::spawn_protocol::JOB_FAULTED)'s reason.
///
/// Name: provisional.
pub const SHELL_CHILD_STARTED: u64 = u64::MAX - 13;

/// **The capability with this word is the child's own region, and the word names the child**
/// (nifeos/nife#4774, ruled 2026-12-12 (UTC)): the service sends its parent a `WRITE` copy of the
/// region it built the child shell in, right after [`SHELL_CHILD_STARTED`], so a `^C` at the
/// parent's prompt can end a child that never ends. The parent `DESTROY`s the region, which ends
/// the child silently, then sends [`release`](crate::spawn_protocol::release) of the label this
/// word carries, and the service answers [`SHELL_CHILD_FAILED`] for the child as it does for any
/// child reaped without a status. The label is below 2³², as the badges' are
/// ([`shell_request_badge`]).
///
/// The service's own copy goes as it sends this one, so the region still has one holder: the
/// party that asked for the child. Neither a status nor a sentinel: the high bits are exactly this
/// one, and every sentinel's are all set ([`shell_child_region_label`]).
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/swish-c-interrupt.
pub const SHELL_CHILD_REGION: u64 = 1 << 62;

/// The word the child labeled `label`'s region travels to its parent with
/// ([`SHELL_CHILD_REGION`]).
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/swish-c-interrupt.
#[must_use]
pub const fn shell_child_region_word(label: u64) -> u64 {
    SHELL_CHILD_REGION | (label & 0xffff_ffff)
}

/// **The label a region word carries**, or `None` for any word that is not one
/// ([`SHELL_CHILD_REGION`]). The whole high half must be the marker alone, so no status code and
/// no sentinel near `u64::MAX` reads as one.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/swish-c-interrupt.
#[must_use]
pub const fn shell_child_region_label(word: u64) -> Option<u64> {
    if word & !0xffff_ffff == SHELL_CHILD_REGION {
        Some(word & 0xffff_ffff)
    } else {
        None
    }
}

/// **A request from an isolated child for what only the owner's console is given** (milestone 52,
/// DECISIONS §221 (the boot prompt is the owner's console)): a graphical terminal session, or a
/// program whose manifest declares the console's input. Either would hand the child the keyboard
/// the person at the console types on, which its parent did not hold for it to derive. Refused
/// before anything is built, fourteen below `u64::MAX` for
/// [`JOB_FAULTED`](crate::spawn_protocol::JOB_FAULTED)'s reason. Nothing ran.
///
/// Name: provisional.
pub const SPAWN_NOT_IN_A_CHILD: u64 = u64::MAX - 14;

/// **A request from an isolated child for a job whose manifest declares a service authority the
/// child was not passed** (milestone 52, ruled 2026-12-12 (UTC)): a child is an authority boundary
/// and holds no service authority, so the service grants nothing to a job it requests. One word per
/// authority, so the child's refusal names the one it lacks; a manifest that declares several is
/// refused with the first in this order. Nothing is built. Fifteen to twenty-two below `u64::MAX`.
///
/// Name: provisional, each of the eight.
pub const SPAWN_CLOCK_NOT_PASSED: u64 = u64::MAX - 15;
/// The supervision domain view ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_DOMAIN_NOT_PASSED: u64 = u64::MAX - 16;
/// The inert-configuration page ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_CONFIGURATION_NOT_PASSED: u64 = u64::MAX - 17;
/// The entropy service ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_ENTROPY_NOT_PASSED: u64 = u64::MAX - 18;
/// The network stack and its resolver ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_NETWORK_NOT_PASSED: u64 = u64::MAX - 19;
/// The view of the job budget ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_JOB_BUDGET_NOT_PASSED: u64 = u64::MAX - 20;
/// The reboot object ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_REBOOT_NOT_PASSED: u64 = u64::MAX - 21;
/// The file server's sync endpoint ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_SYNC_NOT_PASSED: u64 = u64::MAX - 22;

/// **Whether `answer` is one of the eight words that refuse a child a service authority**
/// ([`SPAWN_CLOCK_NOT_PASSED`] down to [`SPAWN_SYNC_NOT_PASSED`]).
///
/// Name: provisional.
#[must_use]
pub const fn is_not_passed(answer: u64) -> bool {
    answer <= SPAWN_CLOCK_NOT_PASSED && answer >= SPAWN_SYNC_NOT_PASSED
}

/// **The authorities a parent can pass an isolated child, each with the word that refuses it**
/// (milestone 52, ruled 2026-12-12 (UTC), B, nifeos/nife#4771). The name is what `swish -c --pass`
/// takes, spelled as the `moho_abi::grant::Manifest` field that declares the authority; the word is
/// the one the service answers when a job declares it and the child was not passed it.
///
/// The order is the order `Wants::not_passed` checks them in. Entry `i` is bit `1 << i` of a pass
/// set, and the set rides in the third word of the child's role message (the `SHELL_CHILD_ROLE`
/// message the shell sends the service), where the service checks it against [`ALL_PASSABLE`]. A
/// name added here must be added to `grant_plan`'s `IsolateMalformed` sentence (a test checks it).
/// The owner's console's own parts have no name here, so they can never be passed.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-pass.
pub const PASSABLE: [(&[u8], u64); 8] = [
    (b"clock", SPAWN_CLOCK_NOT_PASSED),
    (b"domain", SPAWN_DOMAIN_NOT_PASSED),
    (b"configuration", SPAWN_CONFIGURATION_NOT_PASSED),
    (b"entropy", SPAWN_ENTROPY_NOT_PASSED),
    (b"network", SPAWN_NETWORK_NOT_PASSED),
    (b"job_budget", SPAWN_JOB_BUDGET_NOT_PASSED),
    (b"reboot", SPAWN_REBOOT_NOT_PASSED),
    (b"sync", SPAWN_SYNC_NOT_PASSED),
];

/// **The pass set that passes every authority in [`PASSABLE`]**: one bit each, so a role message
/// whose third word has a bit outside it is not a child request.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-pass.
pub const ALL_PASSABLE: u64 = 0xff;
const _: () = assert!(ALL_PASSABLE == (1 << PASSABLE.len()) - 1);

/// **The bit of a pass set that `refusal` is for**: the bit of the [`PASSABLE`] entry whose refusal
/// word is `refusal`, or 0 when none is.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-pass.
#[must_use]
pub const fn pass_bit(refusal: u64) -> u64 {
    let mut i = 0;
    while i < PASSABLE.len() {
        if PASSABLE[i].1 == refusal {
            return 1 << i;
        }
        i += 1;
    }
    0
}

/// **The pass set a `--pass` list names**, or `None` when the list is empty or any comma-separated
/// item is empty or not a name in [`PASSABLE`]. A name repeated is counted once.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-pass.
#[must_use]
pub fn pass_set(names: &[u8]) -> Option<u64> {
    let mut set = 0;
    for item in names.split(|&b| b == b',') {
        let i = PASSABLE.iter().position(|(name, _)| *name == item)?;
        set |= 1 << i;
    }
    Some(set)
}

/// **What the service answers a parent when its isolated child ends without a status** (milestone
/// 52): the child was reaped (it faulted, or it exited without reporting), so there is no status to
/// forward and `1` (failed) is the truthful one. It is a `swish::Status` code, never a sentinel,
/// because the parent tells the child's answer from a stray word on the shared endpoint by value
/// alone ([`is_shell_child_answer`]).
///
/// Name: provisional.
pub const SHELL_CHILD_FAILED: u64 = 1;

/// **Whether `w0` is an isolated child's answer to its parent** (milestone 52): a `swish::Status`
/// code (`0` ran, `1` failed, `2` refused). The parent waits on the shared result endpoint, where a
/// faulted job of the child's also lands ([`JOB_FAULTED`](crate::spawn_protocol::JOB_FAULTED)), so
/// it takes only this shape as the child's word and keeps waiting past the rest.
///
/// Name: provisional.
#[must_use]
pub const fn is_shell_child_answer(w0: u64) -> bool {
    w0 <= 2
}
