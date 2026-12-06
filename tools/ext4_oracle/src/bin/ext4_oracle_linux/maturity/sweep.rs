//! The host side of the maturity sweeps: record each workload under each driver, damage the log
//! four ways, judge every damaged image in a fresh guest and again with `debugfs`, and time each
//! workload on a plain disk.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-ext4-maturity. calef names files.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use write_log_damage::{BLOCK, Damage, Write, damaged_image};

use super::super::host::{
    Guest, Log, ext4_journal_blocks, logged_disk, parse_log, raw_disk, sparse_file, write_sparse,
};
use super::work::{self, Fill, Group, State, WORKLOADS, decode, parse_file};

/// The drivers, by the name the guest knows them.
pub(crate) const DRIVERS: [&str; 3] = ["ext4", "ext4-nodelalloc", "rsext4"];

/// The volume: `ext4_oracle_crash`'s size, which gives the minimum journal of 1,024 blocks.
const VOLUME_BYTES: u64 = 16 << 20;
/// The dense-file disk: room for 4.5 GiB and the volume's own metadata.
const DENSE_BYTES: u64 = 8 << 30;
const JUDGE_SECONDS: u32 = 120;
const WORK_SECONDS: u32 = 900;
const DENSE_SECONDS: u32 = 3600;
/// The most points of one fault per workload and driver; past it, points are spread evenly over
/// the log, keeping every write to the journal's superblock and the write after it.
/// `MATURITY_POINTS` in the environment lowers it, for a quick look.
const POINTS_PER_FAULT: usize = 200;

fn points_per_fault() -> usize {
    std::env::var("MATURITY_POINTS")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(POINTS_PER_FAULT)
}

/// The four faults.
const FAULTS: [&str; 4] = ["power-cut", "torn", "dropped", "lying-flush"];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Lost {
    Data,
    Metadata,
    Journal,
}

impl Lost {
    fn name(self) -> &'static str {
        match self {
            Lost::Data => "file data",
            Lost::Metadata => "metadata",
            Lost::Journal => "journal",
        }
    }
}

/// One fault point: how to build its image, and the class of what it lost.
struct Point {
    fault: &'static str,
    label: String,
    damage: Fault,
    lost: Lost,
}

#[derive(Clone, Copy)]
enum Fault {
    Log(Damage),
    /// A flush that lied: the writes of the interval it closed never landed, those of the next
    /// interval did, and power went at the flush after.
    LyingFlush {
        start: usize,
        end: usize,
        next: usize,
    },
}

fn image(pristine: &[u8], writes: &[Write], fault: Fault) -> Vec<u8> {
    match fault {
        Fault::Log(d) => damaged_image(pristine, writes, d),
        Fault::LyingFlush { start, end, next } => {
            let mut out = pristine.to_vec();
            for w in writes[..start].iter().chain(&writes[end..next]) {
                let at = w.block as usize * BLOCK;
                out[at..at + BLOCK].copy_from_slice(&w.data);
            }
            out
        }
    }
}

/// `limit` of `candidates`, spread evenly, with up to half of them from `keep`.
fn sample(candidates: &[usize], keep: &BTreeSet<usize>, limit: usize) -> Vec<usize> {
    if candidates.len() <= limit {
        return candidates.to_vec();
    }
    // At most half the points go to the kept writes, spread evenly over them.
    let kept: Vec<usize> = candidates
        .iter()
        .filter(|c| keep.contains(c))
        .copied()
        .collect();
    let half = (limit / 2).max(1);
    let mut out: BTreeSet<usize> = if kept.len() <= half {
        kept.into_iter().collect()
    } else {
        (0..half).map(|k| kept[k * kept.len() / half]).collect()
    };
    let room = limit.saturating_sub(out.len()).max(1);
    for k in 0..room {
        out.insert(candidates[k * candidates.len() / room]);
    }
    out.into_iter().collect()
}

/// What each write holds: the journal, file data (a block of the workload's own sectors), or
/// metadata.
fn classify(writes: &[Write], journal: &HashSet<u64>) -> Vec<Lost> {
    writes
        .iter()
        .map(|w| {
            if journal.contains(&w.block) {
                Lost::Journal
            } else if &w.data[..4] == b"MT97" {
                Lost::Data
            } else {
                Lost::Metadata
            }
        })
        .collect()
}

fn journal_superblock(image: &Path) -> u64 {
    let out = Command::new("debugfs")
        .args(["-R", "bmap <8> 0"])
        .arg(image)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn points(log: &Log, lost: &[Lost], superblock: u64) -> Vec<Point> {
    let n = log.writes.len();
    let all: Vec<usize> = (1..=n).collect();
    let mut keep = BTreeSet::new();
    for (i, w) in log.writes.iter().enumerate() {
        if w.block == superblock {
            keep.insert(i + 1);
            keep.insert((i + 2).min(n));
        }
    }
    let chosen = sample(&all, &keep, points_per_fault());
    let mut out = Vec::new();
    for &i in &chosen {
        out.push(Point {
            fault: "power-cut",
            label: format!("cut after write {i} of {n}"),
            damage: Fault::Log(Damage::Cut { landed: i }),
            lost: lost[i - 1],
        });
        out.push(Point {
            fault: "torn",
            label: format!("cut tearing write {i} of {n} after 2048 bytes"),
            damage: Fault::Log(Damage::TornCut {
                landed: i,
                bytes: BLOCK / 2,
            }),
            lost: lost[i - 1],
        });
        out.push(Point {
            fault: "dropped",
            label: format!("write {i} of {n} dropped"),
            damage: Fault::Log(Damage::Dropped { index: i }),
            lost: lost[i - 1],
        });
    }
    let mut bounds: Vec<usize> = vec![0];
    for &f in &log.flushes {
        if f > *bounds.last().unwrap() {
            bounds.push(f);
        }
    }
    if *bounds.last().unwrap() < n {
        bounds.push(n);
    }
    let intervals: Vec<usize> = (1..bounds.len()).collect();
    for j in sample(&intervals, &BTreeSet::new(), points_per_fault()) {
        let (start, end) = (bounds[j - 1], bounds[j]);
        let next = bounds.get(j + 1).copied().unwrap_or(n);
        let class = lost[start..end].iter().copied().max().unwrap();
        out.push(Point {
            fault: "lying-flush",
            label: format!(
                "flush {j} lied: writes {}..={end} lost, to {next} landed",
                start + 1
            ),
            damage: Fault::LyingFlush { start, end, next },
            lost: class,
        });
    }
    out
}

/// What the judges made of one damaged image.
#[derive(Clone, Debug)]
enum Verdict {
    Clean(State),
    Refused {
        stage: &'static str,
        why: String,
        read: Option<State>,
    },
    None(String),
}

fn parse_verdict(lines: &[String]) -> (Verdict, bool) {
    if !lines.iter().any(|l| l == "JUDGED") {
        return (
            Verdict::None(lines.last().cloned().unwrap_or_default()),
            false,
        );
    }
    let klog: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.strip_prefix("KLOG "))
        .take(3)
        .collect();
    let klog = klog.join(" | ");
    let unmounted = lines.iter().any(|l| l == "UNMOUNT ok");
    if let Some(why) = lines.iter().find_map(|l| l.strip_prefix("MOUNT refused ")) {
        let why = format!("{why} ({klog})");
        return (
            Verdict::Refused {
                stage: "mount",
                why,
                read: None,
            },
            false,
        );
    }
    if let Some(why) = lines.iter().find_map(|l| l.strip_prefix("READ refused ")) {
        let why = format!("{why} ({klog})");
        return (
            Verdict::Refused {
                stage: "read",
                why,
                read: None,
            },
            unmounted,
        );
    }
    let mut state = State::new();
    for line in lines.iter().filter_map(|l| l.strip_prefix("FILE ")) {
        let w: Vec<&str> = line.split(' ').collect();
        state.insert(w[0].to_string(), parse_file(w[1], w[2]));
    }
    for name in lines.iter().filter_map(|l| l.strip_prefix("OTHER ")) {
        state.insert(format!("(not a file) {name}"), Default::default());
    }
    let check = lines
        .iter()
        .find_map(|l| l.strip_prefix("CHECK "))
        .unwrap_or("-1 no check");
    let (code, text) = check.split_once(' ').unwrap_or((check, ""));
    if code != "0" {
        let why = format!("exit {code}: {text}");
        return (
            Verdict::Refused {
                stage: "check",
                why,
                read: Some(state),
            },
            unmounted,
        );
    }
    (Verdict::Clean(state), unmounted)
}

/// Why `debugfs` refused to open an image, from its exit status and what it printed to standard
/// error, or `None` when it opened it. It does not always exit non-zero: an image whose bitmap
/// checksum does not match is reported ("while reading allocation bitmaps"), the open is dropped
/// ("Filesystem not open"), and the exit status is 0, with nothing on standard output. A reader
/// that took that for a directory with no names would read every such image as an empty file
/// system.
fn refused_open(success: bool, stderr: &str) -> Option<String> {
    let text = stderr.trim();
    let named = text.contains("Filesystem not open")
        || text.contains("while reading allocation bitmaps")
        || text.contains("checksum does not match")
        || text.contains("while trying to open");
    (!success || named).then(|| {
        if text.is_empty() {
            "debugfs exited with a failure".to_string()
        } else {
            text.replace('\n', " / ")
        }
    })
}

/// Run `debugfs` on `path`, with `-n` (no metadata checksum verification, `debugfs.8`) when
/// `lenient`. The refusal of the open, if any, comes back with the output.
fn run_debugfs(
    lenient: bool,
    arguments: &[&std::ffi::OsStr],
    path: &Path,
) -> (std::process::Output, Option<String>) {
    let mut command = Command::new("debugfs");
    if lenient {
        command.arg("-n");
    }
    let out = command.args(arguments).arg(path).output().unwrap();
    let refusal = refused_open(out.status.success(), &String::from_utf8_lossy(&out.stderr));
    (out, refusal)
}

/// What `debugfs` read from an image: the files, and, if plain `debugfs` refused to open it, why.
/// A refused image is read again with `-n`, so the readers are still compared on what the
/// kernel read; the refusal is reported on its own and is never taken for an empty file system.
struct DebugfsRead {
    state: State,
    refused: Option<String>,
}

/// The image's files as `debugfs` reads them, from its directory listing and each file's extent
/// tree, reading the blocks straight from the image: a reader that shares no code with the kernel.
/// An image `debugfs` cannot open even with `-n` is an `Err`.
fn debugfs_state(path: &Path) -> Result<DebugfsRead, String> {
    let list: [&std::ffi::OsStr; 2] = ["-R".as_ref(), "ls -p /".as_ref()];
    let (mut out, refused) = run_debugfs(false, &list, path);
    let lenient = refused.is_some();
    if lenient {
        let again;
        (again, _) = run_debugfs(true, &list, path);
        let retried = refused_open(
            again.status.success(),
            &String::from_utf8_lossy(&again.stderr),
        );
        if let Some(why) = retried {
            return Err(format!("not even with -n: {why}"));
        }
        out = again;
    }
    let mut files: Vec<(String, u64)> = Vec::new();
    let mut state = State::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let f: Vec<&str> = line.split('/').collect();
        if f.len() < 7 {
            continue;
        }
        let (mode, name, size) = (f[2], f[5], f[6]);
        if [".", "..", "lost+found"].contains(&name) {
            continue;
        }
        if mode.starts_with("10") {
            files.push((name.to_string(), size.parse().unwrap_or(0)));
        } else {
            state.insert(format!("(not a file) {name}"), Default::default());
        }
    }
    let script = path.with_extension("debugfs");
    let commands: String = files.iter().map(|(n, _)| format!("ex {n}\n")).collect();
    fs::write(&script, commands).unwrap();
    let (out, again) = run_debugfs(lenient, &["-f".as_ref(), script.as_os_str()], path);
    let _ = fs::remove_file(&script);
    if let Some(why) = again {
        return Err(format!("reading the extents: {why}"));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let image = File::open(path).unwrap();
    let mut sections = text.split("debugfs: ex ").skip(1);
    let mut data = vec![0u8; BLOCK];
    for (name, size) in files {
        let section = sections.next().ok_or("debugfs printed fewer files")?;
        let mut f = work::File {
            size,
            blocks: Default::default(),
        };
        for line in section.lines().skip(1) {
            let line = line.replace('/', " / ");
            let t: Vec<&str> = line.split_whitespace().collect();
            if t.len() < 13 || t[0] != t[2] || t[7] != "-" || t[10] != "-" {
                continue;
            }
            if t.get(13) == Some(&"Uninit") {
                continue;
            }
            let (logical, physical): (u64, u64) = (
                t[6].parse().map_err(|_| line.clone())?,
                t[9].parse().map_err(|_| line.clone())?,
            );
            let length: u64 = t[12].parse().map_err(|_| line.clone())?;
            for k in 0..length {
                let b = logical + k;
                if b * BLOCK as u64 >= size {
                    break;
                }
                image
                    .read_exact_at(&mut data, (physical + k) * BLOCK as u64)
                    .map_err(|e| format!("read block {}: {e}", physical + k))?;
                if b * (BLOCK as u64) + BLOCK as u64 > size {
                    data[(size - b * BLOCK as u64) as usize..].fill(0);
                }
                let tags = decode(b, &data);
                if tags.iter().any(|t| *t != work::ZERO) {
                    f.blocks.insert(b, tags);
                }
            }
        }
        state.insert(name, f);
    }
    Ok(DebugfsRead { state, refused })
}

/// Where a state read back falls: real (and whether in flight), or wrong with the reason.
fn place(state: &State, groups: &[Group]) -> Result<bool, String> {
    let mut caught = false;
    for name in state.keys() {
        let known = (0..groups.len()).any(|g| name.starts_with(&format!("g{g}-")));
        if !known {
            return Err(format!("{name} belongs to no writer"));
        }
    }
    for (g, group) in groups.iter().enumerate() {
        let prefix = format!("g{g}-");
        let mine: State = state
            .iter()
            .filter(|(n, _)| n.starts_with(&prefix))
            .map(|(n, f)| (n.clone(), f.clone()))
            .collect();
        match group.place(&mine) {
            Some((_, c)) => caught |= c,
            None => return Err(format!("writer {g}: {}", group.nearest(&mine))),
        }
    }
    Ok(caught)
}

#[derive(Default, Clone)]
struct Tally {
    points: usize,
    real: usize,
    in_place: usize,
    refused_mount: usize,
    refused_read: usize,
    refused_check: usize,
    check_caught_wrong: usize,
    wrong: usize,
    none: usize,
}

impl Tally {
    fn add(&mut self, verdict: &Verdict, groups: &[Group]) -> Option<String> {
        self.points += 1;
        match verdict {
            Verdict::Clean(state) => match place(state, groups) {
                Ok(caught) => {
                    self.real += 1;
                    self.in_place += usize::from(caught);
                    None
                }
                Err(why) => {
                    self.wrong += 1;
                    Some(format!("wrong: {why}"))
                }
            },
            Verdict::Refused { stage, why, read } => {
                match *stage {
                    "mount" => self.refused_mount += 1,
                    "read" => self.refused_read += 1,
                    _ => self.refused_check += 1,
                }
                let caught = read.as_ref().is_some_and(|s| place(s, groups).is_err());
                self.check_caught_wrong += usize::from(caught);
                let after = if caught {
                    ", after reading a wrong state"
                } else {
                    ""
                };
                Some(format!("refused at {stage}{after}: {why}"))
            }
            Verdict::None(last) => {
                self.none += 1;
                Some(format!("no verdict, last line {last:?}"))
            }
        }
    }

    fn line(&self, head: &str) -> String {
        format!(
            "{head}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.points,
            self.real,
            self.in_place,
            self.refused_mount + self.refused_read + self.refused_check,
            self.refused_mount,
            self.refused_read,
            self.refused_check,
            self.check_caught_wrong,
            self.wrong,
            self.none
        )
    }
}

/// One recorded run of a workload: the log, the fill outcome, and the timing line.
struct Recorded {
    log: Log,
    fill: Option<Fill>,
    stat: (f64, u64, u64),
}

fn parse_stat(lines: &[String]) -> (f64, u64, u64) {
    let s = lines
        .iter()
        .find_map(|l| l.strip_prefix("STAT "))
        .unwrap_or_else(|| panic!("no STAT line: {lines:?}"));
    let w: Vec<&str> = s.split(' ').collect();
    (
        w[0].parse().unwrap(),
        w[1].parse().unwrap(),
        w[2].parse().unwrap(),
    )
}

fn parse_fill(lines: &[String]) -> Option<Fill> {
    let s = lines.iter().find_map(|l| l.strip_prefix("FILL "))?;
    let (whole, last) = s.split_once(' ').unwrap();
    Some(Fill {
        whole: whole.parse().unwrap(),
        last: last.parse().ok(),
    })
}

fn record(guest: &Guest, driver: &str, workload: &str, pristine: &Path, work: &Path) -> Recorded {
    let recorded = work.join(format!("{driver}-{workload}-recorded.img"));
    let log_path = work.join(format!("{driver}-{workload}.log"));
    fs::copy(pristine, &recorded).unwrap();
    sparse_file(&log_path, 0);
    let lines = guest.boot(
        &format!("m-work,{driver},{workload}"),
        &logged_disk(&recorded, &log_path),
        &work.join("work.report"),
        4,
        1024,
        WORK_SECONDS,
    );
    assert!(
        lines.iter().any(|l| l == "WORKLOAD"),
        "{driver} {workload}: {lines:?}"
    );
    for line in lines.iter().filter(|l| l.starts_with("OPTIONS ")) {
        eprintln!("maturity: {driver} {workload}: {line}");
    }
    let log = parse_log(&log_path);
    let replayed = damaged_image(
        &fs::read(pristine).unwrap(),
        &log.writes,
        Damage::Cut {
            landed: log.writes.len(),
        },
    );
    assert!(
        replayed == fs::read(&recorded).unwrap(),
        "{driver} {workload}: replaying the log does not rebuild the recorded image"
    );
    let _ = fs::remove_file(&log_path);
    let _ = fs::remove_file(&recorded);
    Recorded {
        log,
        fill: parse_fill(&lines),
        stat: parse_stat(&lines),
    }
}

/// How the second reader fared on a point: whether it disagreed with the kernel, and whether
/// `debugfs` refused to open the image (a refusal is its own outcome, never an empty listing).
#[derive(Clone, Default)]
struct Readers {
    disagreement: Option<String>,
    refused: Option<String>,
}

/// Judge every point in its own guest, then with `debugfs` when the kernel mounted and unmounted
/// it; `jobs` at a time. Returns each verdict and how the two readers compared.
fn judge_all(
    guest: &Guest,
    tag: &str,
    pristine: &[u8],
    log: &Log,
    points: &[Point],
    work: &Path,
    jobs: usize,
) -> Vec<(Verdict, Readers)> {
    let next = AtomicUsize::new(0);
    let verdicts = Mutex::new(vec![None; points.len()]);
    std::thread::scope(|scope| {
        for worker in 0..jobs {
            let (next, verdicts) = (&next, &verdicts);
            let path = work.join(format!("{tag}-judge-{worker}.img"));
            let report = work.join(format!("{tag}-judge-{worker}.report"));
            scope.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(point) = points.get(i) else { break };
                    // A guest that times out on a loaded host is judged once more with a longer
                    // bound, so that "no verdict" is left only for a guest that hangs or fails.
                    let judge = |seconds| {
                        write_sparse(&path, &image(pristine, &log.writes, point.damage));
                        parse_verdict(&guest.boot(
                            "m-judge,-",
                            &raw_disk(&path, "d0", "cache=unsafe"),
                            &report,
                            1,
                            768,
                            seconds,
                        ))
                    };
                    let (mut verdict, mut unmounted) = judge(JUDGE_SECONDS);
                    if matches!(verdict, Verdict::None(_)) {
                        (verdict, unmounted) = judge(JUDGE_SECONDS * 4);
                    }
                    let kernel_read = match &verdict {
                        Verdict::Clean(s) => Some(s),
                        Verdict::Refused { read, .. } => read.as_ref(),
                        Verdict::None(_) => None,
                    };
                    let mut readers = Readers::default();
                    if let (true, Some(k)) = (unmounted, kernel_read) {
                        match debugfs_state(&path) {
                            Ok(DebugfsRead { state: d, refused }) => {
                                readers.refused = refused;
                                if d != *k {
                                    readers.disagreement = Some(format!(
                                        "debugfs reads {} names, the kernel {}; first differing {:?}",
                                        d.len(),
                                        k.len(),
                                        d.iter()
                                            .find(|(n, f)| k.get(*n) != Some(f))
                                            .map(|(n, _)| n)
                                            .or_else(|| k.keys().find(|n| !d.contains_key(*n)))
                                    ));
                                }
                            }
                            Err(why) => readers.refused = Some(why),
                        }
                    }
                    verdicts.lock().unwrap()[i] = Some((verdict, readers));
                }
                let _ = fs::remove_file(&path);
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

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if v.len() % 2 == 1 {
        v[v.len() / 2]
    } else {
        (v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0
    }
}

/// One row of the readers table for a driver and workload: the points both readers read, the
/// readers' disagreements and the images debugfs refused to open; each of the last two also gets
/// a detail line on standard error.
fn reader_row(
    driver: &str,
    workload: &str,
    points: &[Point],
    verdicts: &[(Verdict, Readers)],
) -> String {
    let mut both = 0;
    let mut disagree = 0;
    let mut refused = 0;
    for (point, (verdict, r)) in points.iter().zip(verdicts) {
        both += usize::from(!matches!(verdict, Verdict::None(_)));
        if let Some(d) = &r.disagreement {
            disagree += 1;
            eprintln!("{driver}\t{workload}\t{}\treaders: {d}", point.label);
        }
        if let Some(why) = &r.refused {
            refused += 1;
            eprintln!(
                "{driver}\t{workload}\t{}\tdebugfs refused to open the image: {why}",
                point.label
            );
        }
    }
    format!("{driver}\t{workload}\t{both}\t{disagree}\t{refused}")
}

/// The maturity sweep: per workload and driver, the verdict table (standard output), a detail
/// line per point that is not real (standard error), the readers' disagreements, then the timings.
pub(crate) fn sweep(guest: &Guest, work: &Path, only: Option<&str>, runs: usize) {
    let jobs = 8;
    let pristine_path = work.join("maturity-pristine.img");
    sparse_file(&pristine_path, VOLUME_BYTES);
    let lines = guest.boot(
        "m-make,-",
        &raw_disk(&pristine_path, "d0", "cache=writeback"),
        &work.join("make.report"),
        2,
        1024,
        JUDGE_SECONDS,
    );
    assert!(lines.iter().any(|l| l == "MADE"), "make: {lines:?}");
    let pristine = fs::read(&pristine_path).unwrap();
    let journal = ext4_journal_blocks(&pristine_path);
    let superblock = journal_superblock(&pristine_path);
    let mut table = vec![
        "# driver\tworkload\tfault\tlost\tpoints\treal\tof real, in place\trefused\tat mount\tat read\tby check\tof which read wrong\twrong\tno verdict".to_string(),
    ];
    let mut readers = vec![
        "# driver\tworkload\tpoints both read\treaders disagree\tdebugfs refused to open"
            .to_string(),
    ];
    let mut amplification =
        vec!["# driver\tworkload\tuser bytes\tdevice bytes\twrite amplification".to_string()];
    let mut fills = Vec::new();
    for workload in WORKLOADS.iter().filter(|w| only.is_none_or(|o| o == **w)) {
        for driver in DRIVERS {
            let r = record(guest, driver, workload, &pristine_path, work);
            let groups: Vec<Group> = work::groups(workload, r.fill)
                .iter()
                .map(|ops| Group::new(ops))
                .collect();
            if let Some(f) = r.fill {
                fills.push(format!(
                    "{driver}\t{} whole files, last {:?}",
                    f.whole, f.last
                ));
            }
            let lost = classify(&r.log.writes, &journal);
            let journal_writes = lost.iter().filter(|l| **l == Lost::Journal).count();
            eprintln!(
                "maturity: {driver} {workload}: {} writes ({} file data, {} metadata, {journal_writes} journal, journal of {} blocks), {} flushes, {} journal superblock writes",
                r.log.writes.len(),
                lost.iter().filter(|l| **l == Lost::Data).count(),
                lost.iter().filter(|l| **l == Lost::Metadata).count(),
                journal.len(),
                r.log.flushes.len(),
                r.log
                    .writes
                    .iter()
                    .filter(|w| w.block == superblock)
                    .count(),
            );
            amplification.push(format!(
                "{driver}\t{workload}\t{}\t{}\t{:.2}",
                r.stat.1,
                r.stat.2,
                r.stat.2 as f64 / r.stat.1 as f64
            ));
            let points = points(&r.log, &lost, superblock);
            let verdicts = judge_all(
                guest,
                &format!("{driver}-{workload}"),
                &pristine,
                &r.log,
                &points,
                work,
                jobs,
            );
            readers.push(reader_row(driver, workload, &points, &verdicts));
            tally(
                &format!("{driver}\t{workload}"),
                &points,
                &verdicts,
                &groups,
                &mut table,
            );
            for line in table.iter().rev().take(4).rev() {
                eprintln!("{line}");
            }
        }
    }
    for line in table
        .iter()
        .chain(&readers)
        .chain(&amplification)
        .chain(&fills)
    {
        println!("{line}");
    }
    if runs > 0 {
        bench(guest, work, &pristine_path, only, runs);
    }
}

/// One driver and workload's verdicts, tallied per fault and per class of the lost write, onto
/// `table`; each point that is not real gets a detail line on standard error.
fn tally(
    prefix: &str,
    points: &[Point],
    verdicts: &[(Verdict, Readers)],
    groups: &[Group],
    table: &mut Vec<String>,
) {
    for fault in FAULTS {
        let mut by: BTreeMap<Lost, Tally> = Default::default();
        let mut all = Tally::default();
        for (point, (verdict, _)) in points
            .iter()
            .zip(verdicts)
            .filter(|(p, _)| p.fault == fault)
        {
            all.add(verdict, groups);
            if let Some(detail) = by.entry(point.lost).or_default().add(verdict, groups) {
                eprintln!(
                    "{prefix}\t{fault}\t{}\t{}\t{detail}",
                    point.label,
                    point.lost.name()
                );
            }
        }
        table.push(all.line(&format!("{prefix}\t{fault}\tall")));
        for (class, t) in by {
            table.push(t.line(&format!("{prefix}\t{fault}\t{}", class.name())));
        }
    }
}

/// Each workload on a plain disk (no recording), `runs` times per driver, interleaved; then the
/// dense 4.5 GiB file once per driver.
fn bench(guest: &Guest, work: &Path, pristine: &Path, only: Option<&str>, runs: usize) {
    let disk = work.join("maturity-bench.img");
    let mut times: BTreeMap<(String, &str), Vec<f64>> = Default::default();
    for _ in 0..runs {
        for workload in WORKLOADS.iter().filter(|w| only.is_none_or(|o| o == **w)) {
            for driver in DRIVERS {
                fs::copy(pristine, &disk).unwrap();
                let lines = guest.boot(
                    &format!("m-work,{driver},{workload}"),
                    &raw_disk(&disk, "d0", "cache=none,aio=native"),
                    &work.join("bench.report"),
                    4,
                    1024,
                    WORK_SECONDS,
                );
                let (seconds, user, _) = parse_stat(&lines);
                times
                    .entry((workload.to_string(), driver))
                    .or_default()
                    .push(user as f64 / seconds / (1 << 20) as f64);
            }
        }
    }
    println!("# workload\tdriver\tuser MiB/s median\tmin\tmax\truns");
    for ((workload, driver), v) in times {
        let (lo, hi) = (
            v.iter().copied().fold(f64::INFINITY, f64::min),
            v.iter().copied().fold(0.0, f64::max),
        );
        println!(
            "{workload}\t{driver}\t{:.2}\t{lo:.2}\t{hi:.2}\t{}",
            median(v.clone()),
            v.len()
        );
    }
    if only.is_some() {
        let _ = fs::remove_file(&disk);
        return;
    }
    println!(
        "# dense 4.5 GiB file: driver\twrite seconds\twrite MiB/s\tdevice bytes\twrite amplification\tread seconds\twrong blocks\tsize\te2fsck exit"
    );
    for driver in DRIVERS {
        sparse_file(&disk, DENSE_BYTES);
        let lines = guest.boot(
            &format!("m-dense,{driver}"),
            &raw_disk(&disk, "d0", "cache=none,aio=native"),
            &work.join("dense.report"),
            4,
            2048,
            DENSE_SECONDS,
        );
        let Some(d) = lines.iter().find_map(|l| l.strip_prefix("DENSE ")) else {
            println!("{driver}\tno result: {lines:?}");
            continue;
        };
        let w: Vec<&str> = d.split(' ').collect();
        let seconds: f64 = w[0].parse().unwrap();
        let device: f64 = w[1].parse().unwrap();
        let user = (4608u64 << 20) as f64;
        println!(
            "{driver}\t{seconds:.1}\t{:.1}\t{}\t{:.3}\t{}\t{}\t{}\t{}",
            user / seconds / (1 << 20) as f64,
            w[1],
            device / user,
            w[2],
            w[3],
            w[4],
            w[5]
        );
    }
    let _ = fs::remove_file(&disk);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_bitmap_checksum_is_a_refusal_even_with_exit_zero() {
        let stderr = "debugfs 1.47.2 (1-Jan-2025)\n\
            debugfs: Block bitmap checksum does not match bitmap while reading allocation bitmaps\n\
            ls: Filesystem not open\n";
        let why = refused_open(true, stderr).expect("a refused open");
        assert!(why.contains("Filesystem not open"), "{why}");
        assert!(!why.contains('\n'), "{why}");
    }

    #[test]
    fn an_inode_bitmap_complaint_and_a_failed_exit_are_refusals_too() {
        assert!(refused_open(true, "Inode bitmap checksum does not match bitmap").is_some());
        assert!(refused_open(false, "").is_some());
        assert!(refused_open(false, "no such file").is_some());
    }

    #[test]
    fn a_quiet_open_is_not_a_refusal() {
        assert_eq!(refused_open(true, ""), None);
        assert_eq!(refused_open(true, "debugfs 1.47.2 (1-Jan-2025)\n"), None);
    }
}
