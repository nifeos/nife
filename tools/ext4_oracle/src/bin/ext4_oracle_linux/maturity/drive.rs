//! The guest side of the maturity sweeps: make a volume, run a workload through Linux ext4 or
//! through `rsext4`, judge a damaged volume, or time a dense file past 4 GiB.
//!
//! `rsext4` runs in the same guest as Linux does, over the same `/dev/vda` with `O_DIRECT`, so its
//! writes reach the virtual disk (and `blklogwrites`) in the order it issues them, and a flush is
//! `fdatasync`. Both drivers are then recorded, judged and timed alike.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-ext4-maturity. calef names files.

use std::ffi::{CString, c_char, c_ulong};
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use rsext4::error::Ext4Result;
use rsext4::*;

use super::super::guest::report;
use super::work::{
    BLOCK, FILL_BLOCKS, Fill, Op, State, block_bytes, decode, format_file, groups, total_user_bytes,
};

const DEVICE: &str = "/dev/vda";
const MOUNT: &str = "/mnt";
/// Linux's `errno` for a full device.
const ENOSPC: i32 = 28;
const O_DIRECT: i32 = 0o40000;
const SEEK_DATA: i32 = 3;
const SEEK_HOLE: i32 = 4;

// glibc's entry points; std links glibc already.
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
    fn lseek(fd: i32, offset: i64, whence: i32) -> i64;
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn at(name: &str) -> std::path::PathBuf {
    Path::new(MOUNT).join(name)
}

/// The drivers the sweeps compare.
#[derive(Clone, Copy, PartialEq)]
enum Driver {
    /// Linux ext4, `data=ordered`, delayed allocation on (Linux's default).
    Linux,
    /// Linux ext4, `data=ordered`, `nodelalloc`.
    LinuxNodelalloc,
    /// `rsext4`, in this guest's user space.
    Rsext4,
}

impl Driver {
    fn parse(s: &str) -> Driver {
        match s {
            "ext4" => Driver::Linux,
            "ext4-nodelalloc" => Driver::LinuxNodelalloc,
            "rsext4" => Driver::Rsext4,
            _ => panic!("unknown driver {s}"),
        }
    }
}

fn kernel_mount(options: &str) -> Result<(), String> {
    let data = c(options);
    // SAFETY: every pointer is a NUL-terminated string that outlives the call.
    let r = unsafe {
        mount(
            c(DEVICE).as_ptr(),
            c(MOUNT).as_ptr(),
            c("ext4").as_ptr(),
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

fn kernel_unmount() -> Result<(), String> {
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

/// The bytes written to `/dev/vda` since boot, from the block layer's counters.
fn device_size_bytes() -> u64 {
    let stat = fs::read_to_string("/sys/block/vda/stat").unwrap();
    let sectors: u64 = stat.split_whitespace().nth(6).unwrap().parse().unwrap();
    sectors * 512
}

/// The volume every driver starts from: Linux's `mke2fs` with the distribution's defaults, mounted
/// and unmounted once by the kernel.
fn make() {
    let status = Command::new("/sbin/mke2fs")
        .args(["-q", "-F", "-t", "ext4", "-E"])
        .arg("lazy_itable_init=0,lazy_journal_init=0")
        .arg(DEVICE)
        .status();
    assert!(status.unwrap().success(), "mke2fs");
    kernel_mount("").expect("mount the new volume");
    sync_all();
    kernel_unmount().expect("unmount");
    report("MADE");
}

/// `count` blocks tagged `tag` from file block `block`.
fn payload(tag: u32, block: u64, count: u64) -> Vec<u8> {
    let mut v = vec![0u8; (count * BLOCK) as usize];
    for (i, chunk) in v.chunks_mut(BLOCK as usize).enumerate() {
        block_bytes(tag, block + i as u64, chunk);
    }
    v
}

/// One driver's operations on a mounted volume.
trait Volume {
    /// Run `op`; a full device is `Err(true)`, any other failure a panic.
    fn run(&mut self, op: &Op) -> Result<(), bool>;
}

/// Linux, through system calls on the mounted volume.
struct Kernel;

impl Volume for Kernel {
    fn run(&mut self, op: &Op) -> Result<(), bool> {
        let full = |e: std::io::Error| {
            assert_eq!(e.raw_os_error(), Some(ENOSPC), "{op:?}: {e}");
            true
        };
        match op {
            Op::Create { name } => {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o644)
                    .open(at(name))
                    .map_err(full)?;
            }
            Op::Write {
                name,
                block,
                count,
                tag,
            } => {
                let file = OpenOptions::new().write(true).open(at(name)).unwrap();
                file.write_all_at(&payload(*tag, *block, *count), block * BLOCK)
                    .map_err(full)?;
            }
            Op::Truncate { name, blocks } => {
                let file = OpenOptions::new().write(true).open(at(name)).unwrap();
                file.set_len(blocks * BLOCK).map_err(full)?;
            }
            Op::Rename { from, to } => fs::rename(at(from), at(to)).map_err(full)?,
            Op::Unlink { name } => fs::remove_file(at(name)).map_err(full)?,
            Op::Fsync { name } => File::open(at(name)).unwrap().sync_all().map_err(full)?,
            Op::Sync => sync_all(),
        }
        Ok(())
    }
}

/// `/dev/vda` opened with `O_DIRECT`, as `rsext4` sees a disk: 4,096-byte sectors, and a flush
/// that is `fdatasync`.
struct Direct {
    file: File,
    blocks: u64,
    buffer: Aligned,
}

/// A buffer aligned to 4,096 bytes, as `O_DIRECT` needs.
struct Aligned {
    pointer: *mut u8,
    length: usize,
}

impl Aligned {
    fn layout(length: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(length, BLOCK as usize).unwrap()
    }

    fn get(&mut self, length: usize) -> &mut [u8] {
        if length > self.length {
            if self.length > 0 {
                // SAFETY: allocated by `alloc` below with this same layout.
                unsafe { std::alloc::dealloc(self.pointer, Self::layout(self.length)) };
            }
            // SAFETY: the layout has a non-zero size, since every request is whole sectors.
            self.pointer = unsafe { std::alloc::alloc(Self::layout(length)) };
            assert!(!self.pointer.is_null(), "the allocation");
            self.length = length;
        }
        // SAFETY: `pointer` holds `self.length >= length` bytes, owned by `self` and borrowed
        // mutably with it.
        unsafe { std::slice::from_raw_parts_mut(self.pointer, length) }
    }
}

impl Drop for Aligned {
    fn drop(&mut self) {
        if self.length > 0 {
            // SAFETY: allocated by `get` with this same layout.
            unsafe { std::alloc::dealloc(self.pointer, Self::layout(self.length)) };
        }
    }
}

impl Direct {
    fn open() -> Direct {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_DIRECT)
            .open(DEVICE)
            .unwrap();
        let length = fs::read_to_string("/sys/block/vda/size")
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
            * 512;
        Direct {
            file,
            blocks: length / BLOCK,
            buffer: Aligned {
                pointer: std::ptr::null_mut(),
                length: 0,
            },
        }
    }
}

impl BlockIo for Direct {
    fn read(&mut self, buffer: &mut [u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        let n = count as usize * BLOCK as usize;
        let aligned = self.buffer.get(n);
        self.file
            .read_exact_at(aligned, sector.raw() * BLOCK)
            .map_err(|_| rsext4::error::Ext4Error::io())?;
        buffer[..n].copy_from_slice(aligned);
        Ok(())
    }
    fn write(&mut self, buffer: &[u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        let n = count as usize * BLOCK as usize;
        let aligned = self.buffer.get(n);
        aligned.copy_from_slice(&buffer[..n]);
        self.file
            .write_all_at(aligned, sector.raw() * BLOCK)
            .map_err(|_| rsext4::error::Ext4Error::io())
    }
    fn flush(&mut self) -> Ext4Result<()> {
        self.file
            .sync_data()
            .map_err(|_| rsext4::error::Ext4Error::io())
    }
    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(BLOCK as u32, self.blocks)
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
        Ok(Ext4Timestamp::new(1_600_000_000, 0))
    }
}

const CONTEXT: MutationContext = MutationContext::new(0, 0, 0, 0);

type Mounted = Ext4<Direct, MountedServices<(), NoopObserver>>;

/// `rsext4`, on the raw device.
struct Library {
    fs: Mounted,
}

impl Library {
    fn mount() -> Library {
        let services = MountServices::new(FixedClock, (), NoopObserver);
        let fs = Ext4::mount(Direct::open(), services, MountOptions::read_write())
            .unwrap_or_else(|e| panic!("rsext4 mount: {e:?}"));
        Library { fs }
    }

    fn inode(&mut self, name: &str) -> InodeNumber {
        let root = self.fs.root_inode();
        self.fs
            .lookup_child(root, FileName::new(name.as_bytes()).unwrap())
            .unwrap()
            .unwrap_or_else(|| panic!("{name} is missing"))
            .number
    }
}

impl Volume for Library {
    fn run(&mut self, op: &Op) -> Result<(), bool> {
        let root = self.fs.root_inode();
        let full = |e: rsext4::error::Ext4Error| {
            assert!(e.kind() == Ext4ErrorKind::NoSpace, "rsext4 {op:?}: {e:?}");
            true
        };
        match op {
            Op::Create { name } => {
                self.fs
                    .create_regular_file(
                        CONTEXT,
                        root,
                        FileName::new(name.as_bytes()).unwrap(),
                        FilePermissions::new(0o644).unwrap(),
                    )
                    .map_err(full)?;
            }
            Op::Write {
                name,
                block,
                count,
                tag,
            } => {
                let h = self.inode(name);
                // At most 1 MiB per call, so a dense file never needs its bytes in memory at once.
                let step = 256;
                let mut b = *block;
                while b < block + count {
                    let n = step.min(block + count - b);
                    self.fs
                        .write_inode(h, b * BLOCK, &payload(*tag, b, n))
                        .map_err(full)?;
                    b += n;
                }
            }
            Op::Truncate { name, blocks } => {
                let h = self.inode(name);
                self.fs.truncate_inode(h, blocks * BLOCK).map_err(full)?;
            }
            Op::Rename { from, to } => {
                let outcome = self
                    .fs
                    .rename(
                        root,
                        FileName::new(from.as_bytes()).unwrap(),
                        root,
                        FileName::new(to.as_bytes()).unwrap(),
                        RenameOptions::REPLACE,
                    )
                    .map_err(full)?;
                if let Some(replaced) = outcome.replaced.filter(|r| r.requires_reap()) {
                    self.fs.reap_unlinked_inode(replaced.inode).map_err(full)?;
                }
            }
            Op::Unlink { name } => {
                let outcome = self
                    .fs
                    .unlink(root, FileName::new(name.as_bytes()).unwrap())
                    .map_err(full)?;
                if outcome.requires_reap() {
                    self.fs.reap_unlinked_inode(outcome.inode).map_err(full)?;
                }
            }
            Op::Fsync { .. } | Op::Sync => self.fs.sync().map_err(full)?,
        }
        Ok(())
    }
}

/// Run `ops` on `volume`; a full device panics, since only the fill phase expects one.
fn run_all(volume: &mut dyn Volume, ops: &[Op]) {
    for op in ops {
        volume
            .run(op)
            .unwrap_or_else(|_| panic!("{op:?}: the device is full"));
    }
}

/// The fill phase of `enospc`: files of [`FILL_BLOCKS`] blocks, one block per write so the device
/// fills at a block, each file made durable, until a create or a write finds the device full.
fn fill(volume: &mut dyn Volume) -> Fill {
    let mut whole = 0;
    loop {
        let name = format!("g0-f{whole:03}");
        if volume.run(&Op::Create { name: name.clone() }).is_err() {
            return Fill { whole, last: None };
        }
        for b in 0..FILL_BLOCKS {
            let op = Op::Write {
                name: name.clone(),
                block: b,
                count: 1,
                tag: (1 << 20) + whole as u32 + 1,
            };
            if volume.run(&op).is_err() {
                run_all(volume, &[Op::Fsync { name }]);
                return Fill {
                    whole,
                    last: Some(b),
                };
            }
        }
        run_all(volume, &[Op::Fsync { name }]);
        whole += 1;
    }
}

/// The ops of the groups as one sequence for a single-threaded driver: each group's next step
/// (its operations up to and including the next fsync or sync) in turn.
fn interleaved(groups: &[Vec<Op>]) -> Vec<Op> {
    let mut steps: Vec<Vec<Vec<Op>>> = groups
        .iter()
        .map(|g| {
            let mut out = vec![vec![]];
            for op in g {
                out.last_mut().unwrap().push(op.clone());
                if matches!(op, Op::Fsync { .. } | Op::Sync) {
                    out.push(vec![]);
                }
            }
            out.reverse();
            out
        })
        .collect();
    let mut out = Vec::new();
    while steps.iter().any(|s| !s.is_empty()) {
        for s in steps.iter_mut() {
            if let Some(step) = s.pop() {
                out.extend(step);
            }
        }
    }
    out
}

/// The workload `workload` through `driver`, between a mount and an unmount. Reports `FILL` for
/// `enospc`, then `STAT <seconds> <user bytes> <device bytes>` and `WORKLOAD`.
fn work(driver: Driver, workload: &str) {
    let written = device_size_bytes();
    let start = Instant::now();
    match driver {
        Driver::Linux => kernel_mount("").expect("mount"),
        Driver::LinuxNodelalloc => kernel_mount("nodelalloc").expect("mount"),
        Driver::Rsext4 => {}
    }
    if let Some(line) = fs::read_to_string("/proc/mounts")
        .unwrap()
        .lines()
        .find(|l| l.split(' ').nth(1) == Some(MOUNT))
    {
        report(&format!("OPTIONS {line}"));
    }
    let mut library = (driver == Driver::Rsext4).then(Library::mount);
    let mut kernel = Kernel;
    let volume: &mut dyn Volume = match library.as_mut() {
        Some(l) => l,
        None => &mut kernel,
    };
    let mut all = groups(workload, None);
    if workload == "enospc" {
        let f = fill(volume);
        report(&format!(
            "FILL {} {}",
            f.whole,
            f.last.map_or("-".to_string(), |l| l.to_string())
        ));
        let full = groups(workload, Some(f));
        let done = f.whole * 3 + f.last.map_or(0, |l| if l > 0 { 3 } else { 2 });
        run_all(volume, &full[0][done..]);
        all = full;
    } else if driver != Driver::Rsext4 && all.len() > 1 {
        std::thread::scope(|scope| {
            for g in &all {
                scope.spawn(move || run_all(&mut Kernel, g));
            }
        });
    } else {
        run_all(volume, &interleaved(&all));
    }
    match library {
        Some(Library { mut fs }) => fs
            .unmount()
            .unwrap_or_else(|e| panic!("rsext4 unmount: {e:?}")),
        None => kernel_unmount().expect("unmount"),
    }
    let seconds = start.elapsed().as_secs_f64();
    report(&format!(
        "STAT {seconds} {} {}",
        total_user_bytes(&all),
        device_size_bytes() - written
    ));
    report("WORKLOAD");
}

/// The bytes of `path` as a [`super::work::File`], reading only its data (`SEEK_DATA`), so a
/// sparse file past 4 GiB reads in milliseconds.
fn read_file(path: &Path) -> std::io::Result<super::work::File> {
    use std::os::fd::AsRawFd;
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut out = super::work::File {
        size,
        blocks: Default::default(),
    };
    let fd = file.as_raw_fd();
    let mut offset = 0i64;
    let mut buffer = vec![0u8; 1 << 20];
    while (offset as u64) < size {
        // SAFETY: a file descriptor this function owns.
        let data = unsafe { lseek(fd, offset, SEEK_DATA) };
        if data < 0 {
            break;
        }
        // SAFETY: as above.
        let hole = unsafe { lseek(fd, data, SEEK_HOLE) };
        let (first, end) = (data as u64 / BLOCK, (hole as u64).div_ceil(BLOCK));
        let mut b = first;
        while b < end {
            let n = (end - b).min(256);
            let want = (n * BLOCK) as usize;
            let chunk = &mut buffer[..want];
            chunk.fill(0);
            let mut got = 0;
            while got < want {
                let k = file.read_at(&mut chunk[got..], b * BLOCK + got as u64)?;
                if k == 0 {
                    break;
                }
                got += k;
            }
            for (i, block) in chunk.chunks(BLOCK as usize).enumerate() {
                let tags = decode(b + i as u64, block);
                if tags.iter().any(|t| *t != super::work::ZERO) {
                    out.blocks.insert(b + i as u64, tags);
                }
            }
            b += n;
        }
        offset = hole;
    }
    Ok(out)
}

/// Every name in the root directory but `lost+found`, read back: a `FILE` line per regular file,
/// an `OTHER` line per anything else.
fn read_all() -> Result<State, String> {
    let mut state = State::new();
    let entries = fs::read_dir(MOUNT).map_err(|e| format!("readdir: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("readdir: {e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "lost+found" {
            continue;
        }
        let kind = entry.file_type().map_err(|e| format!("stat {name}: {e}"))?;
        if !kind.is_file() {
            report(&format!("OTHER {name}"));
            continue;
        }
        let f = read_file(&entry.path()).map_err(|e| format!("read {name}: {e}"))?;
        state.insert(name, f);
    }
    Ok(state)
}

/// Judge the volume: the kernel mounts it (replaying its journal), reads every name back and
/// unmounts, then `e2fsck -fn`. Reports `MOUNT`, `FILE` lines, `READ`, `UNMOUNT`, `CHECK`, the
/// kernel's ext4 messages as `KLOG`, and `JUDGED`.
fn judge() {
    match kernel_mount("") {
        Err(why) => report(&format!("MOUNT refused {why}")),
        Ok(()) => {
            report("MOUNT ok");
            match read_all() {
                Ok(state) => {
                    for (name, f) in &state {
                        report(&format!("FILE {name} {}", format_file(f)));
                    }
                    report("READ ok");
                }
                Err(why) => report(&format!("READ refused {why}")),
            }
            match kernel_unmount() {
                Ok(()) => report("UNMOUNT ok"),
                Err(why) => report(&format!("UNMOUNT refused {why}")),
            }
        }
    }
    let out = Command::new("/sbin/e2fsck")
        .args(["-fn", DEVICE])
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    let first: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(6)
        .collect();
    report(&format!(
        "CHECK {} {}",
        out.status.code().unwrap_or(-1),
        first.join(" | ")
    ));
    let log = Command::new("/bin/dmesg").output().unwrap();
    for line in String::from_utf8_lossy(&log.stdout).lines() {
        if line.contains("EXT4-fs") || line.contains("JBD2") {
            report(&format!("KLOG {line}"));
        }
    }
    report("JUDGED");
}

/// A dense file past 4 GiB: 4.5 GiB written in 1 MiB requests, made durable, the volume unmounted;
/// then the kernel reads every block back and `e2fsck -fn` checks the volume. Reports
/// `DENSE <write seconds> <device bytes> <read seconds> <wrong blocks> <check exit>`.
fn dense(driver: Driver) {
    const BLOCKS: u64 = (4608 << 20) / BLOCK;
    make();
    let written = device_size_bytes();
    let start = Instant::now();
    let name = "g0-dense".to_string();
    let create = Op::Create { name: name.clone() };
    let write = |b: u64| Op::Write {
        name: name.clone(),
        block: b,
        count: 256,
        tag: 7,
    };
    match driver {
        Driver::Rsext4 => {
            let mut library = Library::mount();
            run_all(&mut library, &[create]);
            for b in (0..BLOCKS).step_by(256) {
                run_all(&mut library, &[write(b)]);
            }
            run_all(&mut library, &[Op::Sync]);
            library
                .fs
                .unmount()
                .unwrap_or_else(|e| panic!("rsext4 unmount: {e:?}"));
        }
        _ => {
            kernel_mount(if driver == Driver::Linux {
                ""
            } else {
                "nodelalloc"
            })
            .expect("mount");
            let file = File::create(at(&name)).unwrap();
            for b in (0..BLOCKS).step_by(256) {
                file.write_all_at(&payload(7, b, 256), b * BLOCK).unwrap();
            }
            file.sync_all().unwrap();
            drop(file);
            kernel_unmount().expect("unmount");
        }
    }
    let write_seconds = start.elapsed().as_secs_f64();
    let device = device_size_bytes() - written;
    kernel_mount("").expect("mount to read back");
    let start = Instant::now();
    let f = read_file(&at(&name)).unwrap();
    let read_seconds = start.elapsed().as_secs_f64();
    let wrong = (0..BLOCKS)
        .filter(|b| f.blocks.get(b) != Some(&[7; 8]))
        .count();
    kernel_unmount().expect("unmount");
    let check = Command::new("/sbin/e2fsck")
        .args(["-fn", DEVICE])
        .output()
        .unwrap();
    report(&format!(
        "DENSE {write_seconds} {device} {read_seconds} {wrong} {} {}",
        f.size,
        check.status.code().unwrap_or(-1)
    ));
    std::io::stdout().flush().unwrap();
}

/// Run the maturity role `parts` names: `m-make`, `m-work,<driver>,<workload>`, `m-judge` or
/// `m-dense,<driver>`.
pub(crate) fn run(parts: &[&str]) {
    fs::create_dir_all(MOUNT).unwrap();
    match parts[0] {
        "m-make" => make(),
        "m-work" => work(Driver::parse(parts[1]), parts[2]),
        "m-judge" => judge(),
        "m-dense" => dense(Driver::parse(parts[1])),
        other => panic!("unknown role {other}"),
    }
}
