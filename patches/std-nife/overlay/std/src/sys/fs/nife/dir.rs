//! **`Dir`**: std's `openat`-shaped directory handle (milestone 122), unstable as
//! `#![feature(dirfd)]`.
//!
//! A seam of `sys/fs/nife.rs` (§282 (when a file is split, the parent becomes an index)):
//! `pub(super)` here reaches `nife` and its children.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use super::*;

/// **A directory a program holds** (milestone 122): std's `openat`-shaped `std::fs::Dir`
/// (`#![feature(dirfd)]`, rust-lang/rust#120426), bound to the capability it already is. It is
/// also what `cap-std` binds to, DECISIONS §84's first preference for porting real software.
///
/// A `Dir` asks for **everything its parent carries**, as `openat(dirfd, name, O_DIRECTORY)` does
/// on Unix, where every verb elsewhere asks for its minimum. It says so with
/// [`fsproto::directory::rights::PARENT_RIGHTS`], "the parent's rights, whatever they are" (§98), so one message
/// reaches the child under a full grant and under a narrowed one, and the server answers `parent &
/// parent`, so nothing widens. See notes/std/fs-descent.md.
pub struct Dir {
    /// The server's handle, `proto::ROOT` for the granted directory itself.
    pub(super) at: At,
}

impl Dir {
    /// The granted directory itself, which costs no message: it is what the endpoint is bound to
    /// rather than a name inside anything.
    pub(super) fn root() -> Dir {
        Dir { at: At(proto::ROOT) }
    }

    /// Descend one name, asking for everything this directory carries. See the type's header for
    /// why "everything it carries" is the right ask for an object and the wrong ask for a verb.
    pub(super) fn child(&self, p: &mut Page, name: &str) -> io::Result<Dir> {
        let at = descend(p, &self.at, name, fsproto::directory::rights::PARENT_RIGHTS)?;
        Ok(Dir { at })
    }

    /// **Open a directory.** `""` and `"."` are the granted directory and cost nothing; anything
    /// else is one descent per component, each carrying the last one's rights forward.
    ///
    /// The `OpenOptions` are upstream's and are ignored. The access modes do not limit a directory
    /// on Unix either: a `dirfd` opened `O_RDONLY` still unlinks and still opens a file for
    /// writing, because what it carries is the authority over the directory rather than a mode.
    /// Here that authority is literal. `nofollow` needs nothing, because the server refuses an open
    /// through a symbolic link with or without it.
    pub fn open(path: &Path, _opts: &OpenOptions) -> io::Result<Dir> {
        if !is_reachable() {
            return Err(unsupported_err());
        }
        if count_names(path)? == 0 {
            return Ok(Dir::root());
        }
        let mut p = page();
        let mut cur = Dir::root();
        for name in names(path) {
            cur = cur.child(&mut p, name)?;
        }
        Ok(cur)
    }

    /// **Open a directory with the minimum permission for traversal** (`#![feature(dirfd)]`,
    /// rust-lang/rust#120426), which Unix answers with `O_PATH`/`O_SEARCH`.
    ///
    /// [`fsproto::dir`]'s seven bits (`ENUMERATE`, `READ`, `WRITE`, `CREATE`, `REMOVE`, `DESCEND`,
    /// `SET_MODIFICATION_TIME_AT`) have no traverse-only right, and a held directory asks for everything its parent
    /// carries (see [`Dir`]). So this is [`Dir::open`], a superset of "enough to traverse".
    pub fn open_for_traversal(path: &Path) -> io::Result<Dir> {
        let mut opts = OpenOptions::new();
        opts.read(true);
        Dir::open(path, &opts)
    }

    /// **A second handle to the directory this one already holds** (`std::fs::Dir::try_clone`,
    /// `#![feature(dirfd)]`).
    ///
    /// Refused with `Unsupported` for anything the server minted, the gap [`Dir::open_dir`] and
    /// [`File::duplicate`] also record: a handle is a token minted for one session, the contract
    /// has no dup verb, and copying the number would forge a second owner of the handle, including
    /// its close. The granted directory costs nothing: `proto::ROOT` is a sentinel any number of
    /// `Dir`s may hold, and its `Drop` closes nothing. `open_dir("")` makes the same split.
    pub fn duplicate(&self) -> io::Result<Dir> {
        if self.at.0 == proto::ROOT { Ok(Dir::root()) } else { Err(unsupported_err()) }
    }

    /// Open a file **under this directory**, which is the call the whole type exists for: the name
    /// is resolved against a capability the program is holding, not against anything ambient. A
    /// nested `path` walks from here exactly as [`walk`] walks from the granted directory.
    pub fn open_file(&self, path: &Path, opts: &OpenOptions) -> io::Result<File> {
        if !opts.read && !opts.write && !opts.append {
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "an open must ask for read, write, or append"
            ));
        }
        let handle = {
            let mut p = page();
            let (at, name) = walk(&mut p, self.at.0, path, open_rights(opts))?;
            p.put(name.as_bytes());
            request(packed(proto::Operation::OPEN, at.0, name.len() as u64), 0).and_then(minted)?
        };
        if opts.truncate {
            if let Err(e) = request(packed(proto::Operation::TRUNCATE, handle, 0), 0) {
                let _ = request(packed(proto::Operation::CLOSE, handle, 0), 0);
                return Err(e);
            }
        }
        let file = File {
            handle,
            pos: AtomicU64::new(0),
            append: opts.append,
            size_hint: AtomicU64::new(0),
        };
        if opts.append {
            let end = file.file_attr()?.size;
            file.pos.store(end, Ordering::Relaxed);
        }
        Ok(file)
    }

    /// What there is to know about a directory over this contract, which is that it is one. The
    /// size is the placeholder [`FileAttr`] describes: no verb reports a directory's size, and
    /// inventing one would be a fact the contract does not carry. `modified()` refuses for
    /// [`Mtime`]'s reason: a held directory is a handle, and `GET_MODIFICATION_TIME_UNIX_SECONDS` asks by name. Its parent can
    /// answer for it (`std::fs::metadata` of the path it was opened by).
    pub fn self_metadata(&self) -> io::Result<FileAttr> {
        Ok(FileAttr { size: 0, dir: true, mtime: Mtime::Unnamed })
    }

    /// A name's metadata relative to this directory, the dirfd shape upstream std grew on
    /// 2026-09-30 (`Dir::metadata(path)` in `fs.rs` now reaches here). The same four messages
    /// [`stat`] issues, walked from this handle rather than the root: the authority is identical
    /// and only the starting point differs. An empty relative path is the directory itself, the
    /// same placeholder [`self_metadata`] returns.
    pub fn metadata(&self, path: &Path) -> io::Result<FileAttr> {
        if !is_reachable() {
            return Err(unsupported_err());
        }
        if count_names(path)? == 0 {
            return Ok(FileAttr { size: 0, dir: true, mtime: Mtime::Unnamed });
        }
        stat_under(self.at.0, path)
    }

    /// `symlink_metadata` relative to this directory. The server follows no symbolic
    /// link, so following one and not following one are the same thing, the same line [`lstat`] draws.
    pub fn symlink_metadata(&self, path: &Path) -> io::Result<FileAttr> {
        self.metadata(path)
    }

    /// `UNLINK` a name under this directory. A directory is refused (`IsADirectory`), the same line
    /// the path-shaped [`unlink`] draws.
    pub fn remove_file(&self, path: &Path) -> io::Result<()> {
        let mut p = page();
        let (at, name) = walk(&mut p, self.at.0, path, fsproto::directory::rights::REMOVE)?;
        p.put(name.as_bytes());
        request(packed(proto::Operation::UNLINK, at.0, name.len() as u64), 0)?;
        Ok(())
    }

    /// **Rename across two held directories**, which is the shape `RENAME` was specified for: the
    /// source handle rides in the request word and the destination's in the second, so this is one
    /// atomic message rather than a copy and an unlink.
    pub fn rename(&self, from: &Path, to_dir: &Dir, to: &Path) -> io::Result<()> {
        let mut p = page();
        let (src_at, src) = walk(&mut p, self.at.0, from, fsproto::directory::rights::REMOVE)?;
        let (dst_at, dst) = walk(&mut p, to_dir.at.0, to, fsproto::directory::rights::CREATE)?;
        if src.len() + dst.len() > PAGE {
            return Err(io::const_error!(
                io::ErrorKind::InvalidFilename,
                "the two names together are longer than the page shared with the FS server"
            ));
        }
        p.put(src.as_bytes());
        p.put_at(src.len(), dst.as_bytes());
        request(
            packed(proto::Operation::RENAME, src_at.0, src.len() as u64),
            packed_destination(dst_at.0, dst.len() as u64),
        )?;
        Ok(())
    }

    /// `MKDIR` under this directory, the `self`-relative twin of [`DirBuilder::mkdir`] (which
    /// walks from the granted root). Same verb, same close-what-you-don't-keep reasoning: the
    /// handle `MKDIR` hands back is closed immediately, since std's `create_dir` returns `()`
    /// and a later `open_dir`/`read_dir` of the same name mints another one.
    pub fn create_dir(&self, path: &Path) -> io::Result<()> {
        let mut p = page();
        let (at, name) =
            walk(&mut p, self.at.0, path, fsproto::directory::rights::CREATE | fsproto::directory::rights::DESCEND)?;
        p.put(name.as_bytes());
        let handle = request(packed(proto::Operation::MKDIR, at.0, name.len() as u64), 0).and_then(minted)?;
        let _ = request(packed(proto::Operation::CLOSE, handle, 0), 0);
        Ok(())
    }

    /// **Open a directory relative to this one.** One descent per component, exactly
    /// [`Dir::open`]'s walk, just seeded from `self` instead of the granted root.
    ///
    /// `""`/`"."` is the one case that walk cannot express: it names `self` again, and this
    /// contract has no verb to mint a second handle to a directory `self` already holds (the
    /// same gap [`File::duplicate`] documents). Under the granted directory itself that costs
    /// nothing, because [`Dir::root`] is the `ROOT` sentinel and any number of `Dir`s may hold
    /// it at once (its `Drop` never closes it); anywhere else, honestly, this refuses rather
    /// than inventing a duplicate the server was never asked to mint.
    pub fn open_dir(&self, path: &Path, _opts: &OpenOptions) -> io::Result<Dir> {
        if count_names(path)? == 0 {
            return if self.at.0 == proto::ROOT { Ok(Dir::root()) } else { Err(unsupported_err()) };
        }
        let mut p = page();
        let mut names = names(path);
        let mut cur = self.child(&mut p, names.next().expect("count_names checked above"))?;
        for name in names {
            cur = cur.child(&mut p, name)?;
        }
        Ok(cur)
    }

    /// `RMDIR` under this directory, the `self`-relative twin of the path-shaped [`rmdir`].
    /// Empty-only, same as that one: `DirectoryNotEmpty` is the answer for anything else, and a
    /// file underneath is refused with `NotADirectory`.
    pub fn remove_dir(&self, path: &Path) -> io::Result<()> {
        let mut p = page();
        let (at, name) = walk(&mut p, self.at.0, path, fsproto::directory::rights::REMOVE)?;
        p.put(name.as_bytes());
        request(packed(proto::Operation::RMDIR, at.0, name.len() as u64), 0)?;
        Ok(())
    }
}

impl fmt::Debug for Dir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dir").field("handle", &self.at.0).finish()
    }
}
