//! The host side: build the guest, boot it under QEMU for each step, record the workload's block
//! writes, damage them with `write_log_damage`, judge every damaged image in a fresh guest, and
//! time the benchmark.
//!
//! The recording is QEMU's `blklogwrites` block driver, which sits between the guest's disk and
//! its image and appends every write and flush to a log in the format of Linux's `dm-log-writes`.
//! The guest kernel never knows it is recorded.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-linux-lying-device. calef names files.

use std::collections::HashSet;
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use write_log_damage::{BLOCK, Damage, Write, damaged_image};

use super::model::{Model, NAMES, State, model, nearest};

/// The bound on one guest boot, in seconds. A judge takes about two; a benchmark up to a minute.
const JUDGE_SECONDS: u32 = 120;
const BENCH_SECONDS: u32 = 900;

/// The image sizes: ext4's is `ext4_oracle_crash`'s; btrfs's is the smallest size whose defaults
/// (metadata duplicated, data single) `mkfs.btrfs` accepts with room for the workload.
const EXT4_BYTES: u64 = 16 << 20;
const BTRFS_BYTES: u64 = 256 << 20;
/// The report disk: room for every name's bytes in hexadecimal.
const REPORT_BYTES: u64 = 4 << 20;
/// The benchmark disk, a fresh sparse file per run.
const BENCH_BYTES: u64 = 8 << 30;

/// The configurations the sweep measures, by the name the guest knows them.
const CONFIGS: [&str; 3] = ["ext4", "ext4-journal", "btrfs"];

/// The programs the sweep's guest runs, found on the host's `PATH` (or in `/usr/sbin` and `/sbin`)
/// and copied with the libraries `ldd` names, at the path the guest calls them by.
pub(super) const PROGRAMS: [(&str, &str); 6] = [
    ("busybox", "/bin/busybox"),
    ("mke2fs", "/sbin/mke2fs"),
    ("e2fsck", "/sbin/e2fsck"),
    ("mkfs.btrfs", "/sbin/mkfs.btrfs"),
    ("btrfs", "/sbin/btrfs"),
    ("tar", "/bin/tar"),
];

/// Where the host keeps the program `name`.
fn find(name: &str) -> PathBuf {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .chain(["/usr/sbin", "/sbin"])
        .map(|dir| Path::new(dir).join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{name} is not installed on the host"))
}

/// The modules the sweep's guest loads: btrfs, which a distribution kernel builds as a module.
pub(super) const MODULES: [&str; 1] = ["btrfs"];

/// The modules `wanted` needs, as the module directory's `modprobe` orders them, each once. A
/// module the kernel has built in needs none.
fn module_order(modules: &Path, wanted: &[&str]) -> Vec<PathBuf> {
    // `<base>/lib/modules/<version>`: modprobe takes `<base>` and `<version>`.
    let base = modules.ancestors().nth(3).unwrap();
    let version = modules.file_name().unwrap().to_str().unwrap();
    let mut order: Vec<PathBuf> = Vec::new();
    for module in wanted {
        let out = Command::new(find("modprobe"))
            .args(["-d"])
            .arg(base)
            .args(["-S", version, "--show-depends", module])
            .output()
            .expect("modprobe runs");
        assert!(out.status.success(), "modprobe --show-depends {module}");
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let Some(path) = line.strip_prefix("insmod ") else {
                continue;
            };
            let path = PathBuf::from(path.trim());
            if !order.contains(&path) {
                order.push(path);
            }
        }
    }
    order
}

fn copy_into(root: &Path, from: &Path, to: &str) {
    let target = root.join(to.trim_start_matches('/'));
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::copy(from, &target).unwrap_or_else(|e| panic!("copy {}: {e}", from.display()));
}

/// Copy a program and every library it loads.
fn copy_program(root: &Path, from: &Path, to: &str) {
    copy_into(root, from, to);
    let out = Command::new("ldd").arg(from).output().expect("ldd runs");
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let path = match line.split_once("=>") {
            Some((_, rest)) => rest.split_whitespace().next(),
            None => line.split_whitespace().next(),
        };
        if let Some(path) = path.filter(|p| p.starts_with('/')) {
            copy_into(root, Path::new(path), path);
        }
    }
}

/// The guest: a kernel and an initramfs holding this program, the programs its role needs, the
/// host's `mke2fs.conf` and the modules it loads.
pub(super) struct Guest {
    kernel: PathBuf,
    initramfs: PathBuf,
}

impl Guest {
    /// Build the initramfs in `work`. The build copies `programs` as it copies [`PROGRAMS`], and
    /// loads `wanted`, the modules it finds in `modules`, a kernel's `/lib/modules/<version>`.
    pub(super) fn build(
        work: &Path,
        kernel: &Path,
        modules: &Path,
        programs: &[(&str, &str)],
        wanted: &[&str],
    ) -> Guest {
        let root = work.join("initramfs");
        let _ = fs::remove_dir_all(&root);
        for dir in ["proc", "sys", "dev", "mnt", "tmp", "etc", "modules"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for (from, to) in programs {
            copy_program(&root, &find(from), to);
        }
        copy_program(&root, &std::env::current_exe().unwrap(), "/bin/oracle");
        for applet in ["sh", "mount", "dmesg", "poweroff", "insmod"] {
            std::os::unix::fs::symlink("busybox", root.join("bin").join(applet)).unwrap();
        }
        copy_into(&root, Path::new("/etc/mke2fs.conf"), "/etc/mke2fs.conf");
        let mut order = String::new();
        for module in module_order(modules, wanted) {
            let name = module.file_name().unwrap().to_str().unwrap();
            let plain = name.trim_end_matches(".zst");
            let target = root.join("modules").join(plain);
            if name.ends_with(".zst") {
                let status = Command::new("zstd")
                    .args(["-q", "-d", "-f"])
                    .arg(&module)
                    .arg("-o")
                    .arg(&target)
                    .status()
                    .unwrap();
                assert!(status.success(), "zstd");
            } else {
                fs::copy(&module, &target).unwrap();
            }
            order.push_str(plain);
            order.push('\n');
        }
        fs::write(root.join("modules/order"), order).unwrap();
        let init = "#!/bin/busybox sh\n\
            /bin/busybox mount -t proc proc /proc\n\
            /bin/busybox mount -t sysfs sys /sys\n\
            /bin/busybox mount -t devtmpfs dev /dev\n\
            /bin/busybox mount -t tmpfs tmp /tmp\n\
            for m in $(/bin/busybox cat /modules/order); do /bin/busybox insmod /modules/$m; done\n\
            /bin/oracle guest\n\
            echo ORACLE-END\n\
            /bin/busybox poweroff -f\n";
        fs::write(root.join("init"), init).unwrap();
        let mut permissions = fs::metadata(root.join("init")).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        fs::set_permissions(root.join("init"), permissions).unwrap();
        let initramfs = work.join("initramfs.cpio");
        let status = Command::new("sh")
            .arg("-c")
            .arg(format!(
                "find . | cpio --quiet -o -H newc > {}",
                initramfs.display()
            ))
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success(), "cpio");
        Guest {
            kernel: kernel.to_path_buf(),
            initramfs,
        }
    }

    /// Boot once with `role` and these QEMU disk arguments, bounded by `seconds`; return the
    /// lines the guest reported. The first two arguments are the disk under test; the report disk
    /// `report` follows it as the guest's second disk, and any further disks come after.
    /// A guest that never wrote its report returns its last console lines, marked `CONSOLE `.
    pub(super) fn boot(
        &self,
        role: &str,
        disks: &[String],
        report: &Path,
        cpus: u32,
        mebibytes: u32,
        seconds: u32,
    ) -> Vec<String> {
        sparse_file(report, REPORT_BYTES);
        let mut all = disks[..2].to_vec();
        all.extend(raw_disk(report, "report", "cache=unsafe"));
        all.extend(disks[2..].iter().cloned());
        let bounded = concat!(env!("CARGO_MANIFEST_DIR"), "/../../helpers/qemu-bounded.sh");
        let mut command = Command::new("sh");
        command
            .arg(bounded)
            .arg(seconds.to_string())
            .arg("qemu-system-x86_64")
            .args(["-machine", "q35,accel=kvm", "-cpu", "host", "-nodefaults"])
            .args(["-smp", &cpus.to_string(), "-m", &mebibytes.to_string()])
            .args(["-display", "none", "-monitor", "none", "-serial", "stdio"])
            .arg("-no-reboot")
            .arg("-kernel")
            .arg(&self.kernel)
            .arg("-initrd")
            .arg(&self.initramfs)
            .arg("-append")
            .arg(format!(
                "console=ttyS0 quiet loglevel=4 panic=-1 oracle={role}"
            ));
        for d in &all {
            command.arg(d.split_once(' ').map_or(d.as_str(), |(flag, _)| flag));
            if let Some((_, value)) = d.split_once(' ') {
                command.arg(value);
            }
        }
        let out = command
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .expect("qemu runs");
        let text = fs::read(report).unwrap();
        let end = text.iter().position(|&b| b == 0).unwrap_or(0);
        let _ = fs::remove_file(report);
        if end > 0 {
            return String::from_utf8_lossy(&text[..end])
                .lines()
                .map(str::to_string)
                .collect();
        }
        let console = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = console.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(12)..].join(" | ");
        vec![format!("CONSOLE {}", tail.replace('\r', ""))]
    }
}

/// A raw image as one virtio disk, with no discard and no write-zeroes, so the log holds only
/// writes and flushes.
pub(super) fn raw_disk(path: &Path, id: &str, cache: &str) -> Vec<String> {
    vec![
        format!(
            "-drive file={},format=raw,if=none,id={id},{cache}",
            path.display()
        ),
        format!("-device virtio-blk-pci,drive={id},discard=off,write-zeroes=off"),
    ]
}

/// The disk the workload runs on: `image` behind `blklogwrites`, which logs to `log`.
pub(super) fn logged_disk(image: &Path, log: &Path) -> Vec<String> {
    vec![
        format!(
            "-blockdev {{\"driver\":\"blklogwrites\",\"node-name\":\"logged\",\"file\":{{\"driver\":\"file\",\"filename\":\"{}\"}},\"log\":{{\"driver\":\"file\",\"filename\":\"{}\"}},\"log-sector-size\":512}}",
            image.display(),
            log.display()
        ),
        "-device virtio-blk-pci,drive=logged,discard=off,write-zeroes=off,write-cache=on"
            .to_string(),
    ]
}

/// A recorded workload: the writes in issue order, one per 4,096-byte block, and how many writes
/// the device had seen at each flush.
pub(super) struct Log {
    pub(super) writes: Vec<Write>,
    pub(super) flushes: Vec<usize>,
}

/// Read a `dm-log-writes` log as `blklogwrites` writes it: a super sector (magic, version, entry
/// count, sector size), then per entry a header sector (sector, sectors, flags, data length) and
/// its data. A write is split into blocks; a FUA write counts as a write and then a flush.
pub(super) fn parse_log(path: &Path) -> Log {
    const MAGIC: u64 = 0x006a_7366_7773_6872;
    const FLUSH: u64 = 1;
    const FUA: u64 = 2;
    const DISCARD: u64 = 4;
    const MARK: u64 = 8;
    let bytes = fs::read(path).unwrap();
    let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    assert_eq!(word(0), MAGIC, "a dm-log-writes log");
    let entries = word(16) as usize;
    let sector = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
    let mut at = sector;
    let mut log = Log {
        writes: Vec::new(),
        flushes: Vec::new(),
    };
    for _ in 0..entries {
        let (first, count, flags) = (word(at) as usize, word(at + 8) as usize, word(at + 16));
        at += sector;
        assert_eq!(flags & DISCARD, 0, "the disk offers no discard");
        if flags & FLUSH != 0 {
            log.flushes.push(log.writes.len());
        }
        if flags & MARK == 0 && count > 0 {
            let offset = first * sector;
            let length = count * sector;
            assert!(
                offset.is_multiple_of(BLOCK) && length.is_multiple_of(BLOCK),
                "a write of {length} bytes at {offset} is not whole 4,096-byte blocks"
            );
            for k in 0..length / BLOCK {
                let data = bytes[at + k * BLOCK..at + (k + 1) * BLOCK]
                    .try_into()
                    .unwrap();
                log.writes.push(Write {
                    block: (offset / BLOCK + k) as u64,
                    data,
                });
            }
            at += length;
            if flags & FUA != 0 {
                log.flushes.push(log.writes.len());
            }
        }
    }
    log
}

/// What a lost write held, for the breakdown.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Lost {
    Data,
    Metadata,
    /// ext4's jbd2 journal, or btrfs's tree log.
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

/// The blocks of ext4's journal inode in `image`, from `debugfs`.
pub(super) fn ext4_journal_blocks(image: &Path) -> HashSet<u64> {
    let out = Command::new("debugfs")
        .args(["-R", "blocks <8>"])
        .arg(image)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect()
}

/// btrfs's data chunks in `image`, as physical byte ranges, from its chunk tree.
fn btrfs_data_ranges(image: &Path) -> Vec<(u64, u64)> {
    let out = Command::new("btrfs")
        .args(["inspect-internal", "dump-tree", "-t", "chunk"])
        .arg(image)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let mut ranges = Vec::new();
    let mut current: Option<(u64, bool)> = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with("length ") {
            let words: Vec<&str> = line.split_whitespace().collect();
            let length = words[1].parse().unwrap();
            let data = words
                .iter()
                .position(|w| *w == "type")
                .is_some_and(|i| words[i + 1].starts_with("DATA"));
            current = Some((length, data));
        } else if line.starts_with("stripe ")
            && let Some((length, true)) = current
        {
            let words: Vec<&str> = line.split_whitespace().collect();
            let offset: u64 = words[words.iter().position(|w| *w == "offset").unwrap() + 1]
                .parse()
                .unwrap();
            ranges.push((offset, offset + length));
        }
    }
    assert!(!ranges.is_empty(), "the chunk tree names a data chunk");
    ranges
}

/// Classify every write: the journal or tree log, file data (its bytes are a block of some file in
/// some state the model allows, or it lies in a btrfs data chunk), or metadata.
fn classify(config: &str, log: &Log, pristine: &Path, last: &Path, model: &Model) -> Vec<Lost> {
    let data = model.data_blocks();
    let journal = if config == "btrfs" {
        HashSet::new()
    } else {
        ext4_journal_blocks(pristine)
    };
    let ranges = if config == "btrfs" {
        btrfs_data_ranges(last)
    } else {
        Vec::new()
    };
    const TREE_LOG: u64 = (-6i64) as u64;
    const NODE: u64 = 16 * 1024;
    let mut out = Vec::new();
    for (i, w) in log.writes.iter().enumerate() {
        let byte = w.block * BLOCK as u64;
        let lost = if journal.contains(&w.block) {
            Lost::Journal
        } else if data.contains(w.data.as_slice())
            || ranges.iter().any(|(a, b)| (*a..*b).contains(&byte))
        {
            Lost::Data
        } else if config == "btrfs" {
            // A tree node's header is in its first block: the latest write to it, up to this one.
            let head = (byte & !(NODE - 1)) / BLOCK as u64;
            let owner = log.writes[..=i]
                .iter()
                .rev()
                .find(|x| x.block == head)
                .map(|x| u64::from_le_bytes(x.data[88..96].try_into().unwrap()));
            if owner == Some(TREE_LOG) {
                Lost::Journal
            } else {
                Lost::Metadata
            }
        } else {
            Lost::Metadata
        };
        out.push(lost);
    }
    out
}

/// What a guest made of one damaged image.
#[derive(Clone, Debug)]
enum Verdict {
    /// Mounted, read back, and the offline check found the volume clean.
    Clean(State),
    /// Refused at mount, at read, or by the offline check after a clean read of `State`.
    Refused {
        stage: &'static str,
        why: String,
        read: Option<State>,
    },
    /// The guest never reported a verdict: a kernel panic, a hang or a crash of the program.
    None(String),
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn parse_verdict(lines: &[String]) -> Verdict {
    if !lines.iter().any(|l| l == "JUDGED") {
        return Verdict::None(lines.last().cloned().unwrap_or_default());
    }
    let klog: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.strip_prefix("KLOG "))
        .take(3)
        .collect();
    let klog = klog.join(" | ");
    if let Some(why) = lines.iter().find_map(|l| l.strip_prefix("MOUNT refused ")) {
        return Verdict::Refused {
            stage: "mount",
            why: format!("{why} ({klog})"),
            read: None,
        };
    }
    if let Some(why) = lines.iter().find_map(|l| l.strip_prefix("READ refused ")) {
        return Verdict::Refused {
            stage: "read",
            why: format!("{why} ({klog})"),
            read: None,
        };
    }
    let mut state: State = vec![None; NAMES.len()];
    for line in lines.iter().filter_map(|l| l.strip_prefix("NAME ")) {
        let words: Vec<&str> = line.split(' ').collect();
        let slot = NAMES.iter().position(|n| *n == words[0]).unwrap();
        if words[1] == "present" {
            let mut attributes: Vec<(String, Vec<u8>)> = Vec::new();
            if words[3] != "-" {
                for a in words[3].split(',') {
                    let (n, v) = a.split_once('=').unwrap();
                    attributes.push((n.to_string(), unhex(v)));
                }
            }
            state[slot] = Some((unhex(words[2]), attributes));
        }
    }
    let check = lines
        .iter()
        .find_map(|l| l.strip_prefix("CHECK "))
        .unwrap_or("-1 no check");
    let (code, text) = check.split_once(' ').unwrap_or((check, ""));
    if code != "0" {
        return Verdict::Refused {
            stage: "check",
            why: format!("exit {code}: {text}"),
            read: Some(state),
        };
    }
    Verdict::Clean(state)
}

pub(super) fn write_sparse(path: &Path, image: &[u8]) {
    let _ = fs::remove_file(path);
    let file = File::create(path).unwrap();
    file.set_len(image.len() as u64).unwrap();
    for (i, block) in image.chunks(BLOCK).enumerate() {
        if block.iter().any(|&b| b != 0) {
            file.write_all_at(block, (i * BLOCK) as u64).unwrap();
        }
    }
}

pub(super) fn sparse_file(path: &Path, bytes: u64) {
    let _ = fs::remove_file(path);
    File::create(path).unwrap().set_len(bytes).unwrap();
}

/// One fault point.
struct Point {
    label: String,
    sweep: &'static str,
    damage: Damage,
    /// The write it damages, numbered from 1.
    index: usize,
}

/// Judge every point in its own guest, `jobs` at a time.
fn judge_all(
    guest: &Guest,
    config: &str,
    pristine: &[u8],
    log: &Log,
    points: &[Point],
    work: &Path,
    jobs: usize,
) -> Vec<Verdict> {
    let next = AtomicUsize::new(0);
    let verdicts = Mutex::new(vec![None; points.len()]);
    std::thread::scope(|scope| {
        for worker in 0..jobs {
            let (next, verdicts) = (&next, &verdicts);
            let path = work.join(format!("{config}-judge-{worker}.img"));
            let report = work.join(format!("{config}-judge-{worker}.report"));
            scope.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(point) = points.get(i) else { break };
                    write_sparse(&path, &damaged_image(pristine, &log.writes, point.damage));
                    let lines = guest.boot(
                        &format!("judge,{config}"),
                        &raw_disk(&path, "d0", "cache=unsafe"),
                        &report,
                        1,
                        768,
                        JUDGE_SECONDS,
                    );
                    verdicts.lock().unwrap()[i] = Some(parse_verdict(&lines));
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

/// The counts of one sweep and one class of lost write.
#[derive(Default, Clone)]
struct Tally {
    points: usize,
    real: usize,
    in_place: usize,
    refused_mount: usize,
    refused_read: usize,
    refused_check: usize,
    /// Of `refused_check`, the points whose clean read was a state no prefix produces: wrong for
    /// anyone who reads without running the check.
    check_caught_wrong: usize,
    wrong: usize,
    none: usize,
}

impl Tally {
    fn refused(&self) -> usize {
        self.refused_mount + self.refused_read + self.refused_check
    }

    fn line(&self, config: &str, sweep: &str, lost: &str) -> String {
        format!(
            "{config}\t{sweep}\t{lost}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.points,
            self.real,
            self.in_place,
            self.refused(),
            self.refused_mount,
            self.refused_read,
            self.refused_check,
            self.check_caught_wrong,
            self.wrong,
            self.none
        )
    }
}

/// A recorded workload of one configuration: the pristine image (and its file), the recorded
/// image's file, and the log.
struct Recording {
    pristine: Vec<u8>,
    pristine_path: PathBuf,
    recorded: PathBuf,
    log: Log,
}

/// Make the pristine volume in one guest, then run the workload on a copy behind `blklogwrites`
/// in another, and hold the log to the recorded image.
fn record(guest: &Guest, config: &str, work: &Path) -> Recording {
    let bytes = if config == "btrfs" {
        BTRFS_BYTES
    } else {
        EXT4_BYTES
    };
    let pristine_path = work.join(format!("{config}-pristine.img"));
    sparse_file(&pristine_path, bytes);
    let lines = guest.boot(
        &format!("make,{config}"),
        &raw_disk(&pristine_path, "d0", "cache=writeback"),
        &work.join("make.report"),
        2,
        1024,
        JUDGE_SECONDS,
    );
    assert!(
        lines.iter().any(|l| l == "MADE"),
        "make {config}: {lines:?}"
    );
    let recorded = work.join(format!("{config}-recorded.img"));
    let log_path = work.join(format!("{config}.log"));
    fs::copy(&pristine_path, &recorded).unwrap();
    sparse_file(&log_path, 0);
    let lines = guest.boot(
        &format!("workload,{config}"),
        &logged_disk(&recorded, &log_path),
        &work.join("workload.report"),
        2,
        1024,
        JUDGE_SECONDS,
    );
    assert!(
        lines.iter().any(|l| l == "WORKLOAD"),
        "workload {config}: {lines:?}"
    );
    let pristine = fs::read(&pristine_path).unwrap();
    let log = parse_log(&log_path);
    // The log is the whole truth about the disk: replaying all of it gives the recorded image.
    let landed = log.writes.len();
    let replayed = damaged_image(&pristine, &log.writes, Damage::Cut { landed });
    assert!(
        replayed == fs::read(&recorded).unwrap(),
        "{config}: replaying the log does not rebuild the recorded image"
    );
    Recording {
        pristine,
        pristine_path,
        recorded,
        log,
    }
}

/// The points of both sweeps over `n` writes: a cut after each, then each dropped and each torn.
fn points(n: usize) -> Vec<Point> {
    let mut points = Vec::new();
    for landed in 1..=n {
        points.push(Point {
            label: format!("cut after write {landed} of {n}"),
            sweep: "power-cut",
            damage: Damage::Cut { landed },
            index: landed,
        });
    }
    for index in 1..=n {
        points.push(Point {
            label: format!("Dropped {{ index: {index} }}"),
            sweep: "lying",
            damage: Damage::Dropped { index },
            index,
        });
        points.push(Point {
            label: format!("Torn {{ index: {index}, bytes: 2048 }}"),
            sweep: "lying",
            damage: Damage::Torn {
                index,
                bytes: BLOCK / 2,
            },
            index,
        });
    }
    points
}

impl Tally {
    /// Count one verdict; return its detail line if the point is not real.
    fn add(&mut self, verdict: &Verdict, model: &Model) -> Option<String> {
        self.points += 1;
        match verdict {
            Verdict::Clean(state) => match model.place(state) {
                Some((_, caught)) => {
                    self.real += 1;
                    self.in_place += usize::from(caught);
                    None
                }
                None => {
                    self.wrong += 1;
                    Some(format!("wrong: {}", nearest(state, &model.states)))
                }
            },
            Verdict::Refused { stage, why, read } => {
                match *stage {
                    "mount" => self.refused_mount += 1,
                    "read" => self.refused_read += 1,
                    _ => self.refused_check += 1,
                }
                let caught = read.as_ref().is_some_and(|s| model.place(s).is_none());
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
}

/// Record and sweep one configuration; return its table lines, and print a detail line per point
/// that is not real to standard error.
fn sweep_config(guest: &Guest, config: &str, work: &Path, jobs: usize) -> Vec<String> {
    let recording = record(guest, config, work);
    let log = &recording.log;
    let model = model();
    let lost = classify(
        config,
        log,
        &recording.pristine_path,
        &recording.recorded,
        &model,
    );
    let n = log.writes.len();
    eprintln!(
        "ext4_oracle_linux: {config}: {n} writes ({} file data, {} metadata, {} journal), {} flushes",
        lost.iter().filter(|l| **l == Lost::Data).count(),
        lost.iter().filter(|l| **l == Lost::Metadata).count(),
        lost.iter().filter(|l| **l == Lost::Journal).count(),
        log.flushes.len()
    );
    let points = points(n);
    let verdicts = judge_all(guest, config, &recording.pristine, log, &points, work, jobs);
    let mut out = Vec::new();
    for sweep in ["power-cut", "lying"] {
        let mut by: std::collections::BTreeMap<Lost, Tally> = Default::default();
        let mut all = Tally::default();
        for (point, verdict) in points
            .iter()
            .zip(&verdicts)
            .filter(|(p, _)| p.sweep == sweep)
        {
            let class = lost[point.index - 1];
            all.add(verdict, &model);
            if let Some(detail) = by.entry(class).or_default().add(verdict, &model) {
                eprintln!(
                    "{config}\t{sweep}\t{}\twrite {} block {}\t{}\t{detail}",
                    point.label,
                    point.index,
                    log.writes[point.index - 1].block,
                    class.name()
                );
            }
        }
        out.push(all.line(config, sweep, "all"));
        for (class, t) in by {
            out.push(t.line(config, sweep, class.name()));
        }
    }
    out
}

/// The sweep: every configuration, its table on standard output, held to `expected` if given.
pub(super) fn sweep(guest: &Guest, work: &Path, expected: Option<&Path>) {
    let jobs = std::thread::available_parallelism()
        .map_or(4, |n| n.get() / 2)
        .clamp(1, 16);
    let mut lines = vec![
        "# config\tsweep\tlost\tpoints\treal\tof real, in place\trefused\tat mount\tat read\tby check\tof which read wrong\twrong\tno verdict".to_string(),
    ];
    for config in CONFIGS {
        lines.extend(sweep_config(guest, config, work, jobs));
    }
    for line in &lines {
        println!("{line}");
    }
    if let Some(expected) = expected {
        let want = fs::read_to_string(expected).unwrap();
        let want: Vec<&str> = want
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .collect();
        let got: Vec<&str> = lines
            .iter()
            .map(String::as_str)
            .filter(|l| !l.starts_with('#'))
            .collect();
        if want != got {
            println!(
                "ext4_oracle_linux: the sweep differs from {}",
                expected.display()
            );
            std::process::exit(1);
        }
    }
}

/// The benchmark: `runs` fresh volumes per test and filesystem, interleaved so host noise falls
/// on both alike. Prints each run, then the median and the range.
pub(super) fn bench(guest: &Guest, work: &Path, tree: &Path, runs: usize) {
    let disk = work.join("bench.img");
    let mut results: std::collections::BTreeMap<(String, String), Vec<f64>> = Default::default();
    for run in 1..=runs {
        for test in ["small-files", "sequential", "random", "untar"] {
            for config in ["ext4", "btrfs"] {
                sparse_file(&disk, BENCH_BYTES);
                let mut disks = raw_disk(&disk, "d0", "cache=none,aio=native");
                disks.extend(vec![
                    format!(
                        "-drive file={},format=raw,if=none,id=d1,readonly=on",
                        tree.display()
                    ),
                    "-device virtio-blk-pci,drive=d1".to_string(),
                ]);
                let lines = guest.boot(
                    &format!("bench,{config},{test}"),
                    &disks,
                    &work.join("bench.report"),
                    4,
                    4096,
                    BENCH_SECONDS,
                );
                assert!(
                    lines.iter().any(|l| l == "BENCHED"),
                    "bench {config} {test}: {lines:?}"
                );
                for line in lines.iter().filter_map(|l| l.strip_prefix("BENCH ")) {
                    let w: Vec<&str> = line.split(' ').collect();
                    let seconds: f64 = w[1].parse().unwrap();
                    let units: f64 = w[2].parse().unwrap();
                    // Rates for all but the untar, which reports its time.
                    let value = if w[0] == "untar" {
                        seconds
                    } else {
                        units / seconds
                    };
                    println!("run {run}\t{config}\t{}\t{value:.2}", w[0]);
                    results
                        .entry((w[0].to_string(), config.to_string()))
                        .or_default()
                        .push(value);
                }
            }
        }
    }
    let _ = fs::remove_file(&disk);
    println!("# metric\tconfig\tmedian\tmin\tmax\truns");
    for ((metric, config), mut v) in results {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = if v.len() % 2 == 1 {
            v[v.len() / 2]
        } else {
            (v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0
        };
        println!(
            "{metric}\t{config}\t{median:.2}\t{:.2}\t{:.2}\t{}",
            v[0],
            v[v.len() - 1],
            v.len()
        );
    }
}
