//! **The verbs that change an image**: `mkfs`, `put` and `import`, and the read-write open they
//! share.
//!
//! Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).

use super::*;

/// Seconds and nanoseconds since the epoch, the timestamp shape the engine wants: the clock's, or
/// `SOURCE_DATE_EPOCH`'s whole seconds when it is set, so that an image made for shipping holds the
/// same bytes on every build (milestone 1193 (every shipped artifact builds the same bytes twice)).
/// The variable is the convention of reproducible-builds.org, which `tar`, `mksquashfs` and
/// `mke2fs` read the same way. A value that is not a number is refused rather than read as the
/// clock, because a typo would otherwise ship a timestamp nobody asked for.
pub(crate) fn now() -> Result<(u64, u32), String> {
    match source_date_epoch()? {
        Some(seconds) => Ok((seconds, 0)),
        None => {
            let t = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            Ok((t.as_secs(), t.subsec_nanos()))
        }
    }
}

fn source_date_epoch() -> Result<Option<u64>, String> {
    match std::env::var("SOURCE_DATE_EPOCH") {
        Ok(text) => text
            .parse()
            .map(Some)
            .map_err(|_| format!("SOURCE_DATE_EPOCH is {text:?}, not a count of seconds")),
        Err(_) => Ok(None),
    }
}

/// Open an existing image read-write, for the paths that change it. `cleanup: true` matches
/// upstream's mount path (it replays the header ring to the newest consistent generation and tidies
/// allocations).
pub(crate) fn open_rw(image: &Path) -> Result<FileSystem<DiskFile>, String> {
    let disk =
        DiskFile::open(image).map_err(|e| format!("cannot open {}: {e}", image.display()))?;
    FileSystem::open(disk, None, None, true).map_err(|e| open_failed(image, 0, e))
}

/// Create a fresh, empty RedoxFS image of `size` bytes at `image`. Unencrypted, no reserved
/// bootloader area. Fails if the size cannot hold the header ring plus a minimal tree.
///
/// **Start from an empty file.** `DiskFile::create` opens with `create(true)` but does NOT
/// truncate, so running `mkfs` over an existing image leaves that image's stale blocks past the
/// new (smaller) write, and the result fails to open ("not a RedoxFS image: I/O error"). Removing
/// the file first makes `mkfs` idempotent, which the phase-2 test flow relies on (it regenerates
/// the image every run).
///
/// # BUGS
///
/// - **Under `SOURCE_DATE_EPOCH` the volume id is not unique.** It is derived from the date and the
///   size, so the three architectures' launch volumes of one build share it. Nothing reads the id
///   today, and every copy of one shipped image shares it regardless; an installer that wants
///   distinct volumes has to stamp a fresh id when it writes one to a disk.
pub fn mkfs(image: &Path, size: u64) -> Result<(), String> {
    let _ = std::fs::remove_file(image); // ignore "not found"; any other error surfaces below
    let disk = DiskFile::create(image, size)
        .map_err(|e| format!("cannot create {}: {e}", image.display()))?;
    let (seconds, nanoseconds) = now()?;
    let created = match source_date_epoch()? {
        // The volume's id from the date and the size, so two builds agree on it (`BUGS`).
        Some(epoch) => {
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&epoch.to_le_bytes());
            bytes[8..].copy_from_slice(&size.to_le_bytes());
            let id = uuid::Builder::from_custom_bytes(bytes).into_uuid();
            FileSystem::create_reserved_with_uuid(disk, None, &[], seconds, 0, *id.as_bytes())
        }
        None => FileSystem::create(disk, None, seconds, nanoseconds),
    };
    created.map_err(|e| format!("mkfs on {} failed: {e}", image.display()))?;
    Ok(())
}

/// Write `data` as the file `path`, creating it or truncating an existing one, and creating any
/// missing directory above it (mode 0755). Unlike `import` it reads nothing of the host's but the
/// bytes, no owner, mode, time or directory order, so a volume made with `mkfs` and `put` under
/// `SOURCE_DATE_EPOCH` is the same on every machine.
pub fn put(image: &Path, path: &str, data: &[u8]) -> Result<(), String> {
    let comps = components(path)?;
    let mut fs = open_rw(image)?;
    fs.tx(|transaction| Ok(put_transaction(transaction, &comps, data)))
        .map_err(|e| format!("putting {path} into {} failed: {e}", image.display()))?
}

pub(crate) fn put_transaction<D: Disk>(
    transaction: &mut Transaction<D>,
    comps: &[&str],
    data: &[u8],
) -> Result<(), String> {
    let Some((name, parents)) = comps.split_last() else {
        return Err("no file name given".to_string());
    };
    let (seconds, nanoseconds) = now()?;
    let parent = make_parents(transaction, parents, seconds, nanoseconds)?;
    let node_ptr = match transaction.find_node(parent.ptr(), name) {
        Ok(node) => {
            transaction
                .truncate_node(node.ptr(), 0, seconds, nanoseconds)
                .map_err(|e| format!("{name}: truncate failed: {e}"))?;
            node.ptr()
        }
        Err(_) => transaction
            .create_node(
                parent.ptr(),
                name,
                Node::MODE_FILE | 0o644,
                seconds,
                nanoseconds,
            )
            .map_err(|e| format!("{name}: create failed: {e}"))?
            .ptr(),
    };
    transaction
        .write_node(node_ptr, 0, data, seconds, nanoseconds)
        .map_err(|e| format!("{name}: write failed: {e}"))?;
    Ok(())
}

/// The directory `comps` names, made where it is missing. Only `ENOENT` is read as missing; any
/// other lookup error is returned, as `find_store` does, so a damaged image is not papered over.
fn make_parents<D: Disk>(
    transaction: &mut Transaction<D>,
    comps: &[&str],
    seconds: u64,
    nanoseconds: u32,
) -> Result<TreeData<Node>, String> {
    let mut node: TreeData<Node> = transaction
        .read_tree(TreePtr::root())
        .map_err(|e| format!("cannot read the image root: {e}"))?;
    for (i, name) in comps.iter().enumerate() {
        let path = comps[..=i].join("/");
        if !node.data().is_dir() {
            return Err(format!("/{}: not a directory", comps[..i].join("/")));
        }
        node = match transaction.find_node(node.ptr(), name) {
            Ok(found) => found,
            Err(e) if e.errno == syscall::error::ENOENT => transaction
                .create_node(
                    node.ptr(),
                    name,
                    Node::MODE_DIR | 0o755,
                    seconds,
                    nanoseconds,
                )
                .map_err(|e| format!("/{path}: mkdir failed: {e}"))?,
            Err(e) => return Err(format!("/{path}: {e}")),
        };
    }
    if !node.data().is_dir() {
        return Err(format!("/{}: not a directory", comps.join("/")));
    }
    Ok(node)
}

/// Copy the *contents* of the host directory `dir` into the image root, recursively.
///
/// This is upstream's own archiver (`redoxfs::archive`, the engine half of `redoxfs-ar`), so an
/// `extract` proven against it is proven against a writer other than ours; `redoxfs-ar` itself
/// creates the filesystem, and this fills one `mkfs` made. A failure part-way leaves what was
/// written committed and consistent: the import is incomplete, and the tool says so and exits
/// non-zero.
pub fn import(image: &Path, dir: &Path) -> Result<(), String> {
    let mut fs = open_rw(image)?;
    redoxfs::archive(&mut fs, dir).map_err(|e| {
        format!(
            "importing {} into {} failed: {e}",
            dir.display(),
            image.display()
        )
    })?;
    Ok(())
}
