//! **The ext4 workload** (milestone 190 (ext4, read and write), its QEMU leg): a script the host
//! put on a Linux-formatted ext4 volume, run through the file-service contract against the
//! test-only `ext4_server_program`, so that what Linux reads back afterwards is what a client of
//! the server wrote.
//!
//! The script is the file `workload` at the volume's root, written by
//! `tools/ext4_oracle/qemu_round_trip.py` before `mkfs.ext4 -d` packs the volume. Each line is
//! one operation, its words separated by one space; every path is relative to the root:
//!
//! - `mkdir P`: make the directory `P`.
//! - `copy S D`: read the file `S`, which Linux wrote, and write its bytes into a new file `D`.
//! - `check P LENGTH SEED`: read the file `P` and require it to hold `LENGTH` bytes of the
//!   xorshift64 stream of `SEED`, the stream `borg_round_trip.py` and `write_compare.py` use.
//! - `put P LENGTH SEED`: create the file `P` and write that stream into it.
//! - `rename A B`, `unlink P`, `rmdir P`: as the verbs of those names.
//! - `setxattr P NAME LENGTH SEED`: set the attribute `NAME` of `P` to that stream, kind `RAW`.
//! - `sync`: `SYNC` the volume.
//!
//! It reports [`fixture::SUCCESS`] and the number of lines run, or the raw reply of the request
//! the server refused, `0xBADD_0000 | stage << 12 | errno`, and the index of the line.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu, for the module, the
//! file and the script's words. calef names files.

use file_system_fixture as fixture;
use moho_abi::file_system;
use moho_abi::file_system::directory::rights;
use moho_abi::file_system::extended_attribute;
use user_mode_runtime::{call, exit, send};

use crate::channel::{FILE, REPORT, WINDOW, get_page, put_page, put_page_at};

/// The role's number, chosen by `arg0` at START; the kernel test passes the same value.
pub(crate) const ROLE: u64 = 15;

/// The longest script this role runs: one read of the window.
const SCRIPT_BYTES: usize = file_system::MAXIMUM_TRANSFER_BYTES;

/// The script, in `.bss` rather than on the one-page stack.
static mut SCRIPT: [u8; SCRIPT_BYTES] = [0; SCRIPT_BYTES];

/// What a failure report names: which kind of request the server refused.
const STAGE_OPEN: u64 = 1;
const STAGE_READ: u64 = 2;
const STAGE_WRITE: u64 = 3;
const STAGE_NAMED: u64 = 4;
const STAGE_SYNC: u64 = 5;
/// The bytes read back differ from the stream the line names, or the script is malformed.
const STAGE_MISMATCH: u64 = 6;
const STAGE_SCRIPT: u64 = 7;

/// Report a refusal and stop: the raw reply, the stage and errno, and the line index.
fn fail(stage: u64, r0: u64, line: u64) -> ! {
    let errno = if (r0 as i64) < 0 {
        (-(r0 as i64)) as u64
    } else {
        0
    };
    send(REPORT, r0, 0xBADD_0000 | (stage << 12) | errno, line);
    exit();
}

/// One request; the reply's first word, or the stop that reports it.
fn request(
    op: file_system::Operation,
    handle: u64,
    length: usize,
    w1: u64,
    stage: u64,
    line: u64,
) -> u64 {
    let (r0, _) = call(
        FILE,
        file_system::request(op, handle, length as u64).expect("a request the contract packs"),
        w1,
    );
    if (r0 as i64) < 0 {
        fail(stage, r0, line);
    }
    r0
}

/// A request that names something: `name` goes into the window first.
fn named(
    op: file_system::Operation,
    handle: u64,
    name: &[u8],
    w1: u64,
    stage: u64,
    line: u64,
) -> u64 {
    put_page(name);
    request(op, handle, name.len(), w1, stage, line)
}

fn close(handle: u64, line: u64) {
    if handle != file_system::ROOT {
        request(
            file_system::Operation::CLOSE,
            handle,
            0,
            0,
            STAGE_NAMED,
            line,
        );
    }
}

/// The parent directory's handle (`ROOT` for a name at the root, else an `OPENDIR` of the path
/// below it) and the last component.
fn parent(path: &[u8], line: u64) -> (u64, &[u8]) {
    match path.iter().rposition(|&b| b == b'/') {
        None => (file_system::ROOT, path),
        Some(at) => {
            let handle = named(
                file_system::Operation::OPENDIR,
                file_system::ROOT,
                &path[..at],
                rights::PARENT_RIGHTS,
                STAGE_OPEN,
                line,
            );
            (handle, &path[at + 1..])
        }
    }
}

/// A handle on the file `path`, for reading and writing.
fn open(path: &[u8], line: u64) -> u64 {
    named(
        file_system::Operation::OPEN,
        file_system::ROOT,
        path,
        rights::READ | rights::WRITE,
        STAGE_OPEN,
        line,
    )
}

/// `CREATE` the file `path`; its handle.
fn create(path: &[u8], line: u64) -> u64 {
    let (directory, name) = parent(path, line);
    let made = named(
        file_system::Operation::CREATE,
        directory,
        name,
        0,
        STAGE_OPEN,
        line,
    );
    close(directory, line);
    made
}

/// The xorshift64 stream of a seed, eight bytes a step, so it can be laid down a window at a time.
struct Stream {
    state: u64,
    word: [u8; 8],
    used: usize,
}

impl Stream {
    fn new(seed: u64) -> Self {
        Stream {
            state: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
            word: [0; 8],
            used: 8,
        }
    }

    fn next(&mut self) -> u8 {
        if self.used == 8 {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;
            self.word = self.state.to_le_bytes();
            self.used = 0;
        }
        self.used += 1;
        self.word[self.used - 1]
    }
}

/// Put `length` bytes of `stream` into the window at `offset`.
fn stream_into_window(stream: &mut Stream, offset: usize, length: usize) {
    for i in 0..length {
        WINDOW.write_volatile::<u8>((offset + i) as u64, stream.next());
    }
}

/// Write `length` bytes of the stream of `seed` to `handle`, a window at a time.
fn write_stream(handle: u64, length: u64, seed: u64, line: u64) {
    let mut stream = Stream::new(seed);
    let mut done = 0u64;
    while done < length {
        let take = (length - done).min(file_system::MAXIMUM_TRANSFER_BYTES as u64) as usize;
        stream_into_window(&mut stream, 0, take);
        let wrote = request(
            file_system::Operation::WRITE,
            handle,
            take,
            done,
            STAGE_WRITE,
            line,
        );
        if wrote != take as u64 {
            fail(STAGE_WRITE, wrote, line);
        }
        done += take as u64;
    }
}

/// Read `handle` to its end and require the stream of `seed`, `length` bytes of it.
fn check_stream(handle: u64, length: u64, seed: u64, line: u64) {
    let mut stream = Stream::new(seed);
    let mut done = 0u64;
    loop {
        let n = request(
            file_system::Operation::READ,
            handle,
            file_system::MAXIMUM_TRANSFER_BYTES,
            done,
            STAGE_READ,
            line,
        ) as usize;
        if n == 0 {
            break;
        }
        for i in 0..n {
            if WINDOW.read_volatile::<u8>(i as u64) != stream.next() {
                fail(STAGE_MISMATCH, done + i as u64, line);
            }
        }
        done += n as u64;
    }
    if done != length {
        fail(STAGE_MISMATCH, done, line);
    }
}

/// Copy `from` into a new file `to`: each read lands in the window, and the write that follows
/// sends the same bytes back out of it.
fn copy(from: &[u8], to: &[u8], line: u64) {
    let source = open(from, line);
    let target = create(to, line);
    let mut done = 0u64;
    loop {
        let n = request(
            file_system::Operation::READ,
            source,
            file_system::MAXIMUM_TRANSFER_BYTES,
            done,
            STAGE_READ,
            line,
        ) as usize;
        if n == 0 {
            break;
        }
        let wrote = request(
            file_system::Operation::WRITE,
            target,
            n,
            done,
            STAGE_WRITE,
            line,
        );
        if wrote != n as u64 {
            fail(STAGE_WRITE, wrote, line);
        }
        done += n as u64;
    }
    close(source, line);
    close(target, line);
}

/// A decimal word of the script.
fn number(word: Option<&[u8]>, line: u64) -> u64 {
    let Some(word) = word.filter(|w| !w.is_empty()) else {
        fail(STAGE_SCRIPT, 0, line);
    };
    word.iter().fold(0u64, |n, &b| {
        if !b.is_ascii_digit() {
            fail(STAGE_SCRIPT, 0, line);
        }
        n.checked_mul(10)
            .and_then(|n| n.checked_add(u64::from(b - b'0')))
            .unwrap_or_else(|| fail(STAGE_SCRIPT, 0, line))
    })
}

fn word(word: Option<&[u8]>, line: u64) -> &[u8] {
    word.filter(|w| !w.is_empty())
        .unwrap_or_else(|| fail(STAGE_SCRIPT, 0, line))
}

/// Run one line of the script.
fn apply(text: &[u8], line: u64) {
    let mut words = text.split(|&b| b == b' ');
    let verb = word(words.next(), line);
    match verb {
        b"mkdir" => {
            let (directory, name) = parent(word(words.next(), line), line);
            let made = named(
                file_system::Operation::MKDIR,
                directory,
                name,
                rights::PARENT_RIGHTS,
                STAGE_NAMED,
                line,
            );
            close(made, line);
            close(directory, line);
        }
        b"copy" => {
            let from = word(words.next(), line);
            copy(from, word(words.next(), line), line);
        }
        b"check" | b"put" => {
            let path = word(words.next(), line);
            let length = number(words.next(), line);
            let seed = number(words.next(), line);
            if verb == b"check" {
                let handle = open(path, line);
                check_stream(handle, length, seed, line);
                close(handle, line);
            } else {
                let handle = create(path, line);
                write_stream(handle, length, seed, line);
                close(handle, line);
            }
        }
        b"rename" => {
            let (from, from_name) = parent(word(words.next(), line), line);
            let (to, to_name) = parent(word(words.next(), line), line);
            put_page(from_name);
            put_page_at(from_name.len(), to_name);
            request(
                file_system::Operation::RENAME,
                from,
                from_name.len(),
                file_system::rename_destination(to, to_name.len() as u64)
                    .expect("a destination the contract packs"),
                STAGE_NAMED,
                line,
            );
            close(from, line);
            close(to, line);
        }
        b"unlink" | b"rmdir" => {
            let op = if verb == b"unlink" {
                file_system::Operation::UNLINK
            } else {
                file_system::Operation::RMDIR
            };
            let (directory, name) = parent(word(words.next(), line), line);
            named(op, directory, name, 0, STAGE_NAMED, line);
            close(directory, line);
        }
        b"setxattr" => {
            let handle = open(word(words.next(), line), line);
            let name = word(words.next(), line);
            let length = number(words.next(), line) as usize;
            let seed = number(words.next(), line);
            if name.len() + length > file_system::MAXIMUM_TRANSFER_BYTES {
                fail(STAGE_SCRIPT, 0, line);
            }
            put_page(name);
            stream_into_window(&mut Stream::new(seed), name.len(), length);
            request(
                file_system::Operation::SETXATTR,
                handle,
                name.len(),
                extended_attribute::specification(extended_attribute::RAW, length as u64),
                STAGE_NAMED,
                line,
            );
            close(handle, line);
        }
        b"sync" => {
            request(
                file_system::Operation::SYNC,
                file_system::ROOT,
                0,
                0,
                STAGE_SYNC,
                line,
            );
        }
        _ => fail(STAGE_SCRIPT, 0, line),
    }
}

/// The role: read the script, run each line, report.
pub(crate) fn ext4_workload() -> ! {
    let script_line = u64::MAX;
    let handle = open(b"workload", script_line);
    let n = request(
        file_system::Operation::READ,
        handle,
        SCRIPT_BYTES,
        0,
        STAGE_READ,
        script_line,
    ) as usize;
    close(handle, script_line);
    // SAFETY: this program has one thread, and this role is the only code that names `SCRIPT`,
    // once, here.
    let script = unsafe { &mut *core::ptr::addr_of_mut!(SCRIPT) };
    get_page(n, script);
    let mut lines = 0u64;
    for text in script[..n].split(|&b| b == b'\n') {
        if !text.is_empty() {
            apply(text, lines);
            lines += 1;
        }
    }
    send(REPORT, fixture::SUCCESS, lines, 0);
    exit();
}
