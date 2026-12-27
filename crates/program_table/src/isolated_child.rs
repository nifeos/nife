//! **The isolated child shell on the wire** (milestone 52 (subshells without `fork`), DECISIONS
//! §160 (what a subshell copies)): what `swish -c`'s child is called, where it finds what it was
//! given, and the two badges that tell its requests and its last word from the boot shell's.
//!
//! [`spawn_protocol`](crate::spawn_protocol) re-exports every name here, and keeps them in a file
//! of their own so it stays under §266 (a Rust source file stays under 2,000 lines). Both sides of
//! the exchange read them, so they live beside the rest of the protocol and move with it.
//!
//! The pass list is here too: what a child's parent passed it, and the size of its slice (ruled
//! 2026-12-12 (UTC), nifeos/nife#4771).
//!
//! Name: provisional (milestone 52's lane, 2026-12-11 UTC).

use crate::STD_REGION_PAGES;

/// **What a running isolated child holds of its own budget before its first job's region**, in
/// pages (milestone 52 (subshells without `fork`)). Measured on nifeos/nife#4773 under
/// `script/swish-check --arch x86_64`, reading the budget's usage at each step: 9 for the shell's
/// heap and that heap's tables, 34 for the image window's page tables (`IMAGE_TABLE_PAGES` in the
/// shell, split once a shell and never given back), 1 for the page a job's arguments travel on, 1
/// for the exit endpoint every held job reports on, and 1 for the session ledger page the spawn
/// service retypes from the budget (nifeos/nife#4824, fork 9a).
///
/// Name: provisional.
pub const SHELL_CHILD_FIXED_PAGES: u64 = 9 + 34 + 1 + 1 + 1;

/// **What an isolated child's budget holds beyond its fixed cost and one `std` region**, in pages
/// (78): a line's held stage regions, its pipe region and any `--mem` grants all come from the
/// slice, so this is room for the 60-page feed relay a shell-fed head takes, the pipe region, a
/// words grant's page or a small `--mem` grant beside the one job. Small on purpose: a reservation
/// larger than the child needs is memory its parent cannot use while the child runs.
///
/// Name: provisional.
pub const SHELL_CHILD_HEADROOM_PAGES: u64 = 78;

/// **An isolated child's default slice**, in pages (milestone 52, DECISIONS §160 (what a subshell
/// copies)): the one a `--pass` list with no `memory=` item gives. The parent asks the spawn
/// service for it, which charges it to the session's ceiling (fork 2 A of nifeos/nife#4784), and
/// delegates it with every right, so the child's heap, its pipes, the region of each job it holds
/// and any `--mem` it grants come from the parent's slice; destroying the child's subtree returns
/// what is left.
///
/// Three terms, so a change to any of them moves the slice with it:
///
/// - [`SHELL_CHILD_FIXED_PAGES`] (46), what the child holds before its first job's region;
/// - [`STD_REGION_PAGES`] (384), the largest job region a child is meant to hold, a `std` program
///   named from the table ([`crate::job_region_pages`]); every native region, 98 at most, fits in
///   it;
/// - [`SHELL_CHILD_HEADROOM_PAGES`] (78), for the 60-page feed relay a shell-fed head takes, the
///   pipe region, a words grant's page or a small `--mem` grant beside that job; a pipeline line's
///   held stage regions, pipe region and `--mem` grants all come from the slice.
///
/// 508 pages. A pipeline line whose stages need more than 462 pages (for example the 512 pages of
/// the 384-page `std` stage, the 60-page `wc` stage, the 60-page relay and the 8-page pipe region)
/// is refused before anything is split, while 508 pages remains the default slice and 462 its job
/// room. What needs more is refused by the child before anything is split
/// ([`fits_in_isolated_child`]): an installer verb, whose region adds two packages
/// ([`crate::named_std_region_pages`]), and a file run by its path whose region and staging exceed
/// [`SHELL_CHILD_JOB_PAGES`].
///
/// The parent asks the spawn service for the slice, which charges it whole to the console's
/// ceiling while the child runs; it is freed when the parent destroys it (fork 2 A of
/// nifeos/nife#4784).
///
/// Name: provisional.
pub const SHELL_CHILD_BUDGET_PAGES: u64 =
    SHELL_CHILD_FIXED_PAGES + STD_REGION_PAGES + SHELL_CHILD_HEADROOM_PAGES;

/// **The most one job of an isolated child may take of the default slice**, in pages
/// ([`SHELL_CHILD_BUDGET_PAGES`] less [`SHELL_CHILD_FIXED_PAGES`]). Its region, any `--mem` grant
/// and, for a file run by its path, the staging frames it is sent through, all count. A pipeline
/// line whose stages need more than 462 pages (for example the 512 pages of the 384-page `std`
/// stage, the 60-page `wc` stage, the 60-page relay and the 8-page pipe region) is refused before
/// anything is split, while 508 pages remains the default slice and 462 its job room.
///
/// Name: provisional.
pub const SHELL_CHILD_JOB_PAGES: u64 = SHELL_CHILD_BUDGET_PAGES - SHELL_CHILD_FIXED_PAGES;

/// **The least slice an isolated child may be given**, in pages: [`SHELL_CHILD_FIXED_PAGES`] and
/// the largest native job region ([`crate::DIRECTORY_JOB_REGION_PAGES`]), so every native job built
/// alone fits in any slice. A line the shell feeds also holds the pipe region and the 60-page relay
/// (128 pages for one `wc`), so a slice below 174 refuses it by name. A `--pass memory=<pages>`
/// entry below it is malformed.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-child-ceiling-slice.
pub const SHELL_CHILD_MINIMUM_PAGES: u64 =
    SHELL_CHILD_FIXED_PAGES + crate::DIRECTORY_JOB_REGION_PAGES;

/// **The most a slice may ask**, in pages: the bound the region request already applies to a
/// count ([`crate::spawn_protocol::region_request`]). A `--pass memory=<pages>` entry above it is
/// malformed.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-child-ceiling-slice.
pub const SHELL_CHILD_MAXIMUM_PAGES: u64 = u32::MAX as u64;

/// **What one job of an isolated child may take of the slice `slice_pages`**: the slice less
/// [`SHELL_CHILD_FIXED_PAGES`], or 0 when the slice is smaller than the fixed cost.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-child-ceiling-slice.
#[must_use]
pub const fn isolated_child_job_pages(slice_pages: u64) -> u64 {
    slice_pages.saturating_sub(SHELL_CHILD_FIXED_PAGES)
}

/// **Whether a job that takes `job_pages` of a slice fits in it**: `job_pages` no more than
/// [`isolated_child_job_pages`] of `slice_pages`. The child asks before it splits anything, passing
/// its own slice's size, and refuses a job that does not fit with a sentence naming the program,
/// rather than failing partway.
///
/// Name: provisional.
#[must_use]
pub const fn fits_in_isolated_child(slice_pages: u64, job_pages: u64) -> bool {
    job_pages <= isolated_child_job_pages(slice_pages)
}

/// **Whether a child request names a slice the spawn service may take**: the page count is in
/// bounds ([`SHELL_CHILD_MINIMUM_PAGES`] to [`SHELL_CHILD_MAXIMUM_PAGES`]) and the delegated region
/// is exactly that size. The service checks both, so a slice it accepts was granted, and charged,
/// by `grant_region`.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-child-ceiling-slice.
#[must_use]
pub const fn is_isolated_child_slice(memory_pages: u64, size_pages: u64) -> bool {
    memory_pages >= SHELL_CHILD_MINIMUM_PAGES
        && memory_pages <= SHELL_CHILD_MAXIMUM_PAGES
        && size_pages == memory_pages
}

/// **What the spawn service answers a request that would reach a part only the owner's console
/// holds** (milestone 52, DECISIONS §221 (the boot prompt is the owner's console), step 3 fork A of
/// nifeos/nife#4829): a graphical terminal session, or a program whose manifest, narrowed by the
/// line's verb, declares the console's input, the installer, the catalog, the index store or the
/// activation directory. `narrowed` is the manifest the service grants from, so the refusal and the
/// grant read the same one, and a verb that drops a part is not refused for it. Any badge but 0 is
/// refused (a child, or a badge no route names, which holds nothing); badge 0 is the owner's
/// console and holds every part, so it is refused none. Answered with the word of the first part
/// the manifest declares, in the order console input, the installer, the catalog, the index store,
/// the activation directory.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/requester-held-to-holdings, replacing
/// `refuses_the_owners_console`.
#[must_use]
pub const fn owners_console_refusal(
    badge: u64,
    graphical: bool,
    narrowed: Option<&moho_abi::grant::Manifest>,
) -> Option<u64> {
    if badge == 0 {
        return None;
    }
    if graphical {
        return Some(SPAWN_NOT_IN_A_CHILD);
    }
    match narrowed {
        Some(m) => {
            if m.console_input {
                Some(SPAWN_NOT_IN_A_CHILD)
            } else if m.installer {
                Some(SPAWN_INSTALLER_NOT_IN_A_CHILD)
            } else if m.catalog {
                Some(SPAWN_CATALOG_NOT_IN_A_CHILD)
            } else if !matches!(
                m.index_store,
                moho_abi::grant::IndexStoreDeclaration::Forbidden
            ) {
                Some(SPAWN_INDEX_STORE_NOT_IN_A_CHILD)
            } else if m.activation_directory {
                Some(SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD)
            } else {
                None
            }
        }
        None => None,
    }
}

/// **What a request from `badge` may be granted of [`PASSABLE`]**: every bit for the owner's
/// console, the pass set of the child's route for a child, and nothing for a badge no route names
/// (decision 339: a spawner cannot give what it lacks).
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/requester-held-to-holdings.
#[must_use]
pub const fn pass_ceiling(badge: u64, route_passed: Option<u64>) -> u64 {
    if badge == 0 {
        return ALL_PASSABLE;
    }
    match route_passed {
        Some(passed) => passed & ALL_PASSABLE,
        None => 0,
    }
}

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
    /// The child's slice: a region its parent asked the spawn service for and delegated,
    /// [`SHELL_CHILD_BUDGET_PAGES`] unless `--pass memory=<pages>` named another size. The child
    /// reads its size here.
    pub budget: u64,
    /// `WRITE` on the caretaker that serves the directory the child stands in, with the file
    /// service's page mapped at the shell's usual window.
    pub directory: u64,
    /// `WRITE` on the spawn endpoint, badged [`shell_status_badge`] of the child's label: the one
    /// message a child sends when its line is done.
    pub status: u64,
    /// `READ | GRANT` on this child's own session ledger page, a frame the service retypes from the
    /// child's own budget; never its parent's (nifeos/nife#4824, fork 9a). The child passes it on,
    /// by its pass list, to the jobs it runs.
    pub ledger: u64,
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
    ledger: 6,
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
/// only. The parent takes and deletes the capability so the service's protocol stays in step; it
/// no longer relays undertaker faults because every job inside a child is held and reports its own
/// death to its shell. Never a status ([`is_shell_child_answer`]), so a parent that does not take
/// the capability passes it over. Thirteen below `u64::MAX`, for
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
/// [`JOB_FAULTED`](crate::spawn_protocol::JOB_FAULTED)'s reason. Nothing ran. It is also the
/// console-input member of the family [`owners_console_refusal`] answers
/// ([`SPAWN_INSTALLER_NOT_IN_A_CHILD`] and its siblings are the rest).
///
/// Name: provisional.
pub const SPAWN_NOT_IN_A_CHILD: u64 = u64::MAX - 14;

/// **A request from an isolated child for a job whose manifest declares a service authority the
/// child was not passed** (milestone 52, ruled 2026-12-12 (UTC)): a child is an authority boundary
/// and holds no service authority, so the service grants nothing to a job it requests. One word per
/// authority, so the child's refusal names the one it lacks; a manifest that declares several is
/// refused with the first in this order. Nothing is built. Fifteen to twenty-two below `u64::MAX`.
///
/// Name: provisional, each of the seven.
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
// `u64::MAX - 20` was `SPAWN_JOB_BUDGET_NOT_PASSED`, the view of the job budget, and is retired with
// `Manifest::job_budget` (nifeos/nife#4824, fork 7 ruled C on 2026-12-12 (UTC)). Never reuse the
// number: the run below keeps its place, so the words either side of it keep theirs.
/// The reboot object ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_REBOOT_NOT_PASSED: u64 = u64::MAX - 21;
/// The file server's sync endpoint ([`SPAWN_CLOCK_NOT_PASSED`]'s family).
///
/// Name: provisional.
pub const SPAWN_SYNC_NOT_PASSED: u64 = u64::MAX - 22;

/// **A request from any badge but the owner's console's (an isolated child's, in practice) for a job
/// whose manifest, narrowed by the line's verb, declares a part only the owner's console holds**
/// (DECISIONS §221 (the boot prompt is the owner's console), step 3 fork A of nifeos/nife#4829,
/// decided by the maintainer, provisional (2026-12-13)): the installer endpoint here, and each of
/// its three siblings its own word. A child's parent did not hold any of them for the child to
/// derive. Refused before anything is built, twenty-four to twenty-seven below `u64::MAX`, after
/// [`SPAWN_AT_CEILING`](crate::spawn_protocol::SPAWN_AT_CEILING)'s twenty-three, for
/// [`JOB_FAULTED`](crate::spawn_protocol::JOB_FAULTED)'s reason. Nothing ran.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/requester-held-to-holdings.
pub const SPAWN_INSTALLER_NOT_IN_A_CHILD: u64 = u64::MAX - 24;
/// The package catalog's page ([`SPAWN_INSTALLER_NOT_IN_A_CHILD`]'s family).
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/requester-held-to-holdings.
pub const SPAWN_CATALOG_NOT_IN_A_CHILD: u64 = u64::MAX - 25;
/// The index store, read or write ([`SPAWN_INSTALLER_NOT_IN_A_CHILD`]'s family).
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/requester-held-to-holdings.
pub const SPAWN_INDEX_STORE_NOT_IN_A_CHILD: u64 = u64::MAX - 26;
/// The activation directory ([`SPAWN_INSTALLER_NOT_IN_A_CHILD`]'s family).
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/requester-held-to-holdings.
pub const SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD: u64 = u64::MAX - 27;

/// **Whether `answer` is one of the words that refuse a child a part only the owner's console
/// holds** ([`SPAWN_NOT_IN_A_CHILD`] and [`SPAWN_INSTALLER_NOT_IN_A_CHILD`]'s four).
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/requester-held-to-holdings.
#[must_use]
pub const fn is_not_in_a_child(answer: u64) -> bool {
    answer == SPAWN_NOT_IN_A_CHILD
        || answer == SPAWN_INSTALLER_NOT_IN_A_CHILD
        || answer == SPAWN_CATALOG_NOT_IN_A_CHILD
        || answer == SPAWN_INDEX_STORE_NOT_IN_A_CHILD
        || answer == SPAWN_ACTIVATION_DIRECTORY_NOT_IN_A_CHILD
}

/// **Whether `answer` is one of the seven words that refuse a child a service authority**
/// ([`SPAWN_CLOCK_NOT_PASSED`] down to [`SPAWN_SYNC_NOT_PASSED`]).
///
/// Name: provisional.
#[must_use]
pub const fn is_not_passed(answer: u64) -> bool {
    answer <= SPAWN_CLOCK_NOT_PASSED
        && answer >= SPAWN_SYNC_NOT_PASSED
        && answer != RETIRED_JOB_BUDGET_NOT_PASSED
}

/// The word that was `SPAWN_JOB_BUDGET_NOT_PASSED`, never produced and never reused.
const RETIRED_JOB_BUDGET_NOT_PASSED: u64 = u64::MAX - 20;

/// **The authorities a parent can pass an isolated child, each with the word that refuses it**
/// (milestone 52, ruled 2026-12-12 (UTC), B, nifeos/nife#4771). The name is what `swish -c --pass`
/// takes, spelled as the `moho_abi::grant::Manifest` field that declares the authority; the word is
/// the one the service answers when a job declares it and the child was not passed it.
///
/// The order is the order `Wants::not_passed` checks them in. Entry `i` is bit `1 << i` of a pass
/// set, and the set rides in the third word of the child's role message (the `SHELL_CHILD_ROLE`
/// message the shell sends the service), where the service checks it against [`ALL_PASSABLE`]. A
/// name added here must be added to `grant_plan`'s `IsolateMalformed` sentence (a test checks it).
/// The owner's console's own parts have no name here, so they can never be passed. A child's job
/// that asks for one is refused by [`owners_console_refusal`]'s word for it (step 3 fork A of
/// nifeos/nife#4829).
///
/// One entry of a `--pass` list is not an authority: `memory=<pages>` names the child's slice, and
/// [`pass_list`] reads it.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-pass.
pub const PASSABLE: [(&[u8], u64); 7] = [
    (b"clock", SPAWN_CLOCK_NOT_PASSED),
    (b"domain", SPAWN_DOMAIN_NOT_PASSED),
    (b"configuration", SPAWN_CONFIGURATION_NOT_PASSED),
    (b"entropy", SPAWN_ENTROPY_NOT_PASSED),
    (b"network", SPAWN_NETWORK_NOT_PASSED),
    (b"reboot", SPAWN_REBOOT_NOT_PASSED),
    (b"sync", SPAWN_SYNC_NOT_PASSED),
];

/// **The pass set that passes every authority in [`PASSABLE`]**: one bit each, so a role message
/// whose third word has a bit outside it is not a child request.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-c-pass.
pub const ALL_PASSABLE: u64 = 0x7f;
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

/// **What a `--pass` list names**: the authorities the child is passed, as [`PASSABLE`]'s bits, and
/// the child's slice in pages. [`pass_list`] reads it.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-child-ceiling-slice.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PassList {
    /// The authorities the child is passed, one bit per [`PASSABLE`] entry, 0 for none.
    pub authorities: u64,
    /// The child's slice, in pages: [`SHELL_CHILD_BUDGET_PAGES`] when the list names no
    /// `memory=<pages>`.
    pub slice_pages: u64,
}

impl Default for PassList {
    fn default() -> Self {
        PassList {
            authorities: 0,
            slice_pages: SHELL_CHILD_BUDGET_PAGES,
        }
    }
}

/// **The pass list a `--pass` list names**, or `None` when the list is empty or any comma-separated
/// item is empty or names nothing. An item that is a name in [`PASSABLE`] sets that authority's
/// bit, and a name repeated is counted once. The one item that is not an authority is
/// `memory=<pages>`, which sets the child's slice in decimal pages: it must be
/// [`SHELL_CHILD_MINIMUM_PAGES`] or more and [`SHELL_CHILD_MAXIMUM_PAGES`] or less, and a list may
/// name it once. With no `memory=` item the slice is [`SHELL_CHILD_BUDGET_PAGES`].
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-child-ceiling-slice.
#[must_use]
pub fn pass_list(names: &[u8]) -> Option<PassList> {
    if names.is_empty() {
        return None;
    }
    let mut list = PassList::default();
    let mut named_slice = false;
    for item in names.split(|&b| b == b',') {
        if item.is_empty() {
            return None;
        }
        if let Some((_, refusal)) = PASSABLE.iter().find(|(name, _)| *name == item) {
            list.authorities |= pass_bit(*refusal);
            continue;
        }
        let digits = item.strip_prefix(b"memory=")?;
        if named_slice {
            return None;
        }
        named_slice = true;
        list.slice_pages = slice_pages(digits)?;
    }
    Some(list)
}

/// **The slice a `memory=<pages>` entry's `digits` name**, in decimal, or `None` when there are no
/// digits, any byte is not `b'0'..=b'9'`, there are more than 10, or the value is outside
/// [`SHELL_CHILD_MINIMUM_PAGES`] to [`SHELL_CHILD_MAXIMUM_PAGES`].
fn slice_pages(digits: &[u8]) -> Option<u64> {
    if digits.is_empty() || digits.len() > 10 {
        return None;
    }
    let mut value = 0_u64;
    for &byte in digits {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u64::from(byte - b'0');
    }
    (SHELL_CHILD_MINIMUM_PAGES..=SHELL_CHILD_MAXIMUM_PAGES)
        .contains(&value)
        .then_some(value)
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
/// code (`0` ran, `1` failed, `2` refused). The parent waits on the shared result endpoint and takes
/// only this shape as the child's word, passing over any other word. The parent no longer relays
/// undertaker faults because every job inside a child is held and reports its own death to its
/// shell.
///
/// Name: provisional.
#[must_use]
pub const fn is_shell_child_answer(w0: u64) -> bool {
    w0 <= 2
}
