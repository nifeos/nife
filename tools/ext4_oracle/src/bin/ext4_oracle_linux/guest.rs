//! The guest side: what the program does when it runs as a Linux virtual machine's first process
//! after `/init`. It makes a volume, runs the workload on one, judges one, or times a benchmark,
//! and reports on the serial console in lines the host parses.
//!
//! Every report line starts with `ORACLE `, so the host ignores the kernel's own console output.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-linux-lying-device. calef names files.

use std::ffi::{CString, c_char, c_ulong};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use super::model::{MOTD, NAMES, Op, PLACEHOLDER, operations};

/// The device under test and where it mounts.
const DEVICE: &str = "/dev/vda";
const MOUNT: &str = "/mnt";

// glibc's entry points. std links glibc already, so declaring them adds no dependency.
unsafe extern "C" {
    fn mount(
        source: *const c_char,
        target: *const c_char,
        fstype: *const c_char,
        flags: c_ulong,
        data: *const u8,
    ) -> i32;
    fn umount(target: *const c_char) -> i32;
    fn sync();
    fn lsetxattr(
        path: *const c_char,
        name: *const c_char,
        value: *const u8,
        size: usize,
        flags: i32,
    ) -> i32;
    fn lremovexattr(path: *const c_char, name: *const c_char) -> i32;
    fn llistxattr(path: *const c_char, list: *mut u8, size: usize) -> isize;
    fn lgetxattr(path: *const c_char, name: *const c_char, value: *mut u8, size: usize) -> isize;
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn cp(p: &Path) -> CString {
    CString::new(p.as_os_str().as_bytes()).unwrap()
}

/// The disk the report goes to. The serial console is for the eye: the kernel's messages can land
/// inside a long line there, so the host reads the report from this disk.
const REPORT: &str = "/dev/vdb";

/// Every line reported so far, written to [`REPORT`] when the role ends.
static REPORTED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

pub(super) fn report(line: &str) {
    REPORTED.lock().unwrap().push_str(&format!("{line}\n"));
    let mut out = std::io::stdout().lock();
    // The console gets a line of at most a few hundred bytes; the disk gets all of it.
    let shown: String = line.chars().take(300).collect();
    writeln!(out, "ORACLE {shown}").unwrap();
    out.flush().unwrap();
}

/// Add `line` to the report without showing it on the console, for a role whose report is too
/// long for the serial line to carry in reasonable time.
pub(super) fn record(line: &str) {
    REPORTED.lock().unwrap().push_str(&format!("{line}\n"));
}

/// Write the report, ended by a zero byte, to [`REPORT`].
pub(super) fn flush_report() {
    let mut text = REPORTED.lock().unwrap().clone().into_bytes();
    text.push(0);
    let mut disk = OpenOptions::new().write(true).open(REPORT).unwrap();
    disk.write_all(&text).unwrap();
    disk.sync_all().unwrap();
}

/// The filesystem configurations the oracle measures.
#[derive(Clone, Copy)]
enum Config {
    /// ext4, `data=ordered` (Linux's default).
    Ext4,
    /// ext4, `data=journal`.
    Ext4Journal,
    /// btrfs, single device, defaults.
    Btrfs,
}

impl Config {
    fn parse(s: &str) -> Config {
        match s {
            "ext4" => Config::Ext4,
            "ext4-journal" => Config::Ext4Journal,
            "btrfs" => Config::Btrfs,
            _ => panic!("unknown configuration {s}"),
        }
    }

    fn mkfs(self) {
        let status = match self {
            // The host's mke2fs.conf is in the image, so these are Linux's defaults; the lazy
            // initialization is off so no background thread writes inode tables into the log.
            Config::Ext4 | Config::Ext4Journal => Command::new("/sbin/mke2fs")
                .args(["-q", "-F", "-t", "ext4", "-E"])
                .arg("lazy_itable_init=0,lazy_journal_init=0")
                .arg(DEVICE)
                .status(),
            Config::Btrfs => Command::new("/sbin/mkfs.btrfs")
                .args(["-f", "-q", DEVICE])
                .status(),
        };
        assert!(status.unwrap().success(), "mkfs");
    }

    fn mount(self) -> Result<(), String> {
        let (fstype, data) = match self {
            Config::Ext4 => ("ext4", ""),
            Config::Ext4Journal => ("ext4", "data=journal"),
            Config::Btrfs => ("btrfs", ""),
        };
        let data = c(data);
        // SAFETY: every pointer is a NUL-terminated string that outlives the call.
        let r = unsafe {
            mount(
                c(DEVICE).as_ptr(),
                c(MOUNT).as_ptr(),
                c(fstype).as_ptr(),
                0,
                data.as_ptr().cast(),
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error().to_string())
        }
    }

    /// The offline check of an unmounted volume: its exit code and its first lines.
    fn check(self) -> (i32, String) {
        let out = match self {
            Config::Ext4 | Config::Ext4Journal => {
                Command::new("/sbin/e2fsck").args(["-fn", DEVICE]).output()
            }
            Config::Btrfs => Command::new("/sbin/btrfs")
                .args(["check", "--readonly", DEVICE])
                .output(),
        }
        .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        let first: Vec<&str> = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(6)
            .collect();
        (out.status.code().unwrap_or(-1), first.join(" | "))
    }
}

fn unmount() -> Result<(), String> {
    // SAFETY: a NUL-terminated string that outlives the call.
    if unsafe { umount(c(MOUNT).as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

fn sync_all() {
    // SAFETY: no arguments.
    unsafe { sync() };
}

fn at(name: &str) -> std::path::PathBuf {
    Path::new(MOUNT).join(name)
}

/// The pristine volume: `motd` and `scratch` as `ext4_oracle_crash`'s fixture holds them.
fn make(config: Config) {
    config.mkfs();
    config.mount().expect("mount the new volume");
    fs::write(at("motd"), MOTD).unwrap();
    fs::write(at("scratch"), PLACEHOLDER).unwrap();
    sync_all();
    unmount().expect("unmount");
    report("MADE");
}

/// The workload: every operation, each followed by `sync`, between a mount and an unmount.
fn workload(config: Config) {
    config.mount().expect("mount the pristine volume");
    for op in operations() {
        match op {
            Op::Write { name, data } => {
                let file = OpenOptions::new().write(true).open(at(name)).unwrap();
                file.write_all_at(&data, 0).unwrap();
            }
            Op::Truncate { name, length } => {
                let file = OpenOptions::new().write(true).open(at(name)).unwrap();
                file.set_len(length as u64).unwrap();
            }
            Op::Create { name } => {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o644)
                    .open(at(name))
                    .unwrap();
            }
            Op::Rename { from, to } => fs::rename(at(from), at(to)).unwrap(),
            Op::SetAttribute {
                name,
                attribute,
                value,
            } => {
                // SAFETY: NUL-terminated strings and a buffer of `value.len()` bytes.
                let r = unsafe {
                    lsetxattr(
                        cp(&at(name)).as_ptr(),
                        c(attribute).as_ptr(),
                        value.as_ptr(),
                        value.len(),
                        0,
                    )
                };
                assert_eq!(r, 0, "setxattr: {}", std::io::Error::last_os_error());
            }
            Op::RemoveAttribute { name, attribute } => {
                // SAFETY: NUL-terminated strings.
                let r = unsafe { lremovexattr(cp(&at(name)).as_ptr(), c(attribute).as_ptr()) };
                assert_eq!(r, 0, "removexattr: {}", std::io::Error::last_os_error());
            }
        }
        sync_all();
    }
    unmount().expect("unmount");
    report("WORKLOAD");
}

/// The user attributes of `path` and their values, sorted, or the error that refused them.
fn attributes(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let p = cp(path);
    let mut list = vec![0u8; 65536];
    // SAFETY: a NUL-terminated path and a buffer of the length given.
    let n = unsafe { llistxattr(p.as_ptr(), list.as_mut_ptr(), list.len()) };
    if n < 0 {
        return Err(format!("listxattr: {}", std::io::Error::last_os_error()));
    }
    let mut out = Vec::new();
    for name in list[..n as usize]
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
    {
        let name = String::from_utf8_lossy(name).to_string();
        if !name.starts_with("user.") {
            continue;
        }
        let mut value = vec![0u8; 65536];
        // SAFETY: NUL-terminated strings and a buffer of the length given.
        let m = unsafe {
            lgetxattr(
                p.as_ptr(),
                c(&name).as_ptr(),
                value.as_mut_ptr(),
                value.len(),
            )
        };
        if m < 0 {
            return Err(format!(
                "getxattr {name}: {}",
                std::io::Error::last_os_error()
            ));
        }
        value.truncate(m as usize);
        out.push((name, value));
    }
    out.sort();
    Ok(out)
}

/// Judge the volume: mount (the kernel replays its journal or log), read every name back, unmount,
/// then the offline check. Reports `MOUNT`, `READ`, one `NAME` line per name, `CHECK`, and the
/// kernel's filesystem messages as `KLOG`.
fn judge(config: Config) {
    match config.mount() {
        Err(why) => report(&format!("MOUNT refused {why}")),
        Ok(()) => {
            report("MOUNT ok");
            let mut error = None;
            for name in NAMES {
                let path = at(name);
                match fs::symlink_metadata(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        report(&format!("NAME {name} absent"));
                        continue;
                    }
                    Err(e) => {
                        error = Some(format!("stat {name}: {e}"));
                        break;
                    }
                    Ok(_) => {}
                }
                let mut bytes = Vec::new();
                if let Err(e) = File::open(&path).and_then(|mut f| f.read_to_end(&mut bytes)) {
                    error = Some(format!("read {name}: {e}"));
                    break;
                }
                let attributes = match attributes(&path) {
                    Ok(a) => a,
                    Err(e) => {
                        error = Some(format!("{name}: {e}"));
                        break;
                    }
                };
                let attributes: Vec<String> = attributes
                    .iter()
                    .map(|(n, v)| format!("{n}={}", ext4_oracle_manifest::hex(v)))
                    .collect();
                report(&format!(
                    "NAME {name} present {} {}",
                    ext4_oracle_manifest::hex(&bytes),
                    if attributes.is_empty() {
                        "-".to_string()
                    } else {
                        attributes.join(",")
                    }
                ));
            }
            match error {
                Some(why) => report(&format!("READ refused {why}")),
                None => report("READ ok"),
            }
            if let Err(why) = unmount() {
                report(&format!("UNMOUNT refused {why}"));
            }
        }
    }
    let (code, text) = config.check();
    report(&format!("CHECK {code} {text}"));
    let log = Command::new("/bin/dmesg").output().unwrap();
    for line in String::from_utf8_lossy(&log.stdout).lines() {
        if line.contains("EXT4-fs") || line.contains("BTRFS") || line.contains("JBD2") {
            report(&format!("KLOG {line}"));
        }
    }
    report("JUDGED");
}

fn drop_caches() {
    sync_all();
    fs::write("/proc/sys/vm/drop_caches", "3").unwrap();
}

/// The seeded offsets of the random overwrite.
fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// Small files: this many 4 KiB files, each created, written, `fsync`ed and closed.
const SMALL_FILES: usize = 2000;
/// The sequential file, written in 1 MiB requests.
const SEQUENTIAL_MEBIBYTES: usize = 1024;
/// The random overwrite: a file of this many MiB, then this many 4 KiB overwrites, each `fsync`ed.
const RANDOM_FILE_MEBIBYTES: u64 = 256;
const RANDOM_WRITES: usize = 4000;

/// One benchmark on a fresh volume. Reports `BENCH <metric> <seconds> <units>`.
fn bench(config: Config, test: &str) {
    config.mkfs();
    config.mount().expect("mount the benchmark volume");
    match test {
        "small-files" => {
            let dir = at("small");
            fs::create_dir(&dir).unwrap();
            sync_all();
            let block = vec![0x5au8; 4096];
            let start = Instant::now();
            for i in 0..SMALL_FILES {
                let mut f = File::create(dir.join(format!("f{i:05}"))).unwrap();
                f.write_all(&block).unwrap();
                f.sync_all().unwrap();
            }
            let t = start.elapsed().as_secs_f64();
            report(&format!("BENCH small-files {t} {SMALL_FILES}"));
        }
        "sequential" => {
            let chunk: Vec<u8> = (0..1 << 20).map(|i| (i * 7 + 3) as u8).collect();
            let path = at("big");
            let start = Instant::now();
            let mut f = File::create(&path).unwrap();
            for _ in 0..SEQUENTIAL_MEBIBYTES {
                f.write_all(&chunk).unwrap();
            }
            f.sync_all().unwrap();
            drop(f);
            let t = start.elapsed().as_secs_f64();
            report(&format!(
                "BENCH sequential-write {t} {SEQUENTIAL_MEBIBYTES}"
            ));
            drop_caches();
            let mut buffer = vec![0u8; 1 << 20];
            let start = Instant::now();
            let mut f = File::open(&path).unwrap();
            let mut total = 0usize;
            loop {
                let n = f.read(&mut buffer).unwrap();
                if n == 0 {
                    break;
                }
                total += n;
            }
            let t = start.elapsed().as_secs_f64();
            assert_eq!(total, SEQUENTIAL_MEBIBYTES << 20);
            report(&format!("BENCH sequential-read {t} {SEQUENTIAL_MEBIBYTES}"));
        }
        "random" => {
            let path = at("random");
            let mut f = File::create(&path).unwrap();
            let chunk = vec![0x11u8; 1 << 20];
            for _ in 0..RANDOM_FILE_MEBIBYTES {
                f.write_all(&chunk).unwrap();
            }
            f.sync_all().unwrap();
            drop(f);
            drop_caches();
            let f = OpenOptions::new().write(true).open(&path).unwrap();
            let blocks = RANDOM_FILE_MEBIBYTES * 256;
            let mut state = 0x9e37_79b9_7f4a_7c15u64;
            let mut block = vec![0u8; 4096];
            let start = Instant::now();
            for i in 0..RANDOM_WRITES {
                let n = xorshift(&mut state) % blocks;
                block[..8].copy_from_slice(&(i as u64).to_le_bytes());
                f.write_all_at(&block, n * 4096).unwrap();
                f.sync_all().unwrap();
            }
            let t = start.elapsed().as_secs_f64();
            report(&format!("BENCH random-overwrite {t} {RANDOM_WRITES}"));
        }
        "untar" => {
            // The tree arrives as the raw third disk; a copy in memory keeps its reads off the
            // clock.
            let mut tree = File::open("/dev/vdc").unwrap();
            std::io::copy(&mut tree, &mut File::create("/tmp/tree.tar").unwrap()).unwrap();
            let start = Instant::now();
            let status = Command::new("/bin/tar")
                .args(["-xf", "/tmp/tree.tar", "-C", MOUNT])
                .status()
                .unwrap();
            assert!(status.success(), "tar");
            sync_all();
            let t = start.elapsed().as_secs_f64();
            report(&format!("BENCH untar {t} 1"));
        }
        _ => panic!("unknown benchmark {test}"),
    }
    unmount().expect("unmount");
    report("BENCHED");
}

/// Run the role the kernel command line names: `oracle=<role>,<configuration>[,<test>]`.
pub(super) fn run() {
    let cmdline = fs::read_to_string("/proc/cmdline").unwrap();
    let spec = cmdline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("oracle="))
        .expect("the kernel command line names a role");
    let parts: Vec<&str> = spec.split(',').collect();
    fs::create_dir_all(MOUNT).unwrap();
    if parts[0] == "read" {
        super::read::guest(DEVICE, MOUNT);
        flush_report();
        return;
    }
    if parts[0].starts_with("m-") {
        super::maturity::guest(&parts);
        flush_report();
        return;
    }
    let config = Config::parse(parts[1]);
    match parts[0] {
        "make" => make(config),
        "workload" => workload(config),
        "judge" => judge(config),
        "bench" => bench(config, parts[2]),
        other => panic!("unknown role {other}"),
    }
    flush_report();
}
