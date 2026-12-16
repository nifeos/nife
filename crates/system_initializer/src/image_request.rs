//! An image request: the executable's bytes as frames the caller owns, the spawn endpoint that
//! carries them, and the vouching that decides whether they run.
//!
//! Name: provisional (milestone 843's lane, 2026-10-11 UTC).

use super::*;

// -------------------------------------------------------------------------------------------
// An image request: the executable's bytes as frames the caller owns (DECISIONS §219 option D,
// ruled 2026-09-26; milestone 198 (a package manager) rung 3a).
// -------------------------------------------------------------------------------------------

/// Where the progenitor maps the file service's client-window pool to read and write the
/// installed-programs table. Mapped once, on first use, with page tables from its own budget.
/// Clear of every other window this process maps (`PROGENITOR_SHELL_OUTPUT_VIRTUAL_ADDRESS`, the
/// peek pages below it, and `process_builder::SCRATCH_WINDOW` above 4 GiB).
pub(super) const ACTIVATION_FS_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0f40_0000))
    .start()
    .get();

/// **Where the progenitor maps the second mounted tree's client-window pool**, to zero a window
/// between two jobs. Past [`ACTIVATION_FS_VA`]'s pool, which is the same size, and
/// below [`IMAGE_STAGING_VA`].
pub(super) const MOUNTED_TREE_POOL_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0f50_0000))
    .start()
    .get();

/// **Where the progenitor keeps its own copy of the bytes an activation request sent**: a package,
/// a vouched executable or an approval, [`IMAGE_BUILD_CEILING_PAGES`] pages at most, just above the
/// loader's scratch window. A fixed window, because every page mapped here comes from a staging
/// region split off the region the sender delegated, which this process destroys before it
/// answers, and the destroy revokes the mapping (DECISIONS §13 (capability revocation and untyped
/// reclamation)), so the next request finds it empty. The page tables behind it come from `own_ut`
/// and are reused ([`STAGING_TABLE_PAGES`]).
const IMAGE_STAGING_VA: u64 = process_builder::SCRATCH_WINDOW.end().get();

/// **The most page tables [`IMAGE_STAGING_VA`]'s window costs `own_ut`**: one last-level table per
/// 512 pages. The table above them is the scratch window's, since both sit in the gigabyte from 4
/// GiB.
pub(super) const STAGING_TABLE_PAGES: u64 = IMAGE_BUILD_CEILING_PAGES / 512;

// The scratch and staging windows the kernel sized this process's mapping log for
// (`program_table::image_build`) are the ones it maps an image through.
const _: () = assert!(
    program_table::image_build::SCRATCH_WINDOW.covers(
        process_builder::SCRATCH_WINDOW.start().get(),
        process_builder::SCRATCH_WINDOW_PAGES
    ) && program_table::image_build::STAGING_WINDOW
        .covers(IMAGE_STAGING_VA, IMAGE_BUILD_CEILING_PAGES)
);

const _: () = assert!(
    IMAGE_STAGING_VA.is_multiple_of(512 * spawn_protocol::IMAGE_PAGE)
        && IMAGE_STAGING_VA + IMAGE_BUILD_CEILING_PAGES * spawn_protocol::IMAGE_PAGE <= 5 << 30
);

/// **Take the argv's frame off the spawn endpoint and map it where this process can read it**
/// (DECISIONS §170 (how a foreign program is told what to do),
/// `spawn_protocol::PROGRAM_ARGUMENTS_BIT`). Returns the address, or `None` if the caller sent no frame
/// or it would not map. The capability goes at once, as an image frame's does ([`take_frames`],
/// [`stage_frames`]): the mapping outlives it, and the slot is what is scarce.
///
/// The shell keeps its own mapping of this frame, so it is read once, by [`copy_args`], before the
/// child exists; nothing reads it after.
pub(super) fn receive_args(spawn: &mut SpawnEndpoint, own_ut: u64) -> Option<u64> {
    let frame = opt_capability(spawn.receive_capability().1)?;
    // Revoked when the shell reclaims its frame; the scratch window reuses the page on a later lap.
    let theirs = process_builder::map_scratch(frame, false, own_ut).ok();
    capability_delete(frame);
    theirs
}

/// **Copy the argv at `theirs` into a page carved from the child's `region`**, and return that
/// page's capability for [`StdLayout`] to place. §170 ruled that the bytes carry no authority, and
/// `std` refuses a page that does not parse whole on its own side, so the copy is read for one
/// thing only, by `agrees`: since milestone 809 (the package client becomes a program) a verb
/// chooses among a manifest's grants, so an argv's copy must carry the verb the endowment was
/// narrowed by, or it is refused and the spawn with it. A name set's copy is checked for nothing.
pub(super) fn copy_args(
    own_ut: u64,
    region: u64,
    theirs: u64,
    agrees: impl FnOnce(&[u8]) -> bool,
) -> Option<u64> {
    let page = retype_page_frame(region).ok()?;
    // Fresh from the child's region, so reaping the child takes this mapping back.
    let Ok(ours) = process_builder::map_scratch(page, true, own_ut) else {
        capability_delete(page);
        return None;
    };
    // SAFETY: both pages are mapped, `theirs` read-only by `receive_args` and `ours` read/write
    // just above, one page each, at two different pages of the scratch window.
    unsafe {
        core::ptr::copy_nonoverlapping(
            theirs as *const u8,
            ours as *mut u8,
            spawn_protocol::IMAGE_PAGE as usize,
        );
    }
    // SAFETY: `ours` is mapped read/write, one page, and was just written.
    let copied = unsafe {
        core::slice::from_raw_parts(ours as *const u8, spawn_protocol::IMAGE_PAGE as usize)
    };
    let same_verb = agrees(copied);
    // Written, and the child's from here: give our window onto it up (milestone 95, §249). Without
    // a capability to our own space this does nothing, and the region's reap takes it back as before.
    process_builder::give_up_own_page(ours);
    if !same_verb {
        capability_delete(page);
        return None;
    }
    Some(page)
}

/// **The spawn endpoint, as the spawn loop reads it**: shell requests, `job_undertaker`'s reaps
/// ([`spawn_protocol::UNDERTAKER_BADGE`]), `net_stack`'s lease ([`spawn_protocol::LEASE_BADGE`])
/// and installer holders ([`spawn_protocol::installer_badge`]). Every receive takes reaps and the
/// lease out of the way and keeps another sender's first message, and a short pool waits for owed
/// reaps ([`SpawnEndpoint::split`]). See `nifeos/record:notes/system-initializer/children.md`.
///
/// # BUGS
///
/// - A job that answers and then does not exit holds that wait, and `^C` cannot reach it.
/// - [`STASHED`] first messages at once; one more is dropped and its sender's follow-ups refused.
///   Only a pipeline of that many installer holders reaches it.
/// - The lease's lines reach the console sixteen bytes a message, as the kernel's do, and a kernel
///   line sent in the same moment can be spliced into one of them.
/// - A held job whose holder is an isolated child that ends without releasing it keeps its
///   window, its mounted tree's window and its resolver grants for the rest of the boot. The
///   child's reap forgets that the child held it, so nothing can release it later.
/// - A holder's oldest held label gives way to its seventeenth
///   ([`SpawnEndpoint::hold_label`]), whether or not that job still runs. Once seven or more of
///   the holder's newer releases are lost, a long-running job can be the oldest, and its release
///   at its end is then ignored: its window, its mounted tree's window and its resolver grants
///   stay taken for the rest of the boot (nifeos/nife#4884).
/// - A slot that found no room in `retired` before [`SpawnEndpoint::sweep`] ran is never freed,
///   since the endpoint itself makes no system call. The table holds one entry per held label and
///   the loop sweeps after each request, so it fills only if that loop stops sweeping.
///
/// **The approvals one boot's table holds** (milestone 911): the delegated badges this boot
/// can place, each a name the store's file is read by. A ninth is refused at spawn, as a fifth
/// installer holder is.
pub(super) const APPROVALS_MAXIMUM: usize = 8;

pub(super) struct SpawnEndpoint {
    approvals: [Option<([u8; 32], usize)>; APPROVALS_MAXIMUM],
    ep: u64,
    /// The file service's unbadged endpoint, which a reap's `UNBIND` goes to, or `None` on a boot
    /// with no disk (and then no window is ever bound).
    files: Option<u64>,
    /// The file service's client windows, each held until its job is reaped and unbound.
    pub(super) windows: Windows,
    /// The second mounted tree's client windows (milestone 834), held the same way.
    pub(super) disk_windows: Windows,
    /// The finished jobs whose reap a short pool may wait for.
    pub(super) due: ReapsDue,
    /// First messages, with their badges, from senders this loop was not serving when they arrived;
    /// the next requests, oldest first.
    stashed: [Option<(u64, u64, u64, u64)>; STASHED],
    /// The badge of the sender whose request is in hand: `0` for the shell.
    serving: u64,
    /// **The request in hand came from an installer holder that has since died** (milestone 809),
    /// or from an isolated child that died or whose parent released it (nifeos/nife#4774): its
    /// reaped message, or the parent's release, arrived mid-request. Every receive then answers at once with nothing,
    /// so the request unwinds instead of waiting for frames nobody will send.
    pub(super) abandoned: bool,
    /// The endpoint each live installer holder's answers go back on, by its job's label
    /// (`moho_abi::grant::INSTALLER_REPLY_SLOT`). Ours is `WRITE`; the holder's is `READ`. Deleted at
    /// the holder's reap.
    replies: [Option<(u64, u64, &'static str)>; INSTALLER_HOLDERS],
    /// **Who may release each held job's label, and the region that proves it gone**
    /// (nifeos/nife#4883, nifeos/nife#4884): `(label, holder, region)`, where `holder` is the
    /// badge of the request that built the job, `0` for the boot shell or an isolated child's
    /// request badge, and `region` is the capability on the job's region that request delegated.
    /// Filed when the job is answered with its label, and cleared at its release, or when its
    /// holder, a child, is reaped. An isolated child's own label is not here: its route's
    /// [`parent`](ShellChildRoute::parent) holds it.
    holders: [Option<(u64, u64, u64)>; HELD_LABELS_MAXIMUM],
    /// **The capability slots the endpoint has finished with** (nifeos/nife#4884), freed by
    /// [`sweep`](SpawnEndpoint::sweep) and never inside a request, so every step here runs in a
    /// host test, where no system call can.
    retired: [Option<u64>; HELD_LABELS_MAXIMUM],
    /// **How the endpoint asks the kernel whether a job's region is gone** (nifeos/nife#4884):
    /// the boot answers with [`region_gone`], and a host test stands in for the kernel there.
    ///
    /// Name: provisional, minted 2026-12-16 (UTC) by lane/4884-release-believed.
    region_gone: fn(u64) -> bool,
    /// The label the next job's supervision capability carries (DECISIONS §148 (resolves by asking
    /// the kernel)). Never `0`, which is "unlabeled".
    next_label: u64,
    /// **The name resolver's unbadged endpoint** (milestone 892 (a std program at the prompt holds
    /// the network and a resolver)), or `None` on a boot that started none or before the lease.
    pub(super) resolver: Option<u64>,
    /// What the lease needs when it comes.
    lease: Lease,
    /// The label of the job each resolver badge is granted to: badge `i + 1` for entry `i`, so a
    /// badge names its entry and no two live jobs share one. Forgotten at the job's reap, which is
    /// when nothing holds the badge any more.
    resolving: [Option<u64>; domain_name_resolution_contract::MAXIMUM_GRANTS],
    /// **The isolated child shells alive now** (milestone 52, DECISIONS §160), by label: what the
    /// service keeps between a child's start and its reap, so a request from it is answered where
    /// its own shell is reading.
    children: [Option<ShellChildRoute>; SHELL_CHILDREN_MAXIMUM],
}

/// **One live isolated child shell** (milestone 52 (subshells without `fork`), DECISIONS §160 (what a
/// subshell copies)): the service's side of the
/// conversation with `swish -c`'s child, from the build that starts it to the reap that ends it.
///
/// # BUGS
///
/// - A child the undertaker reaps while the service is building one of its jobs loses its route
///   in the middle of that request: the reap deletes the service's copy of the child's result
///   endpoint, while the request in hand still holds that slot as the place its answer goes. A
///   capability made later in the same request can take the freed slot, and the answer then goes
///   to whatever it holds.
///
/// Name: provisional.
pub(super) struct ShellChildRoute {
    /// The child's label: what its badged spawn and status copies carry, and what its death is
    /// reported under.
    pub(super) label: u64,
    /// **The service's own capability on the child's result endpoint**, minted from the child's
    /// region. Every program the child runs is answered here, and nothing the child holds can
    /// answer on it: the child's copy is `READ` alone. Deleted at the child's reap, which is what
    /// reclaims the endpoint with the region. `None` between the route being reserved and the
    /// endpoint being minted, which is one build's length.
    pub(super) inner: Option<u64>,
    /// **Where the child's own answer goes**: the parent shell's result endpoint.
    pub(super) outer: u64,
    /// **The badge the parent's own requests carry**: `0` for the boot shell, or the parent's own
    /// request badge when it is itself a child. While the child's request is in hand, a message
    /// under this badge is the parent's release of the child
    /// ([`parent_releasing`](SpawnEndpoint::parent_releasing)), the one thing a parent sends while
    /// it waits.
    pub(super) parent: u64,
    /// **How the child said its line ended**, kept until its reap (nifeos/nife#4785): the parent
    /// destroys the child's budget once answered, and the child's heap and image tables live in
    /// that budget, so the answer must not reach the parent while the child can still run. `None`
    /// for a child that has not reported, which its reap answers
    /// [`spawn_protocol::SHELL_CHILD_FAILED`]. One word either way, or the parent's next `receive`
    /// would take this child's second word for another command's.
    pub(super) status: Option<u64>,
    /// **Whether the child stands below the root of the tree this service holds.** Every caretaker
    /// is built by descending from that root, so a directory grant from a child below it would be
    /// resolved in the root's tree: the wrong directory, silently. Refused instead
    /// ([`spawn_protocol::SPAWN_CHILD_BELOW_ROOT`]).
    pub(super) below_root: bool,
    /// **The authorities the child's parent passed it**, as [`spawn_protocol::PASSABLE`] bits (a
    /// `swish -c --pass` list, nifeos/nife#4771). A job the child asks for is refused any declared
    /// authority outside it.
    pub(super) passed: u64,
    /// **The child's own session ledger page** (nifeos/nife#4824, fork 9a): a frame retyped from the
    /// child's budget, and that budget, kept so the page can be rewritten before each of the
    /// child's jobs. Both are deleted when the route is forgotten, and the budget goes only with its
    /// last copy in the service's table. `None` until [`SpawnEndpoint::hold_ledger`] fills it.
    pub(super) ledger: Option<LedgerSource>,
}

/// **How many isolated child shells may be alive at once.** Each holds its own region of the
/// console session's arena (a shell's image is the largest this boot builds) and one of the
/// service's slots, so the count is small on purpose. A line's parent waits for its child, so one
/// shell holds one child; this many is a boot whose sessions each isolate.
const SHELL_CHILDREN_MAXIMUM: usize = 4;

/// **What the spawn loop does with `net_stack`'s lease** (milestone 1180 (the boot takes its DHCP
/// lease when it comes)): where it says so, and the resolver the lease's name server starts.
///
/// Name: provisional, milestone 1180's lane, 2026-11-28 (UTC).
pub(super) struct Lease {
    /// The console's request endpoint, which the lease's lines and the supervision tree's reports
    /// are sent to as kernel lines are.
    pub(super) console: u64,
    /// The resolver built at boot, until the lease starts it.
    pub(super) resolver: Option<IdleResolver>,
}

/// How many first messages [`SpawnEndpoint`] keeps from senders it is not serving.
const STASHED: usize = 4;

/// **Why [`SpawnEndpoint::grant_resolver`] returned no badge**, which decides whether waiting for
/// a reap can help.
///
/// Name: provisional.
enum NoGrant {
    /// No badge or capability slot is free now, and a due reap may free one.
    Wait,
    /// There is no resolver, or it refused the grant, or its answer was no answer: no reap changes
    /// that.
    Refused,
}

/// **How many installer holders may be alive at once** (milestone 809): one reply endpoint each.
/// A spawn that would be one more is refused. `jig` is a foreground job, so one is the usual
/// number and four is a pipeline of them.
const INSTALLER_HOLDERS: usize = 4;

/// **How many held jobs' labels one requester may hold at once**: the boot shell, or one
/// isolated child. swish lists eight background jobs and the foreground one
/// (`swish::jobs::MAXIMUM_JOBS`); the rest is room for a job whose reclaim failed, which its
/// shell never releases. One more takes the place of the holder's oldest.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/release-notice-holder-fix.
const HELD_LABELS_PER_HOLDER: usize = 16;

/// **How many held jobs' labels the service tracks**: [`HELD_LABELS_PER_HOLDER`] for the
/// boot shell and for each of [`SHELL_CHILDREN_MAXIMUM`] children, so the table is never
/// full while each holder keeps to its share.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/release-notice-holder-fix.
const HELD_LABELS_MAXIMUM: usize = HELD_LABELS_PER_HOLDER * (SHELL_CHILDREN_MAXIMUM + 1);

/// **Whether the kernel no longer resolves `region`**: `true` for [`moho_abi::Error::Gone`], the
/// answer a capability whose region was reclaimed gives, and for [`moho_abi::Error::NoSuchSlot`],
/// and `false` for a live region or any other answer. A release is believed only on `true`, so a
/// probe refused for another reason (a right the capability lacks, a call the kernel faults)
/// keeps the job's window, grants and reply held rather than freeing what a live job still uses.
///
/// Name: provisional, minted 2026-12-16 (UTC) by lane/4884-release-believed.
fn region_gone(region: u64) -> bool {
    let answer = user_mode_runtime::memory_region_usage(region, moho_abi::usage::SIZE_PAGES);
    answer == moho_abi::Error::Gone as i64 || answer == moho_abi::Error::NoSuchSlot as i64
}

impl SpawnEndpoint {
    pub(super) fn new(ep: u64, files: Option<u64>, lease: Lease) -> Self {
        Self {
            approvals: [None; APPROVALS_MAXIMUM],
            ep,
            files,
            windows: job_windows(),
            disk_windows: mounted_job_windows(),
            due: ReapsDue::new(),
            stashed: [None; STASHED],
            serving: 0,
            abandoned: false,
            replies: [None; INSTALLER_HOLDERS],
            holders: [None; HELD_LABELS_MAXIMUM],
            retired: [None; HELD_LABELS_MAXIMUM],
            region_gone,
            next_label: 1,
            resolver: None,
            lease,
            resolving: [None; domain_name_resolution_contract::MAXIMUM_GRANTS],
            children: core::array::from_fn(|_| None),
        }
    }

    /// **Reserve the route for the isolated child labeled `label`**, whose parent reads `outer`
    /// (milestone 52). Reserved before anything is built, so a child that starts is always one this
    /// service can answer for; [`fill_child`](SpawnEndpoint::fill_child) gives it the result
    /// endpoint it was minted. `passed` is the set the child's parent passed it
    /// ([`ShellChildRoute::passed`]). `false` with [`SHELL_CHILDREN_MAXIMUM`] children already alive.
    pub(super) fn hold_child(
        &mut self,
        label: u64,
        (outer, parent): (u64, u64),
        below_root: bool,
        passed: u64,
    ) -> bool {
        let route = ShellChildRoute {
            label,
            inner: None,
            outer,
            parent,
            status: None,
            below_root,
            passed,
            ledger: None,
        };
        match self.children.iter_mut().find(|c| c.is_none()) {
            Some(slot) => {
                *slot = Some(route);
                true
            }
            None => false,
        }
    }

    /// **Give the reserved route for `label` the result endpoint `inner`** minted from the child's
    /// region. Nothing else may hold this capability: it is what reclaims the endpoint at the
    /// child's reap.
    pub(super) fn fill_child(&mut self, label: u64, inner: u64) {
        if let Some(route) = self
            .children
            .iter_mut()
            .flatten()
            .find(|r| r.label == label)
        {
            route.inner = Some(inner);
        }
    }

    /// **Give the reserved route for `label` its session ledger page** (nifeos/nife#4824, fork 9a):
    /// `frame`, retyped from the child's own budget, and `budget`, the capability the figures are read
    /// from. The route owns both from here and deletes them when it is forgotten. `false` for a label
    /// no live child carries, and the caller then deletes both itself.
    pub(super) fn hold_ledger(&mut self, label: u64, frame: u64, budget: u64) -> bool {
        match self
            .children
            .iter_mut()
            .flatten()
            .find(|r| r.label == label)
        {
            Some(route) => {
                route.ledger = Some(LedgerSource { frame, budget });
                true
            }
            None => false,
        }
    }

    /// **Forget the isolated child labeled `label`, and answer its parent**: at its reap, or for one
    /// that never started. The parent is answered the status the child reported
    /// ([`child_status`](Self::child_status)), or [`spawn_protocol::SHELL_CHILD_FAILED`] for a child
    /// that reported none, so no parent waits on a word that will never come and none is answered
    /// while its child can still run. The service's copy of the child's result endpoint goes,
    /// which is what reclaims it.
    pub(super) fn forget_child(&mut self, label: u64) {
        let Some(at) = self
            .children
            .iter()
            .position(|c| c.as_ref().is_some_and(|r| r.label == label))
        else {
            return;
        };
        let Some(route) = self.children[at].take() else {
            return;
        };
        let status = route.status.unwrap_or(spawn_protocol::SHELL_CHILD_FAILED);
        send(route.outer, status, 0, 0);
        if let Some(inner) = route.inner {
            capability_delete(inner);
        }
        if let Some(ledger) = route.ledger {
            capability_delete(ledger.frame);
            capability_delete(ledger.budget);
        }
    }

    /// **The isolated child whose request badge is `badge`**, if this service started it and has
    /// not reaped it. A badge from a child it never started, or one already reaped, has no route.
    pub(super) fn child_of(&self, badge: u64) -> Option<&ShellChildRoute> {
        let label = spawn_protocol::shell_request_label(badge)?;
        self.children.iter().flatten().find(|r| r.label == label)
    }

    /// **Where a request from `badge` is answered**: the boot shell's own result endpoint for the
    /// unbadged shell, and the child's own for a request the child labeled (milestone 52). `None`
    /// for a badge that is neither, which no honest sender uses.
    pub(super) fn answer_for(&self, badge: u64, shell_results: u64) -> Option<u64> {
        if badge == 0 {
            return Some(shell_results);
        }
        self.child_of(badge).and_then(|r| r.inner)
    }

    /// **Where a request from `badge` is answered, falling back for no other child's**: as
    /// [`answer_for`](Self::answer_for), with the boot shell's endpoint for a sender that is not
    /// an isolated child, and nowhere ([`moho_abi::rendezvous::NO_CAPABILITY`], which a `SEND`
    /// refuses) for a child already reaped. A child's request abandoned by its parent's `^C`
    /// (nifeos/nife#4774) must not answer on the parent's endpoint, where the parent would read
    /// it as its own next job's word.
    pub(super) fn answer_to(&self, badge: u64, shell_results: u64) -> u64 {
        match (
            self.answer_for(badge, shell_results),
            spawn_protocol::shell_request_label(badge),
        ) {
            (Some(answer), _) => answer,
            (None, Some(_)) => moho_abi::rendezvous::NO_CAPABILITY,
            (None, None) => shell_results,
        }
    }

    /// **The label of the child whose request is in hand, when `badge` is that child's parent**
    /// (nifeos/nife#4774). A parent waiting for its child sends one thing, the release after its
    /// `^C` has destroyed the child's region, so the rest of the child's request will never come.
    /// The message is that release whatever its words read: a capability receive does not show a
    /// plain sender's third word, where the release bit is. A parent can end only its own child's
    /// request this way, which it could already end by destroying the child.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane/swish-c-interrupt.
    fn parent_releasing(&self, badge: u64) -> Option<u64> {
        let label = spawn_protocol::shell_request_label(self.serving)?;
        self.children
            .iter()
            .flatten()
            .find(|r| r.label == label && r.parent == badge && badge != self.serving)
            .map(|r| r.label)
    }

    /// **Whether the death of job `label` abandons the request in hand**: an installer holder's
    /// (milestone 809) or an isolated child's own (nifeos/nife#4774), since either sender is gone
    /// and the rest of its request will never come.
    fn ends_the_served_request(&self, label: u64) -> bool {
        spawn_protocol::installer_label(self.serving) == Some(label)
            || spawn_protocol::shell_request_label(self.serving) == Some(label)
    }

    /// **The isolated child labeled `label` reported `status`** (milestone 52): keep it for the
    /// reap, which answers the parent ([`forget_child`](Self::forget_child), nifeos/nife#4785).
    /// `false` for a label no live child carries, or one that has already reported, which is
    /// nothing to keep. A word that is not a status ([`spawn_protocol::is_shell_child_answer`]) is
    /// kept as [`spawn_protocol::SHELL_CHILD_FAILED`]: the parent skips any word that is not a
    /// status, so forwarding it would leave the parent waiting for an answer already spent.
    pub(super) fn child_status(&mut self, label: u64, status: u64) -> bool {
        let Some(route) = self
            .children
            .iter_mut()
            .flatten()
            .find(|r| r.label == label && r.status.is_none())
        else {
            return false;
        };
        route.status = Some(forwarded_status(status));
        true
    }

    /// **Grant job `label` a resolver badge for `zone`** (milestone 892), and return a fresh badged
    /// copy of the resolver's endpoint for the caller to place and delete. [`NoGrant::Wait`] with
    /// every badge held by a live job, or if the kernel refused the copy (and then the grant is
    /// forgotten at once): a due reap may change either. [`NoGrant::Refused`] with no resolver, or
    /// when the resolver refused the grant, which no reap changes.
    ///
    /// Every piece but the last is a `SEND`. The last is a `CALL`, and the resolver's answer
    /// (`domain_name_resolution_contract::control_answer`) says whether the grant is in force. A
    /// refusal, or a word that is no answer, is no grant: the badge is forgotten in the resolver
    /// too, so its window is free, and the entry here stays free. The reason has nowhere to be
    /// written yet (the crate's BUGS).
    ///
    /// Name: provisional, milestone 892's lane (#2011), 2026-10-12 (UTC).
    /// The pull request records no other name considered.
    fn grant_resolver(&mut self, label: u64, zone: &str) -> Result<u64, NoGrant> {
        let ep = self.resolver.ok_or(NoGrant::Refused)?;
        let entry = self
            .resolving
            .iter()
            .position(Option::is_none)
            .ok_or(NoGrant::Wait)?;
        let badge = entry as u32 + 1;
        let mut pieces = domain_name_resolution_contract::grant_messages(badge, zone.as_bytes())
            .ok_or(NoGrant::Refused)?
            .peekable();
        let mut answer = Err(None);
        while let Some((w0, w1)) = pieces.next() {
            if pieces.peek().is_some() {
                send(ep, w0, w1, 0);
            } else {
                answer = domain_name_resolution_contract::control_answer(call(ep, w0, w1).0);
            }
        }
        if answer.is_err() {
            if let Some((w0, w1)) = domain_name_resolution_contract::forget_message(badge) {
                send(ep, w0, w1, 0);
            }
            return Err(NoGrant::Refused);
        }
        self.resolving[entry] = Some(label);
        match badged(ep, badge as u64) {
            Ok(copy) => Ok(copy),
            Err(()) => {
                self.forget_resolver(label);
                Err(NoGrant::Wait)
            }
        }
    }

    /// **A resolver badge for `zone`, when the job may hold one** (milestone 892): the badged copy,
    /// and whether a job that should hold one is going without, which refuses its spawn. A badge
    /// every live job holds may be one a finished job's due reap frees, as a window may, so this
    /// waits for the reaps that are due before it gives up. A grant the resolver refused is given
    /// up at once, since no reap changes it. `zone` is `None` for a job the table names no zone for
    /// or that is not eligible; on a boot with no resolver nothing is owed.
    pub(super) fn resolver_for(&mut self, label: u64, zone: Option<&str>) -> (Option<u64>, bool) {
        let Some(zone) = zone.filter(|_| self.resolver.is_some()) else {
            return (None, false);
        };
        let copy = self
            .until_reaped(|s| match s.grant_resolver(label, zone) {
                Ok(copy) => Some(Some(copy)),
                Err(NoGrant::Refused) => Some(None),
                Err(NoGrant::Wait) => None,
            })
            .flatten();
        (copy, copy.is_none())
    }

    /// **Withdraw job `label`'s resolver grants**, if it has any: the resolver denies its badge from
    /// now on and gives up the page it attached. At the job's reap, or at once for a job that never
    /// started.
    ///
    /// Name: provisional, milestone 892's lane (#2011), 2026-10-12 (UTC).
    /// The pull request records no other name considered.
    pub(super) fn forget_resolver(&mut self, label: u64) {
        let Some(ep) = self.resolver else {
            return;
        };
        // Every badge the job holds: one per zone it was granted (milestone 892's slots 9 and 22
        // to 28).
        for (entry, held) in self.resolving.iter_mut().enumerate() {
            if *held != Some(label) {
                continue;
            }
            if let Some((w0, w1)) =
                domain_name_resolution_contract::forget_message(entry as u32 + 1)
            {
                send(ep, w0, w1, 0);
            }
            *held = None;
        }
    }

    /// Keep a first message from a sender not being served; `false` if there is no room.
    fn stash(&mut self, m: (u64, u64, u64, u64)) -> bool {
        match self.stashed.iter_mut().find(|s| s.is_none()) {
            Some(slot) => {
                *slot = Some(m);
                true
            }
            None => false,
        }
    }

    /// Whether anything is kept for later.
    fn any_stashed(&self) -> bool {
        self.stashed.iter().any(Option::is_some)
    }

    /// File the reply endpoint for the installer holder labeled `label`; `false` if all
    /// [`INSTALLER_HOLDERS`] are taken.
    pub(super) fn hold_reply(&mut self, label: u64, ep: u64, manager: &'static str) -> bool {
        match self.replies.iter_mut().find(|r| r.is_none()) {
            Some(slot) => {
                *slot = Some((label, ep, manager));
                true
            }
            None => false,
        }
    }

    /// Whether another installer holder may be started: a reply endpoint has somewhere to be filed.
    pub(super) fn has_reply_room(&self) -> bool {
        self.replies.iter().any(Option::is_none)
    }

    /// Whether another isolated child may be started: a route has somewhere to be filed
    /// (milestone 52).
    pub(super) fn has_child_room(&self) -> bool {
        self.children.iter().any(Option::is_none)
    }

    /// **Whether `holder` may hold a held job**: it is the boot shell (`0`) or a live isolated
    /// child. Any other badge holds nothing, so nothing is filed that no reap would clear.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/release-notice-holder-fix.
    pub(super) fn has_held_room(&self, holder: u64) -> bool {
        holder == 0 || self.child_of(holder).is_some()
    }

    /// **File `label` as held by `holder`, with the capability on the job's region**, when
    /// [`has_held_room`](Self::has_held_room) allows it; `false`, filing nothing, otherwise. A
    /// holder that already holds [`HELD_LABELS_PER_HOLDER`] labels gives up its oldest, the
    /// lowest label, so that lost releases never refuse a later held spawn. The oldest is not
    /// always a job whose release was lost (the `BUGS` list above [`APPROVALS_MAXIMUM`]), and a
    /// label given up this way has no region left to prove it gone, so its own release then
    /// frees nothing (nifeos/nife#4884).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/release-notice-holder-fix.
    pub(super) fn hold_label(&mut self, label: u64, holder: u64, region: u64) -> bool {
        if label == 0 || !self.has_held_room(holder) {
            return false;
        }
        let held = self
            .holders
            .iter()
            .flatten()
            .filter(|&&(_, h, _)| h == holder)
            .count();
        let slot = if held < HELD_LABELS_PER_HOLDER {
            self.holders.iter().position(Option::is_none)
        } else {
            self.holders
                .iter()
                .enumerate()
                .filter(|(_, e)| e.is_some_and(|(_, h, _)| h == holder))
                .min_by_key(|(_, e)| e.map_or(u64::MAX, |(l, _, _)| l))
                .map(|(at, _)| at)
        };
        match slot {
            Some(at) => {
                if let Some((_, _, old)) = self.holders[at] {
                    self.retire(old);
                }
                self.holders[at] = Some((label, holder, region));
                true
            }
            None => false,
        }
    }

    /// **Whether `holder` may release `label`** (nifeos/nife#4883): a held job's label is
    /// released by the badge whose request built it, and an isolated child's by its parent.
    /// Label `0` is never held: [`hold_label`](Self::hold_label) refuses it and no child is
    /// labeled `0`.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/release-notice-holder-fix.
    fn holds(&self, holder: u64, label: u64) -> bool {
        self.holders
            .iter()
            .flatten()
            .any(|&(l, h, _)| l == label && h == holder)
            || self
                .children
                .iter()
                .flatten()
                .any(|r| r.label == label && r.parent == holder)
    }

    /// **Whether job `label` is gone** (nifeos/nife#4884): the kernel no longer resolves the
    /// region the endpoint kept for it, so the job's memory is back and its release may be
    /// believed. A label whose region the endpoint no longer holds answers `false`, and so does
    /// one holding no region at all, so a release with nothing to prove it frees nothing.
    ///
    /// An isolated child's own label has no entry here: only its parent releases it, only the
    /// boot shell may start a child, and the kernel stamps the badge, so no other sender can name
    /// one.
    ///
    /// Name: provisional, minted 2026-12-16 (UTC) by lane/4884-release-believed.
    fn gone(&self, label: u64) -> bool {
        match self.holders.iter().flatten().find(|&&(l, ..)| l == label) {
            Some(&(_, _, region)) => (self.region_gone)(region),
            None => self.children.iter().flatten().any(|r| r.label == label),
        }
    }

    /// **A release of `label` from `holder`** (milestone 933's release request): the label's
    /// resources are freed, as at a reap, only when `holder` holds it **and the job is gone**
    /// (nifeos/nife#4884). `false`, freeing nothing, for any other sender, and for a holder that
    /// releases a job whose region the kernel still resolves: a label is a counter any badge can
    /// name, and freeing a live job's window hands it to the next job while that job still holds
    /// it.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/release-notice-holder-fix.
    pub(super) fn release_from(&mut self, holder: u64, label: u64) -> bool {
        if !self.holds(holder, label) || !self.gone(label) {
            return false;
        }
        self.reaped(label);
        true
    }

    /// **Record capability slot `slot` for [`sweep`](Self::sweep) to free**: a region the
    /// endpoint has finished with. `retired` holds one entry per held label, and the serve loop
    /// sweeps after every request, so it cannot fill. A slot that found no room is left taken for
    /// the rest of the boot (the `BUGS` list above [`APPROVALS_MAXIMUM`]).
    ///
    /// Name: provisional, minted 2026-12-16 (UTC) by lane/4884-release-believed.
    fn retire(&mut self, slot: u64) {
        if let Some(entry) = self.retired.iter_mut().find(|e| e.is_none()) {
            *entry = Some(slot);
        }
    }

    /// **Free the capability slots the endpoint has finished with** (nifeos/nife#4884): the
    /// regions of released labels, and of the labels a reap or an eviction gave up. The serve
    /// loop calls this after each request, so the endpoint's own steps make no system call and a
    /// host test runs them all.
    ///
    /// Name: provisional, minted 2026-12-16 (UTC) by lane/4884-release-believed.
    pub(super) fn sweep(&mut self) {
        for entry in &mut self.retired {
            if let Some(slot) = entry.take() {
                capability_delete(slot);
            }
        }
    }

    /// **Serve now the releases `holder` sent that wait in the stash**: at the reap of the child
    /// whose request badge is `holder`, before [`forget_holdings`](Self::forget_holdings) drops
    /// what it held. A release the child sent while another sender's request was in hand is
    /// stashed, and its reap can be taken first; served after it, the release would find no
    /// holder and free nothing. Every other stashed message stays, in arrival order from the
    /// front, as [`request`](Self::request) takes them.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/release-notice-holder-fix.
    fn release_stashed(&mut self, holder: u64) {
        let mut labels = [0; STASHED];
        let mut released = 0;
        let mut kept = 0;
        for i in 0..STASHED {
            let Some(m) = self.stashed[i].take() else {
                continue;
            };
            match spawn_protocol::released_label(m.0, m.2) {
                Some(label) if m.3 == holder => {
                    labels[released] = label;
                    released += 1;
                }
                _ => {
                    self.stashed[kept] = Some(m);
                    kept += 1;
                }
            }
        }
        // Released only once the stash is whole again: each release reaps, and a reap reads the
        // stash.
        for &label in &labels[..released] {
            self.release_from(holder, label);
        }
    }

    /// **Forget who holds `label`, and every label the child labeled `label` held**: at `label`'s
    /// reap. A reaped child can release nothing more, so its entries go without freeing what
    /// their labels hold (the `BUGS` list above [`APPROVALS_MAXIMUM`]).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/release-notice-holder-fix.
    fn forget_holdings(&mut self, label: u64) {
        let child = spawn_protocol::shell_request_badge(label);
        let mut retired = [0; HELD_LABELS_PER_HOLDER];
        let mut n = 0;
        for entry in &mut self.holders {
            if let Some((l, h, region)) = *entry
                && (l == label || h == child)
            {
                retired[n] = region;
                n += 1;
                *entry = None;
            }
        }
        // After the walk: `retire` borrows the same table the entries came from.
        for &region in &retired[..n] {
            self.retire(region);
        }
    }

    /// The reply endpoint of the installer holder labeled `label`, and the name its rows are
    /// recorded under, if it is alive.
    pub(super) fn reply_for(&self, label: u64) -> Option<(u64, &'static str)> {
        self.replies
            .iter()
            .flatten()
            .find(|(l, ..)| *l == label)
            .map(|&(_, ep, m)| (ep, m))
    }

    /// **The id the delegated badge carries for `name`**, minted when the table does not have
    /// the name yet, or the id an `Approve` has already given it (milestone 911 (scripted
    /// installs grant only what the owner's approval file allows)). The table
    /// ([`APPROVALS_MAXIMUM`]) is the badge's key for the store's file; the file, read per
    /// request, is the authority. A name keeps its id for the boot, so a revoke-then-approve is
    /// the same badge checked against the new records.
    pub(super) fn approval_id_for(&mut self, name: &[u8]) -> u64 {
        if let Some(at) = self
            .approvals
            .iter()
            .position(|a| a.is_some_and(|(n, len)| &n[..len] == name))
        {
            return at as u64 + 1;
        }
        let at = self
            .approvals
            .iter_mut()
            .position(|a| a.is_none())
            .unwrap_or(APPROVALS_MAXIMUM - 1);
        let mut kept = [0u8; 32];
        let len = name.len().min(32);
        kept[..len].copy_from_slice(&name[..len]);
        self.approvals[at] = Some((kept, len));
        at as u64 + 1
    }

    /// **The name the id was minted for**, or `None` for one it was not.
    pub(super) fn approval_name(&self, id: u64) -> Option<&[u8]> {
        let at = usize::try_from(id).ok()?.checked_sub(1)?;
        let (name, len) = self.approvals.get(at)?.as_ref()?;
        Some(&name[..*len])
    }

    /// A fresh label for the next job.
    pub(super) fn label(&mut self) -> u64 {
        let l = self.next_label;
        self.next_label = l.checked_add(1).unwrap_or(1);
        l
    }

    /// Job `label` is reaped: its memory is back in its pool, and its window's grant is taken back
    /// and the window is free. An installer holder's reply endpoint goes with it, and a request it
    /// was in the middle of is abandoned. `job_undertaker` says so for a job it collected; the
    /// shell says so, with a release request, for a job it held (milestone 933 (every job is built the way a supervised job is)).
    /// A shell's release reaches here only from the label's holder ([`release_from`](Self::release_from)).
    ///
    /// **A reaped isolated child answers its parent** (milestone 52): one that reported first was
    /// answered then, and one that died without a word is answered
    /// [`spawn_protocol::SHELL_CHILD_FAILED`], because a parent waiting for a status it will never
    /// get would park for the rest of the session.
    pub(super) fn reaped(&mut self, label: u64) {
        self.release_stashed(spawn_protocol::shell_request_badge(label));
        self.forget_holdings(label);
        if let Some(w) = self.windows.reaped(label) {
            unbind(self.files, &mut self.windows, w);
        }
        self.disk_windows.reaped(label);
        self.due.reaped(label);
        self.forget_resolver(label);
        for r in &mut self.replies {
            if let Some((l, ep, _)) = *r
                && l == label
            {
                capability_delete(ep);
                *r = None;
            }
        }
        self.forget_child(label);
        if self.ends_the_served_request(label) {
            self.abandoned = true;
        }
    }

    /// **Take a message that came before the loop ran** as [`request`](SpawnEndpoint::request)
    /// would have: out of the way, or kept as the next request.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    pub(super) fn take_early(&mut self, badge: u64, w0: u64, w1: u64) {
        if !self.aside(badge, w0, w1) {
            let _ = self.stash((w0, w1, 0, badge));
        }
    }

    /// **Take a message no request is made of out of the way**: a reap, the lease, or a report
    /// from the supervision tree. `false` for anything else, which is the caller's.
    fn aside(&mut self, badge: u64, w0: u64, w1: u64) -> bool {
        match badge {
            spawn_protocol::UNDERTAKER_BADGE => self.reaped(w0),
            spawn_protocol::LEASE_BADGE => self.leased(w0, w1),
            spawn_protocol::SUPERVISION_BADGE => {
                announce_tree_report(self.lease.console, w0, w1);
            }
            _ => return false,
        }
        true
    }

    /// **`net_stack`'s DHCP lease came** (milestone 1180): `lease` and `name_server` in
    /// `moho_abi::socket::lease`'s encoding. Starts the resolver on the lease's name server and says
    /// both. A second lease is said again and starts nothing.
    fn leased(&mut self, lease: u64, name_server: u64) {
        if let Some(idle) = self.lease.resolver.take() {
            self.resolver = idle.start(name_server);
        }
        announce_lease(
            self.lease.console,
            lease,
            self.resolver.map(|_| name_server),
        );
    }

    /// The first message of the next request, and the badge it came with: `0` for the shell,
    /// [`spawn_protocol::installer_badge`] for an installer holder. Every later receive in the request
    /// takes only that sender's messages.
    pub(super) fn request(&mut self) -> (u64, u64, u64, u64) {
        // Kept in arrival order from the front ([`stash`](SpawnEndpoint::stash) fills the first
        // free entry), so the oldest is at 0 and taking it is a rotation.
        let m = match self.stashed[0].take() {
            Some(m) => {
                self.stashed.rotate_left(1);
                m
            }
            None => loop {
                let Message {
                    w0, w1, w2, badge, ..
                } = receive_message(self.ep).into_message();
                if self.aside(badge, w0, w1) {
                    continue;
                }
                break (w0, w1, w2, badge);
            },
        };
        // Set only once the message is in hand: a reaped message taken while waiting for it is
        // for the request before, whose holder may be the one that just died, and must not mark
        // this one abandoned.
        self.serving = m.3;
        self.abandoned = false;
        m
    }

    /// The served sender's next plain message, with every reaped message before it taken out of
    /// the way and any other sender's first message kept. `(0, 0, 0)` once the request is
    /// [`abandoned`](SpawnEndpoint::abandoned).
    pub(super) fn receive(&mut self) -> (u64, u64, u64) {
        loop {
            if self.abandoned {
                return (0, 0, 0);
            }
            let Message {
                w0, w1, w2, badge, ..
            } = receive_message(self.ep).into_message();
            if self.aside(badge, w0, w1) {
                continue;
            }
            if let Some(label) = self.parent_releasing(badge) {
                self.reaped(label);
                continue;
            }
            if badge != self.serving {
                self.stash((w0, w1, w2, badge));
                continue;
            }
            return (w0, w1, w2);
        }
    }

    /// The served sender's next delegation, `(w0, slot, w1)` as `RECEIVE_CAPABILITY` returns them, with
    /// every reaped message before it taken out of the way. A reaped message read here carries its
    /// label in `x0` and no capability (`spawn_protocol::UNDERTAKER_BADGE` has the layout). Another
    /// sender's first message is a plain `SEND` and is kept, as [`receive`](SpawnEndpoint::receive)
    /// keeps it. No capability once the request is abandoned.
    pub(super) fn receive_capability(&mut self) -> (u64, u64, u64) {
        loop {
            if self.abandoned {
                return (0, moho_abi::rendezvous::NO_CAPABILITY, 0);
            }
            let Message {
                w0,
                w1: slot,
                w2: w1,
                badge,
                ..
            } = receive_capability_message(self.ep).into_message();
            if matches!(
                badge,
                spawn_protocol::UNDERTAKER_BADGE
                    | spawn_protocol::LEASE_BADGE
                    | spawn_protocol::SUPERVISION_BADGE
            ) {
                if slot != moho_abi::rendezvous::NO_CAPABILITY {
                    capability_delete(slot);
                }
                self.aside(badge, w0, w1);
                continue;
            }
            if let Some(label) = self.parent_releasing(badge) {
                if slot != moho_abi::rendezvous::NO_CAPABILITY {
                    capability_delete(slot);
                }
                self.reaped(label);
                continue;
            }
            if badge != self.serving {
                if slot != moho_abi::rendezvous::NO_CAPABILITY {
                    capability_delete(slot);
                }
                let _ = self.stash((w0, w1, 0, badge));
                continue;
            }
            return (w0, slot, w1);
        }
    }

    /// **Window `w` of the first tree was taken and no job came to hold it**: its grant, if
    /// [`bound_channel`] or [`bind_sync_only`] made one, is taken back now, as at a reap.
    pub(super) fn release(&mut self, w: u64) {
        self.windows.release(w);
        unbind(self.files, &mut self.windows, w);
    }

    /// **Wait for one reap.** Only between the end of one request and the next, when the shell is
    /// parked on the result endpoint. `false` if what arrived was a request instead, which is kept
    /// for [`request`](SpawnEndpoint::request). Gives up at once while a first message is kept,
    /// and the request in hand is then refused.
    fn await_reap(&mut self) -> bool {
        if self.any_stashed() {
            return false;
        }
        let Message {
            w0, w1, w2, badge, ..
        } = receive_message(self.ep).into_message();
        if badge == spawn_protocol::LEASE_BADGE {
            // Not a reap, but the lease can start the resolver a wait for a badge is short of.
            self.leased(w0, w1);
            true
        } else if badge == spawn_protocol::UNDERTAKER_BADGE {
            self.reaped(w0);
            true
        } else {
            self.stash((w0, w1, w2, badge));
            false
        }
    }

    /// **`attempt`, again after each reap, while a finished job's reap is due.** `None` once
    /// nothing is due and the attempt still fails: the pool is genuinely short.
    pub(super) fn until_reaped<T>(
        &mut self,
        mut attempt: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<T> {
        loop {
            if let Some(t) = attempt(self) {
                return Some(t);
            }
            if !self.due.any() || !self.await_reap() {
                return None;
            }
        }
    }

    /// **Carve `pages` from `pool`, waiting for the reaps that are due if it is short.** Called
    /// only after the request in hand has been read to its end ([`await_reap`]'s condition).
    ///
    /// This replaces a retry that yielded up to 1,024 times (#1402's stopgap), a timing guess:
    /// whether that many yields covered one reap depended on what else was runnable, and CI found
    /// it short on 2026-09-27 (`/installed/std-grep needle` typed right after
    /// `/installed/std-grep needle docs`, aarch64, "could not spawn").
    ///
    /// [`await_reap`]: SpawnEndpoint::await_reap
    pub(super) fn split(&mut self, pool: u64, pages: u64) -> Option<u64> {
        self.until_reaped(|_| memory_region_split(pool, pages).ok())
    }
}

/// **The caller's image frames, each mapped read-only in the loader's scratch window and not yet
/// copied** (milestone 685): phase one of an image's staging. `views` of them are mapped, at the
/// addresses in [`FRAME_VIEWS`]; `ok` is false if any did not arrive or did not map.
pub(super) struct Frames {
    pub(super) pages: u64,
    pub(super) views: u64,
    pub(super) ok: bool,
}

/// Where [`take_frames`] mapped each frame, for [`stage_frames`] to copy from: the page's index in
/// `process_builder::SCRATCH_WINDOW`, one entry per page of the largest image the progenitor builds
/// ([`IMAGE_BUILD_CEILING_PAGES`]). The progenitor
/// has one thread, so `Relaxed` is all the ordering there is. An index, not an address, to keep
/// this `.bss` at two bytes an entry: the kernel suite's frame ledger counts every progenitor.
pub(super) static FRAME_VIEWS: [AtomicU16; IMAGE_BUILD_CEILING_PAGES as usize] =
    [const { AtomicU16::new(0) }; IMAGE_BUILD_CEILING_PAGES as usize];

// Every page of the scratch window has an index that fits.
const _: () = assert!(process_builder::SCRATCH_WINDOW_PAGES <= u16::MAX as u64 + 1);

/// The scratch page with index `i`.
pub(super) fn scratch_page(i: u16) -> u64 {
    process_builder::SCRATCH_WINDOW.start().get() + u64::from(i) * process_builder::PAGE
}

/// **Take an image request's frames off the spawn endpoint**, mapping each read-only in the
/// loader's scratch window and deleting its capability before the next is taken.
///
/// Every frame is received whatever happens, so the grants sent next land in the `RECEIVE_CAPABILITY`s
/// that expect them. Nothing is carved here: [`stage_frames`] copies later, because a carve may
/// wait for a reap, which is sound only once the request has been read to its end. The views stay
/// valid until the caller reclaims its frames, after its answer.
pub(super) fn take_frames(spawn: &mut SpawnEndpoint, len: u64, own_ut: u64) -> Frames {
    let pages = spawn_protocol::image_pages(len);
    let mut f = Frames {
        pages,
        views: 0,
        ok: pages > 0 && !above_ceiling(pages),
    };
    for _ in 0..pages {
        let Some(frame) = opt_capability(spawn.receive_capability().1) else {
            f.ok = false;
            continue;
        };
        if f.ok {
            match process_builder::map_scratch(frame, false, own_ut) {
                Ok(va) => {
                    let i = (va - process_builder::SCRATCH_WINDOW.start().get())
                        / process_builder::PAGE;
                    FRAME_VIEWS[f.views as usize].store(i as u16, Relaxed);
                    f.views += 1;
                }
                Err(()) => f.ok = false,
            }
        }
        // The mapping outlives the capability, and the slot is what is scarce.
        capability_delete(frame);
    }
    f
}

/// **Give up every view [`take_frames`] mapped**, for a request whose frames are not laid or
/// staged.
pub(super) fn give_up_views(f: &Frames) {
    for i in 0..f.views {
        process_builder::give_up_own_page(scratch_page(FRAME_VIEWS[i as usize].load(Relaxed)));
    }
}

/// **Copy the frames [`take_frames`] mapped into pages of our own**, split off `region`, the region
/// the sender delegated (the image-bound ruling of 2026-12-09 UTC: the sender pays for the copy),
/// and return the staging region holding the copy. Every view is given up either way.
///
/// A copy, because the caller keeps its mapping and could change the bytes between the hash and the
/// write (§219 (how the shell names an installed program to the spawner): "the progenitor hashes
/// its own copy"). Each staging page's capability is deleted once mapped, so bytes of any size
/// cost one slot. The refusal is `TooLarge` past [`IMAGE_BUILD_CEILING_PAGES`], `Unknown` when a
/// frame did not arrive or map, and `NoMemory` when no region came or it could not hold the copy.
///
/// # BUGS
///
/// - A page table `own_ut` cannot pay for reads as `NoMemory` too, although the sender's region
///   was large enough; [`STAGING_TABLE_PAGES`] are kept for it, so only a leak would bring it.
pub(super) fn stage_frames(
    f: &Frames,
    len: u64,
    own_ut: u64,
    region: Option<u64>,
) -> Result<u64, spawn_protocol::ActivationStatus> {
    use spawn_protocol::ActivationStatus as S;
    let staging = match (f.ok, region) {
        _ if above_ceiling(f.pages) => Err(S::TooLarge),
        (false, _) => Err(S::Unknown),
        (true, None) => Err(S::NoMemory),
        (true, Some(r)) => {
            process_builder::memory_region_split(r, f.pages).map_err(|_| S::NoMemory)
        }
    };
    let mut ok = staging.is_ok();
    for i in 0..f.views {
        let theirs = scratch_page(FRAME_VIEWS[i as usize].load(Relaxed));
        if let (Ok(st), true) = (staging, ok) {
            let ours = IMAGE_STAGING_VA + i * spawn_protocol::IMAGE_PAGE;
            ok = match retype_page_frame(st) {
                Ok(page) => {
                    let mapped = map_page_frame(page, ours, true, own_ut);
                    capability_delete(page);
                    mapped
                }
                Err(()) => false,
            };
            if ok {
                let n =
                    (len - i * spawn_protocol::IMAGE_PAGE).min(spawn_protocol::IMAGE_PAGE) as usize;
                // SAFETY: `theirs` was mapped read-only by `take_frames` and is still mapped (the
                // caller reclaims its frames only after its answer), `ours` read/write just above,
                // one page each, and `n` is at most a page. Different windows, so no overlap.
                unsafe {
                    core::ptr::copy_nonoverlapping(theirs as *const u8, ours as *mut u8, n);
                }
            }
        }
        process_builder::give_up_own_page(theirs);
    }
    match (staging, ok) {
        (Ok(st), true) => Ok(st),
        (Ok(st), false) => {
            process_builder::memory_region_destroy(st);
            capability_delete(st);
            Err(S::NoMemory)
        }
        (Err(status), _) => Err(status),
    }
}

/// The staged copy [`stage_frames`] made, as bytes.
pub(super) fn staged_image(len: u64) -> &'static [u8] {
    // SAFETY: `stage_frames` mapped and filled `image_pages(len)` pages from `IMAGE_STAGING_VA`,
    // and the caller destroys the staging region (revoking the mapping) only after its last use of
    // this slice, within the same iteration of the spawn loop.
    unsafe { core::slice::from_raw_parts(IMAGE_STAGING_VA as *const u8, len as usize) }
}

/// **Is the image whose SHA-256 is `digest` vouched for?** The
/// digest, taken by [`load_image`] from this process's own copy, looked up in the live generation
/// of the activation set (`installed_programs`).
/// [`program_table::Vouch::Unvouched`] on a miss and on every failure to read the table, which then
/// vouches for nothing. The page used is window 0, the shell's, sound because the shell is parked
/// on the result endpoint for the whole of a spawn.
pub(super) fn vouched(
    digest: &measured_boot::Digest,
    fs: Option<Fs>,
    (own_ut, table_generations): (u64, u64),
    fs_mapped: &mut bool,
) -> program_table::Vouch {
    use program_table::Vouch;
    let vouch = with_live_table(fs, (own_ut, table_generations), fs_mapped, |table| {
        match installed_programs::lookup_digest(table, digest) {
            Ok(Some(_)) => Vouch::Vouched,
            _ => Vouch::Unvouched,
        }
    });
    vouch.unwrap_or(Vouch::Unvouched)
}

/// **Read the live generation of the activation set and hand it to `f`**, or `None` on every way of
/// failing to read it: no disk, no `activation` directory, a `current` that does not parse, a
/// generation that is not text or holds more than `installed_programs::GENERATION_MAXIMUM_BYTES`.
/// The table is read into as many pages as it holds, carved from the table reserve (`table_generations`,
/// [`TABLE_GENERATIONS_PAGES`]) and given back before this returns (milestone 1009 (a generation of the installed-programs
/// table grows past one page)).
#[inline(never)]
fn with_live_table<R>(
    fs: Option<Fs>,
    (own_ut, table_generations): (u64, u64),
    fs_mapped: &mut bool,
    f: impl FnOnce(&str) -> R,
) -> Option<R> {
    let files = FsCalls::map(fs, own_ut, fs_mapped)?;
    let d = files.named(
        fs_operation::Operation::OPENDIR,
        fs_operation::ROOT,
        installed_programs::DIRECTORY,
        directory::rights::READ,
    );
    if d < 0 {
        return None;
    }
    let at = Carving {
        pool: table_generations,
        window: LIVE_GENERATION_VIRTUAL_ADDRESS,
        own_untyped: own_ut,
    };
    let answer = match files.live_generation(d as u64, at) {
        Ok((_, None)) => Some(f("")),
        Ok((_, Some(mut table))) => core::str::from_utf8(table.bytes()).ok().map(f),
        Err(()) => None,
    };
    files.close(d);
    answer
}

/// **The spawn reply's words for a refused image**, the words [`endowed_image`] answers with in
/// place of a manifest.
type Refusal = (u64, u64, u64);

/// The reply for bytes refused by their own notes: [`spawn_protocol::SPAWN_REFUSED_BY_MANIFEST`].
const REFUSED_BY_MANIFEST: Refusal = (spawn_protocol::SPAWN_REFUSED_BY_MANIFEST, 0, 0);

/// **Whether the kernel and the progenitor provide every interface the bytes were built against**
/// (milestone 956 (the linked interfaces carry checkable versions), decision 1128 step 9; ruled
/// 2026-12-09 UTC). Each entry of the bytes' `INTERFACES` note is judged, in ascending id order, by
/// [`served_interfaces::judge`]: the system call interface (`moho_abi`) against `kernel_version`,
/// the kernel's version pair from start word 3, so a progenitor built against another copy of
/// `moho_abi` still judges by the kernel it runs on; every other interface the kernel or the
/// progenitor provides at start against the version this build provides. An entry passes when its
/// breaking part equals the provided one and its additions part is no larger; a failing one is
/// refused with [`spawn_protocol::interface_not_served`], naming the interface and both versions.
/// An interface the record has retired is refused with [`spawn_protocol::interface_unknown`]. A
/// service's interface, and an id this build does not know, pass here: they are judged when the
/// program connects (milestone 1000 (the message contracts carry bind-time version checks)). A
/// note that does not decode is refused as a manifest is, since it names no version. Bytes that
/// declare no `moho_abi` version, with no note or with a note that has no entry for it, are refused
/// with [`spawn_protocol::interface_undeclared`] (ruled 2026-12-01 UTC): nothing says which system
/// calls they were built against.
fn serves_declared_interfaces(elf: &impl Notes, kernel_version: u32) -> Result<(), Refusal> {
    let undeclared = spawn_protocol::interface_undeclared(kernel_version);
    let interfaces = match elf.note(
        capability_manifest_note::OWNER,
        moho_abi::interfaces_note::INTERFACES,
    ) {
        Ok(None) => return Err(undeclared),
        Ok(Some(d)) => {
            moho_abi::interfaces_note::Interfaces::decode(d).map_err(|_| REFUSED_BY_MANIFEST)?
        }
        Err(_) => return Err(REFUSED_BY_MANIFEST),
    };
    if interfaces.version_of(moho_abi::INTERFACE_ID).is_none() {
        return Err(undeclared);
    }
    for entry in &interfaces {
        match served_interfaces::judge(entry.id, kernel_version) {
            served_interfaces::Judged::Provided(id, served) => interfaces
                .check_served(entry.id, served)
                .map_err(|r| spawn_protocol::interface_not_served(id, r.declared, r.served))?,
            served_interfaces::Judged::Retired => {
                return Err(spawn_protocol::interface_unknown(entry.id, entry.version));
            }
            served_interfaces::Judged::AtConnect => {}
        }
    }
    Ok(())
}

/// **The manifest a file's bytes are endowed with, or the reply that refuses them.** Their note is
/// read with [`Notes::note`], from the file or from the copy [`load_image`] laid, and decoded by `capability_manifest_note`; a note
/// that is there and unreadable refuses the bytes, since running them as if they carried none would
/// endow a program with a manifest it did not declare. `program_table::image_manifest` then applies
/// the vouch (the shell's `caps` calls the same function to preview it), and the request's own
/// words must fit what results. `kernel_version` is the kernel's version pair, which the bytes'
/// `INTERFACES` note is judged against (`serves_declared_interfaces`).
pub(super) fn endowed_image(
    elf: &impl Notes,
    vouch: program_table::Vouch,
    arg: u64,
    mem_pages: u64,
    words: bool,
    kernel_version: u32,
) -> Result<moho_abi::grant::Manifest, Refusal> {
    let declared = match elf.note(
        capability_manifest_note::OWNER,
        capability_manifest_note::MANIFEST,
    ) {
        Ok(None) => None,
        Ok(Some(d)) => Some(capability_manifest_note::decode(d).map_err(|_| REFUSED_BY_MANIFEST)?),
        Err(_) => return Err(REFUSED_BY_MANIFEST),
    };
    serves_declared_interfaces(elf, kernel_version)?;
    // Installed bytes carrying a verb table are refused: endowing from the manifest alone would
    // hand every line every verb's grants. The image's own `jig` narrows by `grant_plan`'s table.
    if !matches!(
        elf.note(
            capability_manifest_note::OWNER,
            capability_manifest_note::VERBS
        ),
        Ok(None)
    ) {
        return Err(REFUSED_BY_MANIFEST);
    }
    let m = program_table::image_manifest(declared, vouch).map_err(|_| REFUSED_BY_MANIFEST)?;
    if program_table::image_request_fits(&m, arg, mem_pages, words) {
        Ok(m)
    } else {
        Err(REFUSED_BY_MANIFEST)
    }
}

/// **The word a child's parent is sent for the child's reported `status`**: the status itself when
/// it is one ([`spawn_protocol::is_shell_child_answer`]), and
/// [`spawn_protocol::SHELL_CHILD_FAILED`] for any other word, which the parent would skip.
const fn forwarded_status(status: u64) -> u64 {
    if spawn_protocol::is_shell_child_answer(status) {
        status
    } else {
        spawn_protocol::SHELL_CHILD_FAILED
    }
}

#[cfg(test)]
mod tests {
    use moho_abi::interfaces_note::{DeclaredInterface, InterfacesNote, note_size_bytes};
    use program_table::spawn_protocol::{SHELL_CHILD_FAILED, is_shell_child_answer};

    use super::{forwarded_status, serves_declared_interfaces};
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    /// A one-`PT_LOAD` ELF plus one `PT_NOTE` holding `note`, the shape the loader accepts.
    fn image(note: &[u8]) -> Vec<u8> {
        let body = 64 + 2 * 56;
        let mut v = vec![0u8; 64];
        v[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        v[4] = 2;
        v[5] = 1;
        v[6] = 1;
        v[16..18].copy_from_slice(&2u16.to_le_bytes());
        v[18..20].copy_from_slice(&static_elf::NATIVE_MACHINE.to_le_bytes());
        v[24..32].copy_from_slice(&0x40_0000u64.to_le_bytes());
        v[32..40].copy_from_slice(&64u64.to_le_bytes());
        v[54..56].copy_from_slice(&56u16.to_le_bytes());
        v[56..58].copy_from_slice(&2u16.to_le_bytes());
        let mut load = vec![0u8; 56];
        load[0..4].copy_from_slice(&1u32.to_le_bytes());
        load[4..8].copy_from_slice(&(static_elf::READABLE | static_elf::EXECUTABLE).to_le_bytes());
        load[8..16].copy_from_slice(&(body as u64).to_le_bytes());
        load[16..24].copy_from_slice(&0x40_0000u64.to_le_bytes());
        load[24..32].copy_from_slice(&0x40_0000u64.to_le_bytes());
        load[32..40].copy_from_slice(&16u64.to_le_bytes());
        load[40..48].copy_from_slice(&16u64.to_le_bytes());
        v.extend_from_slice(&load);
        let mut ph = vec![0u8; 56];
        ph[0..4].copy_from_slice(&4u32.to_le_bytes());
        ph[4..8].copy_from_slice(&static_elf::READABLE.to_le_bytes());
        ph[8..16].copy_from_slice(&((body + 16) as u64).to_le_bytes());
        ph[32..40].copy_from_slice(&(note.len() as u64).to_le_bytes());
        ph[40..48].copy_from_slice(&(note.len() as u64).to_le_bytes());
        ph[48..56].copy_from_slice(&4u64.to_le_bytes());
        v.extend_from_slice(&ph);
        v.extend_from_slice(&[0xaa; 16]);
        v.extend_from_slice(note);
        v
    }

    /// The note a program built against `version` of the ABI carries.
    fn declaring(version: u32) -> Vec<u8> {
        let list = [DeclaredInterface {
            id: moho_abi::INTERFACE_ID,
            version,
        }];
        InterfacesNote::<{ note_size_bytes(1) }>::of(&list)
            .as_bytes()
            .to_vec()
    }

    /// The version word of `breaking` and `additions`, laid out as `moho_abi::VERSION` is.
    fn pair(breaking: u16, additions: u16) -> u32 {
        u32::from(breaking) << 16 | u32::from(additions)
    }

    /// Whether a kernel at `kernel_version` serves the bytes.
    fn judged_by(bytes: &[u8], kernel_version: u32) -> bool {
        refusal(bytes, kernel_version).is_ok()
    }

    /// The reply a kernel at `kernel_version` refuses the bytes with, if it does.
    fn refusal(bytes: &[u8], kernel_version: u32) -> Result<(), super::Refusal> {
        let elf = static_elf::Elf::parse(bytes).expect("the fixture parses");
        serves_declared_interfaces(&elf, kernel_version)
    }

    fn judged(bytes: &[u8]) -> bool {
        judged_by(bytes, moho_abi::VERSION)
    }

    #[test]
    fn bytes_built_against_the_served_abi_run() {
        assert!(judged(&image(&declaring(moho_abi::VERSION))));
    }

    #[test]
    fn bytes_built_against_fewer_additions_run() {
        let kernel = pair(moho_abi::VERSION_BREAKING, moho_abi::VERSION_ADDITIONS + 1);
        assert!(judged_by(&image(&declaring(moho_abi::VERSION)), kernel));
    }

    #[test]
    fn bytes_built_against_more_additions_are_refused() {
        let program = pair(moho_abi::VERSION_BREAKING, moho_abi::VERSION_ADDITIONS + 1);
        assert!(!judged(&image(&declaring(program))));
    }

    #[test]
    fn bytes_built_against_another_breaking_part_are_refused() {
        let breaking = moho_abi::VERSION_BREAKING;
        assert!(!judged(&image(&declaring(pair(breaking + 1, 0)))));
        assert!(!judged(&image(&declaring(pair(breaking - 1, 0)))));
        // A smaller breaking part is refused whatever its additions part says.
        assert!(!judged(&image(&declaring(pair(breaking - 1, u16::MAX)))));
    }

    #[test]
    fn the_kernel_word_judges_not_the_crate_this_was_built_with() {
        let kernel = pair(moho_abi::VERSION_BREAKING + 1, 0);
        assert!(judged_by(&image(&declaring(kernel)), kernel));
        assert!(!judged_by(&image(&declaring(moho_abi::VERSION)), kernel));
    }

    /// The refusal carries the declared version and the kernel's, so the shell can name the
    /// mismatch instead of blaming the manifest.
    #[test]
    fn a_version_the_kernel_does_not_serve_is_refused_with_both_versions() {
        let program = pair(moho_abi::VERSION_BREAKING - 1, 0);
        assert_eq!(
            refusal(&image(&declaring(program)), moho_abi::VERSION),
            Err(program_table::spawn_protocol::interface_not_served(
                1,
                program,
                moho_abi::VERSION
            ))
        );
    }

    /// Bytes whose only note is of another type declare no interface, and the refusal names the
    /// kernel's version rather than the manifest.
    #[test]
    fn bytes_with_no_interfaces_note_are_refused_as_undeclared() {
        let mut other = declaring(moho_abi::VERSION);
        other[8..12].copy_from_slice(&capability_manifest_note::VERBS.to_le_bytes());
        assert_eq!(
            refusal(&image(&other), moho_abi::VERSION),
            Err(program_table::spawn_protocol::interface_undeclared(
                moho_abi::VERSION
            ))
        );
    }

    /// A note that declares only some other interface says nothing about the system calls, which
    /// is the same gap as no note.
    #[test]
    fn a_note_declaring_only_another_interface_is_refused_as_undeclared() {
        let list = [DeclaredInterface {
            id: moho_abi::INTERFACE_ID + 1,
            version: moho_abi::VERSION,
        }];
        let note = InterfacesNote::<{ note_size_bytes(1) }>::of(&list)
            .as_bytes()
            .to_vec();
        assert_eq!(
            refusal(&image(&note), moho_abi::VERSION),
            Err(program_table::spawn_protocol::interface_undeclared(
                moho_abi::VERSION
            ))
        );
    }

    #[test]
    fn an_interfaces_note_that_does_not_decode_is_refused() {
        let mut note = declaring(moho_abi::VERSION);
        let count = note.len() - 16;
        note[count..count + 4].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(
            refusal(&image(&note), moho_abi::VERSION),
            Err(super::REFUSED_BY_MANIFEST)
        );
    }

    /// The note a program carries that is built against the served `moho_abi` and declares
    /// interface `id` at `version`.
    fn declaring_also(id: u64, version: u32) -> Vec<u8> {
        let list = [
            DeclaredInterface {
                id: moho_abi::INTERFACE_ID,
                version: moho_abi::VERSION,
            },
            DeclaredInterface { id, version },
        ];
        InterfacesNote::<{ note_size_bytes(2) }>::of(&list)
            .as_bytes()
            .to_vec()
    }

    /// The startup page (interface 23), which the loader maps into every program: one the
    /// progenitor provides, so it judges it at start.
    const STARTUP: u64 = startup_page_contract::INTERFACE_ID;
    const STARTUP_VERSION: u32 = startup_page_contract::VERSION;

    #[test]
    fn a_program_built_against_the_provided_startup_page_starts() {
        assert_eq!(
            refusal(
                &image(&declaring_also(STARTUP, STARTUP_VERSION)),
                moho_abi::VERSION
            ),
            Ok(())
        );
    }

    /// The session ledger page (interface 29) is one the progenitor provides, so `free` and
    /// `slabtop` are judged against its version before they run.
    const LEDGER: u64 = ledger_page_contract::INTERFACE_ID;
    const LEDGER_VERSION: u32 = ledger_page_contract::VERSION;

    #[test]
    fn a_program_built_against_the_served_ledger_page_runs() {
        assert_eq!(
            refusal(
                &image(&declaring_also(LEDGER, LEDGER_VERSION)),
                moho_abi::VERSION
            ),
            Ok(())
        );
    }

    #[test]
    fn a_program_built_against_more_ledger_page_additions_is_refused_naming_it() {
        let declared = LEDGER_VERSION + 1;
        assert_eq!(
            refusal(&image(&declaring_also(LEDGER, declared)), moho_abi::VERSION),
            Err(program_table::spawn_protocol::interface_not_served(
                29,
                declared,
                LEDGER_VERSION
            ))
        );
    }

    #[test]
    fn a_program_built_against_another_ledger_page_breaking_part_is_refused() {
        let declared = LEDGER_VERSION + (1 << 16);
        assert_eq!(
            refusal(&image(&declaring_also(LEDGER, declared)), moho_abi::VERSION),
            Err(program_table::spawn_protocol::interface_not_served(
                29,
                declared,
                LEDGER_VERSION
            ))
        );
    }

    /// A program built against another breaking part of an interface the progenitor provides is
    /// refused at start, and the refusal names the interface and both versions rather than
    /// letting it misread the page.
    #[test]
    fn a_foreign_breaking_part_of_a_provided_interface_is_refused_naming_it() {
        let foreign = STARTUP_VERSION.wrapping_add(1 << 16);
        assert_eq!(
            refusal(&image(&declaring_also(STARTUP, foreign)), moho_abi::VERSION),
            Err(program_table::spawn_protocol::interface_not_served(
                23,
                foreign,
                STARTUP_VERSION
            ))
        );
    }

    /// A program built one additions level below the provided one starts: the page still holds
    /// every field that level knows.
    #[test]
    fn an_older_additions_level_of_a_provided_interface_starts() {
        let mut older = STARTUP_VERSION & 0xFFFF_0000;
        if STARTUP_VERSION & 0xFFFF > 0 {
            older = STARTUP_VERSION - 1;
        }
        // At additions part 0 no older level exists, and the breaking part alone stands in.
        assert_eq!(
            refusal(&image(&declaring_also(STARTUP, older)), moho_abi::VERSION),
            Ok(())
        );
    }

    #[test]
    fn a_newer_additions_level_of_a_provided_interface_is_refused() {
        let newer = STARTUP_VERSION + 1;
        assert_eq!(
            refusal(&image(&declaring_also(STARTUP, newer)), moho_abi::VERSION),
            Err(program_table::spawn_protocol::interface_not_served(
                23,
                newer,
                STARTUP_VERSION
            ))
        );
    }

    /// Machine statistics (interface 4) is spoken by a service, so a program built against
    /// another breaking part of it starts: it is judged when the program connects, so a client
    /// and the service each move to a new version when they choose (ruled 2026-12-09 UTC).
    #[test]
    fn a_foreign_breaking_part_of_a_service_interface_starts() {
        let statistics = machine_statistics_contract::VERSION;
        for version in [statistics.wrapping_add(1 << 16), statistics + 1, statistics] {
            assert_eq!(
                refusal(
                    &image(&declaring_also(
                        machine_statistics_contract::INTERFACE_ID,
                        version
                    )),
                    moho_abi::VERSION
                ),
                Ok(()),
                "{version:#x}"
            );
        }
    }

    /// An id this build does not know may be a service interface newer than it, so it passes;
    /// an id the record retired is refused, with its whole id.
    #[test]
    fn a_retired_interface_is_refused_and_an_unknown_one_passes() {
        for id in [2, 3] {
            assert_eq!(
                refusal(&image(&declaring_also(id, 7)), moho_abi::VERSION),
                Err(program_table::spawn_protocol::interface_unknown(id, 7)),
                "{id}"
            );
        }
        for id in [27, 1_000, u64::MAX] {
            assert_eq!(
                refusal(&image(&declaring_also(id, 7)), moho_abi::VERSION),
                Ok(()),
                "{id}"
            );
        }
    }

    /// Every interface the table provides, declared at the version provided, starts: the table
    /// holds no row the walk would refuse.
    #[test]
    fn a_program_declaring_every_provided_interface_starts() {
        let mut list = vec![DeclaredInterface {
            id: moho_abi::INTERFACE_ID,
            version: moho_abi::VERSION,
        }];
        list.extend_from_slice(&super::served_interfaces::SERVED);
        let note = InterfacesNote::<{ note_size_bytes(13) }>::of(&list)
            .as_bytes()
            .to_vec();
        assert_eq!(refusal(&image(&note), moho_abi::VERSION), Ok(()));
    }

    /// A child's status reaches its parent as sent, and any other word as a failure: the parent's
    /// wait skips a word that is not a status, so passing one on would leave it waiting.
    /// **A `^C` that lands while the child is partway through its own request** (nifeos/nife#4774):
    /// the child's parent destroyed the child, so the rest of the request will never come. The
    /// parent's release, the one message it sends while it waits, is what ends the request, and
    /// only the parent's: another sender's message, or the parent's while some other request is in
    /// hand, ends nothing. The child's own reap ends it too, and an ended child is answered
    /// nowhere, never on its parent's endpoint.
    #[test]
    fn a_parent_releasing_its_child_mid_request_ends_that_request_alone() {
        use program_table::spawn_protocol::{
            installer_badge, shell_request_badge, shell_request_label,
        };
        const PARENT_RESULTS: u64 = 40;
        const CHILD_RESULTS: u64 = 41;
        use super::{Lease, SpawnEndpoint};
        let mut spawn = SpawnEndpoint::new(
            7,
            None,
            Lease {
                console: 9,
                resolver: None,
            },
        );
        // A boot shell's child (label 3), and that child's own child (label 5).
        assert!(spawn.hold_child(3, (PARENT_RESULTS, 0), false, 0));
        spawn.fill_child(3, CHILD_RESULTS);
        assert!(spawn.hold_child(5, (CHILD_RESULTS, shell_request_badge(3)), false, 0));

        // The boot shell's own request in hand: nothing is a parent releasing.
        spawn.serving = 0;
        assert_eq!(spawn.parent_releasing(0), None);
        assert_eq!(spawn.parent_releasing(shell_request_badge(3)), None);

        // Child 3's request in hand: the boot shell's message is its release, and no other's is.
        spawn.serving = shell_request_badge(3);
        assert_eq!(spawn.parent_releasing(0), Some(3));
        assert_eq!(spawn.parent_releasing(shell_request_badge(5)), None);
        assert_eq!(spawn.parent_releasing(installer_badge(3)), None);
        assert_eq!(spawn.parent_releasing(shell_request_badge(3)), None);
        assert!(spawn.ends_the_served_request(3));
        assert!(!spawn.ends_the_served_request(5));

        // Child 5's request in hand: its parent is child 3, not the boot shell.
        spawn.serving = shell_request_badge(5);
        assert_eq!(spawn.parent_releasing(shell_request_badge(3)), Some(5));
        assert_eq!(spawn.parent_releasing(0), None);

        // A live child is answered where it reads; one with no route, nowhere; the boot shell and
        // any sender that is not a child, on the boot shell's endpoint.
        assert_eq!(
            spawn.answer_to(shell_request_badge(3), PARENT_RESULTS),
            CHILD_RESULTS
        );
        let gone = shell_request_badge(6);
        assert_eq!(shell_request_label(gone), Some(6));
        assert_eq!(
            spawn.answer_to(gone, PARENT_RESULTS),
            moho_abi::rendezvous::NO_CAPABILITY
        );
        assert_eq!(spawn.answer_to(0, PARENT_RESULTS), PARENT_RESULTS);
        assert_eq!(
            spawn.answer_to(installer_badge(2), PARENT_RESULTS),
            PARENT_RESULTS
        );
    }

    /// **A release frees a label only for its holder** (nifeos/nife#4883): a held job's by the badge
    /// whose request built it, an isolated child's by its parent, and nothing for any other badge;
    /// a refused release leaves the job's window held.
    #[test]
    fn a_release_frees_a_label_only_for_the_badge_that_holds_it() {
        use program_table::spawn_protocol::{installer_badge, release, shell_request_badge};

        use super::{HELD_LABELS_PER_HOLDER, Lease, STASHED, SpawnEndpoint};
        let mut spawn = SpawnEndpoint::new(
            7,
            None,
            Lease {
                console: 9,
                resolver: None,
            },
        );
        // Every job's region is back, so each release here is one a live boot would believe.
        spawn.region_gone = |_| true;
        // Child 3 of the boot shell.
        assert!(spawn.hold_child(3, (40, 0), false, 0));
        spawn.fill_child(3, 41);
        let child = shell_request_badge(3);

        // The boot shell's held job 9 with a window, and child 3's held job 11.
        assert!(spawn.hold_label(9, 0, 900));
        let w = spawn.windows.take(9).expect("a window");
        assert!(spawn.hold_label(11, child, 901));

        // Refused releases: a child naming the owner's job, a child naming its own label, the
        // owner naming a child's job, an installer holder, a child with no route, a label nobody
        // holds, and label `0`.
        assert!(
            !spawn.release_from(child, 9),
            "a child released the owner's job"
        );
        assert!(
            !spawn.release_from(child, 3),
            "a child released its own label"
        );
        assert!(
            !spawn.release_from(0, 11),
            "the owner released a child's job"
        );
        assert!(!spawn.release_from(installer_badge(9), 9));
        assert!(!spawn.release_from(shell_request_badge(5), 9));
        assert!(!spawn.release_from(0, 12), "a label nobody holds");
        assert!(!spawn.release_from(0, 0));

        // Nothing was freed.
        assert!(spawn.holds(0, 9));
        assert!(spawn.holds(child, 11));
        assert!(spawn.child_of(child).is_some());
        // Every other window can be taken, and 9's cannot: it is still held.
        let mut filler = 100;
        while let Some(x) = spawn.windows.take(filler) {
            assert_ne!(x, w);
            filler += 1;
        }

        // The child's parent holds the child, and no one else does.
        assert!(spawn.holds(0, 3));
        assert!(!spawn.holds(child, 3));
        assert!(!spawn.holds(shell_request_badge(5), 3));

        // Holders release: a second release is a no-op, and 9's window comes back free.
        assert!(spawn.release_from(child, 11));
        assert!(!spawn.holds(child, 11));
        assert!(!spawn.release_from(child, 11));
        assert!(spawn.release_from(0, 9));
        assert!(!spawn.holds(0, 9));
        assert_eq!(spawn.windows.take(filler), Some(w));

        // A reaped child's holdings go.
        assert!(spawn.hold_label(13, child, 902));
        spawn.forget_holdings(3);
        assert!(!spawn.holds(child, 13));

        // A release stashed before the child's reap is served at it, and the others stay, in
        // arrival order, from the front.
        assert!(spawn.hold_label(15, child, 903));
        assert!(spawn.stash((1, 2, 3, 0)));
        let (a, b, c) = release(15);
        assert!(spawn.stash((a, b, c, child)));
        let (a, b, c) = release(9);
        assert!(spawn.stash((a, b, c, 0)));
        spawn.release_stashed(child);
        assert!(!spawn.holds(child, 15));
        assert_eq!(spawn.stashed[0], Some((1, 2, 3, 0)));
        assert_eq!(spawn.stashed[1], Some((9, 0, release(9).2, 0)));
        assert_eq!(spawn.stashed[2], None);
        spawn.stashed = [None; STASHED];

        // Room: only the boot shell and a live child have any, and each has its own share.
        assert!(!spawn.has_held_room(shell_request_badge(5)));
        assert!(!spawn.has_held_room(installer_badge(1)));
        assert!(!spawn.hold_label(0, 0, 904));
        assert!(spawn.hold_label(17, child, 905));
        for l in 200..200 + HELD_LABELS_PER_HOLDER as u64 {
            assert!(spawn.hold_label(l, 0, 1000 + l), "{l}");
        }
        // At its share the owner still holds one more, in place of its oldest, and the child's
        // entry is untouched.
        assert!(spawn.has_held_room(0));
        assert!(spawn.hold_label(300, 0, 1300));
        assert!(spawn.holds(0, 300));
        assert!(!spawn.holds(0, 200), "the oldest gave way");
        assert!(spawn.holds(0, 201));
        assert!(spawn.holds(child, 17));
        assert_eq!(
            spawn
                .holders
                .iter()
                .flatten()
                .filter(|&&(_, h, _)| h == 0)
                .count(),
            HELD_LABELS_PER_HOLDER
        );
    }

    /// Every window the pool still has free; each is taken as it is seen, so a test that wants to
    /// look twice asks once.
    fn free_windows(spawn: &mut super::SpawnEndpoint) -> Vec<u64> {
        let mut out = Vec::new();
        let mut label = 1_000;
        while let Some(w) = spawn.windows.take(label) {
            out.push(w);
            label += 1;
        }
        out
    }

    /// **A holder's release is believed once the job's region is back** (nifeos/nife#4884): the
    /// kernel no longer resolves the region the endpoint kept, so the job's file-service window
    /// comes free and its label stops being held, as at a reap.
    #[test]
    fn a_release_after_the_region_is_back_frees_the_job() {
        use super::{Lease, SpawnEndpoint};
        let mut spawn = SpawnEndpoint::new(
            7,
            None,
            Lease {
                console: 9,
                resolver: None,
            },
        );
        // The job's region was reclaimed, which is what its shell's release follows.
        spawn.region_gone = |_| true;
        assert!(spawn.hold_label(4, 0, 40));
        let w = spawn.windows.take(4).expect("a window");

        assert!(
            spawn.release_from(0, 4),
            "the holder's release of a gone job was refused"
        );
        assert!(!spawn.holds(0, 4));
        assert!(
            free_windows(&mut spawn).contains(&w),
            "the released job's window did not come back"
        );
        assert_eq!(
            spawn.retired.iter().flatten().copied().collect::<Vec<_>>(),
            vec![40],
            "the region the release finished with is freed by the sweep"
        );
    }

    /// **A release of a live job's label frees nothing** (nifeos/nife#4884): the kernel still
    /// resolves the job's region, so its holder's word is no proof the job ended, and its window
    /// stays taken for the job that holds it.
    ///
    /// Falsification: replayable `crates/system_initializer/falsifications/image_request.tests.a_release_of_a_live_jobs_label_frees_nothing.patch`
    #[test]
    fn a_release_of_a_live_jobs_label_frees_nothing() {
        use super::{Lease, SpawnEndpoint};
        let mut spawn = SpawnEndpoint::new(
            7,
            None,
            Lease {
                console: 9,
                resolver: None,
            },
        );
        // The job still runs: the endpoint kept its region, and the kernel still resolves it.
        spawn.region_gone = |_| false;
        assert!(spawn.hold_label(4, 0, 40));
        let w = spawn.windows.take(4).expect("a window");

        assert!(
            !spawn.release_from(0, 4),
            "a live job's own holder freed its window"
        );
        assert!(spawn.holds(0, 4), "the live job's label stopped being held");
        assert!(
            !free_windows(&mut spawn).contains(&w),
            "the live job's window was handed to the next job"
        );
        assert!(spawn.retired.iter().all(Option::is_none));
    }

    /// **A holder that sends the same release twice frees the job once** (nifeos/nife#4884): the
    /// first release retires the label and its region, and the second finds neither, so it frees
    /// nothing and the window comes back exactly once.
    #[test]
    fn a_release_sent_twice_frees_the_job_once() {
        use super::{Lease, SpawnEndpoint};
        let mut spawn = SpawnEndpoint::new(
            7,
            None,
            Lease {
                console: 9,
                resolver: None,
            },
        );
        spawn.region_gone = |_| true;
        assert!(spawn.hold_label(4, 0, 40));
        let w = spawn.windows.take(4).expect("a window");

        assert!(spawn.release_from(0, 4));
        assert!(
            !spawn.release_from(0, 4),
            "the holder's second release was believed"
        );
        assert!(!spawn.holds(0, 4));
        assert_eq!(
            free_windows(&mut spawn).iter().filter(|&&x| x == w).count(),
            1,
            "the window came back more than once"
        );
        assert_eq!(
            spawn.retired.iter().flatten().copied().collect::<Vec<_>>(),
            vec![40],
            "the second release retired the region again"
        );
    }

    #[test]
    fn a_child_status_that_is_not_one_is_forwarded_as_failed() {
        for status in 0..=2 {
            assert_eq!(forwarded_status(status), status);
        }
        for word in [3, 255, u64::MAX - 1, u64::MAX] {
            assert!(!is_shell_child_answer(word));
            assert_eq!(forwarded_status(word), SHELL_CHILD_FAILED);
        }
    }
}
