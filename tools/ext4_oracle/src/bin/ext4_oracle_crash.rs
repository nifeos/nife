//! **Is ext4, as `rsext4` writes it, crash consistent under Linux replay?** The crash sweeps of
//! milestones 190 (ext4, read and write) and 997 (ext4 through `rsext4` under the crash injector).
//!
//! Usage: `ext4_oracle_crash <work-directory> <full|quick> [<expected-file>]`
//!
//! The workload of milestone 37 (RedoxFS crash consistency) runs once through `rsext4` against a
//! recording device, with a `sync` after each operation, so every operation is one jbd2 commit.
//! The device's log of block writes and flushes is then damaged with the model in
//! `write_log_damage`, the crate RedoxFS's crash test uses, and each damaged image is judged by
//! e2fsprogs alone: `e2fsck -fy` replays the journal and finishes the orphan cleanup as a kernel
//! mount does, and must report no other problem, `e2fsck -fn` must then find the volume clean, and a `debugfs` readback of every name the workload touches must equal
//! the state after some prefix of the workload. `rsext4` never reads a damaged image.
//!
//! See nifeos/record:design/roadmap/0997-ext4-through-rsext4-under-the-crash-injector.md.

//! # The sweeps, and the buckets
//!
//! Every fault point lands in one of milestone 37's three buckets: **real** (clean, and a state
//! the workload can leave: the state after some prefix of it, or an overwrite caught in place, which
//! ext4 allows as Linux does, see [`Model`]), **refused** (Linux detected damage: `e2fsck -fy` repaired or
//! could not repair something, `e2fsck -fn` found the repaired volume unclean, or `debugfs` could
//! not read a name back) or **wrong** (clean, and a state no prefix produces).
//!
//! - `power-cut`: a cut after every write. Every point must be real, the prefix must never go
//!   backwards as the cut advances, and the last point must hold the whole workload.
//! - `torn-cut`: a cut that tears the last write at 8, 512, 2,048 and 4,088 bytes. Every point real.
//! - `reorder`: within each interval between two flushes of two or more writes, [`ORDERS`] orders
//!   drawn by `write_log_damage::sampled_order`, cut after every proper prefix. Every point real.
//! - `lying`: a write dropped, and a write torn at 2,048 bytes, with every later write landing.
//!   ext4 checksums metadata and not file data, so a lost data block can read back as stale bytes
//!   under a clean `e2fsck`. The sweep reports its buckets and asserts nothing about `wrong`.
//! - `control`: the power-cut sweep on the same workload over an image made without a journal.
//!   It must refuse or get wrong at least one point, or the injector is doing nothing.
//!
//! `full` runs every point. `quick`, for pull requests, runs one point in [`QUICK_STRIDE`] of each
//! sweep, chosen by a fixed seed, and one order per interval, with the same assertions except
//! the power-cut sweep's ordering ones, which need every point.
//!
//! The program prints one line per sweep, `<sweep>\t<points>\t<real>\t<of real, in place>\t<refused>
//! \t<wrong>`, then one `FAIL` line per point an assertion refuses. Given an expected file it exits
//! 1 unless its output equals that file's lines (`#` lines are comments), so a known finding is
//! written down there, with the issue that tracks it, and any change shows; without one, it exits 1
//! on any `FAIL` line. `EXT4_ORACLE_CRASH_CUT=3,7` also writes the images of those power cuts to the
//! work directory as `cut-<n>.img`, and `EXT4_ORACLE_CRASH_LOG=1` prints the device's log, for a
//! reproducer.

//! # BUGS
//!
//! - The judge is e2fsprogs, not a Linux kernel mount: a mount in a virtual machine would be the
//!   stronger judge, and it does not fit the oracle job's time budget.
//! - The reordering is sampled ([`ORDERS`] orders per interval), not exhaustive.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by milestone/997-ext4-crash-sweeps. calef names
//! programs.
use std::cell::RefCell;
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rsext4::error::Ext4Result;
use rsext4::*;
use write_log_damage::{
    BLOCK, Damage, Write, damaged_image, intervals, reordered_image, sampled_order,
};

/// The image size. Room for the 160 KiB write and a journal of the default size, small enough that
/// writing one image per fault point costs little.
const IMAGE_BYTES: u64 = 16 * 1024 * 1024;

/// Orders drawn per flush interval in the `full` reorder sweep.
const ORDERS: u64 = 4;

/// The `quick` run keeps one point in this many.
const QUICK_STRIDE: usize = 8;

/// The time every mutation records, and the time e2fsprogs is told it is, as the corpus does.
const EPOCH: i64 = 1_600_000_000;

/// The names the workload touches. A readback reads all of them, so a file that should not exist
/// yet is part of the state.
const NAMES: [&str; 4] = ["motd", "scratch", "made", "renamed"];

/// One name's observable state: its bytes and its extended attributes, sorted by name.
type Entry = (Vec<u8>, Vec<(String, Vec<u8>)>);
/// Every name in [`NAMES`] and its entry, or `None` if it does not exist.
type State = Vec<Option<Entry>>;

/// The recording device: an in-memory image whose every write and flush is logged, one
/// [`Write`] per 4,096-byte block.
struct Recording {
    image: Vec<u8>,
    log: Rc<RefCell<Log>>,
}

#[derive(Default)]
struct Log {
    writes: Vec<Write>,
    /// How many writes the device had seen at each flush.
    flushes: Vec<usize>,
}

impl BlockIo for Recording {
    fn read(&mut self, buffer: &mut [u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        let start = sector.as_usize()? * BLOCK;
        let n = count as usize * BLOCK;
        buffer[..n].copy_from_slice(&self.image[start..start + n]);
        Ok(())
    }
    fn write(&mut self, buffer: &[u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        let mut log = self.log.borrow_mut();
        for i in 0..count as usize {
            let data: [u8; BLOCK] = buffer[i * BLOCK..(i + 1) * BLOCK].try_into().unwrap();
            let block = sector.raw() + i as u64;
            let offset = block as usize * BLOCK;
            self.image[offset..offset + BLOCK].copy_from_slice(&data);
            log.writes.push(Write { block, data });
        }
        Ok(())
    }
    fn flush(&mut self) -> Ext4Result<()> {
        let mut log = self.log.borrow_mut();
        let seen = log.writes.len();
        log.flushes.push(seen);
        Ok(())
    }
    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(BLOCK as u32, (self.image.len() / BLOCK) as u64)
    }
    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities {
            flush: true,
            ..DeviceCapabilities::default()
        }
    }
}

struct FixedClock;
impl Clock for FixedClock {
    fn now(&self) -> Ext4Result<Ext4Timestamp> {
        Ok(Ext4Timestamp::new(EPOCH, 0))
    }
}

const CONTEXT: MutationContext = MutationContext::new(0, 0, 0, 0);

/// A tagged, position-dependent payload, as milestone 37's: a stale, shifted or misplaced block
/// cannot match one by accident.
fn tagged(tag: u8, length: usize) -> Vec<u8> {
    let mut v = vec![0u8; length];
    let mut x = 0x243f_6a88_85a3_08d3u64 ^ u64::from(tag);
    for b in v.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    v[..8].copy_from_slice(b"CRK997__");
    v[7] = tag;
    v
}

const MOTD: &[u8] = b"rsext4 wrote this volume and e2fsprogs judges it\n";
const PLACEHOLDER: &[u8] = b"(placeholder overwritten by the crash test)";

/// Make the pristine image with `mke2fs -d`, as the corpus does: fixed UUID, hash seed and time.
fn make_image(work: &Path, journal: bool) -> Vec<u8> {
    let tree = work.join(if journal { "tree" } else { "tree-nojournal" });
    let image = work.join(if journal {
        "pristine.img"
    } else {
        "pristine-nojournal.img"
    });
    let _ = fs::remove_dir_all(&tree);
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("motd"), MOTD).unwrap();
    fs::write(tree.join("scratch"), PLACEHOLDER).unwrap();
    // The ext4 stanza e2fsprogs 1.47 ships, as the corpus's default profile, through a config that
    // defines the type and nothing else, so no host stanza adds to it.
    let config = work.join("mke2fs.conf");
    fs::write(
        &config,
        "[defaults]\n\tbase_features = ^has_journal\n[fs_types]\n\text4 = {\n\t\tinode_size = 256\n\t}\n\tsmall = {\n\t\tinode_size = 256\n\t}\n",
    )
    .unwrap();
    // A volume without a journal has no orphan file either: mke2fs refuses the one without the other.
    let journal = if journal {
        "has_journal,orphan_file"
    } else {
        "^has_journal"
    };
    let features = format!(
        "{journal},extent,huge_file,flex_bg,metadata_csum,metadata_csum_seed,64bit,dir_nlink,extra_isize,sparse_super,large_file,filetype,resize_inode,dir_index,ext_attr"
    );
    let _ = fs::remove_file(&image);
    let status = Command::new("mke2fs")
        .env("MKE2FS_CONFIG", &config)
        .env("SOURCE_DATE_EPOCH", EPOCH.to_string())
        .env("E2FSPROGS_FAKE_TIME", EPOCH.to_string())
        .args([
            "-q", "-F", "-t", "ext4", "-b", "4096", "-I", "256", "-N", "128", "-O",
        ])
        .arg(&features)
        .args(["-U", "0b5f4a3e-1900-4e1a-8f00-000000000997"])
        .args([
            "-E",
            "hash_seed=0b5f4a3e-1900-4e1a-8f00-0000000009a5,lazy_itable_init=0",
        ])
        .arg("-d")
        .arg(&tree)
        .arg(&image)
        .arg(format!("{}k", IMAGE_BYTES / 1024))
        .status()
        .expect("mke2fs runs");
    assert!(status.success(), "mke2fs made the pristine image");
    fs::read(&image).unwrap()
}

/// One recorded run: the pristine image, the device's log, and the states ext4 allows a crash to
/// leave.
struct Recorded {
    pristine: Vec<u8>,
    writes: Vec<Write>,
    flushes: Vec<usize>,
    model: Model,
}

/// The states a crash may leave. `states[p]` is `S(p)`, the state after the first `p` operations.
/// `in_place` holds, with the `p` of the `S(p)` each grows from, the states of an overwrite caught
/// with its data landed and its metadata not.
///
/// ext4 journals metadata and writes file data in place, before the commit that covers it, as
/// Linux does in its default `data=ordered` mode. A new block's data lands before the metadata that
/// points at it, so a crash never shows stale bytes there; an overwrite of a block a file already
/// has carries no such promise, and a crash between its data and its commit leaves the new bytes,
/// or a leading part of them if the write tore, under the old size and attributes. Linux promises
/// no more, so those states count as real.
struct Model {
    states: Vec<State>,
    in_place: Vec<(usize, State)>,
}

impl Model {
    /// Where `state` falls in the workload: the `p` of the `S(p)` it is or grows from, and whether
    /// it is an overwrite caught in place.
    fn place(&self, state: &State) -> Option<(usize, bool)> {
        if let Some(p) = self.states.iter().position(|s| s == state) {
            return Some((p, false));
        }
        self.in_place
            .iter()
            .find(|(_, s)| s == state)
            .map(|(p, _)| (*p, true))
    }
}

/// The states an overwrite of `data` at offset 0 of the file in `slot` can leave when its data
/// lands and its commit does not: every leading part of `data` over the old bytes, at the old size.
fn caught_in_place(before: &State, slot: usize, data: &[u8], p: usize) -> Vec<(usize, State)> {
    let mut out: Vec<(usize, State)> = Vec::new();
    for k in 1..=data.len() {
        let mut state = before.clone();
        let (bytes, _) = state[slot].as_mut().unwrap();
        let n = k.min(bytes.len());
        bytes[..n].copy_from_slice(&data[..n]);
        if state != *before && !out.iter().any(|(_, s)| *s == state) {
            out.push((p, state));
        }
    }
    out
}

/// The volume the workload runs on.
type Volume = Ext4<Recording, MountedServices<(), NoopObserver>>;

/// The slot of `scratch` in a [`State`], which [`NAMES`] orders.
const SCRATCH: usize = 1;
/// The slot of `made`.
const MADE: usize = 2;
/// The slot of `renamed`.
const RENAMED: usize = 3;

/// The model's side of the workload, written down from what each operation does: the state now,
/// `S(p)` for every `p` so far, and the overwrites a crash may catch in place.
struct Expected {
    now: State,
    states: Vec<State>,
    in_place: Vec<(usize, State)>,
}

impl Expected {
    /// The model before the first operation: `motd` and `scratch` as the fixture holds them.
    fn new() -> Expected {
        let now = vec![
            Some((MOTD.to_vec(), vec![])),
            Some((PLACEHOLDER.to_vec(), vec![])),
            None,
            None,
        ];
        Expected {
            states: vec![now.clone()],
            now,
            in_place: Vec::new(),
        }
    }

    /// Apply one operation's change to the state now and record the state it leaves.
    fn done(&mut self, change: impl FnOnce(&mut State)) {
        change(&mut self.now);
        self.states.push(self.now.clone());
    }

    /// The entry of the file in `slot`, which must exist.
    fn entry(state: &mut State, slot: usize) -> &mut Entry {
        state[slot].as_mut().expect("the model holds the file")
    }
}

/// Overwrite the start of `scratch` with `data` and sync, recording the states a crash may catch
/// in place and the state after.
fn overwrite_scratch(fs: &mut Volume, h: InodeNumber, data: &[u8], model: &mut Expected) {
    let p = model.states.len() - 1;
    model
        .in_place
        .extend(caught_in_place(&model.now, SCRATCH, data, p));
    fs.write_inode(h, 0, data).expect("the overwrite");
    fs.sync().expect("sync");
    model.done(|s| {
        let bytes = &mut Expected::entry(s, SCRATCH).0;
        if bytes.len() < data.len() {
            bytes.resize(data.len(), 0);
        }
        bytes[..data.len()].copy_from_slice(data);
    });
}

/// Set or remove the extended attribute `name` of `scratch` in the model, keeping the attributes
/// sorted.
fn set_attribute(state: &mut State, name: &str, value: Option<Vec<u8>>) {
    let attributes = &mut Expected::entry(state, SCRATCH).1;
    attributes.retain(|(n, _)| n != name);
    if let Some(value) = value {
        attributes.push((name.into(), value));
    }
    attributes.sort();
}

/// Operations 1 to 8: overwrites, a truncate, a create, a big write, a shrink and a rename.
fn file_operations(fs: &mut Volume, h: InodeNumber, model: &mut Expected) {
    let root = fs.root_inode();
    // 1. An overwrite of an existing file.
    overwrite_scratch(fs, h, &tagged(b'1', 64), model);
    // 2. A shorter overwrite, leaving the old tail.
    overwrite_scratch(fs, h, &tagged(b'2', 61), model);
    // 3. The truncate that removes the tail.
    fs.truncate_inode(h, 61).expect("operation 3");
    fs.sync().expect("sync");
    model.done(|s| Expected::entry(s, SCRATCH).0.truncate(61));
    // 4. A create, which extends a directory.
    let g = fs
        .create_regular_file(
            CONTEXT,
            root,
            FileName::new(b"made").unwrap(),
            FilePermissions::new(0o644).unwrap(),
        )
        .expect("operation 4")
        .number;
    fs.sync().expect("sync");
    model.done(|s| s[MADE] = Some((vec![], vec![])));
    // 5. A 160 KiB write: one operation, forty data blocks.
    let big = tagged(b'5', 160 * 1024);
    fs.write_inode(g, 0, &big).expect("operation 5");
    fs.sync().expect("sync");
    model.done(|s| Expected::entry(s, MADE).0 = big.clone());
    // 6. A shrink to 100 KiB, which frees blocks.
    fs.truncate_inode(g, 100 * 1024).expect("operation 6");
    fs.sync().expect("sync");
    model.done(|s| Expected::entry(s, MADE).0.truncate(100 * 1024));
    // 7. An overwrite, so the biggest operation is not the last.
    overwrite_scratch(fs, h, &tagged(b'7', 200), model);
    // 8. A rename, changing two entries at once: neither and both are states that never existed.
    // Nothing is replaced, so the outcome holds no inode to reap.
    let _ = fs
        .rename(
            root,
            FileName::new(b"made").unwrap(),
            root,
            FileName::new(b"renamed").unwrap(),
            RenameOptions::REPLACE,
        )
        .expect("operation 8");
    fs.sync().expect("sync");
    model.done(|s| s[RENAMED] = s[MADE].take());
}

/// Operations 9 to 12: attributes, interleaved with a write to the same file.
fn attribute_operations(fs: &mut Volume, h: InodeNumber, model: &mut Expected) {
    fs.set_xattr(
        h,
        XattrNamespace::User,
        b"DOSATTRIB",
        b"0x20",
        XattrSetMode::Upsert,
    )
    .expect("operation 9");
    fs.sync().expect("sync");
    model.done(|s| set_attribute(s, "user.DOSATTRIB", Some(b"0x20".to_vec())));
    overwrite_scratch(fs, h, &tagged(b'a', 300), model);
    fs.set_xattr(
        h,
        XattrNamespace::User,
        b"com.apple.FinderInfo",
        &[7u8; 32],
        XattrSetMode::Upsert,
    )
    .expect("operation 11");
    fs.sync().expect("sync");
    model.done(|s| set_attribute(s, "user.com.apple.FinderInfo", Some(vec![7u8; 32])));
    fs.remove_xattr(h, XattrNamespace::User, b"DOSATTRIB")
        .expect("operation 12");
    fs.sync().expect("sync");
    model.done(|s| set_attribute(s, "user.DOSATTRIB", None));
}

/// The workload of milestone 37, on ext4 through `rsext4`, with a `sync` after each operation.
/// The states are the model's, written down from what each operation does, never read back from
/// `rsext4`.
fn record(pristine: Vec<u8>) -> Recorded {
    let log = Rc::new(RefCell::new(Log::default()));
    let device = Recording {
        image: pristine.clone(),
        log: log.clone(),
    };
    let services = MountServices::new(FixedClock, (), NoopObserver);
    let mut fs: Volume =
        Ext4::mount(device, services, MountOptions::read_write()).expect("mount the fixture");
    let mut model = Expected::new();
    let h = fs
        .lookup_child(fs.root_inode(), FileName::new(b"scratch").unwrap())
        .unwrap()
        .unwrap()
        .number;
    file_operations(&mut fs, h, &mut model);
    attribute_operations(&mut fs, h, &mut model);
    fs.unmount().expect("unmount");
    drop(fs);

    let Expected {
        states, in_place, ..
    } = model;
    assert_eq!(states.len(), 13, "twelve operations plus the initial state");
    for w in states.windows(2) {
        assert_ne!(
            w[0], w[1],
            "an operation that changed nothing proves nothing"
        );
    }
    let log = Rc::try_unwrap(log)
        .ok()
        .expect("the mount is gone")
        .into_inner();
    Recorded {
        pristine,
        writes: log.writes,
        flushes: log.flushes,
        model: Model { states, in_place },
    }
}

/// What Linux made of one damaged image.
#[derive(Clone, Debug, PartialEq)]
enum Verdict {
    /// Clean, and this state.
    Clean(State),
    /// Linux detected damage, for this reason.
    Refused(String),
}

/// Run e2fsprogs with the corpus's fixed time.
fn e2fsprogs(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .env("E2FSCK_TIME", EPOCH.to_string())
        .env("E2FSPROGS_FAKE_TIME", EPOCH.to_string());
    command
}

/// Run `debugfs -f` over `commands` and split its standard output per command. `debugfs` reports
/// a failed command on standard error, so any line there but its banner is a refusal.
fn debugfs(image: &Path, commands: &[String], scratch: &Path) -> Result<Vec<String>, String> {
    let script = scratch.join("commands");
    fs::write(&script, commands.join("\n") + "\n").unwrap();
    let out = e2fsprogs("debugfs")
        .arg("-f")
        .arg(&script)
        .arg(image)
        .output()
        .expect("debugfs runs");
    let errors = String::from_utf8_lossy(&out.stderr);
    if let Some(error) = errors
        .lines()
        .find(|l| !l.starts_with("debugfs ") && !l.trim().is_empty())
    {
        return Err(format!("debugfs: {error}"));
    }
    let mut parts: Vec<String> = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if line.starts_with("debugfs: ") {
            parts.push(String::new());
        } else if let Some(last) = parts.last_mut() {
            last.push_str(line);
            last.push('\n');
        }
    }
    Ok(parts)
}

/// Read every name in [`NAMES`] back with `debugfs`: which exist (from `ls -p /`), their
/// attributes (`ea_list`), and their bytes (`dump`, `ea_get`).
fn read_back(path: &Path, scratch: &Path) -> Result<State, String> {
    let listing = debugfs(path, &["ls -p /".into()], scratch)?;
    let present: Vec<&str> = listing
        .first()
        .map(String::as_str)
        .unwrap_or("")
        .lines()
        .filter_map(|l| l.split('/').nth(5))
        .collect();
    let names: Vec<&str> = NAMES
        .iter()
        .copied()
        .filter(|n| present.contains(n))
        .collect();
    let lists: Vec<String> = names.iter().map(|n| format!("ea_list /{n}")).collect();
    let listed = debugfs(path, &lists, scratch)?;
    let mut commands = Vec::new();
    let mut files = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let data = scratch.join(format!("data-{i}"));
        let _ = fs::remove_file(&data);
        commands.push(format!("dump /{name} {}", data.display()));
        let mut attributes = Vec::new();
        for line in listed.get(i).map(String::as_str).unwrap_or("").lines() {
            if let Some(rest) = line.strip_prefix("  ")
                && let Some((attribute, _)) = rest.split_once(" (")
            {
                let file = scratch.join(format!("attribute-{i}-{}", attributes.len()));
                let _ = fs::remove_file(&file);
                commands.push(format!("ea_get -f {} /{name} {attribute}", file.display()));
                attributes.push((attribute.to_string(), file));
            } else if !line.starts_with("Extended attributes:") && !line.trim().is_empty() {
                return Err(format!("debugfs ea_list /{name}: {line}"));
            }
        }
        files.push((name, data, attributes));
    }
    debugfs(path, &commands, scratch)?;
    let mut state = vec![None; NAMES.len()];
    for (name, data, attributes) in files {
        let bytes = fs::read(&data).map_err(|_| format!("debugfs dump /{name} wrote nothing"))?;
        let mut values = Vec::new();
        for (attribute, file) in attributes {
            let value = fs::read(&file)
                .map_err(|_| format!("debugfs ea_get /{name} {attribute} wrote nothing"))?;
            values.push((attribute, value));
        }
        values.sort();
        let slot = NAMES.iter().position(|n| n == name).unwrap();
        state[slot] = Some((bytes, values));
    }
    Ok(state)
}

/// Judge one damaged image: replay, check, read back.
fn judge(image: &[u8], scratch: &Path) -> Verdict {
    let path = scratch.join("image");
    write_sparse(&path, image);
    // The replay and the full check, as the kernel's replay and a boot-time check do them. It exits
    // 1 after any change, and a crashed volume always changes: a mount marked it not clean, and the
    // check marks it clean again without a message. So a problem is a message, and an exit of 4 or
    // more is a volume it could not repair.
    let repair = e2fsprogs("e2fsck")
        .arg("-fy")
        .arg(&path)
        .output()
        .expect("e2fsck runs");
    let code = repair.status.code().unwrap_or(-1);
    let problems = repairs(&repair.stdout);
    if code > 1 || !problems.is_empty() {
        return Verdict::Refused(format!("e2fsck -fy exit {code}: {problems}"));
    }
    // The judge: a read-only check of the repaired volume must find nothing.
    let check = e2fsprogs("e2fsck")
        .arg("-fn")
        .arg(&path)
        .output()
        .expect("e2fsck runs");
    if !check.status.success() {
        return Verdict::Refused(format!("e2fsck -fn exit {:?}", check.status.code()));
    }
    match read_back(&path, scratch) {
        Ok(state) => Verdict::Clean(state),
        Err(why) => Verdict::Refused(why),
    }
}

/// The problems an `e2fsck -fy` run reported: every line of its output but the version, the pass
/// headings, the journal recovery, the orphan cleanup, the modified banner and the summary. Empty
/// when it found none. The orphan cleanup finishes a truncate or a delete the crash interrupted,
/// as a kernel mount does before it serves anything, so it is recovery and not a repair.
fn repairs(stdout: &[u8]) -> String {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter(|l| {
            !l.starts_with("e2fsck ")
                && !l.starts_with("Pass ")
                && !(l.contains(" files (") && l.ends_with(" blocks"))
                && !l.contains("recovering journal")
                && !l.starts_with("Truncating orphaned inode ")
                && !l.starts_with("Clearing orphaned inode ")
                && !l.contains("FILE SYSTEM WAS MODIFIED")
                && !l.trim().is_empty()
        })
        .take(4)
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Write `image` as a sparse file: zero blocks are holes, so a mostly empty image costs little.
fn write_sparse(path: &Path, image: &[u8]) {
    let _ = fs::remove_file(path);
    let file = File::create(path).unwrap();
    file.set_len(image.len() as u64).unwrap();
    for (i, block) in image.chunks(BLOCK).enumerate() {
        if block.iter().any(|&b| b != 0) {
            file.write_all_at(block, (i * BLOCK) as u64).unwrap();
        }
    }
}

/// One fault point: its name in a `FAIL` line, and how to build its image.
struct Point {
    label: String,
    kind: PointKind,
}

enum PointKind {
    Damage(Damage),
    Reorder(Vec<usize>, usize),
}

/// Judge every point on every core, in order of the points.
fn judge_all(
    pristine: &[u8],
    writes: &[Write],
    points: &[Point],
    work: &Path,
    tag: &str,
) -> Vec<Verdict> {
    let next = AtomicUsize::new(0);
    let verdicts = Mutex::new(vec![None; points.len()]);
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|scope| {
        for worker in 0..workers {
            let scratch: PathBuf = work.join(format!("{tag}-worker-{worker}"));
            let (next, verdicts) = (&next, &verdicts);
            scope.spawn(move || {
                fs::create_dir_all(&scratch).unwrap();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(point) = points.get(i) else { break };
                    let image = match &point.kind {
                        PointKind::Damage(damage) => damaged_image(pristine, writes, *damage),
                        PointKind::Reorder(order, landed) => {
                            reordered_image(pristine, writes, order, *landed)
                        }
                    };
                    let verdict = judge(&image, &scratch);
                    verdicts.lock().unwrap()[i] = Some(verdict);
                }
                let _ = fs::remove_dir_all(&scratch);
            });
        }
    });
    verdicts
        .into_inner()
        .unwrap()
        .into_iter()
        .map(Option::unwrap)
        .collect()
}

/// Keep a point in `quick` mode: one in [`QUICK_STRIDE`], chosen by a fixed seed per sweep.
fn kept(quick: bool, sweep: &str, index: usize) -> bool {
    if !quick {
        return true;
    }
    let mut x = (index as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ sweep
            .bytes()
            .fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
    x ^= x >> 29;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 32;
    x.is_multiple_of(QUICK_STRIDE as u64)
}

/// The counts of one sweep, and the points that broke its assertion.
struct Tally {
    real: usize,
    /// Of `real`, the overwrites caught in place.
    in_place: usize,
    refused: usize,
    wrong: usize,
    failures: Vec<String>,
}

/// How `state` differs from the prefix state it is closest to, for a `FAIL` line.
fn nearest(state: &State, states: &[State]) -> String {
    let differences = |s: &State| -> Vec<String> {
        let mut out = Vec::new();
        for ((name, got), want) in NAMES.iter().zip(state).zip(s) {
            match (got, want) {
                (None, None) => {}
                (Some(_), None) => out.push(format!("{name} exists")),
                (None, Some(_)) => out.push(format!("{name} is missing")),
                (Some((bytes, attributes)), Some((want_bytes, want_attributes))) => {
                    if bytes != want_bytes {
                        let at = bytes.iter().zip(want_bytes).position(|(a, b)| a != b);
                        out.push(format!(
                            "{name} holds {} bytes, not {}, first differing at {at:?}",
                            bytes.len(),
                            want_bytes.len()
                        ));
                    }
                    if attributes != want_attributes {
                        let names: Vec<&str> = attributes.iter().map(|(n, _)| n.as_str()).collect();
                        out.push(format!("{name} has attributes {names:?}"));
                    }
                }
            }
        }
        out
    };
    let (p, d) = states
        .iter()
        .enumerate()
        .map(|(p, s)| (p, differences(s)))
        .min_by_key(|(_, d)| d.len())
        .unwrap();
    format!("nearest S({p}): {}", d.join("; "))
}

fn tally(points: &[Point], verdicts: &[Verdict], model: &Model, must_be_real: bool) -> Tally {
    let mut t = Tally {
        real: 0,
        in_place: 0,
        refused: 0,
        wrong: 0,
        failures: Vec::new(),
    };
    for (point, verdict) in points.iter().zip(verdicts) {
        let failure = match verdict {
            Verdict::Refused(why) => {
                t.refused += 1;
                Some(format!("{}: refused: {why}", point.label))
            }
            Verdict::Clean(state) => match model.place(state) {
                Some((_, caught)) => {
                    t.real += 1;
                    t.in_place += usize::from(caught);
                    None
                }
                None => {
                    t.wrong += 1;
                    Some(format!(
                        "{}: clean, and a state no prefix of the workload produces ({})",
                        point.label,
                        nearest(state, &model.states)
                    ))
                }
            },
        };
        if must_be_real && let Some(failure) = failure {
            t.failures.push(failure);
        }
    }
    t
}

/// The arguments: the work directory, whether the run is `quick`, and the expected file if given.
fn arguments() -> (PathBuf, bool, Option<PathBuf>) {
    let args: Vec<String> = std::env::args().collect();
    match args.as_slice() {
        [_, work, mode, rest @ ..] if (mode == "full" || mode == "quick") && rest.len() <= 1 => (
            PathBuf::from(work),
            mode == "quick",
            rest.first().map(PathBuf::from),
        ),
        _ => {
            eprintln!("usage: ext4_oracle_crash <work-directory> <full|quick> [<expected-file>]");
            std::process::exit(64);
        }
    }
}

/// The debugging aids the module documentation describes: the cut images
/// `EXT4_ORACLE_CRASH_CUT` names, and the write log `EXT4_ORACLE_CRASH_LOG` asks for.
fn debugging_aids(run: &Recorded, work: &Path) {
    if let Some(cut) = std::env::var_os("EXT4_ORACLE_CRASH_CUT") {
        for landed in cut.to_str().unwrap().split(',') {
            let landed: usize = landed.parse().unwrap();
            let image = damaged_image(&run.pristine, &run.writes, Damage::Cut { landed });
            write_sparse(&work.join(format!("cut-{landed}.img")), &image);
        }
    }
    if std::env::var_os("EXT4_ORACLE_CRASH_LOG").is_some() {
        for (i, w) in run.writes.iter().enumerate() {
            let flush = if run.flushes.contains(&(i + 1)) {
                " flush"
            } else {
                ""
            };
            eprintln!("write {} block {}{flush}", i + 1, w.block);
        }
    }
}

/// The power cut, at every write. The full sweep also asserts that recovery never moves
/// backwards and that the last cut holds the whole workload.
fn power_cut(run: &Recorded, work: &Path, quick: bool) -> (usize, Tally) {
    let n = run.writes.len();
    let points: Vec<Point> = (1..=n)
        .filter(|&landed| kept(quick, "power-cut", landed))
        .map(|landed| Point {
            label: format!("cut after write {landed} of {n}"),
            kind: PointKind::Damage(Damage::Cut { landed }),
        })
        .collect();
    let verdicts = judge_all(&run.pristine, &run.writes, &points, work, "power-cut");
    let mut t = tally(&points, &verdicts, &run.model, true);
    if quick {
        return (points.len(), t);
    }
    let mut last = 0;
    for (point, verdict) in points.iter().zip(&verdicts) {
        if let Verdict::Clean(state) = verdict
            && let Some((p, _)) = run.model.place(state)
        {
            if p < last {
                t.failures.push(format!(
                    "{}: recovered S({p}) after S({last}), backwards",
                    point.label
                ));
            }
            last = p;
        }
    }
    if last != run.model.states.len() - 1 {
        t.failures.push(format!(
            "with every write landed the volume holds S({last}), not the whole workload"
        ));
    }
    (points.len(), t)
}

/// The torn cut, at four tear offsets.
fn torn_cut(run: &Recorded, work: &Path, quick: bool) -> (usize, Tally) {
    let n = run.writes.len();
    let mut points = Vec::new();
    for bytes in [8usize, 512, BLOCK / 2, BLOCK - 8] {
        for landed in 1..=n {
            if kept(quick, "torn-cut", bytes * n + landed) {
                points.push(Point {
                    label: format!("cut tearing write {landed} of {n} at {bytes} bytes"),
                    kind: PointKind::Damage(Damage::TornCut { landed, bytes }),
                });
            }
        }
    }
    let verdicts = judge_all(&run.pristine, &run.writes, &points, work, "torn-cut");
    (points.len(), tally(&points, &verdicts, &run.model, true))
}

/// Reordering inside each interval between two flushes, [`ORDERS`] seeded orders each.
fn reorder(run: &Recorded, work: &Path, quick: bool) -> (usize, Tally) {
    let mut points = Vec::new();
    let orders = if quick { 1 } else { ORDERS };
    for (number, interval) in intervals(run.writes.len(), &run.flushes)
        .into_iter()
        .enumerate()
    {
        if interval.len() < 2 {
            continue;
        }
        for k in 0..orders {
            let seed = number as u64 * ORDERS + k;
            let order = sampled_order(&run.writes, interval.clone(), seed);
            for landed in 1..interval.len() {
                points.push(Point {
                    label: format!(
                        "interval {}..{} order seed {seed}, {landed} of {} landed",
                        interval.start + 1,
                        interval.end,
                        interval.len()
                    ),
                    kind: PointKind::Reorder(order.clone(), landed),
                });
            }
        }
    }
    let verdicts = judge_all(&run.pristine, &run.writes, &points, work, "reorder");
    (points.len(), tally(&points, &verdicts, &run.model, true))
}

/// The lying device: no assertion on its buckets, which ext4 cannot hold at zero.
fn lying(run: &Recorded, work: &Path, quick: bool) -> (usize, Tally) {
    let mut points = Vec::new();
    for index in 1..=run.writes.len() {
        let dropped = Damage::Dropped { index };
        let torn = Damage::Torn {
            index,
            bytes: BLOCK / 2,
        };
        for (damage, key) in [(dropped, 2 * index), (torn, 2 * index + 1)] {
            if kept(quick, "lying", key) {
                points.push(Point {
                    label: format!("{damage:?}"),
                    kind: PointKind::Damage(damage),
                });
            }
        }
    }
    let verdicts = judge_all(&run.pristine, &run.writes, &points, work, "lying");
    for (point, verdict) in points.iter().zip(&verdicts) {
        if let Verdict::Clean(state) = verdict
            && run.model.place(state).is_none()
        {
            eprintln!(
                "lying: silently wrong: {} ({})",
                point.label,
                nearest(state, &run.model.states)
            );
        }
    }
    (points.len(), tally(&points, &verdicts, &run.model, false))
}

/// The control: the power-cut sweep on a volume with no journal, which must lose something.
fn control(work: &Path, quick: bool) -> (usize, Tally) {
    let run = record(make_image(work, false));
    let n = run.writes.len();
    let points: Vec<Point> = (1..=n)
        .filter(|&landed| kept(quick, "control", landed))
        .map(|landed| Point {
            label: format!("no-journal cut after write {landed} of {n}"),
            kind: PointKind::Damage(Damage::Cut { landed }),
        })
        .collect();
    let verdicts = judge_all(&run.pristine, &run.writes, &points, work, "control");
    let mut t = tally(&points, &verdicts, &run.model, false);
    if t.refused + t.wrong == 0 {
        t.failures.push(format!(
            "without a journal every one of {} cuts recovered a real state: the injector is doing nothing",
            points.len()
        ));
    }
    (points.len(), t)
}

/// Hold the printed lines to the expected file, ignoring its comments and blank lines; exit 1 on
/// any difference, naming each line on one side only.
fn compare(lines: &[String], expected: &Path) {
    let text = fs::read_to_string(expected).expect("the expected file reads");
    let want: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .collect();
    let got: Vec<&str> = lines.iter().map(String::as_str).collect();
    if got == want {
        return;
    }
    for line in want.iter().filter(|l| !got.contains(l)) {
        println!("expected, not seen:\t{line}");
    }
    for line in got.iter().filter(|l| !want.contains(l)) {
        println!("seen, not expected:\t{line}");
    }
    println!(
        "ext4_oracle_crash: the sweeps differ from {}",
        expected.display()
    );
    std::process::exit(1);
}

fn main() {
    ext4_oracle_manifest::crc32c_path::select();
    let (work, quick, expected) = arguments();
    fs::create_dir_all(&work).unwrap();
    let run = record(make_image(&work, true));
    debugging_aids(&run, &work);
    eprintln!(
        "ext4_oracle_crash: {} writes, {} flushes, {} states",
        run.writes.len(),
        run.flushes.len(),
        run.model.states.len()
    );

    let sweeps = [
        ("power-cut", power_cut(&run, &work, quick)),
        ("torn-cut", torn_cut(&run, &work, quick)),
        ("reorder", reorder(&run, &work, quick)),
        ("lying", lying(&run, &work, quick)),
        ("control", control(&work, quick)),
    ];
    let mut lines: Vec<String> = Vec::new();
    for (sweep, (points, t)) in sweeps {
        lines.push(format!(
            "{sweep}\t{points}\t{}\t{}\t{}\t{}",
            t.real, t.in_place, t.refused, t.wrong
        ));
        lines.extend(t.failures.iter().map(|f| format!("FAIL\t{sweep}\t{f}")));
    }
    for line in &lines {
        println!("{line}");
    }
    match expected {
        Some(expected) => compare(&lines, &expected),
        None => std::process::exit(i32::from(lines.iter().any(|l| l.starts_with("FAIL\t")))),
    }
}
