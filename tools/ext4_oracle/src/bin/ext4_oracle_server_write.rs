//! Apply a sequence of operations to an ext4 image as a client of `ext4_server` makes them: the
//! server path of the ext4 write oracle.
//!
//! Usage: `ext4_oracle_server_write <image> <sector-size> < operations`
//!
//! The image is a block device whose logical block size is `<sector-size>`, which it answers when
//! [`Sectors`](ext4_server::Sectors) asks at mount. The library's adapter
//! (`ext4_oracle_manifest::volume::mount_writable`) mounts it read-write by `rsext4`, an
//! `ext4_server::Server` serves the mount, and every operation reaches the volume only through
//! file-service requests a client could send: `OPENDIR`, `OPEN`, `CREATE`, `MKDIR`, `WRITE`,
//! `TRUNCATE`, `RENAME`, `UNLINK`, `RMDIR`, `SETXATTR`, `REMOVEXATTR`, `SYNC` and `CLOSE`.
//!
//! The operation language and the output are `ext4_oracle_write`'s, so `write_compare.py` judges
//! the two the same way: `APPLIED` and the count, or `APPLY-ERROR`, the index of the operation the
//! server refused and its errno, then an unmount either way and exit 3. `symlink` and `link` have
//! no verb in the contract, so each is refused here as `unsupported`, before anything is sent. One
//! more operation is this writer's own: `put P HOST_FILE` creates `P` and writes the host file's
//! bytes into it, which is how `borg_round_trip.py` copies a borg repository onto a volume. A
//! mount refused prints `MOUNT-ERROR` and exits 2; an unmount that fails prints `UNMOUNT-ERROR`
//! and exits 4.
//!
//! It computes CRC32C on the path `ext4_oracle_manifest::crc32c_path::select` takes, and
//! `EXT4_ORACLE_CRC32C` can require one.
//!
//! See nifeos/record:design/roadmap/0190-ext4-read-write/write-oracle.md.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/190-ext4-server-write-oracle. calef names
//! files.
use std::fs::{File, OpenOptions};
use std::io::{BufRead, Write};
use std::os::unix::fs::FileExt;

use ext4_oracle_manifest::volume::{self, Ext4Volume};
use ext4_server::{BlockDevice, ErrorNumber, Server};
use moho_abi::file_system::directory::rights;
use moho_abi::file_system::extended_attribute;
use moho_abi::service_error::{Code, Decoded};
use moho_abi::{block, file_system};

/// The image file as a block device of `logical_block_size_bytes`-byte sectors.
struct FileBlocks {
    file: File,
    size: u64,
    logical_block_size_bytes: u32,
    flushes: u64,
}

impl BlockDevice for FileBlocks {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        let at = index * block::BLOCK_BYTES as u64;
        if at >= self.size {
            return Err(ext4_server::INPUT_OUTPUT_ERROR);
        }
        let take = (self.size - at).min(block::BLOCK_BYTES as u64) as usize;
        out[take..].fill(0);
        self.file
            .read_exact_at(&mut out[..take], at)
            .map_err(|_| ext4_server::INPUT_OUTPUT_ERROR)
    }

    fn size_bytes(&self) -> u64 {
        self.size
    }

    fn write_block(
        &mut self,
        index: u64,
        data: &[u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        let at = index * block::BLOCK_BYTES as u64;
        if at >= self.size {
            return Err(ext4_server::INPUT_OUTPUT_ERROR);
        }
        let take = (self.size - at).min(block::BLOCK_BYTES as u64) as usize;
        self.file
            .write_all_at(&data[..take], at)
            .map_err(|_| ext4_server::INPUT_OUTPUT_ERROR)
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        self.file
            .sync_data()
            .map_err(|_| ext4_server::INPUT_OUTPUT_ERROR)?;
        self.flushes += 1;
        Ok(self.flushes)
    }

    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        Ok(self.logical_block_size_bytes)
    }
}

/// Why an operation was not applied: the errno the server answered, or a verb the contract lacks.
enum Refused {
    Server(ErrorNumber),
    Unsupported,
}

impl From<ErrorNumber> for Refused {
    fn from(e: ErrorNumber) -> Self {
        Refused::Server(e)
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Server(e) => write!(f, "errno {e}"),
            Refused::Unsupported => write!(f, "unsupported by the contract"),
        }
    }
}

/// A client of the server: its one window, and requests sent through it.
struct Client {
    server: Server<Ext4Volume<FileBlocks>>,
    window: Vec<u8>,
}

impl Client {
    /// Send one request; an errno when the first reply word is negative.
    fn call(
        &mut self,
        op: file_system::Operation,
        handle: u64,
        len: usize,
        w1: u64,
    ) -> Result<u64, ErrorNumber> {
        let w0 =
            file_system::request(op, handle, len as u64).expect("a request the contract packs");
        let (r0, _) = self.server.handle(0, 0, w0, w1, &mut self.window);
        if r0 < 0 {
            Err(match Code::from_word(r0) {
                Some(Decoded::Code(code)) => code,
                _ => ext4_server::INPUT_OUTPUT_ERROR,
            })
        } else {
            Ok(r0 as u64)
        }
    }

    fn named(
        &mut self,
        op: file_system::Operation,
        handle: u64,
        name: &[u8],
        w1: u64,
    ) -> Result<u64, ErrorNumber> {
        self.window[..name.len()].copy_from_slice(name);
        self.call(op, handle, name.len(), w1)
    }

    fn close(&mut self, handle: u64) -> Result<(), ErrorNumber> {
        if handle != file_system::ROOT {
            self.call(file_system::Operation::CLOSE, handle, 0, 0)?;
        }
        Ok(())
    }

    /// A directory handle on an absolute path: the root itself, or `OPENDIR` of the path below it.
    fn directory(&mut self, path: &str) -> Result<u64, ErrorNumber> {
        let below = path.trim_start_matches('/');
        if below.is_empty() {
            return Ok(file_system::ROOT);
        }
        self.named(
            file_system::Operation::OPENDIR,
            file_system::ROOT,
            below.as_bytes(),
            rights::PARENT_RIGHTS,
        )
    }

    /// The parent directory's handle and the last component of an absolute path.
    fn parent<'a>(&mut self, path: &'a str) -> Result<(u64, &'a [u8]), ErrorNumber> {
        let (parent, name) = path.rsplit_once('/').ok_or(Code::InvalidInput)?;
        Ok((self.directory(parent)?, name.as_bytes()))
    }

    /// A handle on the node an absolute path names, opened for reading and writing: `OPEN` for a
    /// file, and `OPENDIR` for a directory, which `OPEN` refuses.
    fn node(&mut self, path: &str) -> Result<u64, ErrorNumber> {
        let below = path.trim_start_matches('/').as_bytes();
        match self.named(
            file_system::Operation::OPEN,
            file_system::ROOT,
            below,
            rights::READ | rights::WRITE,
        ) {
            Err(Code::IsADirectory) => self.directory(path),
            other => other,
        }
    }

    /// `WRITE` all of `data` at `offset`, at most one window at a time.
    fn write(&mut self, handle: u64, offset: u64, data: &[u8]) -> Result<(), ErrorNumber> {
        let mut done = 0;
        while done < data.len() {
            let take = (data.len() - done).min(file_system::MAXIMUM_TRANSFER_BYTES);
            self.window[..take].copy_from_slice(&data[done..done + take]);
            let wrote = self.call(
                file_system::Operation::WRITE,
                handle,
                take,
                offset + done as u64,
            )?;
            if wrote == 0 {
                return Err(ext4_server::INPUT_OUTPUT_ERROR);
            }
            done += wrote as usize;
        }
        Ok(())
    }

    /// Open the file at `path`, run `f` on its handle, and close it whatever `f` answered.
    fn with_node<T>(
        &mut self,
        path: &str,
        f: impl FnOnce(&mut Self, u64) -> Result<T, ErrorNumber>,
    ) -> Result<T, ErrorNumber> {
        let handle = self.node(path)?;
        let out = f(self, handle);
        self.close(handle)?;
        out
    }

    /// Run `f` on the handle of `path`'s parent and its last component, and close the handle.
    fn in_parent<T>(
        &mut self,
        path: &str,
        f: impl FnOnce(&mut Self, u64, &[u8]) -> Result<T, ErrorNumber>,
    ) -> Result<T, ErrorNumber> {
        let (parent, name) = self.parent(path)?;
        let out = f(self, parent, name);
        self.close(parent)?;
        out
    }

    fn create(&mut self, path: &str) -> Result<u64, ErrorNumber> {
        self.in_parent(path, |c, parent, name| {
            c.named(file_system::Operation::CREATE, parent, name, 0)
        })
    }
}

/// The xorshift64 stream a `write` or `setxattr` of `seed` puts down, `length` bytes of it:
/// `ext4_oracle_write`'s and `write_compare.py`'s.
fn stream(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut out = Vec::with_capacity(length + 8);
    while out.len() < length {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(length);
    out
}

fn number(words: &[&str], index: usize) -> Result<u64, ErrorNumber> {
    words
        .get(index)
        .and_then(|w| w.parse().ok())
        .ok_or(Code::InvalidInput)
}

fn word<'a>(words: &[&'a str], index: usize) -> Result<&'a str, ErrorNumber> {
    words.get(index).copied().ok_or(Code::InvalidInput)
}

/// `fill <directory> <count> <prefix> [<length> <seed>]`: create `count` files, each optionally
/// written with a pseudo-random stream.
fn fill(c: &mut Client, words: &[&str]) -> Result<(), Refused> {
    let directory = word(words, 1)?.trim_end_matches('/');
    let prefix = word(words, 3)?;
    let data = match words.len() {
        4 => None,
        _ => Some((number(words, 4)? as usize, number(words, 5)?)),
    };
    for i in 0..number(words, 2)? {
        let file = c.create(&format!("{directory}/{prefix}{i:05}"))?;
        let written = match data {
            Some((length, seed)) => c.write(file, 0, &stream(seed + i, length)),
            None => Ok(()),
        };
        c.close(file)?;
        written?;
    }
    Ok(())
}

fn apply(c: &mut Client, line: &str) -> Result<(), Refused> {
    let words: Vec<&str> = line.split(' ').collect();
    match word(&words, 0)? {
        "mkdir" => {
            let made = c.in_parent(word(&words, 1)?, |c, parent, name| {
                c.named(
                    file_system::Operation::MKDIR,
                    parent,
                    name,
                    rights::PARENT_RIGHTS,
                )
            })?;
            c.close(made)?;
        }
        "create" => {
            let made = c.create(word(&words, 1)?)?;
            c.close(made)?;
        }
        "symlink" | "link" => return Err(Refused::Unsupported),
        "write" => {
            let offset = number(&words, 2)?;
            let bytes = stream(number(&words, 4)?, number(&words, 3)? as usize);
            c.with_node(word(&words, 1)?, |c, h| c.write(h, offset, &bytes))?;
        }
        "stripes" => {
            let count = number(&words, 2)?;
            let stride = number(&words, 3)?;
            let length = number(&words, 4)? as usize;
            let seed = number(&words, 5)?;
            c.with_node(word(&words, 1)?, |c, h| {
                (0..count).try_for_each(|i| c.write(h, i * stride, &stream(seed + i, length)))
            })?;
        }
        "truncate" => {
            let size = number(&words, 2)?;
            c.with_node(word(&words, 1)?, |c, h| {
                c.call(file_system::Operation::TRUNCATE, h, 0, size)
                    .map(|_| ())
            })?;
        }
        "rename" => {
            let (from, from_name) = c.parent(word(&words, 1)?)?;
            let (to, to_name) = c.parent(word(&words, 2)?)?;
            let end = from_name.len() + to_name.len();
            c.window[..from_name.len()].copy_from_slice(from_name);
            c.window[from_name.len()..end].copy_from_slice(to_name);
            let w1 = file_system::rename_destination(to, to_name.len() as u64)
                .expect("a request the contract packs");
            let renamed = c.call(file_system::Operation::RENAME, from, from_name.len(), w1);
            c.close(from)?;
            c.close(to)?;
            renamed?;
        }
        "unlink" | "rmdir" => {
            let op = if words[0] == "unlink" {
                file_system::Operation::UNLINK
            } else {
                file_system::Operation::RMDIR
            };
            c.in_parent(word(&words, 1)?, |c, parent, name| {
                c.named(op, parent, name, 0)
            })?;
        }
        "fill" => fill(c, &words)?,
        "setxattr" => {
            let name = word(&words, 2)?.as_bytes().to_vec();
            let value = stream(number(&words, 4)?, number(&words, 3)? as usize);
            c.with_node(word(&words, 1)?, |c, h| {
                let end = name.len() + value.len();
                c.window[..name.len()].copy_from_slice(&name);
                c.window[name.len()..end].copy_from_slice(&value);
                let w1 =
                    extended_attribute::specification(extended_attribute::RAW, value.len() as u64);
                c.call(file_system::Operation::SETXATTR, h, name.len(), w1)
                    .map(|_| ())
            })?;
        }
        "removexattr" => {
            let name = word(&words, 2)?.as_bytes().to_vec();
            c.with_node(word(&words, 1)?, |c, h| {
                c.named(file_system::Operation::REMOVEXATTR, h, &name, 0)
                    .map(|_| ())
            })?;
        }
        "put" => {
            let bytes = std::fs::read(word(&words, 2)?).map_err(|_| Code::InvalidInput)?;
            let file = c.create(word(&words, 1)?)?;
            let written = c.write(file, 0, &bytes);
            c.close(file)?;
            written?;
        }
        "sync" => {
            c.call(file_system::Operation::SYNC, file_system::ROOT, 0, 0)?;
        }
        _ => return Err(Refused::Server(Code::InvalidInput)),
    }
    Ok(())
}

fn main() {
    ext4_oracle_manifest::crc32c_path::select();
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: ext4_oracle_server_write <image> <sector-size> < operations");
        std::process::exit(64);
    }
    let logical_block_size_bytes: u32 = args[2]
        .parse()
        .expect("the sector size is a number of bytes");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&args[1])
        .expect("the image opens for reading and writing");
    let size = file.metadata().expect("the image has a length").len();
    let blocks = FileBlocks {
        file,
        size,
        logical_block_size_bytes,
        flushes: 0,
    };
    let volume = match volume::mount_writable(blocks) {
        Ok(v) => v,
        Err(e) => {
            println!("MOUNT-ERROR\t{e:?}");
            std::process::exit(2);
        }
    };
    let mut client = Client {
        server: Server::new(volume),
        window: vec![0; file_system::MAXIMUM_TRANSFER_BYTES],
    };
    let operations: Vec<String> = std::io::stdin()
        .lock()
        .lines()
        .map(|l| l.expect("the operations are text"))
        .filter(|l| !l.is_empty())
        .collect();
    let mut out = std::io::stdout().lock();
    let mut status = 0;
    let mut applied = operations.len();
    for (index, line) in operations.iter().enumerate() {
        if let Err(e) = apply(&mut client, line) {
            writeln!(out, "APPLY-ERROR\t{index}\t{e}").unwrap();
            status = 3;
            applied = index;
            break;
        }
    }
    if let Err(e) = client.server.into_volume().unmount() {
        writeln!(out, "UNMOUNT-ERROR\t{e:?}").unwrap();
        std::process::exit(4);
    }
    if status == 0 {
        writeln!(out, "APPLIED\t{applied}").unwrap();
    }
    std::process::exit(status);
}
