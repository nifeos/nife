//! The maturity workloads, written once as data: the guest runs them through Linux system calls or
//! through `rsext4`, and the host derives from the same lists every state a crash may leave.
//!
//! Every file's contents are made of 512-byte sectors that name themselves: a magic, a tag, the
//! file block and the sector within it, then bytes derived from those. A reader can then say of
//! every sector it reads which write put it there, or that no write did (a stale, misplaced or
//! shifted sector), without the model holding any file's bytes.
//!
//! A workload is one or more writer groups. Each owns the files whose names start with its prefix
//! and runs its own sequence of operations; the groups of a concurrent workload run at once. A
//! crash state is real if every group's files are a state that group's sequence passes through:
//! after some prefix of its operations, or inside one write of it (see [`Group::allows`]).
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-ext4-maturity. calef names files.

use std::collections::BTreeMap;

/// A file block, the unit every write here is made of.
pub(crate) const BLOCK: u64 = 4096;
/// A sector, the unit a device may tear a block at.
pub(crate) const SECTOR: usize = 512;
const SECTORS: usize = BLOCK as usize / SECTOR;

/// The sector tag of a sector of zeros, and of one no write of the workload produced.
pub(crate) const ZERO: u32 = 0;
pub(crate) const UNKNOWN: u32 = u32::MAX;

const MAGIC: &[u8; 4] = b"MT97";

/// Sector `sector` of file block `block` as the write tagged `tag` lays it down.
pub(crate) fn sector_bytes(tag: u32, block: u64, sector: usize, out: &mut [u8]) {
    out[..4].copy_from_slice(MAGIC);
    out[4..8].copy_from_slice(&tag.to_le_bytes());
    out[8..16].copy_from_slice(&block.to_le_bytes());
    out[16] = sector as u8;
    let mut x = 0x9e37_79b9_7f4a_7c15u64 ^ u64::from(tag) ^ block.rotate_left(17) ^ sector as u64;
    for b in out[17..SECTOR].iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
}

/// File block `block` as the write tagged `tag` lays it down.
pub(crate) fn block_bytes(tag: u32, block: u64, out: &mut [u8]) {
    for s in 0..SECTORS {
        sector_bytes(tag, block, s, &mut out[s * SECTOR..(s + 1) * SECTOR]);
    }
}

/// Which write laid down each sector of `data`, read at file block `block`.
pub(crate) fn decode(block: u64, data: &[u8]) -> [u32; SECTORS] {
    let mut out = [UNKNOWN; SECTORS];
    let mut want = [0u8; SECTOR];
    for (s, tag) in out.iter_mut().enumerate() {
        let got = &data[s * SECTOR..(s + 1) * SECTOR];
        if got.iter().all(|&b| b == 0) {
            *tag = ZERO;
        } else if &got[..4] == MAGIC {
            let t = u32::from_le_bytes(got[4..8].try_into().unwrap());
            sector_bytes(t, block, s, &mut want);
            if got == want {
                *tag = t;
            }
        }
    }
    out
}

/// One operation of a writer group.
#[derive(Clone, Debug)]
pub(crate) enum Op {
    /// Create the empty regular file `name`, mode 0644.
    Create { name: String },
    /// Write `count` blocks tagged `tag` at file block `block` of `name`.
    Write {
        name: String,
        block: u64,
        count: u64,
        tag: u32,
    },
    /// Set the size of `name` to `blocks` blocks, shrinking or leaving a hole.
    Truncate { name: String, blocks: u64 },
    /// Rename `from` over `to`, replacing it if it exists.
    Rename { from: String, to: String },
    /// Remove the name `name`, and the file with it.
    Unlink { name: String },
    /// Make `name` durable: `fsync` on Linux.
    Fsync { name: String },
    /// Make everything durable: `sync` on Linux.
    Sync,
}

/// The five maturity workloads, by the name the guest knows them.
pub(crate) const WORKLOADS: [&str; 5] = ["delalloc", "concurrent", "sparse", "enospc", "journal"];

/// The writers of the concurrent workload.
pub(crate) const WRITERS: usize = 6;

/// The blocks each file of the fill phase asks for.
pub(crate) const FILL_BLOCKS: u64 = 64;

/// A group's operations, with tags drawn from one counter so no two writes share one.
struct Builder {
    prefix: String,
    ops: Vec<Op>,
    tag: u32,
}

impl Builder {
    fn new(group: usize) -> Builder {
        Builder {
            prefix: format!("g{group}-"),
            ops: Vec::new(),
            tag: (group as u32 + 1) << 20,
        }
    }
    fn n(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }
    fn create(&mut self, name: &str) {
        self.ops.push(Op::Create { name: self.n(name) });
    }
    fn write(&mut self, name: &str, block: u64, count: u64) {
        self.tag += 1;
        self.ops.push(Op::Write {
            name: self.n(name),
            block,
            count,
            tag: self.tag,
        });
    }
    fn truncate(&mut self, name: &str, blocks: u64) {
        self.ops.push(Op::Truncate {
            name: self.n(name),
            blocks,
        });
    }
    fn rename(&mut self, from: &str, to: &str) {
        self.ops.push(Op::Rename {
            from: self.n(from),
            to: self.n(to),
        });
    }
    fn unlink(&mut self, name: &str) {
        self.ops.push(Op::Unlink { name: self.n(name) });
    }
    fn fsync(&mut self, name: &str) {
        self.ops.push(Op::Fsync { name: self.n(name) });
    }
    fn sync(&mut self) {
        self.ops.push(Op::Sync);
    }
}

/// How the fill phase of `enospc` ended: the files it made whole, and the blocks the last one got
/// before the device was full (`None` if its create was refused).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fill {
    pub(crate) whole: usize,
    pub(crate) last: Option<u64>,
}

/// The files a 4 GiB boundary is about: block 1,048,576 starts at byte 4 GiB.
const FOUR_GIBIBYTES_BLOCK: u64 = (4 << 30) / BLOCK;

/// The groups of `workload`. `enospc` needs the fill phase's outcome; without it, its group holds
/// only the operations up to the fill.
pub(crate) fn groups(workload: &str, fill: Option<Fill>) -> Vec<Vec<Op>> {
    match workload {
        // Delayed allocation: replace a file by writing a new one and renaming it over the old,
        // with no fsync before the rename, then appends, an overwrite and a shrink, each made
        // durable only by the `sync` after it.
        "delalloc" => {
            let mut b = Builder::new(0);
            b.create("target");
            b.write("target", 0, 16);
            b.fsync("target");
            for i in 0..4 {
                b.create("tmp");
                b.write("tmp", 0, 8 + 4 * i);
                b.rename("tmp", "target");
                b.sync();
            }
            b.write("target", 20, 4);
            b.sync();
            b.write("target", 5, 2);
            b.sync();
            b.truncate("target", 6);
            b.sync();
            b.write("target", 6, 10);
            b.sync();
            vec![b.ops]
        }
        // Writers at once, each appending to and overwriting its own file with an fsync after
        // every write, then replacing it by a rename.
        "concurrent" => (0..WRITERS)
            .map(|g| {
                let mut b = Builder::new(g);
                b.create("log");
                for r in 0..6 {
                    b.write("log", r * 4, 4);
                    b.fsync("log");
                    b.write("log", 0, 1);
                    b.fsync("log");
                }
                b.create("tmp");
                b.write("tmp", 0, 8);
                b.fsync("tmp");
                b.rename("tmp", "log");
                b.sync();
                b.ops
            })
            .collect(),
        // Files past 4 GiB: a sparse file with blocks on both sides of the boundary, one far past
        // it, holes, and shrinks that cut through them.
        "sparse" => {
            let mut b = Builder::new(0);
            b.create("huge");
            b.truncate("huge", 5 * (1 << 30) / BLOCK);
            b.sync();
            b.write("huge", FOUR_GIBIBYTES_BLOCK - 1, 2);
            b.fsync("huge");
            b.write("huge", FOUR_GIBIBYTES_BLOCK + 151_424, 3);
            b.fsync("huge");
            b.write("huge", 0, 2);
            b.fsync("huge");
            b.create("far");
            b.write("far", 300, 2);
            b.fsync("far");
            b.write("far", 5_000_000, 1);
            b.fsync("far");
            b.truncate("huge", FOUR_GIBIBYTES_BLOCK + 1);
            b.sync();
            b.truncate("far", 100);
            b.sync();
            b.write("huge", FOUR_GIBIBYTES_BLOCK, 1);
            b.fsync("huge");
            vec![b.ops]
        }
        // A full disk: files of 64 blocks until the device is full, then half of them removed,
        // a new file written and an old one overwritten.
        "enospc" => enospc(fill),
        // A long-running journal: hundreds of small transactions, enough to wrap the journal
        // around more than once, mixing overwrites, creates and removes.
        "journal" => {
            let mut b = Builder::new(0);
            for i in 0..10 {
                b.create(&format!("j{i}"));
            }
            for i in 0..400u64 {
                let name = format!("j{}", i % 10);
                b.write(&name, (i / 10) % 4, 1);
                b.fsync(&name);
                if i % 40 == 39 {
                    let k = format!("j{}", (i / 40) % 10);
                    b.unlink(&k);
                    b.create(&k);
                    b.sync();
                }
            }
            vec![b.ops]
        }
        _ => panic!("unknown workload {workload}"),
    }
}

/// The full-disk workload, sized by the fill the recording guest reached.
fn enospc(fill: Option<Fill>) -> Vec<Vec<Op>> {
    let mut b = Builder::new(0);
    let Some(fill) = fill else {
        return vec![b.ops];
    };
    for i in 0..fill.whole {
        b.create(&format!("f{i:03}"));
        b.write(&format!("f{i:03}"), 0, FILL_BLOCKS);
        b.fsync(&format!("f{i:03}"));
    }
    if let Some(last) = fill.last {
        let name = format!("f{:03}", fill.whole);
        b.create(&name);
        if last > 0 {
            b.write(&name, 0, last);
        }
        b.fsync(&name);
    }
    for i in (0..fill.whole).step_by(2) {
        b.unlink(&format!("f{i:03}"));
    }
    b.sync();
    b.create("after");
    b.write("after", 0, 32);
    b.fsync("after");
    // The last whole file the removals kept: an odd one.
    if fill.whole > 1 {
        let kept = format!("f{:03}", (fill.whole - 2) | 1);
        b.write(&kept, 0, 1);
        b.fsync(&kept);
    }
    vec![b.ops]
}

/// The bytes the workload asks to write, for write amplification.
pub(crate) fn total_user_bytes(groups: &[Vec<Op>]) -> u64 {
    groups
        .iter()
        .flatten()
        .map(|op| match op {
            Op::Write { count, .. } => count * BLOCK,
            _ => 0,
        })
        .sum()
}

/// One file as a reader sees it: its size, and the sector tags of every block that is not all
/// zeros.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct File {
    pub(crate) size: u64,
    pub(crate) blocks: BTreeMap<u64, [u32; SECTORS]>,
}

/// Every regular file, by name.
pub(crate) type State = BTreeMap<String, File>;

/// One file as the model holds it: its size and the tag of each written block.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct Model {
    size: u64,
    blocks: BTreeMap<u64, u32>,
}

impl Model {
    fn tag(&self, block: u64) -> u32 {
        if block * BLOCK >= self.size {
            ZERO
        } else {
            self.blocks.get(&block).copied().unwrap_or(ZERO)
        }
    }

    fn seen(&self) -> File {
        File {
            size: self.size,
            blocks: self
                .blocks
                .iter()
                .filter(|(b, _)| **b * BLOCK < self.size)
                .map(|(b, t)| (*b, [*t; SECTORS]))
                .collect(),
        }
    }
}

/// A group's sequence of states: `states[p]` after its first `p` operations.
pub(crate) struct Group {
    states: Vec<BTreeMap<String, Model>>,
    ops: Vec<Op>,
    seen: Vec<State>,
}

impl Group {
    pub(crate) fn new(ops: &[Op]) -> Group {
        let mut now: BTreeMap<String, Model> = BTreeMap::new();
        let mut states = vec![now.clone()];
        for op in ops {
            match op {
                Op::Create { name } => {
                    assert!(now.insert(name.clone(), Model::default()).is_none());
                }
                Op::Write {
                    name,
                    block,
                    count,
                    tag,
                } => {
                    let m = now.get_mut(name).unwrap();
                    for b in *block..block + count {
                        m.blocks.insert(b, *tag);
                    }
                    m.size = m.size.max((block + count) * BLOCK);
                }
                Op::Truncate { name, blocks } => {
                    let m = now.get_mut(name).unwrap();
                    m.size = blocks * BLOCK;
                    m.blocks.retain(|b, _| *b < *blocks);
                }
                Op::Rename { from, to } => {
                    let m = now.remove(from).unwrap();
                    now.insert(to.clone(), m);
                }
                Op::Unlink { name } => {
                    now.remove(name).unwrap();
                }
                Op::Fsync { .. } | Op::Sync => {}
            }
            states.push(now.clone());
        }
        let seen = states
            .iter()
            .map(|s| s.iter().map(|(n, m)| (n.clone(), m.seen())).collect())
            .collect();
        Group {
            states,
            ops: ops.to_vec(),
            seen,
        }
    }

    /// Where `got` (this group's files as read) falls in the sequence: the `p` of the state it is
    /// or grows from, and whether it is a write caught in flight.
    ///
    /// A write caught in flight leaves its file between the old state and the new: each sector of
    /// a block it writes holds the old or the new tag; blocks it does not write keep the old tags;
    /// the size is between the old and the new. Below the old size that is all; above it, every
    /// sector must hold the new tag, except that one block may end in zeros (the block the cut
    /// tore) and, once the size is the new one, any block may be all zeros (allocated, not yet
    /// written: with delayed allocation the commit that carries the new size and the new
    /// unwritten extents can land before the data, and an unwritten extent reads as zeros). Old bytes, or tags other than the new one,
    /// anywhere else above the old size are data nobody wrote there.
    pub(crate) fn place(&self, got: &State) -> Option<(usize, bool)> {
        if let Some(p) = self.seen.iter().position(|s| s == got) {
            return Some((p, false));
        }
        for (p, op) in self.ops.iter().enumerate() {
            let Op::Write {
                name,
                block,
                count,
                tag,
            } = op
            else {
                continue;
            };
            let before = &self.seen[p];
            let after = &self.seen[p + 1];
            if got.keys().ne(after.keys()) {
                continue;
            }
            if got
                .iter()
                .any(|(n, f)| n != name && before.get(n) != Some(f))
            {
                continue;
            }
            let old = &self.states[p][name];
            let file = &got[name];
            let new_size = self.states[p + 1][name].size;
            if file.size < old.size.min(new_size) || file.size > old.size.max(new_size) {
                continue;
            }
            if in_flight(
                file,
                old,
                *block..block + count,
                *tag,
                file.size == new_size,
            ) {
                return Some((p, true));
            }
        }
        None
    }

    /// The state after some operation that the files as read are closest to, for a report line.
    /// Closeness is the number of files that differ, then the number of blocks and bytes of size
    /// that differ, so equal counts of files no longer name the first state every time.
    pub(crate) fn nearest(&self, got: &State) -> String {
        let (p, d, _) = self
            .seen
            .iter()
            .enumerate()
            .map(|(p, s)| (p, differences(got, s), distance(got, s)))
            .min_by_key(|(_, d, apart)| (d.len(), *apart))
            .unwrap();
        format!("nearest state after {p} operations: {}", d.join("; "))
    }
}

/// How far `got` is from `want`: per file, the blocks whose tags differ plus the difference in
/// size in blocks, and every file only one of them holds counts as its whole size in blocks.
fn distance(got: &State, want: &State) -> u64 {
    let blocks = |f: &File| f.size.div_ceil(BLOCK);
    let mut apart = 0;
    for (name, f) in got {
        match want.get(name) {
            None => apart += blocks(f) + 1,
            Some(w) => {
                let all: std::collections::BTreeSet<u64> =
                    f.blocks.keys().chain(w.blocks.keys()).copied().collect();
                apart += all
                    .iter()
                    .filter(|b| f.blocks.get(b) != w.blocks.get(b))
                    .count() as u64;
                apart += blocks(f).abs_diff(blocks(w));
            }
        }
    }
    for (name, w) in want {
        if !got.contains_key(name) {
            apart += blocks(w) + 1;
        }
    }
    apart
}

fn in_flight(
    file: &File,
    old: &Model,
    range: std::ops::Range<u64>,
    tag: u32,
    unwritten: bool,
) -> bool {
    let mut torn = false;
    let last = file.size.div_ceil(BLOCK);
    let mut blocks: Vec<u64> = file.blocks.keys().copied().collect();
    blocks.extend(range.clone().filter(|b| *b < last));
    blocks.extend(old.blocks.keys().copied().filter(|b| *b < last));
    blocks.sort_unstable();
    blocks.dedup();
    for b in blocks {
        let got = file.blocks.get(&b).copied().unwrap_or([ZERO; SECTORS]);
        let was = old.tag(b);
        if !range.contains(&b) {
            if got != [was; SECTORS] {
                return false;
            }
            continue;
        }
        if b * BLOCK < old.size {
            if got.iter().any(|t| *t != was && *t != tag) {
                return false;
            }
            continue;
        }
        if got == [tag; SECTORS] || (unwritten && got == [ZERO; SECTORS]) {
            continue;
        }
        let k = got.iter().take_while(|t| **t == tag).count();
        if torn || got[k..].iter().any(|t| *t != ZERO) {
            return false;
        }
        torn = true;
    }
    true
}

fn differences(got: &State, want: &State) -> Vec<String> {
    let mut out = Vec::new();
    for (name, f) in got {
        match want.get(name) {
            None => out.push(format!("{name} exists")),
            Some(w) if w == f => {}
            Some(w) => {
                let at = f
                    .blocks
                    .iter()
                    .find(|(b, t)| w.blocks.get(b) != Some(t))
                    .map(|(b, t)| format!("block {b} holds {t:x?}"))
                    .or_else(|| {
                        w.blocks
                            .keys()
                            .find(|b| !f.blocks.contains_key(b))
                            .map(|b| format!("block {b} is zeros"))
                    })
                    .unwrap_or_default();
                let size = if f.size == w.size {
                    String::new()
                } else {
                    format!(" is {} bytes, not {}", f.size, w.size)
                };
                out.push(format!(
                    "{name}{size}{}{at}",
                    if at.is_empty() || size.is_empty() {
                        " "
                    } else {
                        ", "
                    }
                ));
            }
        }
    }
    for name in want.keys().filter(|n| !got.contains_key(*n)) {
        out.push(format!("{name} is missing"));
    }
    out
}

/// One reported file as a report line's fields: `<size> <block>:<tags>;...`, with `-` for no
/// blocks and a block's tags one hexadecimal number when all its sectors agree.
pub(crate) fn format_file(f: &File) -> String {
    let blocks: Vec<String> = f
        .blocks
        .iter()
        .map(|(b, t)| {
            if t.iter().all(|x| *x == t[0]) {
                format!("{b}:{:x}", t[0])
            } else {
                let s: Vec<String> = t.iter().map(|x| format!("{x:x}")).collect();
                format!("{b}:{}", s.join(","))
            }
        })
        .collect();
    format!(
        "{} {}",
        f.size,
        if blocks.is_empty() {
            "-".to_string()
        } else {
            blocks.join(";")
        }
    )
}

pub(crate) fn parse_file(size: &str, blocks: &str) -> File {
    let mut f = File {
        size: size.parse().unwrap(),
        blocks: BTreeMap::new(),
    };
    if blocks != "-" {
        for entry in blocks.split(';') {
            let (b, t) = entry.split_once(':').unwrap();
            let tags: Vec<u32> = t
                .split(',')
                .map(|x| u32::from_str_radix(x, 16).unwrap())
                .collect();
            let tags: [u32; SECTORS] = if tags.len() == 1 {
                [tags[0]; SECTORS]
            } else {
                tags.try_into().unwrap()
            };
            f.blocks.insert(b.parse().unwrap(), tags);
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_decodes_to_its_tag_and_a_misplaced_one_does_not() {
        let mut data = vec![0u8; BLOCK as usize];
        block_bytes(7, 3, &mut data);
        assert_eq!(decode(3, &data), [7; SECTORS]);
        assert_eq!(decode(4, &data), [UNKNOWN; SECTORS]);
        data[SECTOR..].fill(0);
        assert_eq!(decode(3, &data)[..2], [7, ZERO]);
    }

    /// A group with one file that a write of eight blocks extends from nothing, as a log does.
    fn extending_group() -> Group {
        Group::new(&[
            Op::Create {
                name: "g0-log".into(),
            },
            Op::Write {
                name: "g0-log".into(),
                block: 0,
                count: 8,
                tag: 5,
            },
        ])
    }

    #[test]
    fn a_write_that_grew_a_file_may_read_zeros_where_it_is_not_yet_written() {
        let g = extending_group();
        // The commit with the new size landed; the data did not: the whole range reads as zeros.
        let mut got = g.seen[1].clone();
        got.get_mut("g0-log").unwrap().size = 8 * BLOCK;
        assert_eq!(g.place(&got), Some((1, true)));
        // A size short of the new one has no unwritten extents to explain the zeros.
        let mut short = g.seen[1].clone();
        short.get_mut("g0-log").unwrap().size = 4 * BLOCK;
        assert_eq!(g.place(&short), None);
        // The first four blocks landed, the next four did not.
        let log = got.get_mut("g0-log").unwrap();
        for b in 0..4 {
            log.blocks.insert(b, [5; SECTORS]);
        }
        assert_eq!(g.place(&got), Some((1, true)));
    }

    #[test]
    fn zeros_do_not_excuse_old_bytes_or_other_tags_past_the_old_size() {
        let g = extending_group();
        let mut got = g.seen[1].clone();
        let log = got.get_mut("g0-log").unwrap();
        log.size = 8 * BLOCK;
        log.blocks.insert(2, [9; SECTORS]);
        assert_eq!(g.place(&got), None);
    }

    #[test]
    fn nearest_does_not_name_the_first_state_for_every_tie() {
        let g = extending_group();
        // One block of the finished write is missing; the state after the write is one block
        // away, the state after the create is eight.
        let mut got = g.seen[2].clone();
        got.get_mut("g0-log").unwrap().blocks.remove(&3);
        let line = g.nearest(&got);
        assert!(
            line.starts_with("nearest state after 2 operations:"),
            "{line}"
        );
    }

    #[test]
    fn a_rename_over_a_half_written_file_is_not_a_state() {
        let ops = groups("delalloc", None).remove(0);
        let g = Group::new(&ops);
        // After the first rename and the sync that follows it (the same state).
        let mut got = g.seen[7].clone();
        assert_eq!(g.place(&got), Some((6, false)));
        // The first replacement landed with its data still zeros.
        let target = got.get_mut("g0-target").unwrap();
        target.blocks.clear();
        assert_eq!(g.place(&got), None);
    }
}
