//! The kernel read oracle: Linux mounts each corpus image read-only and prints its manifest in the
//! fields `debugfs_manifest.py` prints, so `kernel_compare.py` can hold it to what `debugfs` reads.
//! Linux checks the corpus's expected manifests here; it is never the model for nife's code.
//!
//! ```text
//! ext4_oracle_linux read <work> <kernel> <modules> <corpus>
//! ```
//!
//! `<corpus>` is a directory `corpus/make-corpus.sh` built. Each image boots one guest per logical
//! sector size, 512 and 4,096 bytes, as a read-only virtio disk, so neither the guest nor QEMU can
//! write it. The guest mounts it read-only, walks every name, and reports one line per directory
//! entry, or one `MOUNT-ERROR` line with the errno when the kernel refuses the mount. The host
//! writes each report to `<work>/<image>.<sector>.linux` and prints the kernel's version and its
//! ext4 messages.
//!
//! The manifest is the one `debugfs_manifest.py` prints, field for field: the times are what
//! `statx` returns, the attributes every name `listxattr` lists, and the extents what `FIEMAP`
//! reports, in blocks of the volume's size. ext4 answers `FIEMAP` from its extent-status cache,
//! which can join two adjacent leaf extents that `debugfs` lists apart; no corpus file has such a
//! pair, and one would show as a difference in the extents field, never hide one.
//!
//! A failure on the Linux side carries its errno (`READ-ERROR errno 5`), so it never equals the
//! `READ-ERROR` or `MISSING` token `debugfs_manifest.py` prints for a failure of its own.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/ext4-kernel-read-oracle. calef names files.

use std::ffi::{CString, c_char, c_int, c_ulong};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ext4_oracle_manifest::{fnv, hex, hex_or_text};

use super::guest::record;
use super::host::Guest;

/// The logical sector sizes each image is read at, as `compare.py` reads it.
const SECTORS: [u32; 2] = [512, 4096];
/// The bound on one guest boot, in seconds; a read of one image takes about two.
const READ_SECONDS: u32 = 120;
/// The guest's memory: the largest image's tree is under 100 MiB.
const READ_MEBIBYTES: u32 = 512;
/// The line that ends a complete report.
const END: &str = "READ-END";

/// The programs the read guest runs: the shell and the applets its `/init` calls.
pub(super) const PROGRAMS: [(&str, &str); 1] = [("busybox", "/bin/busybox")];
/// The modules it needs where the kernel does not build them in: the disk and ext4.
pub(super) const MODULES: [&str; 3] = ["virtio_pci", "virtio_blk", "ext4"];

// glibc's entry points. std links glibc already, so declaring them adds no dependency.
unsafe extern "C" {
    fn mount(
        source: *const c_char,
        target: *const c_char,
        fstype: *const c_char,
        flags: c_ulong,
        data: *const u8,
    ) -> c_int;
    fn umount(target: *const c_char) -> c_int;
    fn llistxattr(path: *const c_char, list: *mut u8, size: usize) -> isize;
    fn lgetxattr(path: *const c_char, name: *const c_char, value: *mut u8, size: usize) -> isize;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

/// `MS_RDONLY` from `<sys/mount.h>`: mount read-only.
const MOUNT_READ_ONLY: c_ulong = 1;
/// `FS_IOC_FIEMAP` from `<linux/fs.h>`: `_IOWR('f', 11, struct fiemap)`.
const FS_IOC_FIEMAP: c_ulong = 0xc020_660b;
/// `FS_IOC_GETFLAGS` from `<linux/fs.h>`: `_IOR('f', 1, long)`; ext4 writes an `int`.
const FS_IOC_GETFLAGS: c_ulong = 0x8008_6601;
/// `EXT4_INLINE_DATA_FL`, the inode flag `debugfs` reports as inline data, empty or not.
const EXT4_INLINE_DATA_FL: c_int = 0x1000_0000;
/// `struct fiemap_extent` flags from `<linux/fiemap.h>`.
const FIEMAP_EXTENT_LAST: u32 = 0x1;
const FIEMAP_EXTENT_DATA_INLINE: u32 = 0x200;
const FIEMAP_EXTENT_UNWRITTEN: u32 = 0x800;
/// How many extents one `FIEMAP` call asks for.
const FIEMAP_BATCH: usize = 256;

/// `struct fiemap` with room for [`FIEMAP_BATCH`] extents.
#[repr(C)]
struct Fiemap {
    start: u64,
    length: u64,
    flags: u32,
    mapped_extents: u32,
    extent_count: u32,
    reserved: u32,
    extents: [FiemapExtent; FIEMAP_BATCH],
}

/// `struct fiemap_extent`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FiemapExtent {
    logical: u64,
    physical: u64,
    length: u64,
    reserved64: [u64; 2],
    flags: u32,
    reserved: [u32; 3],
}

fn cp(p: &Path) -> CString {
    CString::new(p.as_os_str().as_bytes()).unwrap()
}

/// Read every image of `corpus` at each sector size, up to eight guests at a time, and write each
/// report to `work`. A read with no complete report leaves no file and fails the run.
pub(super) fn read(guest: &Guest, work: &Path, corpus: &Path) {
    let mut images: Vec<PathBuf> = fs::read_dir(corpus)
        .unwrap_or_else(|e| panic!("{}: {e}", corpus.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "img"))
        .collect();
    images.sort();
    assert!(!images.is_empty(), "{} holds no image", corpus.display());
    let runs: Vec<(&PathBuf, u32)> = images
        .iter()
        .flat_map(|i| SECTORS.iter().map(move |s| (i, *s)))
        .collect();
    let jobs = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, 8);
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    let kernel = Mutex::new(None);
    std::thread::scope(|scope| {
        for worker in 0..jobs {
            let (next, runs, failed, kernel) = (&next, &runs, &failed, &kernel);
            let report = work.join(format!("read-{worker}.report"));
            scope.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(image, sector)) = runs.get(i) else {
                        break;
                    };
                    let name = image.file_stem().unwrap().to_string_lossy().to_string();
                    let out = work.join(format!("{name}.{sector}.linux"));
                    let _ = fs::remove_file(&out);
                    let disks = vec![
                        format!(
                            "-drive file={},format=raw,if=none,id=d0,readonly=on",
                            image.display()
                        ),
                        format!(
                            "-device virtio-blk-pci,drive=d0,logical_block_size={sector},physical_block_size={sector}"
                        ),
                    ];
                    let lines =
                        guest.boot("read", &disks, &report, 1, READ_MEBIBYTES, READ_SECONDS);
                    if lines.last().map(String::as_str) != Some(END) {
                        failed
                            .lock()
                            .unwrap()
                            .push(format!("{name} at {sector}: {}", lines.join(" | ")));
                        continue;
                    }
                    let mut manifest = String::new();
                    for line in &lines[..lines.len() - 1] {
                        if let Some(version) = line.strip_prefix("KERNEL ") {
                            *kernel.lock().unwrap() = Some(version.to_string());
                        } else if let Some(message) = line.strip_prefix("KLOG ") {
                            println!("{name}\t{sector}\t{message}");
                        } else {
                            manifest.push_str(line);
                            manifest.push('\n');
                        }
                    }
                    fs::write(&out, manifest).unwrap();
                }
            });
        }
    });
    if let Some(version) = kernel.into_inner().unwrap() {
        println!(
            "ext4_oracle_linux read: Linux {version}, {} reads",
            runs.len()
        );
    }
    let failed = failed.into_inner().unwrap();
    if !failed.is_empty() {
        for f in &failed {
            eprintln!("ext4_oracle_linux read: no complete report from {f}");
        }
        std::process::exit(1);
    }
}

/// The guest side: mount `device` read-only at `at`, record the manifest, unmount, and record the
/// kernel's ext4 messages.
pub(super) fn guest(device: &str, at: &str) {
    let version = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
    record(&format!("KERNEL {}", version.trim()));
    let (d, m) = (CString::new(device).unwrap(), CString::new(at).unwrap());
    // SAFETY: NUL-terminated strings that outlive the call, and no data string.
    let mounted = unsafe {
        mount(
            d.as_ptr(),
            m.as_ptr(),
            c"ext4".as_ptr(),
            MOUNT_READ_ONLY,
            std::ptr::null(),
        )
    };
    if mounted != 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        record(&format!("MOUNT-ERROR\terrno {errno}"));
    } else {
        let mut lines = Vec::new();
        walk(Path::new(at), b"", &mut lines);
        lines.sort();
        for line in &lines {
            record(line);
        }
        // SAFETY: a NUL-terminated string that outlives the call.
        assert_eq!(unsafe { umount(m.as_ptr()) }, 0, "umount");
    }
    let log = Command::new("/bin/dmesg").output().unwrap();
    for line in String::from_utf8_lossy(&log.stdout).lines() {
        if line.contains("EXT4-fs") || line.contains("JBD2") {
            // The kernel's timestamp moves from boot to boot; the message does not.
            let message = line.split_once("] ").map_or(line, |(_, m)| m);
            record(&format!("KLOG {message}"));
        }
    }
    record(END);
}

/// Record one line for every entry under `dir`, whose path in the volume is `prefix`.
fn walk(dir: &Path, prefix: &[u8], lines: &mut Vec<String>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()))
        .map(|e| e.unwrap())
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let mut path = prefix.to_vec();
        path.push(b'/');
        path.extend_from_slice(entry.file_name().as_bytes());
        let host = entry.path();
        let metadata = fs::symlink_metadata(&host).unwrap();
        lines.push(line(&host, &path, &metadata));
        if metadata.is_dir() {
            walk(&host, &path, lines);
        }
    }
}

/// The manifest line of one entry.
fn line(host: &Path, path: &[u8], m: &fs::Metadata) -> String {
    let t = m.file_type();
    let kind = if t.is_file() {
        "RegularFile"
    } else if t.is_dir() {
        "Directory"
    } else if t.is_symlink() {
        "Symlink"
    } else if t.is_fifo() {
        "Fifo"
    } else if t.is_char_device() {
        "CharacterDevice"
    } else if t.is_block_device() {
        "BlockDevice"
    } else if t.is_socket() {
        "Socket"
    } else {
        "Unknown"
    };
    let birth = m
        .created()
        .map_or_else(|_| "NO-BIRTH".to_string(), system_time);
    let content = match kind {
        "RegularFile" => {
            let mut data = Vec::new();
            match File::open(host).and_then(|mut f| f.read_to_end(&mut data)) {
                Ok(_) => format!("{}:{:016x}", data.len(), fnv(&data)),
                Err(e) => failure("READ-ERROR", &e),
            }
        }
        "Symlink" => fs::read_link(host).map_or_else(
            |e| failure("READ-ERROR", &e),
            |target| hex(target.as_os_str().as_bytes()),
        ),
        _ => "-".to_string(),
    };
    let extents = match kind {
        "RegularFile" | "Directory" => extents(host, m.blksize()),
        _ => "-".to_string(),
    };
    [
        hex_or_text(path),
        m.ino().to_string(),
        kind.to_string(),
        format!("{:o}", m.mode() & 0o7777),
        m.uid().to_string(),
        m.gid().to_string(),
        m.nlink().to_string(),
        m.size().to_string(),
        time(m.atime(), m.atime_nsec()),
        time(m.ctime(), m.ctime_nsec()),
        time(m.mtime(), m.mtime_nsec()),
        birth,
        content,
        attributes(host),
        extents,
    ]
    .join("\t")
}

/// A failure token with its errno, which no `debugfs_manifest.py` field ever equals.
fn failure(token: &str, e: &std::io::Error) -> String {
    format!("{token} errno {}", e.raw_os_error().unwrap_or(0))
}

/// A time as `debugfs_manifest.py` prints one: signed seconds, and a nine-digit nanosecond part
/// when it is not zero.
fn time(seconds: i64, nanoseconds: i64) -> String {
    if nanoseconds == 0 {
        seconds.to_string()
    } else {
        format!("{seconds}.{nanoseconds:09}")
    }
}

/// A `SystemTime` as [`time`] prints it, before 1970 included.
fn system_time(t: SystemTime) -> String {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => time(d.as_secs() as i64, i64::from(d.subsec_nanos())),
        Err(e) => {
            let d = e.duration();
            let (mut s, n) = (-(d.as_secs() as i64), i64::from(d.subsec_nanos()));
            if n > 0 {
                s -= 1;
                return time(s, 1_000_000_000 - n);
            }
            time(s, 0)
        }
    }
}

/// Every attribute `listxattr` names, as `name=length:FNV-1a-64`, sorted; `none` when there is none.
fn attributes(path: &Path) -> String {
    let p = cp(path);
    let mut list = vec![0u8; 65536];
    // SAFETY: a NUL-terminated path and a buffer of the length given.
    let n = unsafe { llistxattr(p.as_ptr(), list.as_mut_ptr(), list.len()) };
    if n < 0 {
        return failure("LIST-ERROR", &std::io::Error::last_os_error());
    }
    let mut out = Vec::new();
    for name in list[..n as usize]
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
    {
        let cname = CString::new(name).unwrap();
        let mut value = vec![0u8; 65536];
        // SAFETY: NUL-terminated strings and a buffer of the length given.
        let m = unsafe { lgetxattr(p.as_ptr(), cname.as_ptr(), value.as_mut_ptr(), value.len()) };
        let name = String::from_utf8_lossy(name);
        if m < 0 {
            let e = std::io::Error::last_os_error();
            out.push(format!("{name}={}", failure("MISSING", &e)));
            continue;
        }
        value.truncate(m as usize);
        out.push(format!("{name}={}:{:016x}", value.len(), fnv(&value)));
    }
    out.sort();
    if out.is_empty() {
        "none".to_string()
    } else {
        out.join(",")
    }
}

/// The extents `FIEMAP` reports for `path`, as `logical+length@physical` in `block`-byte blocks,
/// `u` marking an unwritten one; `inline` for an inode with the inline-data flag, which `FIEMAP`
/// reports no extent for when the file is empty, and `none` for no extent.
fn extents(path: &Path, block: u64) -> String {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) => return failure("OPEN-ERROR", &e),
    };
    let mut flags: c_int = 0;
    // SAFETY: an open descriptor and an `int` for the flags ext4 writes.
    if unsafe { ioctl(file.as_raw_fd(), FS_IOC_GETFLAGS, &mut flags as *mut c_int) } != 0 {
        return failure("FLAGS-ERROR", &std::io::Error::last_os_error());
    }
    if flags & EXT4_INLINE_DATA_FL != 0 {
        return "inline".to_string();
    }
    let mut out = Vec::new();
    let mut start = 0u64;
    loop {
        let mut map = Box::new(Fiemap {
            start,
            length: u64::MAX - start,
            flags: 0,
            mapped_extents: 0,
            extent_count: FIEMAP_BATCH as u32,
            reserved: 0,
            extents: [FiemapExtent::default(); FIEMAP_BATCH],
        });
        // SAFETY: an open descriptor and a `struct fiemap` with room for the count it names.
        if unsafe { ioctl(file.as_raw_fd(), FS_IOC_FIEMAP, &mut *map as *mut Fiemap) } != 0 {
            return failure("FIEMAP-ERROR", &std::io::Error::last_os_error());
        }
        let got = &map.extents[..map.mapped_extents as usize];
        for e in got {
            if e.flags & FIEMAP_EXTENT_DATA_INLINE != 0 {
                return "inline".to_string();
            }
            let unwritten = if e.flags & FIEMAP_EXTENT_UNWRITTEN != 0 {
                "u"
            } else {
                ""
            };
            out.push(format!(
                "{}+{}@{}{unwritten}",
                e.logical / block,
                e.length.div_ceil(block),
                e.physical / block
            ));
        }
        match got.last() {
            Some(last) if last.flags & FIEMAP_EXTENT_LAST == 0 => {
                start = last.logical + last.length;
            }
            _ => break,
        }
    }
    if out.is_empty() {
        "none".to_string()
    } else {
        out.join(",")
    }
}
