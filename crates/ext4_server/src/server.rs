//! **One file-service request, decoded and answered** over a [`Volume`].
//!
//! Over a read-only volume, a verb the contract marks as mutating answers `EROFS` before its
//! handle or rights are read, so a mutating verb added to the contract is refused from the day
//! its row exists, and the root carries list, read and descend only. Over a writable one the root
//! carries every right, and each mutating verb checks its handle's rights, then its names, kinds
//! and whether the name exists, and only then asks the volume. A file whose last name goes while
//! a handle holds it is released when that handle closes; a handle onto a removed directory
//! answers `ENOENT`. A directory moved between directories answers `EINVAL`, as the contract's
//! `RENAME` asks, though ext4 allows it.
//!
//! Each request arrives under the badge of the client window it came through. An unbound badge
//! carries the whole endpoint's authority. `BIND`, `UNBIND` and `BIND_SYNC` scope a badge as
//! `subtree_scope::Bindings` rules: a bound badge's `ROOT` is its grant's directory and it reaches
//! only the handles it minted, a sync-only badge may `SYNC` and nothing else, and a revoked badge
//! reaches nothing.
//!
//! A change is applied before its reply and committed later: by `SYNC` at once, by the volume on
//! unmount or when its journal fills, and otherwise [`COMMIT_INTERVAL_NANOSECONDS`] after the
//! first change since the last commit ([`Server::commit_deadline`]). While nothing is
//! uncommitted there is no deadline, so an idle server wakes for nothing.
//! [`Server::handle_and_commit`] instead commits every change before its reply.
//!
//! Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use moho_abi::file_system::directory::{Rights, rights};
use moho_abi::file_system::{directory_entry, extended_attribute, verb, volume_statistics};
use moho_abi::service_error::Code;
use moho_abi::{block, file_system};
use subtree_scope::{Binding, Bindings, Handle, Refusal};

use crate::{
    ALREADY_EXISTS, BAD_HANDLE, ErrorNumber, FILE_TOO_LARGE, INPUT_OUTPUT_ERROR, NO_SUCH_DEVICE,
    NO_SUCH_ENTRY, NodeId, NodeKind, Removed, TOO_MANY_OPEN_HANDLES, VALUE_TOO_LARGE, Volume,
};

/// One page, the most a reply whose length the server chooses may fill.
const PAGE: usize = block::BLOCK_BYTES;

/// The rights the endpoint's bound directory carries over a read-only volume: list, read and
/// descend, and nothing that writes, so no handle this server mints carries a write right either.
/// A writable volume's root carries [`rights::ALL`].
const READ_ONLY_ROOT_RIGHTS: u64 = rights::ENUMERATE | rights::READ | rights::DESCEND;

/// The most handles open at once, [`file_system::ROOT`] included. Provisional, restrictive first.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub const MAXIMUM_OPEN_HANDLES: usize = 256;

/// **The low bits of a handle that pick its slot**: 8, one slot per handle [`MAXIMUM_OPEN_HANDLES`]
/// allows. The 24 bits above carry the slot's generation, which moves on each time a handle in the
/// slot closes, so a closed handle sent again names nothing rather than whatever file the slot
/// holds now. Slot 0 is [`file_system::ROOT`]'s alone.
const SLOT_BITS: u32 = 8;
const _: () = assert!(MAXIMUM_OPEN_HANDLES == 1 << SLOT_BITS);

/// The generations a slot runs through before it repeats one: 2^24, the 32-bit handle field less
/// the slot bits.
const GENERATIONS: u32 = 1 << (32 - SLOT_BITS);

/// **The most handles one bound badge may hold open at once**: an equal share of
/// [`MAXIMUM_OPEN_HANDLES`] for every client window, 32. Without it one bound client could open
/// every handle and leave every other client `EMFILE`. The unbound caller holds the endpoint's
/// whole authority and is not limited past [`MAXIMUM_OPEN_HANDLES`]. Provisional, restrictive
/// first.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/ext4-handle-quota-per-badge.
pub const MAXIMUM_OPEN_HANDLES_PER_BOUND_BADGE: usize =
    MAXIMUM_OPEN_HANDLES / file_system::CLIENT_WINDOWS;

/// **The most bytes the cached `READDIR` listings may hold together**, across every handle: 1 MiB,
/// an eighth of the server program's heap. Each directory handle caches its own listing, so
/// without a bound a client that opens every handle on one large directory and reads each would
/// hold [`MAXIMUM_OPEN_HANDLES`] copies of it and exhaust the heap, ending the server for every
/// client. A listing that would pass the bound drops every other one first: a listing is rebuilt
/// the same from the volume while no name changes, so a dropped one costs a re-read and nothing
/// else. Provisional, restrictive first.
///
/// # BUGS
///
/// - One directory whose listing alone passes the bound is still cached whole and can exhaust the
///   heap. Bounding it means `READDIR` reads a window of the directory per reply.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/ext4-listing-cache-budget.
pub const MAXIMUM_LISTING_CACHE_BYTES: usize = 1024 * 1024;

/// **How old uncommitted work may grow before the server commits it**: 5 seconds, Linux ext4's
/// `commit=` default, counted from the first change after a commit. A power cut loses at most
/// this much acknowledged work. A named constant rather than a mount option until a caller needs
/// another value. See [`Server::commit_deadline`].
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/190-ext4-timed-commit.
pub const COMMIT_INTERVAL_NANOSECONDS: u64 = 5_000_000_000;

/// What a handle names.
enum Open {
    /// A directory, its rights, and its listing once `READDIR` has read it. Every change to a
    /// name drops every listing, so none goes stale.
    Directory {
        node: NodeId,
        rights: Rights,
        listing: Option<Vec<(Vec<u8>, directory_entry::Kind)>>,
    },
    /// A regular file and the rights it was opened with.
    File { node: NodeId, rights: Rights },
    /// A directory handle whose directory was removed: every verb on it but `CLOSE` answers
    /// `ENOENT`, as `file_system::Operation::RMDIR` asks, and it names no node, so a node the volume later
    /// gives the same number is not reached through it.
    Removed,
}

/// A walk's failure: an errno, or a `subtree_scope` refusal turned into one.
struct Failure(ErrorNumber);

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        Failure(refusal.code())
    }
}

/// **The server**: a volume and the handles open on it.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub struct Server<V> {
    volume: V,
    handles: BTreeMap<u64, Open>,
    /// Files whose last name is gone while a handle still holds them. Each is released when its
    /// last handle closes.
    orphans: BTreeSet<NodeId>,
    /// When the uncommitted work must be committed: `None` while nothing is uncommitted.
    commit_deadline: Option<u64>,
    /// Whether the request being answered has asked the volume to change.
    changed: bool,
    /// What each client window's badge may reach.
    bindings: Bindings<{ file_system::CLIENT_WINDOWS }>,
    /// The bound badge that minted each handle. A handle an unbound badge minted has no entry.
    owners: BTreeMap<u64, u64>,
    /// Each slot's generation: the next handle minted in the slot carries it. See [`SLOT_BITS`].
    generations: [u32; MAXIMUM_OPEN_HANDLES],
}

impl<V: Volume> Server<V> {
    /// Serve `volume`, with [`file_system::ROOT`] bound to its root directory: with every right
    /// when the volume is writable, and with list, read and descend when it is not.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn new(volume: V) -> Self {
        let granted = if volume.is_writable() {
            rights::ALL
        } else {
            READ_ONLY_ROOT_RIGHTS
        };
        let root = Open::Directory {
            node: volume.root(),
            rights: Rights::root(granted),
            listing: None,
        };
        let mut handles = BTreeMap::new();
        handles.insert(file_system::ROOT, root);
        Server {
            volume,
            handles,
            orphans: BTreeSet::new(),
            commit_deadline: None,
            changed: false,
            bindings: Bindings::new(),
            owners: BTreeMap::new(),
            generations: [0; MAXIMUM_OPEN_HANDLES],
        }
    }

    /// **When the server must next commit**, in the monotonic nanoseconds [`Server::handle`] is
    /// given: [`COMMIT_INTERVAL_NANOSECONDS`] after the first change since the last commit, or
    /// `None` while nothing is uncommitted. A later change keeps the first one's deadline, so
    /// the bound is on the age of the oldest uncommitted change.
    ///
    /// The serving loop holds one kernel timer to this answer after every request: arms it when
    /// the answer moves to `Some`, cancels it when it moves to `None` (a `SYNC` committed), and
    /// calls [`Server::commit_if_due`] when it fires. An idle server answers `None`, so no timer
    /// runs. See `system_log`'s flush timer for the same loop around one wait point.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/190-ext4-timed-commit.
    pub fn commit_deadline(&self) -> Option<u64> {
        self.commit_deadline
    }

    /// **Commit the uncommitted work once its deadline has passed**, as the timer the loop armed
    /// from [`Server::commit_deadline`] fires. `Ok(true)` when it committed, `Ok(false)` when
    /// there was nothing to commit or the deadline is still ahead of `now_nanoseconds`.
    ///
    /// The commit is [`Volume::sync`], `SYNC`'s own call, since an ext4 journal commit is a
    /// flush. When the volume refuses it, the work stays uncommitted, the deadline moves
    /// [`COMMIT_INTERVAL_NANOSECONDS`] past `now_nanoseconds` so the next attempt waits a whole
    /// interval, and the volume's error is returned.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/190-ext4-timed-commit.
    pub fn commit_if_due(&mut self, now_nanoseconds: u64) -> Result<bool, ErrorNumber> {
        match self.commit_deadline {
            Some(deadline) if deadline <= now_nanoseconds => match self.volume.sync() {
                Ok(_) => {
                    self.commit_deadline = None;
                    Ok(true)
                }
                Err(e) => {
                    self.commit_deadline =
                        Some(now_nanoseconds.saturating_add(COMMIT_INTERVAL_NANOSECONDS));
                    Err(e)
                }
            },
            _ => Ok(false),
        }
    }

    /// The volume, for a call that may change it: marks the request as a change, so the commit
    /// clock starts if it is not running. A call the volume refuses is marked too, since a
    /// refusal part of the way through may leave a change behind in the running transaction.
    fn changing(&mut self) -> &mut V {
        self.changed = true;
        &mut self.volume
    }

    /// The volume, given back once the server is done, so its owner can unmount it.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    pub fn into_volume(self) -> V {
        self.volume
    }

    /// Bind the root with `granted` in place of the read-only set, for a test that needs a handle
    /// the read-only root never mints.
    #[cfg(test)]
    pub(crate) fn rebind_root(&mut self, granted: u64) {
        if let Some(Open::Directory { rights, .. }) = self.handles.get_mut(&file_system::ROOT) {
            *rights = Rights::root(granted);
        }
    }

    /// The volume, for a test that counts what was asked of it.
    #[cfg(test)]
    pub(crate) fn volume(&self) -> &V {
        &self.volume
    }

    /// The volume, for a test that changes how it answers.
    #[cfg(test)]
    pub(crate) fn volume_mut(&mut self) -> &mut V {
        &mut self.volume
    }

    /// **Answer one request**: `w0` and `w1` as the client sent them, `badge` as the kernel
    /// delivered it, `window` the client's channel, which names and bytes are read from and
    /// replies written into, and `now_nanoseconds` the monotonic clock as the request is served.
    /// Returns the two reply words.
    ///
    /// A request that changes the volume and finds nothing uncommitted starts the commit clock
    /// at `now_nanoseconds` ([`Server::commit_deadline`]). Each write is applied before its reply
    /// and committed by `SYNC`, by the deadline, or by the volume itself (on unmount, or when its
    /// journal fills).
    ///
    /// Over a read-only volume, a verb the contract marks as mutating answers `EROFS` before
    /// anything else is read. Over a writable one, each mutating verb checks the rights its
    /// handle carries first, as the read verbs do, and answers `EROFS` for a mutating right the
    /// handle lacks. An unknown code answers `EINVAL`. A sync-only badge's `SYNC` commits
    /// everything, and its every other verb answers `EPERM`; a handle a bound badge did not mint,
    /// or any handle under a revoked badge, answers `EBADF`. This is the one place an
    /// [`ErrorNumber`](crate::ErrorNumber) becomes a reply word.
    ///
    /// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
    pub fn handle(
        &mut self,
        now_nanoseconds: u64,
        badge: u64,
        w0: u64,
        w1: u64,
        window: &mut [u8],
    ) -> (i64, u64) {
        self.changed = false;
        let reply = match self.answer(badge, w0, w1, window) {
            Ok(reply) => reply,
            Err(e) => (e.word(), 0),
        };
        if self.changed && self.commit_deadline.is_none() {
            self.commit_deadline =
                Some(now_nanoseconds.saturating_add(COMMIT_INTERVAL_NANOSECONDS));
        }
        reply
    }

    /// **Answer one request, and commit before the reply anything it changed**: [`Server::handle`],
    /// then [`Volume::sync`] when the request left work uncommitted. A reply never acknowledges a
    /// change the journal does not hold, so a server that dies, or a machine that loses power,
    /// after a reply loses nothing that reply acknowledged. That is more than the file-system
    /// contract promises, which is durability at `SYNC` alone. RedoxFS also commits each
    /// transaction, but its commit issues no flush, so its reply survives a server death and not a
    /// power cut.
    ///
    /// When the commit is refused, the reply is the volume's error in place of the verb's answer,
    /// since the change may not survive, and the work stays uncommitted under its deadline, as
    /// [`Server::commit_if_due`] leaves it. A request that changed nothing commits nothing.
    ///
    /// # BUGS
    ///
    /// - A refused commit answers the request with an error, yet its change stays in the running
    ///   transaction, and a later commit (on the deadline, or with the next change) may still make
    ///   it durable: a client told that a request failed can find it applied. The contract leaves
    ///   this open; §331 (when the ext4
    ///   server commits its journal) says what a reply promises once commits are delayed.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
    pub fn handle_and_commit(
        &mut self,
        now_nanoseconds: u64,
        badge: u64,
        w0: u64,
        w1: u64,
        window: &mut [u8],
    ) -> (i64, u64) {
        let reply = self.handle(now_nanoseconds, badge, w0, w1, window);
        // Work a refused commit left behind is retried on its deadline by
        // `Server::commit_if_due` and by the next request that changes something, never by one
        // that changed nothing, whose own answer is true.
        if !self.changed {
            return reply;
        }
        match self.volume.sync() {
            Ok(_) => {
                self.commit_deadline = None;
                reply
            }
            Err(e) => (e.word(), 0),
        }
    }

    /// [`Server::handle`]'s decoding, admission and dispatch, without the commit clock.
    fn answer(
        &mut self,
        badge: u64,
        w0: u64,
        w1: u64,
        window: &mut [u8],
    ) -> Result<(i64, u64), ErrorNumber> {
        let code = file_system::operation(w0);
        // A sync-only badge names no directory, so it is judged before a handle is read.
        if self.bindings.binding(badge) == Binding::SyncOnly {
            return if code != file_system::Operation::SYNC {
                Err(Code::PermissionDenied)
            } else if !self.volume.is_writable() {
                Err(Code::ReadOnlyFilesystem)
            } else {
                self.sync_everything().map(with_zero)
            };
        }
        if verb::of(code).is_some_and(|v| v.mutates()) && !self.volume.is_writable() {
            return Err(Code::ReadOnlyFilesystem);
        }
        let handle = self.request_handle(badge, code, file_system::request_handle(w0))?;
        // Asked before the verb runs, as `room` is, so a create never succeeds on the volume and
        // fails on the wire.
        if mints(code)
            && let Binding::Bound { .. } = self.bindings.binding(badge)
            && self
                .owners
                .values()
                .filter(|&&owner| owner == badge)
                .count()
                >= MAXIMUM_OPEN_HANDLES_PER_BOUND_BADGE
        {
            return Err(TOO_MANY_OPEN_HANDLES);
        }
        let requested = file_system::request_length_bytes(w0);
        let len = requested.min(PAGE).min(window.len());
        let bulk = requested
            .min(file_system::MAXIMUM_TRANSFER_BYTES)
            .min(window.len());
        let page = PAGE.min(window.len());
        // Every name is copied out of the window before it is judged: a client's second thread
        // can rewrite the window while the request is served.
        let name = window[..len].to_vec();
        let result = match code {
            file_system::Operation::OPEN => self.open(handle, &name, w1),
            file_system::Operation::READ => {
                self.read(handle, w1, &mut window[..bulk]).map(with_zero)
            }
            file_system::Operation::CLOSE => self.close(handle).map(with_zero),
            file_system::Operation::FSTAT => self.size(handle).map(with_zero),
            file_system::Operation::OPENDIR => {
                self.open_directory(handle, &name, w1).map(with_zero)
            }
            file_system::Operation::READDIR => self
                .read_directory(handle, w1, &mut window[..page])
                .map(with_zero),
            file_system::Operation::GETXATTR => self
                .extended_attribute(handle, &name, &mut window[..page])
                .map(with_zero),
            file_system::Operation::LISTXATTR => self
                .extended_attribute_names(handle, &mut window[..page])
                .map(with_zero),
            file_system::Operation::GET_VOLUME_STATISTICS => {
                self.statistics(handle, &mut window[..page]).map(with_zero)
            }
            file_system::Operation::GET_MODIFICATION_TIME_UNIX_SECONDS => {
                self.modification_time(handle, &name).map(with_zero)
            }
            file_system::Operation::NARROW => self.narrow(handle, w1).map(with_zero),
            file_system::Operation::WRITE => {
                // Copied off the window first, for the names' reason.
                let data = window[..bulk].to_vec();
                self.write(handle, w1, &data).map(with_zero)
            }
            file_system::Operation::CREATE => self.create(handle, &name).map(with_zero),
            file_system::Operation::TRUNCATE => self.set_len(handle, w1).map(with_zero),
            file_system::Operation::MKDIR => self.make_directory(handle, &name, w1).map(with_zero),
            file_system::Operation::RENAME => {
                let to = self.admit(badge, file_system::destination_handle(w1))?;
                self.rename(handle, requested, to, w1, window)
                    .map(with_zero)
            }
            file_system::Operation::UNLINK => self.remove(handle, &name, false).map(with_zero),
            file_system::Operation::RMDIR => self.remove(handle, &name, true).map(with_zero),
            file_system::Operation::SETXATTR => self
                .set_extended_attribute(handle, requested, w1, window)
                .map(with_zero),
            file_system::Operation::REMOVEXATTR => {
                self.remove_extended_attribute(handle, &name).map(with_zero)
            }
            file_system::Operation::SYNC => self.sync(handle).map(with_zero),
            file_system::Operation::SET_MODIFICATION_TIME => self
                .set_modification_time(handle, &name, None)
                .map(with_zero),
            file_system::Operation::SET_MODIFICATION_TIME_AT_UNIX_SECONDS => self
                .set_modification_time(handle, &name, Some(w1))
                .map(with_zero),
            file_system::Operation::BIND => self.bind(badge, handle, w1).map(with_zero),
            file_system::Operation::UNBIND => self.unbind(badge, w1).map(with_zero),
            file_system::Operation::BIND_SYNC => self
                .bindings
                .bind_sync_only(badge, w1)
                .map(|()| (0, 0))
                .map_err(Refusal::code),
            _ => Err(Code::InvalidInput),
        };
        if let Ok((minted, _)) = result {
            self.claim(badge, code, minted);
        }
        result
    }

    /// The handle a request names, as its badge may use it. The binding verbs name a handle of
    /// the binder's own, and `subtree_scope` refuses a binder that is not unbound. A bound
    /// badge's `ROOT` admits as its grant's root, which [`Server::close`] refuses.
    fn request_handle(
        &self,
        badge: u64,
        code: file_system::Operation,
        raw: u64,
    ) -> Result<u64, ErrorNumber> {
        match code {
            file_system::Operation::BIND
            | file_system::Operation::UNBIND
            | file_system::Operation::BIND_SYNC => Ok(raw),
            _ => self.admit(badge, raw),
        }
    }

    /// Record that a bound badge minted the handle `code` answered with, so that no other badge
    /// can name it.
    fn claim(&mut self, badge: u64, code: file_system::Operation, minted: i64) {
        if mints(code)
            && let Binding::Bound { .. } = self.bindings.binding(badge)
            && let Ok(minted) = u64::try_from(minted)
        {
            self.owners.insert(minted, badge);
        }
    }

    /// **The handle a request under `badge` may use**, as `subtree_scope::admit` decides: an
    /// unbound badge's handle passes through, a bound badge's `ROOT` is its grant's directory and
    /// any other handle must be one it minted, and a revoked badge reaches nothing (`EBADF`).
    fn admit(&self, badge: u64, requested: u64) -> Result<u64, ErrorNumber> {
        let owner = self
            .handles
            .contains_key(&requested)
            .then(|| self.owners.get(&requested).copied().unwrap_or(0));
        subtree_scope::admit(
            self.bindings.binding(badge),
            badge,
            Handle(requested),
            owner,
        )
        .map_err(Refusal::code)
    }

    /// Whether some badge's grant is rooted at `handle`, which [`Server::close`] refuses.
    fn is_grant_root(&self, handle: u64) -> bool {
        (1..file_system::CLIENT_WINDOWS as u64)
            .any(|b| self.bindings.binding(b) == Binding::Bound { root: handle })
    }

    /// `BIND`: scope `badge` to the directory `handle` names, asked for by `caller`. The rules are
    /// `subtree_scope::Bindings::bind`'s, and the grant carries the rights the directory handle
    /// was opened with.
    fn bind(&mut self, caller: u64, handle: u64, badge: u64) -> Result<i64, ErrorNumber> {
        self.directory(handle)?;
        self.bindings
            .bind(caller, badge, handle)
            .map(|()| 0)
            .map_err(Refusal::code)
    }

    /// `UNBIND`: take `badge`'s grant back, asked for by `caller`. Closes every handle the badge
    /// minted and the grant's root, and leaves the badge revoked, so it reaches nothing after.
    ///
    /// # BUGS
    ///
    /// - A handle the badge minted that another badge is now bound to stays open, since `CLOSE`
    ///   refuses a grant's root. It counts against [`MAXIMUM_OPEN_HANDLES`] until the other badge
    ///   is unbound too.
    fn unbind(&mut self, caller: u64, badge: u64) -> Result<i64, ErrorNumber> {
        let held = self.bindings.unbind(caller, badge).map_err(Refusal::code)?;
        let minted: Vec<u64> = self
            .owners
            .iter()
            .filter(|&(_, &owner)| owner == badge)
            .map(|(&h, _)| h)
            .collect();
        for h in minted {
            let _ = self.close(h);
        }
        // The endpoint's own `ROOT` is never closed, even when a badge was bound to it.
        if let Some(root) = held.filter(|&r| r != file_system::ROOT) {
            let _ = self.close(root);
        }
        Ok(0)
    }

    /// The directory a handle names, with its rights: `EBADF` for no such handle, `ENOTDIR`
    /// for a file, `ENOENT` for a removed directory.
    fn directory(&self, handle: u64) -> Result<(NodeId, Rights), ErrorNumber> {
        match self.handles.get(&handle) {
            Some(Open::Directory { node, rights, .. }) => Ok((*node, *rights)),
            Some(Open::File { .. }) => Err(Code::NotADirectory),
            Some(Open::Removed) => Err(NO_SUCH_ENTRY),
            None => Err(BAD_HANDLE),
        }
    }

    /// The file a handle names, once its rights carry `needed`; `refusal` when they do not.
    /// The refusal differs by direction: a read through a handle without `READ` is `EBADF`, a
    /// fact about the handle, and a write without `WRITE` is `EROFS`, a fact about the
    /// capability. `EISDIR` for a directory, `ENOENT` for a removed one.
    fn file(&self, handle: u64, needed: u64, refusal: ErrorNumber) -> Result<NodeId, ErrorNumber> {
        match self.handles.get(&handle) {
            Some(Open::File { node, rights }) if rights.allows(needed) => Ok(*node),
            Some(Open::File { .. }) => Err(refusal),
            Some(Open::Directory { .. }) => Err(Code::IsADirectory),
            Some(Open::Removed) => Err(NO_SUCH_ENTRY),
            None => Err(BAD_HANDLE),
        }
    }

    /// The node a handle names, file or directory alike, once its rights carry `needed`;
    /// `refusal` when they do not, for [`Server::file`]'s reason.
    fn node(&self, handle: u64, needed: u64, refusal: ErrorNumber) -> Result<NodeId, ErrorNumber> {
        let (node, rights) = match self.handles.get(&handle) {
            Some(Open::File { node, rights } | Open::Directory { node, rights, .. }) => {
                (*node, *rights)
            }
            Some(Open::Removed) => return Err(NO_SUCH_ENTRY),
            None => return Err(BAD_HANDLE),
        };
        if rights.allows(needed) {
            Ok(node)
        } else {
            Err(refusal)
        }
    }

    /// `EMFILE` when no handle is free, asked before a verb creates what it would hand back, so a
    /// create never succeeds on the volume and fails on the wire.
    fn room(&self) -> Result<(), ErrorNumber> {
        if self.handles.len() >= MAXIMUM_OPEN_HANDLES {
            Err(TOO_MANY_OPEN_HANDLES)
        } else {
            Ok(())
        }
    }

    /// The handle the slot's current generation names.
    fn slot_handle(&self, slot: usize) -> u64 {
        u64::from(self.generations[slot]) << SLOT_BITS | slot as u64
    }

    /// Install `open` in the lowest free slot, under a handle that carries the slot's generation.
    fn mint(&mut self, open: Open) -> Result<u64, ErrorNumber> {
        if self.handles.len() >= MAXIMUM_OPEN_HANDLES {
            return Err(TOO_MANY_OPEN_HANDLES);
        }
        let free = (1..MAXIMUM_OPEN_HANDLES)
            .map(|slot| self.slot_handle(slot))
            .find(|h| !self.handles.contains_key(h))
            .ok_or(TOO_MANY_OPEN_HANDLES)?;
        self.handles.insert(free, open);
        Ok(free)
    }

    /// Move the slot of `handle`, just closed, to its next generation, so the handle names nothing
    /// from now on. The generation wraps after 2^24 closes of one slot, and skips the one that would
    /// make [`file_system::NEVER_MINTED_HANDLE`].
    fn retire(&mut self, handle: u64) {
        let slot = (handle & (MAXIMUM_OPEN_HANDLES as u64 - 1)) as usize;
        let mut next = (self.generations[slot] + 1) % GENERATIONS;
        if u64::from(next) << SLOT_BITS | slot as u64 == file_system::NEVER_MINTED_HANDLE {
            next = 0;
        }
        self.generations[slot] = next;
    }

    /// Walk every component of `path` but the last from `start`, as `subtree_scope::walk` does,
    /// refusing the attribute store's reserved name anywhere in it.
    fn walk<'p>(
        &mut self,
        start: NodeId,
        rights: Rights,
        path: &'p [u8],
        requested: u64,
    ) -> Result<(NodeId, Rights, &'p [u8]), ErrorNumber> {
        if path
            .split(|&b| b == b'/')
            .any(|c| c == extended_attribute::STORE_DIRECTORY.as_bytes())
        {
            return Err(Code::InvalidInput);
        }
        let volume = &mut self.volume;
        subtree_scope::walk(start, rights, path, requested, |node, step| {
            match volume.lookup(node, step).map_err(Failure)? {
                Some((child, kind)) => Ok((child, scope_kind(kind))),
                None => Err(Failure(NO_SUCH_ENTRY)),
            }
        })
        .map_err(|Failure(e)| e)
    }

    /// `OPEN`: a regular file under a directory handle, by a relative path. Replies with the
    /// handle and the file's size.
    fn open(
        &mut self,
        parent: u64,
        path: &[u8],
        step_rights: u64,
    ) -> Result<(i64, u64), ErrorNumber> {
        let (start, rights) = self.directory(parent)?;
        let (directory_node, rights, last) = self.walk(start, rights, path, step_rights)?;
        if rights.denies_all(rights::READ | rights::WRITE) {
            return Err(NO_SUCH_ENTRY);
        }
        let (node, kind) = self
            .volume
            .lookup(directory_node, last)?
            .ok_or(NO_SUCH_ENTRY)?;
        if kind == NodeKind::Special {
            return Err(NO_SUCH_DEVICE);
        }
        subtree_scope::check_landing(scope_kind(kind), false).map_err(Refusal::code)?;
        let size = self.volume.status(node)?.size_bytes;
        let rights = rights.attenuate(rights::READ | rights::WRITE);
        let handle = self.mint(Open::File { node, rights })?;
        Ok((handle as i64, size))
    }

    /// `OPENDIR`: a directory under a directory handle, by a relative path, carrying the
    /// parent's rights narrowed to `requested`.
    fn open_directory(
        &mut self,
        parent: u64,
        path: &[u8],
        requested: u64,
    ) -> Result<i64, ErrorNumber> {
        let (start, rights) = self.directory(parent)?;
        let requested = rights.substitute_parent_rights(requested);
        let (directory_node, rights, last) = self.walk(start, rights, path, requested)?;
        if !rights.allows(rights::DESCEND) {
            return Err(NO_SUCH_ENTRY);
        }
        let (node, kind) = self
            .volume
            .lookup(directory_node, last)?
            .ok_or(NO_SUCH_ENTRY)?;
        subtree_scope::check_landing(scope_kind(kind), true).map_err(Refusal::code)?;
        let child = rights.attenuate(requested);
        if child != Rights::root(requested) {
            return Err(Code::PermissionDenied);
        }
        self.mint(Open::Directory {
            node,
            rights: child,
            listing: None,
        })
        .map(|h| h as i64)
    }

    /// `NARROW`: a second handle on a directory already held, with fewer rights.
    fn narrow(&mut self, handle: u64, requested: u64) -> Result<i64, ErrorNumber> {
        let (node, rights) = self.directory(handle)?;
        let requested = rights.substitute_parent_rights(requested);
        let child = rights.attenuate(requested);
        if child != Rights::root(requested) {
            return Err(Code::PermissionDenied);
        }
        self.mint(Open::Directory {
            node,
            rights: child,
            listing: None,
        })
        .map(|h| h as i64)
    }

    /// `READ`: bytes of a file at `offset`.
    fn read(&mut self, handle: u64, offset: u64, out: &mut [u8]) -> Result<i64, ErrorNumber> {
        let node = self.file(handle, rights::READ, BAD_HANDLE)?;
        self.volume.read(node, offset, out).map(|n| n as i64)
    }

    /// `CLOSE`: any handle but [`file_system::ROOT`], which stays bound while the server runs.
    /// Closing the last handle on a file whose last name is gone releases the file.
    fn close(&mut self, handle: u64) -> Result<i64, ErrorNumber> {
        if handle == file_system::ROOT || self.is_grant_root(handle) {
            return Err(Code::InvalidInput);
        }
        let open = self.handles.remove(&handle).ok_or(BAD_HANDLE)?;
        self.owners.remove(&handle);
        self.retire(handle);
        match open {
            Open::File { node, .. } if self.orphans.contains(&node) && !self.held(node) => {
                self.orphans.remove(&node);
                self.changing().release(node).map(|()| 0)
            }
            _ => Ok(0),
        }
    }

    /// Whether any handle holds the file `node`.
    fn held(&self, node: NodeId) -> bool {
        self.handles
            .values()
            .any(|open| matches!(open, Open::File { node: held, .. } if *held == node))
    }

    /// `FSTAT`: the size in bytes of what the handle names.
    fn size(&mut self, handle: u64) -> Result<i64, ErrorNumber> {
        let node = self.node(handle, 0, BAD_HANDLE)?;
        let size = self.volume.status(node)?.size_bytes;
        i64::try_from(size).map_err(|_| VALUE_TOO_LARGE)
    }

    /// `READDIR`: `directory_entry` records from entry `cursor` on, sorted by name, without
    /// `.`, `..` or the attribute store's reserved name.
    fn read_directory(
        &mut self,
        handle: u64,
        cursor: u64,
        out: &mut [u8],
    ) -> Result<i64, ErrorNumber> {
        let (node, rights) = self.directory(handle)?;
        if !rights.allows(rights::ENUMERATE) {
            return Err(Code::PermissionDenied);
        }
        let listing = match self.handles.get(&handle) {
            Some(Open::Directory {
                listing: Some(listing),
                ..
            }) => listing,
            _ => {
                let fresh = listing_of(self.volume.list(node)?);
                if self.cached_listing_size_bytes() + listing_size_bytes(&fresh)
                    > MAXIMUM_LISTING_CACHE_BYTES
                {
                    self.forget_listings();
                }
                if let Some(Open::Directory { listing, .. }) = self.handles.get_mut(&handle) {
                    *listing = Some(fresh);
                }
                match self.handles.get(&handle) {
                    Some(Open::Directory {
                        listing: Some(listing),
                        ..
                    }) => listing,
                    _ => return Err(INPUT_OUTPUT_ERROR),
                }
            }
        };
        let first = usize::try_from(cursor).unwrap_or(usize::MAX);
        let mut filled = 0;
        for (name, kind) in listing.iter().skip(first) {
            match directory_entry::encode(name, *kind, &mut out[filled..]) {
                Some(n) => filled += n,
                None => break,
            }
        }
        Ok(filled as i64)
    }

    /// `GETXATTR`: one attribute's value into `out`, the reply packing its kind and length.
    fn extended_attribute(
        &mut self,
        handle: u64,
        name: &[u8],
        out: &mut [u8],
    ) -> Result<i64, ErrorNumber> {
        let node = self.readable(handle)?;
        if !extended_attribute::is_valid_name(name) {
            return Err(Code::InvalidAttributeName);
        }
        let value = self
            .volume
            .extended_attribute(node, name)?
            .ok_or(Code::AttributeNotFound)?;
        if value.len() > extended_attribute::MAXIMUM_VALUE_BYTES || value.len() > out.len() {
            return Err(Code::ValueTooLarge);
        }
        out[..value.len()].copy_from_slice(&value);
        Ok(extended_attribute::reply(
            extended_attribute::RAW,
            value.len(),
        ))
    }

    /// `LISTXATTR`: every attribute name on the node, sorted, in one reply or `ERANGE`.
    fn extended_attribute_names(
        &mut self,
        handle: u64,
        out: &mut [u8],
    ) -> Result<i64, ErrorNumber> {
        let node = self.readable(handle)?;
        let mut names = self.volume.extended_attribute_names(node)?;
        if names.len() > extended_attribute::MAXIMUM_ATTRIBUTES {
            return Err(Code::InvalidAttributeName);
        }
        names.sort();
        let mut filled = 0;
        for name in &names {
            filled += extended_attribute::list::encode(name, &mut out[filled..])
                .ok_or(Code::InvalidAttributeName)?;
        }
        Ok(filled as i64)
    }

    /// The node behind a handle that carries `READ`, for the attribute verbs: `EBADF` otherwise.
    fn readable(&self, handle: u64) -> Result<NodeId, ErrorNumber> {
        self.node(handle, rights::READ, BAD_HANDLE)
    }

    /// `GET_VOLUME_STATISTICS`: the volume's size, for any handle this server minted.
    fn statistics(&mut self, handle: u64, out: &mut [u8]) -> Result<i64, ErrorNumber> {
        if !self.handles.contains_key(&handle) {
            return Err(BAD_HANDLE);
        }
        let s = self.volume.statistics();
        volume_statistics::encode(s.block_size_bytes, s.total_blocks, s.free_blocks, out)
            .map(|n| n as i64)
            .ok_or(INPUT_OUTPUT_ERROR)
    }

    /// `GET_MODIFICATION_TIME_UNIX_SECONDS`: the modification time of a name directly under a
    /// directory handle.
    fn modification_time(&mut self, handle: u64, name: &[u8]) -> Result<i64, ErrorNumber> {
        let (node, rights) = self.directory(handle)?;
        if !rights.allows(rights::READ) {
            return Err(NO_SUCH_ENTRY);
        }
        check_name(name)?;
        let (child, _) = self.volume.lookup(node, name)?.ok_or(NO_SUCH_ENTRY)?;
        let seconds = self.volume.status(child)?.modification_seconds;
        if seconds < 0 {
            return Err(VALUE_TOO_LARGE);
        }
        Ok(seconds)
    }

    /// The bytes every handle's cached listing holds, as [`listing_size_bytes`] counts them.
    pub(crate) fn cached_listing_size_bytes(&self) -> usize {
        self.handles
            .values()
            .map(|open| match open {
                Open::Directory {
                    listing: Some(listing),
                    ..
                } => listing_size_bytes(listing),
                _ => 0,
            })
            .sum()
    }

    /// Drop every directory listing, after a change to any name.
    fn forget_listings(&mut self) {
        for open in self.handles.values_mut() {
            if let Open::Directory { listing, .. } = open {
                *listing = None;
            }
        }
    }

    /// Whether the directory `node` holds no name but `.` and `..`.
    fn is_empty(&mut self, node: NodeId) -> Result<bool, ErrorNumber> {
        Ok(self
            .volume
            .list(node)?
            .iter()
            .all(|e| e.name == b"." || e.name == b".."))
    }

    /// After a name is gone: when it was the node's last link, a directory's handles turn into
    /// [`Open::Removed`] and the directory is released; a file is released at once, or when its
    /// last handle closes.
    fn removed(&mut self, removed: Removed, is_directory: bool) -> Result<(), ErrorNumber> {
        if !removed.last_link {
            return Ok(());
        }
        if is_directory {
            for open in self.handles.values_mut() {
                if matches!(open, Open::Directory { node, .. } if *node == removed.node) {
                    *open = Open::Removed;
                }
            }
        } else if self.held(removed.node) {
            self.orphans.insert(removed.node);
            return Ok(());
        }
        self.changing().release(removed.node)
    }

    /// `WRITE`: `data` into a file at `offset`. Needs `WRITE`, else `EROFS`; `EFBIG` when the
    /// end would pass a `u64`.
    fn write(&mut self, handle: u64, offset: u64, data: &[u8]) -> Result<i64, ErrorNumber> {
        let node = self.file(handle, rights::WRITE, Code::ReadOnlyFilesystem)?;
        offset
            .checked_add(data.len() as u64)
            .ok_or(FILE_TOO_LARGE)?;
        self.changing().write(node, offset, data).map(|n| n as i64)
    }

    /// `TRUNCATE`: a file's size, set to exactly `size`. Needs `WRITE`, else `EROFS`, since it
    /// destroys bytes as a write does.
    fn set_len(&mut self, handle: u64, size: u64) -> Result<i64, ErrorNumber> {
        let node = self.file(handle, rights::WRITE, Code::ReadOnlyFilesystem)?;
        self.changing().set_len(node, size).map(|()| 0)
    }

    /// `CREATE`: a new empty file directly under a directory handle, opened with the parent's
    /// `READ` and `WRITE`. Needs `CREATE`, else `EROFS`; `EEXIST` when the name is there.
    fn create(&mut self, parent: u64, name: &[u8]) -> Result<i64, ErrorNumber> {
        let (directory_node, rights) = self.directory(parent)?;
        if !rights.allows(rights::CREATE) {
            return Err(Code::ReadOnlyFilesystem);
        }
        check_name(name)?;
        if self.volume.lookup(directory_node, name)?.is_some() {
            return Err(ALREADY_EXISTS);
        }
        self.room()?;
        let node = self.changing().create_file(directory_node, name)?;
        self.forget_listings();
        let rights = rights.attenuate(rights::READ | rights::WRITE);
        self.mint(Open::File { node, rights }).map(|h| h as i64)
    }

    /// `MKDIR`: a new directory directly under a directory handle, and a handle on it with
    /// `OPENDIR`'s rights arithmetic. Needs `CREATE`, else `EROFS`, and `DESCEND`, else `EPERM`.
    fn make_directory(
        &mut self,
        parent: u64,
        name: &[u8],
        requested: u64,
    ) -> Result<i64, ErrorNumber> {
        let (directory_node, rights) = self.directory(parent)?;
        if !rights.allows(rights::CREATE) {
            return Err(Code::ReadOnlyFilesystem);
        }
        if !rights.allows(rights::DESCEND) {
            return Err(Code::PermissionDenied);
        }
        let requested = rights.substitute_parent_rights(requested);
        let child = rights.attenuate(requested);
        if child != Rights::root(requested) {
            return Err(Code::PermissionDenied);
        }
        check_name(name)?;
        if self.volume.lookup(directory_node, name)?.is_some() {
            return Err(ALREADY_EXISTS);
        }
        self.room()?;
        let node = self.changing().create_directory(directory_node, name)?;
        self.forget_listings();
        self.mint(Open::Directory {
            node,
            rights: child,
            listing: None,
        })
        .map(|h| h as i64)
    }

    /// `RENAME`: the source name under `from`, both names in the window, the destination's
    /// length in `w1` and `to` the destination's handle as admitted from `w1`. Needs `REMOVE` on
    /// the source and `CREATE` on the destination, else `EROFS`, before either name is resolved.
    fn rename(
        &mut self,
        from: u64,
        from_length: usize,
        to: u64,
        w1: u64,
        window: &[u8],
    ) -> Result<i64, ErrorNumber> {
        let end = from_length
            .checked_add(file_system::destination_length_bytes(w1))
            .filter(|&end| end <= PAGE.min(window.len()))
            .ok_or(Code::InvalidInput)?;
        let from_name = window[..from_length].to_vec();
        let to_name = window[from_length..end].to_vec();
        let (from_directory, from_rights) = self.directory(from)?;
        let (to_directory, to_rights) = self.directory(to)?;
        if !from_rights.allows(rights::REMOVE) || !to_rights.allows(rights::CREATE) {
            return Err(Code::ReadOnlyFilesystem);
        }
        check_name(&from_name)?;
        check_name(&to_name)?;
        let (node, kind) = self
            .volume
            .lookup(from_directory, &from_name)?
            .ok_or(NO_SUCH_ENTRY)?;
        let is_directory = kind == NodeKind::Directory;
        if is_directory && from_directory != to_directory {
            return Err(Code::InvalidInput);
        }
        if let Some((existing, existing_kind)) = self.volume.lookup(to_directory, &to_name)? {
            if existing == node {
                return Ok(0);
            }
            match (is_directory, existing_kind == NodeKind::Directory) {
                (false, true) => return Err(Code::IsADirectory),
                (true, false) => return Err(Code::NotADirectory),
                (true, true) if !self.is_empty(existing)? => return Err(Code::DirectoryNotEmpty),
                _ => {}
            }
        }
        let replaced =
            self.changing()
                .rename(from_directory, &from_name, to_directory, &to_name)?;
        self.forget_listings();
        if let Some(replaced) = replaced {
            self.removed(replaced, is_directory)?;
        }
        Ok(0)
    }

    /// `UNLINK` (`directory` false) and `RMDIR` (true): a name out of a directory handle. Needs
    /// `REMOVE`, else `EROFS`, before the name is resolved. `UNLINK` on a directory is `EISDIR`;
    /// `RMDIR` on a file is `ENOTDIR`, and on a directory with names in it `ENOTEMPTY`.
    fn remove(&mut self, parent: u64, name: &[u8], directory: bool) -> Result<i64, ErrorNumber> {
        let (directory_node, rights) = self.directory(parent)?;
        if !rights.allows(rights::REMOVE) {
            return Err(Code::ReadOnlyFilesystem);
        }
        check_name(name)?;
        let (node, kind) = self
            .volume
            .lookup(directory_node, name)?
            .ok_or(NO_SUCH_ENTRY)?;
        let is_directory = kind == NodeKind::Directory;
        if directory && !is_directory {
            return Err(Code::NotADirectory);
        }
        if !directory && is_directory {
            return Err(Code::IsADirectory);
        }
        if directory && !self.is_empty(node)? {
            return Err(Code::DirectoryNotEmpty);
        }
        let removed = if directory {
            self.changing().remove_directory(directory_node, name)?
        } else {
            self.changing().remove_file(directory_node, name)?
        };
        self.forget_listings();
        self.removed(removed, is_directory).map(|()| 0)
    }

    /// `SETXATTR`: the name and then the value in the window, the value's length and kind in
    /// `w1`. Needs `WRITE` on the handle, else `EROFS`. An ext4 attribute has no kind, so a kind
    /// other than `RAW` is `EINVAL`.
    fn set_extended_attribute(
        &mut self,
        handle: u64,
        name_length: usize,
        w1: u64,
        window: &[u8],
    ) -> Result<i64, ErrorNumber> {
        let end = name_length
            .checked_add(extended_attribute::specification_value_len(w1))
            .filter(|&end| end <= PAGE.min(window.len()))
            .ok_or(Code::InvalidInput)?;
        // Both copied off the window before either is judged, so a second thread cannot change
        // what was checked.
        let name = window[..name_length].to_vec();
        let value = window[name_length..end].to_vec();
        if !extended_attribute::is_valid_name(&name) {
            return Err(Code::InvalidAttributeName);
        }
        if value.len() > extended_attribute::MAXIMUM_VALUE_BYTES {
            return Err(Code::ValueTooLarge);
        }
        if extended_attribute::specification_kind(w1) != extended_attribute::RAW {
            return Err(Code::InvalidInput);
        }
        let node = self.node(handle, rights::WRITE, Code::ReadOnlyFilesystem)?;
        let names = self.volume.extended_attribute_names(node)?;
        if !names.contains(&name) && names.len() >= extended_attribute::MAXIMUM_ATTRIBUTES {
            return Err(Code::StorageFull);
        }
        self.changing()
            .set_extended_attribute(node, &name, &value)
            .map(|()| 0)
    }

    /// `REMOVEXATTR`: one attribute off the node a handle names. Needs `WRITE`, else `EROFS`;
    /// `ENOATTR` when it was not set.
    fn remove_extended_attribute(&mut self, handle: u64, name: &[u8]) -> Result<i64, ErrorNumber> {
        if !extended_attribute::is_valid_name(name) {
            return Err(Code::InvalidAttributeName);
        }
        let node = self.node(handle, rights::WRITE, Code::ReadOnlyFilesystem)?;
        match self.changing().remove_extended_attribute(node, name)? {
            true => Ok(0),
            false => Err(Code::AttributeNotFound),
        }
    }

    /// `SYNC`: everything acknowledged committed and made durable at once, whatever the commit
    /// deadline. Needs `WRITE` on the handle, of either kind, else `EROFS`. Replies with the
    /// block server's flush count. Afterwards nothing is uncommitted, so the deadline is `None`.
    fn sync(&mut self, handle: u64) -> Result<i64, ErrorNumber> {
        self.node(handle, rights::WRITE, Code::ReadOnlyFilesystem)?;
        self.sync_everything()
    }

    /// Commit everything and make it durable, for `SYNC` under any badge that may ask.
    fn sync_everything(&mut self) -> Result<i64, ErrorNumber> {
        let count = self.volume.sync()?;
        self.commit_deadline = None;
        i64::try_from(count).map_err(|_| INPUT_OUTPUT_ERROR)
    }

    /// `SET_MODIFICATION_TIME` (`at` `None`) and `SET_MODIFICATION_TIME_AT_UNIX_SECONDS`: a
    /// name directly under a directory handle stamped now or at `at`. Needs `WRITE`, and for
    /// `at` also `SET_MODIFICATION_TIME_AT`, else `EROFS`, before the name is resolved.
    fn set_modification_time(
        &mut self,
        handle: u64,
        name: &[u8],
        at: Option<u64>,
    ) -> Result<i64, ErrorNumber> {
        let (node, rights) = self.directory(handle)?;
        let needed = match at {
            None => rights::WRITE,
            Some(_) => rights::WRITE | rights::SET_MODIFICATION_TIME_AT,
        };
        if !rights.allows(needed) {
            return Err(Code::ReadOnlyFilesystem);
        }
        check_name(name)?;
        let (child, _) = self.volume.lookup(node, name)?.ok_or(NO_SUCH_ENTRY)?;
        self.changing().set_modified(child, at).map(|()| 0)
    }
}

/// `EINVAL` unless `name` is one component and not the attribute store's reserved name.
fn check_name(name: &[u8]) -> Result<(), ErrorNumber> {
    if subtree_scope::is_name(name) && name != extended_attribute::STORE_DIRECTORY.as_bytes() {
        Ok(())
    } else {
        Err(Code::InvalidInput)
    }
}

/// Whether a verb answers with a new handle.
fn mints(code: file_system::Operation) -> bool {
    matches!(
        code,
        file_system::Operation::OPEN
            | file_system::Operation::OPENDIR
            | file_system::Operation::CREATE
            | file_system::Operation::MKDIR
            | file_system::Operation::NARROW
    )
}

/// A reply whose second word is 0.
fn with_zero(r0: i64) -> (i64, u64) {
    (r0, 0)
}

/// The listing `READDIR` serves: sorted by name, without `.`, `..` or the attribute store's
/// name, and ending before the first name a record cannot carry (empty, or past 255 bytes).
fn listing_of(entries: Vec<crate::DirectoryEntry>) -> Vec<(Vec<u8>, directory_entry::Kind)> {
    let store = extended_attribute::STORE_DIRECTORY.as_bytes();
    let mut listing: Vec<(Vec<u8>, directory_entry::Kind)> = entries
        .into_iter()
        .filter(|e| e.name != b"." && e.name != b".." && e.name != store)
        .map(|e| (e.name, listed_kind(e.kind)))
        .collect();
    listing.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(bad) = listing
        .iter()
        .position(|(name, _)| name.is_empty() || name.len() > usize::from(u8::MAX))
    {
        listing.truncate(bad);
    }
    listing
}

/// The heap a listing holds: each entry's slot and its name's bytes.
fn listing_size_bytes(listing: &[(Vec<u8>, directory_entry::Kind)]) -> usize {
    listing
        .iter()
        .map(|(name, _)| core::mem::size_of::<(Vec<u8>, directory_entry::Kind)>() + name.capacity())
        .sum()
}

/// What a listing says a node is.
fn listed_kind(kind: NodeKind) -> directory_entry::Kind {
    match kind {
        NodeKind::Directory => directory_entry::Kind::Directory,
        NodeKind::RegularFile => directory_entry::Kind::RegularFile,
        NodeKind::SymbolicLink => directory_entry::Kind::SymbolicLink,
        NodeKind::Special => directory_entry::Kind::Other,
    }
}

/// What `subtree_scope` makes of a node: a special file is stepped through as a file would be,
/// which refuses it with `ENOTDIR`.
fn scope_kind(kind: NodeKind) -> subtree_scope::NodeKind {
    match kind {
        NodeKind::Directory => subtree_scope::NodeKind::Directory,
        NodeKind::RegularFile | NodeKind::Special => subtree_scope::NodeKind::File,
        NodeKind::SymbolicLink => subtree_scope::NodeKind::Symlink,
    }
}

#[cfg(test)]
mod handle_tests {
    use super::*;
    use crate::tests::Fake;

    /// **A close moves its slot to the next generation**, and the handle the slot names carries
    /// that generation above the slot bits.
    #[test]
    fn a_close_moves_the_slot_to_its_next_generation() {
        let mut server = Server::new(Fake::new());
        server.generations[7] = 5;
        let old = server.slot_handle(7);
        assert_eq!(old, 5 << SLOT_BITS | 7);
        server.retire(old);
        assert_eq!(server.generations[7], 6);
        assert_eq!(server.slot_handle(7), 6 << SLOT_BITS | 7);
        assert_eq!(server.generations[8], 0, "no other slot moves");
    }

    /// **The generation that would make the never-minted handle is skipped**: slot 255 at the last
    /// generation but one closes to generation 0, and every other slot takes that generation.
    #[test]
    fn the_never_minted_handle_is_skipped_at_the_last_generation() {
        let mut server = Server::new(Fake::new());
        let last_slot = MAXIMUM_OPEN_HANDLES - 1;
        server.generations[last_slot] = GENERATIONS - 2;
        let handle = server.slot_handle(last_slot);
        server.retire(handle);
        assert_eq!(server.generations[last_slot], 0);
        assert_ne!(
            server.slot_handle(last_slot),
            file_system::NEVER_MINTED_HANDLE
        );

        server.generations[3] = GENERATIONS - 1;
        let handle = server.slot_handle(3);
        server.retire(handle);
        assert_eq!(server.generations[3], 0, "the generation wraps");
    }
}
