//! **The Linux side of milestone 1133 (filesystem operations on one ext4 volume, through nife and
//! through Linux).** A static binary run as PID 1 in a one-file initramfs under QEMU. It loads the
//! ext4 and virtio-blk modules it was given (a kernel that has them built in answers EEXIST, which
//! is fine), mounts the scratch disk, runs the phases `file_system_fixture::operations` defines and
//! the data phases `fs_throughput` times on nife, prints one line per phase, and powers the machine
//! off. It is PID 1, so exiting would panic the kernel. The operations run twice: on the default
//! mount, and again after a remount with `sync`, which makes each operation durable before it
//! returns, as nife's file server does (`sync_fs_ops_*`).
//!
//! The shape is kept identical to nife's by hand, because this file is compiled by `rustc` alone,
//! outside the workspace, exactly as `linux_fs.rs` is: a benchmark that needed the workspace to
//! build could not run on a machine that is not this one. `FILES`, `LISTINGS`, `SYNCS`,
//! `SYNC_BYTES`, `UNIT`, `BLOCKS` and the two seeds below repeat constants of the `operations` and
//! `throughput` modules of the `file_system_fixture` crate.
//!
//! The data phases run twice: buffered, as a Linux program writes a file, and with `O_DIRECT`, the
//! apples-to-apples row, since nife's file server caches no data. The metadata phases run through
//! the page and directory caches, as there is no switch that turns the dentry cache off; nife's
//! server has its own listing cache.
//!
//! Output lines: `linuxfs <name> <nanoseconds per operation> ns/op`. `run_linux_fs_operations.sh`
//! builds, boots and collects them. Not a nife program; the build is `rustc -O` for a musl target.

use std::time::Instant;

unsafe extern "C" {
    fn mount(src: *const u8, target: *const u8, fstype: *const u8, flags: u64, data: *const u8) -> i32;
    fn mkdir(path: *const u8, mode: u32) -> i32;
    fn open(path: *const std::os::raw::c_char, flags: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn pread(fd: i32, buf: *mut u8, n: usize, off: i64) -> isize;
    fn pwrite(fd: i32, buf: *const u8, n: usize, off: i64) -> isize;
    fn unlink(path: *const u8) -> i32;
    fn rename(from: *const u8, to: *const u8) -> i32;
    fn rmdir(path: *const u8) -> i32;
    fn fsync(fd: i32) -> i32;
    fn sync();
    fn umount(target: *const u8) -> i32;
    fn usleep(microseconds: u32) -> i32;
    fn memalign(align: usize, size: usize) -> *mut u8;
    fn reboot(cmd: i32) -> i32;
    fn syscall(num: std::os::raw::c_long, ...) -> std::os::raw::c_long;
    fn __errno_location() -> *mut i32;
    fn opendir(path: *const u8) -> *mut u8;
    fn readdir(dir: *mut u8) -> *mut u8;
    fn closedir(dir: *mut u8) -> i32;
    fn fstat(fd: i32, buf: *mut u8) -> i32;
    fn stat(path: *const u8, buf: *mut u8) -> i32;
}

#[cfg(target_arch = "x86_64")]
const SYS_FINIT_MODULE: std::os::raw::c_long = 313;
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
const SYS_FINIT_MODULE: std::os::raw::c_long = 273;

const O_RDONLY: i32 = 0;
const O_WRONLY: i32 = 1;
const O_RDWR: i32 = 2;
const O_CREAT: i32 = 0o100;
const O_EXCL: i32 = 0o200;
const O_TRUNC: i32 = 0o1000;
// aarch64 has its own value; x86_64 and riscv64 (the generic table) share one.
const O_DIRECT: i32 = if cfg!(target_arch = "aarch64") { 0o200000 } else { 0o40000 };
const MOUNT_SYNCHRONOUS: u64 = 16;
const MOUNT_REMOUNT: u64 = 32;
const RB_POWER_OFF: i32 = 0x4321fedc_u32 as i32;

const FILES: u64 = 256;
const LISTINGS: u64 = 16;
const SYNCS: u64 = 16;
const SYNC_BYTES: usize = 4096;
const UNIT: usize = 64 * 1024;
const BLOCKS: u64 = 16;
const WARMUP: u64 = 8;
const THROUGHPUT_SEED: u64 = 0x38F5_7042_1DEA;

/// `open(2)` of a NUL-terminated byte path.
///
/// # Safety
/// `path` points at a NUL-terminated string.
unsafe fn sys_open(path: *const u8, flags: i32, mode: u32) -> i32 {
    unsafe { open(path.cast(), flags, mode) }
}

fn errno() -> i32 {
    unsafe { *__errno_location() }
}

fn xorshift(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn paint(buf: &mut [u8], state: &mut u64) {
    for chunk in buf.chunks_exact_mut(8) {
        chunk.copy_from_slice(&xorshift(state).to_ne_bytes());
    }
}

fn next_offset(state: &mut u64) -> i64 {
    ((xorshift(state) % BLOCKS) * UNIT as u64) as i64
}

/// `"/mnt/operations/<prefix><four digits>\0"`.
fn path(prefix: u8, index: u64) -> [u8; 24] {
    let mut p = [0u8; 24];
    let text = format!("/mnt/operations/{}{:04}\0", prefix as char, index);
    p[..text.len()].copy_from_slice(text.as_bytes());
    p
}

fn report(name: &str, start: Instant, operations: u64) {
    let nanoseconds = start.elapsed().as_nanos() as f64 / operations as f64;
    println!("linuxfs {name} {nanoseconds:.0} ns/op");
}

/// The four data phases of `fs_throughput`, same fixed seed and offsets, `direct` adding `O_DIRECT`.
fn data_phases(tag: &str, direct: bool) {
    let extra = if direct { O_DIRECT } else { 0 };
    let name = b"/mnt/throughput\0";
    let buf = unsafe { memalign(4096, UNIT) };
    assert!(!buf.is_null());
    let slice = unsafe { std::slice::from_raw_parts_mut(buf, UNIT) };
    let mut payload = 0x9E37_79B9_7F4A_7C15_u64;

    unsafe { unlink(name.as_ptr()) };
    let fd = unsafe { sys_open(name.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC | extra, 0o644) };
    assert!(fd >= 0, "open for write, errno {}", errno());
    let t = Instant::now();
    for k in 0..BLOCKS {
        paint(slice, &mut payload);
        let n = unsafe { pwrite(fd, buf, UNIT, (k * UNIT as u64) as i64) };
        assert!(n == UNIT as isize, "short write {n}, errno {}", errno());
    }
    report(&format!("{tag}_seq_write"), t, BLOCKS);
    unsafe { close(fd) };
    // Dirty pages and the journal finish outside the read phases' windows; nife has none to wait for.
    unsafe {
        sync();
        usleep(250_000);
    }

    let fd = unsafe { sys_open(name.as_ptr(), O_RDONLY | extra, 0) };
    assert!(fd >= 0);
    for _ in 0..WARMUP {
        unsafe { pread(fd, buf, UNIT, 0) };
    }
    let t = Instant::now();
    for k in 0..BLOCKS {
        let n = unsafe { pread(fd, buf, UNIT, (k * UNIT as u64) as i64) };
        assert!(n == UNIT as isize, "short read {n}");
    }
    report(&format!("{tag}_seq_read"), t, BLOCKS);

    let mut rng = THROUGHPUT_SEED;
    for _ in 0..WARMUP {
        unsafe { pread(fd, buf, UNIT, next_offset(&mut rng)) };
    }
    let t = Instant::now();
    for _ in 0..BLOCKS {
        let n = unsafe { pread(fd, buf, UNIT, next_offset(&mut rng)) };
        assert!(n == UNIT as isize);
    }
    report(&format!("{tag}_rand_read"), t, BLOCKS);
    unsafe { close(fd) };

    let fd = unsafe { sys_open(name.as_ptr(), O_RDWR | extra, 0) };
    assert!(fd >= 0);
    for _ in 0..WARMUP {
        paint(slice, &mut payload);
        unsafe { pwrite(fd, buf, UNIT, next_offset(&mut rng)) };
    }
    let t = Instant::now();
    for _ in 0..BLOCKS {
        paint(slice, &mut payload);
        let n = unsafe { pwrite(fd, buf, UNIT, next_offset(&mut rng)) };
        assert!(n == UNIT as isize);
    }
    report(&format!("{tag}_rand_write"), t, BLOCKS);
    unsafe { close(fd) };
}

fn list_once() -> u64 {
    let dir = unsafe { opendir(b"/mnt/operations\0".as_ptr()) };
    assert!(!dir.is_null());
    let mut entries = 0;
    while !unsafe { readdir(dir) }.is_null() {
        entries += 1;
    }
    unsafe { closedir(dir) };
    entries
}

/// The six phases, and a cold list, as `<tag>fs_ops_*` lines.
fn operations(tag: &str) {
    unsafe { mkdir(b"/mnt/operations\0".as_ptr(), 0o755) };
    let mut scratch = [0u8; 256];

    let t = Instant::now();
    for i in 0..FILES {
        let p = path(b'a', i);
        let fd = unsafe { sys_open(p.as_ptr(), O_WRONLY | O_CREAT | O_EXCL, 0o644) };
        assert!(fd >= 0, "create, errno {}", errno());
        unsafe { close(fd) };
    }
    report(&format!("{tag}fs_ops_create"), t, FILES);

    // Open, size, close: the three requests nife's stat is.
    let t = Instant::now();
    for i in 0..FILES {
        let p = path(b'a', i);
        let fd = unsafe { sys_open(p.as_ptr(), O_RDONLY, 0) };
        assert!(fd >= 0);
        assert!(unsafe { fstat(fd, scratch.as_mut_ptr()) } == 0);
        unsafe { close(fd) };
    }
    report(&format!("{tag}fs_ops_stat"), t, FILES);

    // The one-call `stat(2)`, for a reader who wants Linux's cheapest way to the same answer.
    let t = Instant::now();
    for i in 0..FILES {
        let p = path(b'a', i);
        assert!(unsafe { stat(p.as_ptr(), scratch.as_mut_ptr()) } == 0);
    }
    report(&format!("{tag}fs_ops_stat_path"), t, FILES);

    let t = Instant::now();
    for _ in 0..LISTINGS {
        assert!(list_once() >= FILES);
    }
    report(&format!("{tag}fs_ops_list"), t, LISTINGS);

    let t = Instant::now();
    for i in 0..FILES {
        let (from, to) = (path(b'a', i), path(b'b', i));
        assert!(unsafe { rename(from.as_ptr(), to.as_ptr()) } == 0);
    }
    report(&format!("{tag}fs_ops_rename"), t, FILES);

    let t = Instant::now();
    for i in 0..FILES {
        let p = path(b'b', i);
        assert!(unsafe { unlink(p.as_ptr()) } == 0);
    }
    report(&format!("{tag}fs_ops_unlink"), t, FILES);

    // A write at a new offset, then the flush, timed together; one untimed pair first.
    let buf = unsafe { memalign(4096, SYNC_BYTES) };
    let slice = unsafe { std::slice::from_raw_parts_mut(buf, SYNC_BYTES) };
    let mut payload = 0x1133_0000_0000_0001_u64;
    let fd = unsafe { sys_open(b"/mnt/operations/durable\0".as_ptr(), O_WRONLY | O_CREAT | O_EXCL, 0o644) };
    assert!(fd >= 0);
    let mut one = |offset: i64| {
        paint(slice, &mut payload);
        let n = unsafe { pwrite(fd, buf, SYNC_BYTES, offset) };
        assert!(n == SYNC_BYTES as isize);
        assert!(unsafe { fsync(fd) } == 0);
    };
    one(0);
    let t = Instant::now();
    for k in 1..=SYNCS {
        one((k * SYNC_BYTES as u64) as i64);
    }
    report(&format!("{tag}fs_ops_fsync"), t, SYNCS);
    unsafe { close(fd) };

    // Linux only: the same list with the caches dropped first, which nife has no switch for.
    unsafe {
        sync();
    }
    let fd = unsafe { sys_open(b"/proc/sys/vm/drop_caches\0".as_ptr(), O_WRONLY, 0) };
    if fd >= 0 {
        unsafe {
            pwrite(fd, b"3".as_ptr(), 1, 0);
            close(fd);
        }
        // The directory is empty by now; make it again so the cold list has something to list.
        for i in 0..FILES {
            let p = path(b'c', i);
            let f = unsafe { sys_open(p.as_ptr(), O_WRONLY | O_CREAT, 0o644) };
            unsafe { close(f) };
        }
        unsafe {
            sync();
            let fd = sys_open(b"/proc/sys/vm/drop_caches\0".as_ptr(), O_WRONLY, 0);
            pwrite(fd, b"3".as_ptr(), 1, 0);
            close(fd);
        }
        let t = Instant::now();
        assert!(list_once() >= FILES);
        report(&format!("{tag}fs_ops_list_cold"), t, 1);
        for i in 0..FILES {
            let p = path(b'c', i);
            unsafe { unlink(p.as_ptr()) };
        }
    }
    unsafe {
        unlink(b"/mnt/operations/durable\0".as_ptr());
        rmdir(b"/mnt/operations\0".as_ptr());
    }
}

fn insert_module(path: &[u8]) {
    let fd = unsafe { sys_open(path.as_ptr(), O_RDONLY, 0) };
    if fd < 0 {
        return;
    }
    let r = unsafe { syscall(SYS_FINIT_MODULE, fd as std::os::raw::c_long, c"".as_ptr(), 0) };
    if r != 0 {
        println!(
            "linuxfs note: {} not inserted, errno {}",
            String::from_utf8_lossy(&path[..path.len() - 1]),
            errno()
        );
    }
    unsafe { close(fd) };
}

fn main() {
    unsafe {
        mkdir(c"/dev".as_ptr() as *const u8, 0o755);
        mkdir(c"/proc".as_ptr() as *const u8, 0o755);
        mount(c"devtmpfs".as_ptr() as *const u8, c"/dev".as_ptr() as *const u8, c"devtmpfs".as_ptr() as *const u8, 0, core::ptr::null());
        mount(c"proc".as_ptr() as *const u8, c"/proc".as_ptr() as *const u8, c"proc".as_ptr() as *const u8, 0, core::ptr::null());
    }
    // `/mods/order` lists the module files in dependency order, one path a line; absent when the
    // kernel has everything built in.
    if let Ok(order) = std::fs::read_to_string("/mods/order") {
        for line in order.lines() {
            let mut p = format!("/mods/{line}").into_bytes();
            p.push(0);
            insert_module(&p);
        }
    }
    // The disk may take a moment to appear after its driver loads.
    for _ in 0..50 {
        if unsafe { sys_open(b"/dev/vda\0".as_ptr(), O_RDONLY, 0) } >= 0 {
            break;
        }
        unsafe { usleep(100_000) };
    }
    unsafe {
        mkdir(c"/mnt".as_ptr() as *const u8, 0o755);
        let r = mount(c"/dev/vda".as_ptr() as *const u8, c"/mnt".as_ptr() as *const u8, c"ext4".as_ptr() as *const u8, 0, core::ptr::null());
        let mount_errno = errno();
        if r != 0 {
            let devices: Vec<String> = std::fs::read_dir("/dev")
                .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            println!("linuxfs note: mount errno {mount_errno}; /dev holds {} entries", devices.len());
            let _ = devices;
            println!("linuxfs note: filesystems {:?}", std::fs::read_to_string("/proc/filesystems").unwrap_or_default());
            println!("linuxfs note: mnt exists {}", std::path::Path::new("/mnt").exists());
        }
        assert!(r == 0, "mount ext4 failed, errno {mount_errno}");
    }
    println!("linuxfs mounted");
    data_phases("fs_buffered", false);
    data_phases("fs_direct", true);
    operations("");
    // The same phases with every operation synchronous (`-o sync`): the mount option that gives
    // Linux's ext4 the durability nife's file server has, which commits each operation before it
    // replies. The default mount defers the journal commit for seconds.
    unsafe {
        let r = mount(
            core::ptr::null(),
            c"/mnt".as_ptr() as *const u8,
            core::ptr::null(),
            MOUNT_REMOUNT | MOUNT_SYNCHRONOUS,
            core::ptr::null(),
        );
        assert!(r == 0, "remount sync failed, errno {}", errno());
    }
    operations("sync_");
    unsafe {
        sync();
        umount(c"/mnt".as_ptr() as *const u8);
    }
    println!("linuxfs done");
    unsafe {
        reboot(RB_POWER_OFF);
    }
    std::process::exit(0);
}
