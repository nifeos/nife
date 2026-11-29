//! **What a subtree grant reaches, decided in one place that a file server links and a prover
//! checks.**
//!
//! A subtree grant is a directory and everything a path can reach beneath it. A file server that
//! confines its clients resolves every path through [`walk`] and every handle through [`admit`],
//! so the rule lives here once instead of in each server. The crate touches no filesystem: the
//! server supplies a `lookup` closure, and the crate decides what each answer allows.
//!
//! Three things never count as beneath the grant's root:
//!
//! - `..` and `.`. Neither is a name ([`is_name`]), so a path only ever goes down.
//! - A symbolic link, on the way or at the end. A server that wants links followed inside a grant
//!   needs a policy this crate does not have.
//! - A mount point. A grant covers one filesystem.
//!
//! A hard link is a second name for a file, and a file that a name inside the grant reaches is
//! inside the grant. This is the Unix rule, and it suits a grant whose authority is over names. A
//! directory has no hard links, so no hard link leads a walk out of the grant.
//!
//! Each request reaches the server with a badge, a number that tells it which client channel sent
//! the request. A [`Bindings`] table records what each badge is: open, bound to a directory,
//! sync-only or revoked. A bound client reaches its root and the handles it minted, and nothing
//! else. An open client binds the others, and a revoked badge never becomes open again.
//!
//! The Kani harnesses at the end of this file prove six facts. Each step of a walk is one name.
//! A walk asks for every component in order. A walk never widens its rights, follows a symbolic
//! link or crosses a mount. A bound badge reaches only its own root and handles. No sequence of
//! binds and unbinds opens a badge again. A badge past the end of the table is never open.
//!
//! Each [`Refusal`] answers with one POSIX (Portable Operating System Interface) error number:
//!
//! | Refusal | errno | Value |
//! |---|---|---|
//! | [`Refusal::Malformed`] | `EINVAL` | 22 |
//! | [`Refusal::NotFound`] | `ENOENT` | 2 |
//! | [`Refusal::NotADirectory`] | `ENOTDIR` | 20 |
//! | [`Refusal::IsADirectory`] | `EISDIR` | 21 |
//! | [`Refusal::Narrowed`], [`Refusal::Refused`] | `EPERM` | 1 |
//! | [`Refusal::Symlink`] | `ELOOP` | 40 |
//! | [`Refusal::MountCrossing`] | `EXDEV` | 18 |
//! | [`Refusal::NotYours`] | `EBADF` | 9 |
//!
//! # BUGS
//!
//! - A badge names a client channel and a grant at once, and this crate cannot see when a
//!   channel's holder exits. The caller must not hand a revoked badge to a new client while its
//!   old holder can still send, or the old holder reaches the new grant.
//! - The proofs are bounded. Paths run to [`PROOF_PATH_BYTES`] bytes over `/`, `.`, a letter and
//!   the zero byte; the table holds [`PROOF_BADGES`] badges; a sequence runs to
//!   [`PROOF_OPERATIONS`] binds and unbinds. No loop here changes its behavior past these bounds,
//!   but that claim rests on reading the code, not on a proof.
//!
//! Name: provisional 2026-09-27 (UTC).

#![no_std]

use file_system_contract::directory::{self, Rights};
use file_system_contract::file_system::ROOT;

/// The README's example, compiled and run as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExample;

/// Why the crate refuses a path or a request. Each refusal maps to one error number at the
/// server's boundary ([`Refusal::errno`]); the crate itself speaks no wire format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A component that is not a name: empty, `.`, `..`, or holding a `/` or a zero byte. `EINVAL`.
    Malformed,
    /// No such name, or a directory the grant may not walk into. `ENOENT`: a holder that may not
    /// look must not learn that the name is there.
    NotFound,
    /// A step that should be a directory is a file. `ENOTDIR`.
    NotADirectory,
    /// A step would carry fewer rights than the caller asked for. `EPERM`, the answer a directory
    /// open gives when the rights it holds cannot cover the rights it asks for.
    Narrowed,
    /// A symbolic link, which a grant never follows. `ELOOP`, the error number `O_NOFOLLOW`
    /// answers with.
    Symlink,
    /// A mount point, which a grant never crosses. `EXDEV`.
    MountCrossing,
    /// A verb that wants a file landed on a directory. `EISDIR`.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    IsADirectory,
    /// A handle this badge did not mint, or a revoked badge. `EBADF`.
    NotYours,
    /// A binding change that the caller may not make, or that the badge cannot take. `EPERM`.
    Refused,
}

impl Refusal {
    /// The error number the file-service contract answers with.
    ///
    /// The numbers are the contract's own constants where it names them
    /// ([`directory::EINVAL`], [`directory::ENOTDIR`], [`directory::EISDIR`], [`directory::EPERM`] and
    /// [`file_system_contract::verb::file_grant::EBADF`]), so a change there reaches this table. The
    /// contract carries no constant for `ENOENT`, `ELOOP` or `EXDEV`. This function writes the Linux
    /// numbers for those three, the numbering the whole contract uses.
    pub const fn errno(self) -> i32 {
        match self {
            Refusal::Malformed => directory::EINVAL,
            Refusal::NotFound => 2, // ENOENT
            Refusal::NotADirectory => directory::ENOTDIR,
            Refusal::IsADirectory => directory::EISDIR,
            Refusal::Narrowed | Refusal::Refused => directory::EPERM,
            Refusal::Symlink => 40,       // ELOOP
            Refusal::MountCrossing => 18, // EXDEV
            Refusal::NotYours => file_system_contract::verb::file_grant::EBADF,
        }
    }
}

/// What a server found under a name. The only facts about a node this crate needs.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// A directory: the only thing a walk steps through.
    Directory,
    /// A regular file, hard-linked or not.
    File,
    /// A symbolic link, never followed.
    Symlink,
    /// The root of another filesystem mounted here, never crossed.
    MountPoint,
}

/// **Whether `component` is one name**: non-empty, not `.` or `..`, and free of `/` and the zero
/// byte. The only way down a tree is a name, so this check keeps a path from going up or sideways.
pub fn is_name(component: &[u8]) -> bool {
    !component.is_empty()
        && component != b"."
        && component != b".."
        && !component.contains(&b'/')
        && !component.contains(&0)
}

/// **Every component of `path` is a name.** A walk checks this before it resolves any component,
/// so it refuses a malformed path whatever the tree holds, and the answer never depends on how far
/// a walk got.
pub fn check_path(path: &[u8]) -> Result<(), Refusal> {
    if path.split(|&b| b == b'/').all(is_name) {
        Ok(())
    } else {
        Err(Refusal::Malformed)
    }
}

/// **Resolve every component of `path` but the last**, from the directory `start` carrying
/// `rights`, and return where the walk stopped, the rights it carries there, and the last name.
///
/// Each step is exactly the hop-by-hop `OPENDIR` a client could have sent: it needs `DESCEND` on
/// its parent ([`Refusal::NotFound`] without it), it must be a directory (a file is
/// [`Refusal::NotADirectory`], a symbolic link [`Refusal::Symlink`], a mount point
/// [`Refusal::MountCrossing`]), and it carries `parent & (DESCEND | requested_rights)`. When that
/// is less than the step asked for, the walk refuses with [`Refusal::Narrowed`]. `requested_rights`
/// is a `u64` of rights bits that every step adds to `DESCEND`, so no server can build a walk that
/// strands itself on a step it cannot descend from.
/// The comparison drops bits of `requested_rights` outside the contract's rights, so they neither
/// widen nor refuse a step. `lookup` belongs to the server and is the only thing here that touches
/// the filesystem: it finds a name in a directory and says what it is, and its own errors pass
/// through.
///
/// # Examples
///
/// A toy tree of four nodes: the root (0) holds a directory `a` (1) and a symbolic link `s` (3);
/// `a` holds a directory `b` (2). A walk to `a/b/x` stops in `b` and hands back the name `x`; a path
/// through the link is refused:
///
/// ```
/// use file_system_contract::directory::{self, Rights};
/// use subtree_scope::{walk, NodeKind, Refusal};
///
/// let lookup = |node: u32, name: &[u8]| match (node, name) {
///     (0, b"a") => Ok((1, NodeKind::Directory)),
///     (0, b"s") => Ok((3, NodeKind::Symlink)),
///     (1, b"b") => Ok((2, NodeKind::Directory)),
///     _ => Err(Refusal::NotFound),
/// };
/// let all = Rights::root(directory::rights::ALL);
///
/// let (node, _rights, last) = walk(0, all, b"a/b/x", directory::rights::READ, lookup).unwrap();
/// assert_eq!((node, last), (2, &b"x"[..]));
///
/// assert_eq!(walk(0, all, b"s/x", directory::rights::READ, lookup).unwrap_err(), Refusal::Symlink);
/// let read_only = Rights::root(directory::rights::DESCEND | directory::rights::READ); // no WRITE to carry
/// let narrowed = walk(0, read_only, b"a/x", directory::rights::WRITE, lookup);
/// assert_eq!(narrowed.unwrap_err(), Refusal::Narrowed);
/// ```
pub fn walk<N: Copy, E: From<Refusal>>(
    start: N,
    rights: Rights,
    path: &[u8],
    requested_rights: u64,
    mut lookup: impl FnMut(N, &[u8]) -> Result<(N, NodeKind), E>,
) -> Result<(N, Rights, &[u8]), E> {
    check_path(path).map_err(E::from)?;
    let (directories, last) = match path.iter().rposition(|&b| b == b'/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => return Ok((start, rights, path)),
    };
    let (mut node, mut rights) = (start, rights);
    for step in directories.split(|&b| b == b'/') {
        if !rights.allows(directory::rights::DESCEND) {
            return Err(Refusal::NotFound.into());
        }
        let (child, kind) = lookup(node, step)?;
        check_landing(kind, true).map_err(E::from)?;
        let asked = directory::rights::DESCEND | requested_rights;
        let granted = rights.attenuate(asked);
        if granted != Rights::root(asked) {
            return Err(Refusal::Narrowed.into());
        }
        (node, rights) = (child, granted);
    }
    Ok((node, rights, last))
}

/// **Whether a verb may land on a node of `kind`**: a directory when the verb wants one
/// (`want_directory`), a file when it does not, and never a symbolic link or a mount point. The last
/// step of every verb goes through here, as every step of [`walk`] does.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn check_landing(kind: NodeKind, want_directory: bool) -> Result<(), Refusal> {
    match (kind, want_directory) {
        (NodeKind::Symlink, _) => Err(Refusal::Symlink),
        (NodeKind::MountPoint, _) => Err(Refusal::MountCrossing),
        (NodeKind::Directory, true) | (NodeKind::File, false) => Ok(()),
        (NodeKind::File, true) => Err(Refusal::NotADirectory),
        (NodeKind::Directory, false) => Err(Refusal::IsADirectory),
    }
}

/// What one badge is to a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// Never bound. The badge carries the endpoint's whole authority. The unbadged value 0 is
    /// always this, and a supervisor that hands out grants holds such a badge.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    Unbound,
    /// Scoped to the directory handle `root`: its `ROOT` means that directory, and it reaches the
    /// handles it minted and nothing else.
    Bound {
        /// The server's handle for the granted directory.
        root: u64,
    },
    /// **May sync and do nothing else**, for a client that only needs the server to write its
    /// caches out, such as one about to restart the machine. It names no directory, so [`admit`]
    /// refuses every handle; the server answers `SYNC` for it and refuses every other verb before
    /// it reads a handle. [`Bindings::bind_sync_only`] binds it, and [`Bindings::unbind`] takes it
    /// back like any grant.
    ///
    /// Name: ratified 2026-10-06 (UTC, #1783).
    SyncOnly,
    /// Bound once, and the grant taken back since. It reaches nothing. It never becomes
    /// [`Binding::Unbound`] again, and that property gives revocation its meaning: a badge that fell
    /// back to the whole endpoint's authority on revocation would widen.
    Revoked,
}

/// **A handle the client named in a request**, kept apart from the badge by type: `admit` takes
/// both, and two bare `u64` words in a row compile in either order.
///
/// Name: provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle(pub u64);

/// **The handle a request under `badge` may use**, or why not. `requested` is the handle the
/// client sent, as a [`Handle`] so that no caller can swap it with the badge, and `owner` is the
/// badge that minted it (`None` when no such handle is open).
///
/// An open badge passes every handle through untouched. A bound badge's
/// `ROOT` becomes its grant's root, and any other handle must be one it minted. A revoked badge
/// reaches nothing.
pub fn admit(
    binding: Binding,
    badge: u64,
    requested: Handle,
    owner: Option<u64>,
) -> Result<u64, Refusal> {
    let Handle(requested) = requested;
    match binding {
        Binding::SyncOnly => Err(Refusal::NotYours),
        Binding::Unbound => Ok(requested),
        Binding::Revoked => Err(Refusal::NotYours),
        Binding::Bound { root } if requested == ROOT => Ok(root),
        Binding::Bound { .. } if owner == Some(badge) => Ok(requested),
        Binding::Bound { .. } => Err(Refusal::NotYours),
    }
}

/// **Every badge's binding**, for a server with `B` client windows. Badge `b` is index `b`. A
/// nonzero badge at or past `B` is one the server has no window for, and it is [`Binding::Revoked`]:
/// it reaches nothing. Only badge 0 is the unbadged value, so a boundary that does not know a
/// badge refuses it rather than handing it the whole endpoint.
///
/// # Examples
///
/// ```
/// use file_system_contract::file_system::ROOT;
/// use subtree_scope::{admit, Binding, Bindings, Handle, Refusal};
///
/// let mut table = Bindings::<4>::new();
/// // The open caller (badge 0) binds badge 2 to the server's handle 40.
/// table.bind(0, 2, 40).unwrap();
/// // The bound badge's `ROOT` is that directory, and a handle it did not mint is refused.
/// assert_eq!(admit(table.binding(2), 2, Handle(ROOT), None), Ok(40));
/// assert_eq!(admit(table.binding(2), 2, Handle(7), Some(1)), Err(Refusal::NotYours));
/// // Taking the grant back hands the root to close, and the badge reaches nothing after.
/// assert_eq!(table.unbind(0, 2), Ok(Some(40)));
/// assert_eq!(table.binding(2), Binding::Revoked);
/// assert_eq!(admit(table.binding(2), 2, Handle(ROOT), None), Err(Refusal::NotYours));
/// ```
///
/// A badge's slot is the badge itself, compared as a `u64`, so a badge past a machine word never
/// folds onto a low slot, whatever the target's pointer width.
#[derive(Clone, Copy, Debug)]
pub struct Bindings<const B: usize> {
    state: [Binding; B],
}

impl<const B: usize> Default for Bindings<B> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const B: usize> Bindings<B> {
    /// Every badge open.
    pub const fn new() -> Self {
        Self {
            state: [Binding::Unbound; B],
        }
    }

    /// The table slot for `badge`, or `None` for a badge with no slot. The comparison runs in
    /// `u64` space, so a badge past `usize`'s range on a 32-bit target is `None` rather than a low
    /// slot. [`Bindings::bind`] and [`Bindings::unbind`] refuse `None` as they refuse
    /// slot 0, so it can change nothing; [`Bindings::binding`] answers for it.
    fn index(badge: u64) -> Option<usize> {
        usize::try_from(badge).ok().filter(|&i| i < B)
    }

    /// The slot a bind may take: one that exists, is not the unbadged slot, and is not bound.
    fn slot_to_bind(badge: u64, state: &[Binding; B]) -> Result<usize, Refusal> {
        match Self::index(badge) {
            Some(i) if i != 0 && !matches!(state[i], Binding::Bound { .. } | Binding::SyncOnly) => {
                Ok(i)
            }
            _ => Err(Refusal::Refused),
        }
    }

    /// What `badge` is. Badge 0 is always [`Binding::Unbound`]; a nonzero badge at or past `B` is
    /// always [`Binding::Revoked`].
    ///
    /// Name: ratified 2026-11-20 (UTC).
    pub fn binding(&self, badge: u64) -> Binding {
        match Self::index(badge) {
            Some(0) => Binding::Unbound,
            Some(i) => self.state[i],
            None => Binding::Revoked,
        }
    }

    /// **Bind `badge` to the directory handle `root`**, asked for by a caller whose own badge is
    /// `caller`. Only an open caller may bind, because only an open caller already holds everything
    /// a binding could hand out; a bound caller binding a badge to a handle outside its grant would
    /// be a way out of it. Nobody binds badge 0 (it is the unbadged value), and a badge already
    /// bound takes a new binding only after an unbind revokes it.
    pub fn bind(&mut self, caller: u64, badge: u64, root: u64) -> Result<(), Refusal> {
        if self.binding(caller) != Binding::Unbound {
            return Err(Refusal::Refused);
        }
        let i = Self::slot_to_bind(badge, &self.state)?;
        self.state[i] = Binding::Bound { root };
        Ok(())
    }

    /// **Make `badge` sync-only**, asked for by a caller whose own badge is `caller`:
    /// [`Bindings::bind`]'s rules, with no directory. A badge already bound either way takes a new
    /// binding only after an unbind revokes it.
    ///
    /// Name: ratified 2026-10-06 (UTC, #1783).
    pub fn bind_sync_only(&mut self, caller: u64, badge: u64) -> Result<(), Refusal> {
        if self.binding(caller) != Binding::Unbound {
            return Err(Refusal::Refused);
        }
        let i = Self::slot_to_bind(badge, &self.state)?;
        self.state[i] = Binding::SyncOnly;
        Ok(())
    }

    /// **Take `badge`'s grant back**, asked for by `caller`. The badge becomes
    /// [`Binding::Revoked`], never open. Returns `Some(root)`, the root handle the grant held,
    /// which the server closes along with every handle the badge minted, or `None` for a sync-only
    /// badge, which held no directory.
    pub fn unbind(&mut self, caller: u64, badge: u64) -> Result<Option<u64>, Refusal> {
        if self.binding(caller) != Binding::Unbound {
            return Err(Refusal::Refused);
        }
        let i = match Self::index(badge) {
            Some(i) if i != 0 => i,
            _ => return Err(Refusal::Refused),
        };
        let held = match self.state[i] {
            Binding::Bound { root } => Some(root),
            Binding::SyncOnly => None,
            _ => return Err(Refusal::Refused),
        };
        self.state[i] = Binding::Revoked;
        Ok(held)
    }
}

/// Path length, in bytes, the harnesses prove over.
///
/// Name: ratified 2026-11-20 (UTC).
pub const PROOF_PATH_BYTES: usize = 5;
/// Badges in the binding table the harnesses prove over.
pub const PROOF_BADGES: usize = 3;
/// Operations in the binding sequence the harnesses prove over.
pub const PROOF_OPERATIONS: usize = 4;

#[cfg(kani)]
mod proofs {
    use super::*;

    /// A symbolic path of up to [`PROOF_PATH_BYTES`] bytes over the alphabet that matters: `/`, `.`, a
    /// letter and the zero byte.
    fn any_path(buf: &mut [u8; PROOF_PATH_BYTES]) -> &[u8] {
        let len: usize = kani::any();
        kani::assume(len <= PROOF_PATH_BYTES);
        for b in buf.iter_mut() {
            let c: u8 = kani::any();
            kani::assume(c == b'/' || c == b'.' || c == b'a' || c == 0);
            *b = c;
        }
        &buf[..len]
    }

    /// **Every step a walk takes is one name.** Whatever `lookup` answers, the walk only ever asks
    /// it for a non-empty name that is not `.` or `..` and holds no `/` or zero byte; so no path
    /// goes up, and none names two things at once.
    /// Falsification: replayable `crates/subtree_scope/falsifications/proofs.a_step_is_one_name.patch`
    #[kani::proof]
    #[kani::unwind(7)]
    fn a_step_is_one_name() {
        let mut buf = [0u8; PROOF_PATH_BYTES];
        let path = any_path(&mut buf);
        let rights = Rights::root(kani::any());
        let _ = walk::<u8, Refusal>(0u8, rights, path, kani::any(), |n, step| {
            // Stated here from scratch, not through `is_name`, so a defect there cannot hide.
            assert!(!step.is_empty() && step != b"." && step != b"..");
            assert!(!step.contains(&b'/') && !step.contains(&0));
            Ok((n, NodeKind::Directory))
        });
    }

    /// **A walk never widens, never follows a link and never crosses a mount.** The rights it
    /// returns are within what it started with; and if any step on the way is anything but a
    /// directory, the walk is refused.
    /// Falsification: replayable `crates/subtree_scope/falsifications/proofs.a_walk_never_widens_follows_or_crosses.patch`
    #[kani::proof]
    #[kani::unwind(7)]
    fn a_walk_never_widens_follows_or_crosses() {
        let mut buf = [0u8; PROOF_PATH_BYTES];
        let path = any_path(&mut buf);
        let start = Rights::root(kani::any());
        let requested_rights: u64 = kani::any();
        let mut saw_other = false;
        let result = walk::<u8, Refusal>(0u8, start, path, requested_rights, |n, _| {
            let kind: u8 = kani::any();
            kani::assume(kind < 4);
            let kind = [
                NodeKind::Directory,
                NodeKind::File,
                NodeKind::Symlink,
                NodeKind::MountPoint,
            ][kind as usize];
            if kind != NodeKind::Directory {
                saw_other = true;
            }
            Ok((n, kind))
        });
        // Not vacuous: a walk that took a step and succeeded is reachable.
        kani::cover!(result.is_ok() && path.contains(&b'/'));
        if let Ok((_, rights, last)) = result {
            assert!(
                !saw_other,
                "a walk went through something that is not a directory"
            );
            assert_eq!(rights.bits() & !start.bits(), 0, "a walk widened");
            assert!(is_name(last));
        }
    }

    /// **A walk asks for every component before the last `/`, in order, and for nothing else.**
    /// Each step `lookup` sees begins where the one before it ended, one `/` later, and ends at a
    /// `/`; a walk that succeeds has asked for everything before the last `/`. Since every step is
    /// a name ([`a_step_is_one_name`]), the steps are the components themselves. The rights are the
    /// widest and every node is a directory, so none of the refusals the other walk harness covers
    /// cuts the walk short. The harness keeps one running offset rather than a record of the steps,
    /// which is what keeps it within a prove shard's room.
    /// Falsification: replayable `crates/subtree_scope/falsifications/proofs.a_walk_asks_for_every_component_in_order.patch`
    #[kani::proof]
    #[kani::unwind(7)]
    fn a_walk_asks_for_every_component_in_order() {
        let mut buffer = [0u8; PROOF_PATH_BYTES];
        let path = any_path(&mut buffer);
        let base = path.as_ptr() as usize;
        let mut next = 0usize;
        let widest = Rights::root(directory::rights::ALL);
        let result = walk::<u8, Refusal>(0u8, widest, path, 0, |n, step| {
            let offset = (step.as_ptr() as usize).wrapping_sub(base);
            assert_eq!(offset, next, "a walk skipped or repeated a component");
            assert_eq!(
                path.get(offset + step.len()),
                Some(&b'/'),
                "a step did not end at a slash"
            );
            next = offset + step.len() + 1;
            Ok((n, NodeKind::Directory))
        });
        // Not vacuous: a walk that asked for a component and succeeded is reachable.
        kani::cover!(result.is_ok() && next > 0);
        if result.is_ok() {
            let asked_through = path.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1);
            assert_eq!(
                next, asked_through,
                "a walk that succeeded left a component unasked"
            );
        }
    }

    /// **A bound badge reaches its own root and what it minted, and nothing else.**
    /// Falsification: replayable `crates/subtree_scope/falsifications/proofs.a_bound_badge_reaches_only_its_own.patch`
    #[kani::proof]
    fn a_bound_badge_reaches_only_its_own() {
        let root: u64 = kani::any();
        let badge: u64 = kani::any();
        let requested: u64 = kani::any();
        let owner: Option<u64> = if kani::any() { Some(kani::any()) } else { None };
        if let Ok(h) = admit(Binding::Bound { root }, badge, Handle(requested), owner) {
            assert!(h == root || (h == requested && owner == Some(badge)));
        }
        assert!(admit(Binding::Revoked, badge, Handle(requested), owner).is_err());
        assert!(admit(Binding::SyncOnly, badge, Handle(requested), owner).is_err());
    }

    /// **Once bound, a badge is never open again, and a bound caller changes no binding.** Over any
    /// sequence of [`PROOF_OPERATIONS`] binds and unbinds by any callers.
    /// Falsification: replayable `crates/subtree_scope/falsifications/proofs.a_badge_once_bound_is_never_open_again.patch`
    #[kani::proof]
    #[kani::unwind(5)]
    fn a_badge_once_bound_is_never_open_again() {
        let mut t = Bindings::<PROOF_BADGES>::new();
        let mut ever_bound = [false; PROOF_BADGES];
        for _ in 0..PROOF_OPERATIONS {
            let caller: u64 = kani::any();
            let badge: u64 = kani::any();
            kani::assume(caller < PROOF_BADGES as u64 + 1 && badge < PROOF_BADGES as u64 + 1);
            let before = t;
            let caller_open = t.binding(caller) == Binding::Unbound;
            let which: u8 = kani::any();
            let changed = match which % 3 {
                0 => t.bind(caller, badge, kani::any()).is_ok(),
                1 => t.bind_sync_only(caller, badge).is_ok(),
                _ => t.unbind(caller, badge).is_ok(),
            };
            if changed {
                assert!(caller_open, "a bound or revoked caller changed a binding");
            } else {
                for b in 0..PROOF_BADGES as u64 {
                    assert_eq!(t.binding(b), before.binding(b));
                }
            }
            for (b, ever) in ever_bound.iter_mut().enumerate() {
                if matches!(
                    t.binding(b as u64),
                    Binding::Bound { .. } | Binding::SyncOnly
                ) {
                    *ever = true;
                }
                if *ever {
                    assert!(
                        t.binding(b as u64) != Binding::Unbound,
                        "a bound badge became open"
                    );
                }
            }
        }
        assert_eq!(
            t.binding(0),
            Binding::Unbound,
            "the unbadged value was bound"
        );
    }

    /// **A badge the table has no slot for is never open, whatever the table binds.** Only badge
    /// 0 is the unbadged value; a nonzero badge at or past
    /// `B` reaches nothing, and no binding or unbinding changes that.
    /// Falsification: replayable `crates/subtree_scope/falsifications/proofs.a_badge_with_no_window_is_never_open.patch`
    #[kani::proof]
    fn a_badge_with_no_window_is_never_open() {
        let mut t = Bindings::<PROOF_BADGES>::new();
        let caller: u64 = kani::any();
        let badge: u64 = kani::any();
        let _ = if kani::any() {
            t.bind(caller, badge, kani::any()).is_ok() || t.bind_sync_only(caller, badge).is_ok()
        } else {
            t.unbind(caller, badge).is_ok()
        };
        let past: u64 = kani::any();
        kani::assume(past >= PROOF_BADGES as u64);
        assert!(
            t.binding(past) != Binding::Unbound,
            "a badge past the table was open"
        );
        assert_eq!(t.binding(0), Binding::Unbound, "the unbadged value changed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(n: u8, step: &[u8]) -> Result<(u8, NodeKind), Refusal> {
        match (n, step) {
            (0, b"a") => Ok((1, NodeKind::Directory)),
            (1, b"b") => Ok((2, NodeKind::Directory)),
            (0, b"f") => Ok((3, NodeKind::File)),
            (0, b"l") => Ok((4, NodeKind::Symlink)),
            (0, b"m") => Ok((5, NodeKind::MountPoint)),
            _ => Err(Refusal::NotFound),
        }
    }

    /// A verb that wants a file, pointed at a directory, answers `EISDIR` itself: no server maps
    /// the arm.
    /// A `requested_rights` word with bits outside the rights the contract defines is read as the
    /// rights it has.
    #[test]
    fn undefined_bits_of_requested_rights_change_nothing() {
        let all = Rights::root(directory::rights::ALL);
        let plain = down(0, all, b"a/b/x", directory::rights::READ).unwrap();
        let noisy = down(0, all, b"a/b/x", directory::rights::READ | 1 << 40).unwrap();
        assert_eq!(plain, noisy);
    }

    #[test]
    fn a_file_verb_on_a_directory_is_is_a_directory() {
        assert_eq!(
            check_landing(NodeKind::Directory, false),
            Err(Refusal::IsADirectory)
        );
        assert_eq!(check_landing(NodeKind::Directory, true), Ok(()));
        assert_eq!(check_landing(NodeKind::File, false), Ok(()));
    }

    /// Handle 0 is a handle a binder may bind a badge to, so `unbind` must tell it from a badge
    /// with nothing to close.
    #[test]
    fn unbinding_a_badge_bound_to_handle_zero_is_not_unbinding_a_sync_only_one() {
        let mut t = Bindings::<4>::new();
        t.bind(0, 1, ROOT).unwrap();
        t.bind_sync_only(0, 2).unwrap();
        assert_eq!(t.unbind(0, 1), Ok(Some(ROOT)));
        assert_eq!(t.unbind(0, 2), Ok(None));
        assert_eq!(t.unbind(0, 1), Err(Refusal::Refused), "already revoked");
    }

    /// A badge whose low 32 bits name a slot is not that slot's badge: it must not fold onto one
    /// on a 32-bit target, and on this one it must not either.
    #[test]
    fn a_badge_past_a_machine_word_binds_nothing_and_is_revoked() {
        let mut t = Bindings::<4>::new();
        let far = (1u64 << 32) + 2;
        assert_eq!(t.binding(far), Binding::Revoked);
        assert_eq!(t.bind(0, far, 40), Err(Refusal::Refused));
        assert_eq!(t.bind_sync_only(0, far), Err(Refusal::Refused));
        assert_eq!(t.unbind(0, far), Err(Refusal::Refused));
        assert_eq!(t.binding(2), Binding::Unbound, "slot 2 is untouched");
    }

    #[test]
    fn a_walk_goes_down_by_names_and_stops_before_the_last() {
        let all = Rights::root(directory::rights::ALL);
        let (n, r, last) = down(0, all, b"a/b/x", directory::rights::READ).unwrap();
        assert_eq!((n, last), (2, &b"x"[..]));
        assert_eq!(
            r.bits(),
            directory::rights::DESCEND | directory::rights::READ
        );
        assert_eq!(
            down(0, all, b"x", directory::rights::READ).unwrap(),
            (0, all, &b"x"[..])
        );
    }

    #[test]
    fn a_walk_refuses_everything_that_is_not_a_directory_or_a_name() {
        let all = Rights::root(directory::rights::ALL);
        let err = |p: &[u8]| down(0, all, p, directory::rights::READ).err();
        assert_eq!(err(b"f/x"), Some(Refusal::NotADirectory));
        assert_eq!(err(b"l/x"), Some(Refusal::Symlink));
        assert_eq!(err(b"m/x"), Some(Refusal::MountCrossing));
        assert_eq!(err(b"z/x"), Some(Refusal::NotFound));
        for bad in [&b"a/../x"[..], b"a//x", b"/a", b"a/", b"./a", b""] {
            assert_eq!(err(bad), Some(Refusal::Malformed), "{bad:?}");
        }
        let no_descend = Rights::root(directory::rights::READ);
        assert_eq!(
            down(0, no_descend, b"a/x", directory::rights::READ).err(),
            Some(Refusal::NotFound)
        );
        let read_only = Rights::root(directory::rights::DESCEND | directory::rights::READ);
        assert_eq!(
            down(
                0,
                read_only,
                b"a/x",
                directory::rights::READ | directory::rights::WRITE
            )
            .err(),
            Some(Refusal::Narrowed)
        );
    }

    #[test]
    fn a_bound_badge_is_scoped_and_a_revoked_one_reaches_nothing() {
        let mut t = Bindings::<4>::new();
        assert_eq!(
            admit(t.binding(2), 2, Handle(7), None),
            Ok(7),
            "an open badge passes through"
        );
        t.bind(0, 2, 40).unwrap();
        assert_eq!(admit(t.binding(2), 2, Handle(ROOT), None), Ok(40));
        assert_eq!(admit(t.binding(2), 2, Handle(7), Some(2)), Ok(7));
        assert_eq!(
            admit(t.binding(2), 2, Handle(7), Some(1)),
            Err(Refusal::NotYours)
        );
        assert_eq!(
            t.bind(2, 3, 41),
            Err(Refusal::Refused),
            "a bound caller binds nothing"
        );
        assert_eq!(t.bind(0, 2, 41), Err(Refusal::Refused), "bound twice");
        assert_eq!(
            t.bind(0, 0, 41),
            Err(Refusal::Refused),
            "the unbadged value"
        );
        assert_eq!(t.unbind(0, 2), Ok(Some(40)));
        assert_eq!(t.binding(2), Binding::Revoked);
        assert_eq!(
            admit(t.binding(2), 2, Handle(ROOT), None),
            Err(Refusal::NotYours)
        );
        t.bind(0, 2, 42).unwrap();
        assert_eq!(
            t.binding(2),
            Binding::Bound { root: 42 },
            "a revoked badge may be bound anew"
        );
    }

    #[test]
    fn a_sync_only_badge_reaches_no_handle_and_is_revoked_like_a_grant() {
        let mut t = Bindings::<4>::new();
        t.bind_sync_only(0, 3).unwrap();
        assert_eq!(t.binding(3), Binding::SyncOnly);
        assert_eq!(
            admit(t.binding(3), 3, Handle(ROOT), None),
            Err(Refusal::NotYours)
        );
        assert_eq!(
            admit(t.binding(3), 3, Handle(7), Some(3)),
            Err(Refusal::NotYours)
        );
        assert_eq!(
            t.bind_sync_only(3, 2),
            Err(Refusal::Refused),
            "a sync-only caller binds"
        );
        assert_eq!(t.bind(3, 2, 40), Err(Refusal::Refused));
        assert_eq!(t.bind(0, 3, 40), Err(Refusal::Refused), "bound twice");
        assert_eq!(t.bind_sync_only(0, 3), Err(Refusal::Refused), "bound twice");
        assert_eq!(
            t.bind_sync_only(0, 0),
            Err(Refusal::Refused),
            "the unbadged value"
        );
        assert_eq!(t.unbind(0, 3), Ok(None), "no directory to close");
        assert_eq!(t.binding(3), Binding::Revoked);
        t.bind_sync_only(0, 3).unwrap();
    }

    #[test]
    fn a_nonzero_badge_past_the_table_reaches_nothing() {
        let mut t = Bindings::<4>::new();
        for badge in [4u64, 5, 1 << 40, u64::MAX] {
            assert_eq!(t.binding(badge), Binding::Revoked, "{badge}");
            assert_eq!(
                admit(t.binding(badge), badge, Handle(7), None),
                Err(Refusal::NotYours)
            );
            assert_eq!(Refusal::NotYours.errno(), 9, "EBADF");
            assert_eq!(t.bind(badge, 1, 40), Err(Refusal::Refused), "as a caller");
            assert_eq!(t.bind(0, badge, 40), Err(Refusal::Refused), "as a target");
            assert_eq!(t.unbind(0, badge), Err(Refusal::Refused));
        }
        assert_eq!(
            t.binding(0),
            Binding::Unbound,
            "badge 0 stays open"
        );
        assert_eq!(admit(t.binding(0), 0, Handle(7), None), Ok(7));
        t.bind(0, 3, 40).unwrap();
        assert_eq!(
            t.binding(3),
            Binding::Bound { root: 40 },
            "the last in-table badge"
        );
    }

    fn down(
        start: u8,
        rights: Rights,
        path: &[u8],
        requested_rights: u64,
    ) -> Result<(u8, Rights, &[u8]), Refusal> {
        walk(start, rights, path, requested_rights, tree)
    }

    /// `requested_rights` that already name `DESCEND` still carry it: the walk adds `DESCEND`
    /// to what it asks for and does not toggle it, so the next step can descend again.
    #[test]
    fn requested_rights_that_name_descend_itself_still_carry_it() {
        let all = Rights::root(directory::rights::ALL);
        let (n, r, last) = down(
            0,
            all,
            b"a/b/x",
            directory::rights::DESCEND | directory::rights::READ,
        )
        .unwrap();
        assert_eq!((n, last), (2, &b"x"[..]));
        assert_eq!(
            r.bits(),
            directory::rights::DESCEND | directory::rights::READ
        );
        let (n, r, _) = down(0, all, b"a/b/x", directory::rights::DESCEND).unwrap();
        assert_eq!(n, 2);
        assert!(r.allows(directory::rights::DESCEND));
    }

    /// The numbers are the file-service contract's (POSIX errno), spelled once per refusal; a
    /// server answers a client with them and a client matches on them.
    #[test]
    fn each_refusal_answers_with_its_posix_errno() {
        for (refusal, errno) in [
            (Refusal::Malformed, 22),
            (Refusal::NotFound, 2),
            (Refusal::NotADirectory, 20),
            (Refusal::IsADirectory, 21),
            (Refusal::Narrowed, 1),
            (Refusal::Refused, 1),
            (Refusal::Symlink, 40),
            (Refusal::MountCrossing, 18),
            (Refusal::NotYours, 9),
        ] {
            assert_eq!(refusal.errno(), errno, "{refusal:?}");
        }
    }

    /// A badge exactly at the table's size is the first one it has no window for. It folds to the
    /// unbadged slot, which neither a bind nor an unbind may touch, and it must not index past the
    /// array on the way.
    #[test]
    fn the_first_badge_past_the_table_is_refused_not_indexed() {
        let mut t = Bindings::<4>::new();
        assert_eq!(t.bind(0, 4, 40), Err(Refusal::Refused));
        assert_eq!(t.unbind(0, 4), Err(Refusal::Refused));
        assert_eq!(t.binding(4), Binding::Revoked);
        t.bind(0, 3, 40).unwrap();
        assert_eq!(
            t.unbind(0, 3),
            Ok(Some(40)),
            "the last badge in the table is bindable"
        );
    }
}
