//! The write half: each mutating verb over a writable [`Fake`], its rights refusals, and what a
//! removed name does to the handles still open on it.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.

use alloc::vec;
use alloc::vec::Vec;

use moho_abi::file_system::directory::rights;
use moho_abi::file_system::{directory_entry, extended_attribute};
use moho_abi::service_error::Code;
use moho_abi::{block, file_system};

use crate::tests::{Client, FAKE_NOW, Fake, error_word};
use crate::{
    ALREADY_EXISTS, BAD_HANDLE, BlockDevice, DirectoryEntry, ErrorNumber, FILE_TOO_LARGE,
    INPUT_OUTPUT_ERROR, NO_SUCH_ENTRY, NodeId, NodeKind, NodeStatus, Sectors, VALUE_TOO_LARGE,
    Volume, VolumeStatistics,
};

impl Client {
    fn writable() -> Self {
        Self::with(Fake::writable())
    }

    /// The names a directory handle lists.
    fn names(&mut self, handle: u64) -> Vec<Vec<u8>> {
        let n = self.call(file_system::Operation::READDIR, handle, 0, 0).0;
        assert!(n >= 0, "READDIR answered {n}");
        directory_entry::iter(&self.window[..n as usize])
            .map(|entry| entry.name.to_vec())
            .collect()
    }

    /// `RENAME` of `from_name` under `from` to `to_name` under `to`.
    fn rename(&mut self, from: u64, from_name: &[u8], to: u64, to_name: &[u8]) -> i64 {
        let end = from_name.len() + to_name.len();
        self.window[..from_name.len()].copy_from_slice(from_name);
        self.window[from_name.len()..end].copy_from_slice(to_name);
        let w1 = file_system::rename_destination(to, to_name.len() as u64)
            .expect("a request the contract packs");
        self.call(
            file_system::Operation::RENAME,
            from,
            from_name.len() as u64,
            w1,
        )
        .0
    }

    /// `SETXATTR` of a raw `value` named `name` on `handle`.
    fn set_attribute(&mut self, handle: u64, name: &[u8], value: &[u8]) -> i64 {
        self.set_attribute_of_kind(handle, name, value, extended_attribute::RAW)
    }

    fn set_attribute_of_kind(&mut self, handle: u64, name: &[u8], value: &[u8], kind: u32) -> i64 {
        let end = name.len() + value.len();
        self.window[..name.len()].copy_from_slice(name);
        self.window[name.len()..end].copy_from_slice(value);
        let w1 = extended_attribute::specification(kind, value.len() as u64);
        self.call(
            file_system::Operation::SETXATTR,
            handle,
            name.len() as u64,
            w1,
        )
        .0
    }

    /// A directory handle on the root narrowed to `granted`.
    fn narrowed(&mut self, granted: u64) -> u64 {
        let h = self
            .call(
                file_system::Operation::NARROW,
                file_system::ROOT,
                0,
                granted,
            )
            .0;
        assert!(h > 0, "NARROW answered {h}");
        h as u64
    }

    fn write(&mut self, handle: u64, offset: u64, data: &[u8]) -> i64 {
        self.window[..data.len()].copy_from_slice(data);
        self.call(
            file_system::Operation::WRITE,
            handle,
            data.len() as u64,
            offset,
        )
        .0
    }

    fn read_all(&mut self, handle: u64) -> Vec<u8> {
        let n = self.call(file_system::Operation::READ, handle, 4096, 0).0;
        assert!(n >= 0, "READ answered {n}");
        self.window[..n as usize].to_vec()
    }
}

const ROOT: u64 = file_system::ROOT;

#[test]
fn a_writable_volume_serves_every_mutating_verb() {
    let mut c = Client::writable();
    for operation in [file_system::Operation::WRITE, file_system::Operation::SYNC] {
        // A handle that does not exist is a handle error, not a read-only one.
        assert_eq!(c.call(operation, 999, 0, 0).0, error_word(BAD_HANDLE));
    }
    assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 1);
    assert_eq!(c.call(file_system::Operation::SYNC, ROOT, 0, 0).0, 2);
    assert_eq!(c.server.volume().syncs, 2);
}

#[test]
fn a_file_is_created_written_truncated_and_read_back() {
    let mut c = Client::writable();
    assert!(!c.names(ROOT).contains(&b"new".to_vec()));
    let h = c.named(file_system::Operation::CREATE, ROOT, b"new", 0).0;
    assert!(h > 0);
    let h = h as u64;
    assert_eq!(c.write(h, 0, b"hello"), 5);
    assert_eq!(c.write(h, 3, b"p me"), 4);
    assert_eq!(c.call(file_system::Operation::FSTAT, h, 0, 0).0, 7);
    assert_eq!(c.read_all(h), b"help me");
    assert_eq!(c.call(file_system::Operation::TRUNCATE, h, 0, 4).0, 0);
    assert_eq!(c.read_all(h), b"help");
    // The volume's own refusal passes through.
    assert_eq!(
        c.call(file_system::Operation::TRUNCATE, h, 0, 1 << 30).0,
        error_word(FILE_TOO_LARGE)
    );
    // An end past a u64 is refused before the volume is asked.
    assert_eq!(c.write(h, u64::MAX, b"x"), error_word(FILE_TOO_LARGE));
    // The new name is listed: the root's listing, read before the create, did not go stale.
    assert!(c.names(ROOT).contains(&b"new".to_vec()));
    // Reopened by path, it reads the same.
    let again = c.named(file_system::Operation::OPEN, ROOT, b"new", rights::READ);
    assert_eq!(again.1, 4);
}

#[test]
fn create_is_create_not_create_or_open() {
    let mut c = Client::writable();
    let docs = c.open_directory(ROOT, b"docs") as u64;
    assert_eq!(
        c.named(file_system::Operation::CREATE, docs, b"a.txt", 0).0,
        error_word(ALREADY_EXISTS)
    );
    assert_eq!(c.server.volume().get(4).unwrap().bytes, b"hello, ext4");
    for bad in [&b""[..], b".", b"..", b"a/b", b"a\0b"] {
        assert_eq!(
            c.named(file_system::Operation::CREATE, docs, bad, 0).0,
            error_word(Code::InvalidInput)
        );
    }
    assert_eq!(
        c.named(
            file_system::Operation::CREATE,
            ROOT,
            extended_attribute::STORE_DIRECTORY.as_bytes(),
            0
        )
        .0,
        error_word(Code::InvalidInput)
    );
    // A file handle is not a directory.
    let (file, _) = c.named(file_system::Operation::OPEN, docs, b"a.txt", rights::READ);
    assert_eq!(
        c.named(file_system::Operation::CREATE, file as u64, b"x", 0)
            .0,
        error_word(Code::NotADirectory)
    );
}

#[test]
fn each_mutating_verb_refuses_a_handle_without_its_right() {
    let mut c = Client::writable();
    let reader = c.narrowed(rights::ENUMERATE | rights::READ | rights::DESCEND);
    // Names that do not exist: the refusal comes before the name is resolved.
    for operation in [
        file_system::Operation::CREATE,
        file_system::Operation::MKDIR,
        file_system::Operation::UNLINK,
        file_system::Operation::RMDIR,
        file_system::Operation::SET_MODIFICATION_TIME,
        file_system::Operation::SET_MODIFICATION_TIME_AT_UNIX_SECONDS,
    ] {
        assert_eq!(
            c.named(operation, reader, b"missing", 0).0,
            error_word(Code::ReadOnlyFilesystem),
            "verb {operation:?}"
        );
    }
    assert_eq!(
        c.rename(reader, b"missing", reader, b"other"),
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(
        c.call(file_system::Operation::SYNC, reader, 0, 0).0,
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(
        c.set_attribute(reader, b"user.x", b"1"),
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(
        c.named(file_system::Operation::REMOVEXATTR, reader, b"user.x", 0)
            .0,
        error_word(Code::ReadOnlyFilesystem)
    );
    // A file opened through it carries READ and not WRITE.
    let (file, _) = c.named(
        file_system::Operation::OPEN,
        reader,
        b"docs/a.txt",
        rights::READ,
    );
    let file = file as u64;
    assert_eq!(c.write(file, 0, b"x"), error_word(Code::ReadOnlyFilesystem));
    assert_eq!(
        c.call(file_system::Operation::TRUNCATE, file, 0, 0).0,
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(c.server.volume().get(4).unwrap().bytes, b"hello, ext4");
    // RENAME needs REMOVE on the source and CREATE on the destination: each alone is short.
    let remover = c.narrowed(rights::REMOVE | rights::DESCEND);
    let creator = c.narrowed(rights::CREATE | rights::DESCEND);
    assert_eq!(
        c.rename(creator, b"old", remover, b"older"),
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(
        c.rename(remover, b"old", remover, b"older"),
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(
        c.rename(creator, b"old", creator, b"older"),
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(c.rename(remover, b"old", creator, b"older"), 0);
    // Setting a time asks WRITE, and a time of one's choosing also SET_MODIFICATION_TIME_AT.
    let writer = c.narrowed(rights::WRITE);
    assert_eq!(
        c.named(
            file_system::Operation::SET_MODIFICATION_TIME_AT_UNIX_SECONDS,
            writer,
            b"older",
            5
        )
        .0,
        error_word(Code::ReadOnlyFilesystem)
    );
    assert_eq!(
        c.named(
            file_system::Operation::SET_MODIFICATION_TIME,
            writer,
            b"older",
            0
        )
        .0,
        0
    );
}

#[test]
fn modification_times_are_set_now_or_at_a_time() {
    let mut c = Client::writable();
    let docs = c.open_directory(ROOT, b"docs") as u64;
    assert_eq!(
        c.named(
            file_system::Operation::SET_MODIFICATION_TIME,
            docs,
            b"a.txt",
            0
        )
        .0,
        0
    );
    let get = file_system::Operation::GET_MODIFICATION_TIME_UNIX_SECONDS;
    assert_eq!(c.named(get, docs, b"a.txt", 0).0, FAKE_NOW);
    let at = file_system::Operation::SET_MODIFICATION_TIME_AT_UNIX_SECONDS;
    assert_eq!(c.named(at, docs, b"a.txt", 1234).0, 0);
    assert_eq!(c.named(get, docs, b"a.txt", 0).0, 1234);
    // A time the volume cannot hold is its refusal, passed through.
    assert_eq!(
        c.named(at, docs, b"a.txt", u64::MAX).0,
        error_word(VALUE_TOO_LARGE)
    );
    assert_eq!(
        c.named(at, docs, b"missing", 1).0,
        error_word(NO_SUCH_ENTRY)
    );
}

#[test]
fn make_directory_hands_back_a_capability_no_wider_than_its_parent() {
    let mut c = Client::writable();
    let made = c
        .named(
            file_system::Operation::MKDIR,
            ROOT,
            b"made",
            rights::PARENT_RIGHTS,
        )
        .0;
    assert!(made > 0);
    let made = made as u64;
    let inner = c.named(file_system::Operation::CREATE, made, b"inner", 0).0;
    assert!(inner > 0);
    assert_eq!(c.names(made), [b"inner".to_vec()]);
    assert_eq!(
        c.named(
            file_system::Operation::MKDIR,
            ROOT,
            b"made",
            rights::PARENT_RIGHTS
        )
        .0,
        error_word(ALREADY_EXISTS)
    );
    // CREATE without DESCEND makes nothing it could hand back.
    let flat = c.narrowed(rights::CREATE | rights::ENUMERATE);
    assert_eq!(
        c.named(
            file_system::Operation::MKDIR,
            flat,
            b"x",
            rights::PARENT_RIGHTS
        )
        .0,
        error_word(Code::PermissionDenied)
    );
    // Asking for more than the parent holds is short, and refused.
    let narrow = c.narrowed(rights::CREATE | rights::DESCEND);
    assert_eq!(
        c.named(file_system::Operation::MKDIR, narrow, b"x", rights::ALL)
            .0,
        error_word(Code::PermissionDenied)
    );
    assert!(!c.names(ROOT).contains(&b"x".to_vec()));
}

#[test]
fn rename_follows_the_contract_kind_by_kind() {
    let mut c = Client::writable();
    let docs = c.open_directory(ROOT, b"docs") as u64;
    let made = c
        .named(
            file_system::Operation::MKDIR,
            ROOT,
            b"made",
            rights::PARENT_RIGHTS,
        )
        .0 as u64;
    // A file within a directory, and to another one.
    assert_eq!(c.rename(docs, b"a.txt", docs, b"c.txt"), 0);
    assert_eq!(c.names(docs), [b"b.txt".to_vec(), b"c.txt".to_vec()]);
    assert_eq!(c.rename(docs, b"c.txt", made, b"a.txt"), 0);
    assert_eq!(c.names(made), [b"a.txt".to_vec()]);
    // Onto itself succeeds and changes nothing.
    assert_eq!(c.rename(made, b"a.txt", made, b"a.txt"), 0);
    assert_eq!(
        c.rename(ROOT, b"missing", ROOT, b"x"),
        error_word(NO_SUCH_ENTRY)
    );
    // A file over a directory, a directory over a file.
    assert_eq!(
        c.rename(ROOT, b"old", ROOT, b"docs"),
        error_word(Code::IsADirectory)
    );
    assert_eq!(
        c.rename(ROOT, b"docs", ROOT, b"old"),
        error_word(Code::NotADirectory)
    );
    // A directory moved between directories.
    assert_eq!(
        c.rename(ROOT, b"made", docs, b"made"),
        error_word(Code::InvalidInput)
    );
    // A non-empty destination directory, then an empty one, which is replaced.
    assert_eq!(
        c.rename(ROOT, b"docs", ROOT, b"made"),
        error_word(Code::DirectoryNotEmpty)
    );
    let empty = c
        .named(
            file_system::Operation::MKDIR,
            ROOT,
            b"empty",
            rights::PARENT_RIGHTS,
        )
        .0 as u64;
    let empty_node = c.server.volume().nodes.keys().max().copied().unwrap();
    assert_eq!(c.rename(ROOT, b"made", ROOT, b"empty"), 0);
    assert_eq!(c.server.volume().released, [empty_node]);
    // The handle on the replaced directory is gone, as after RMDIR.
    assert_eq!(c.names_error(empty), error_word(NO_SUCH_ENTRY));
    // A destination that would run past the page is refused, not clamped.
    let w1 = file_system::rename_destination(ROOT, 4096).expect("a request the contract packs");
    c.window[..3].copy_from_slice(b"old");
    assert_eq!(
        c.call(file_system::Operation::RENAME, ROOT, 3, w1).0,
        error_word(Code::InvalidInput)
    );
}

#[test]
fn a_file_replaced_by_rename_lives_on_while_a_handle_holds_it() {
    let mut c = Client::writable();
    let docs = c.open_directory(ROOT, b"docs") as u64;
    let (held, _) = c.named(file_system::Operation::OPEN, docs, b"b.txt", rights::READ);
    assert_eq!(c.rename(docs, b"a.txt", docs, b"b.txt"), 0);
    assert!(c.server.volume().released.is_empty());
    assert_eq!(c.read_all(held as u64), b"b");
    assert_eq!(
        c.call(file_system::Operation::CLOSE, held as u64, 0, 0).0,
        0
    );
    assert_eq!(c.server.volume().released, [9]);
}

impl Client {
    /// `READDIR`'s error word on `handle`.
    fn names_error(&mut self, handle: u64) -> i64 {
        self.call(file_system::Operation::READDIR, handle, 0, 0).0
    }
}

#[test]
fn a_removed_file_is_released_when_its_last_handle_closes() {
    let mut c = Client::writable();
    let docs = c.open_directory(ROOT, b"docs") as u64;
    let (first, _) = c.named(file_system::Operation::OPEN, docs, b"a.txt", rights::READ);
    let (second, _) = c.named(file_system::Operation::OPEN, docs, b"a.txt", rights::READ);
    assert_eq!(
        c.named(file_system::Operation::UNLINK, docs, b"a.txt", 0).0,
        0
    );
    assert_eq!(c.names(docs), [b"b.txt".to_vec()]);
    assert_eq!(c.read_all(first as u64), b"hello, ext4");
    assert_eq!(
        c.call(file_system::Operation::CLOSE, first as u64, 0, 0).0,
        0
    );
    assert!(c.server.volume().released.is_empty());
    assert_eq!(
        c.call(file_system::Operation::CLOSE, second as u64, 0, 0).0,
        0
    );
    assert_eq!(c.server.volume().released, [4]);
    // A name no handle holds is released at once.
    assert_eq!(
        c.named(file_system::Operation::UNLINK, docs, b"b.txt", 0).0,
        0
    );
    assert_eq!(c.server.volume().released, [4, 9]);
    assert_eq!(
        c.named(file_system::Operation::UNLINK, docs, b"b.txt", 0).0,
        error_word(NO_SUCH_ENTRY)
    );
    assert_eq!(
        c.named(file_system::Operation::UNLINK, ROOT, b"docs", 0).0,
        error_word(Code::IsADirectory)
    );
}

#[test]
fn a_removed_directory_leaves_its_handles_answering_no_such_entry() {
    let mut c = Client::writable();
    assert_eq!(
        c.named(file_system::Operation::RMDIR, ROOT, b"docs", 0).0,
        error_word(Code::DirectoryNotEmpty)
    );
    assert_eq!(
        c.named(file_system::Operation::RMDIR, ROOT, b"old", 0).0,
        error_word(Code::NotADirectory)
    );
    let made = c
        .named(
            file_system::Operation::MKDIR,
            ROOT,
            b"made",
            rights::PARENT_RIGHTS,
        )
        .0 as u64;
    let node = c.server.volume().nodes.keys().max().copied().unwrap();
    let twin = c
        .call(file_system::Operation::NARROW, made, 0, rights::ENUMERATE)
        .0 as u64;
    assert_eq!(
        c.named(file_system::Operation::RMDIR, ROOT, b"made", 0).0,
        0
    );
    assert_eq!(c.server.volume().released, [node]);
    for handle in [made, twin] {
        assert_eq!(c.names_error(handle), error_word(NO_SUCH_ENTRY));
        assert_eq!(
            c.named(file_system::Operation::CREATE, handle, b"x", 0).0,
            error_word(NO_SUCH_ENTRY)
        );
        assert_eq!(
            c.call(file_system::Operation::FSTAT, handle, 0, 0).0,
            error_word(NO_SUCH_ENTRY)
        );
        assert_eq!(c.call(file_system::Operation::CLOSE, handle, 0, 0).0, 0);
    }
}

#[test]
fn extended_attributes_are_set_replaced_and_removed() {
    let mut c = Client::writable();
    let docs = c.open_directory(ROOT, b"docs") as u64;
    let (h, _) = c.named(file_system::Operation::OPEN, docs, b"a.txt", rights::READ);
    let h = h as u64;
    assert_eq!(c.set_attribute(h, b"user.new", b"value"), 0);
    assert_eq!(c.set_attribute(h, b"user.comment", b"second"), 0);
    let r = c
        .named(file_system::Operation::GETXATTR, h, b"user.comment", 0)
        .0;
    assert_eq!(
        &c.window[..extended_attribute::reply_value_len(r)],
        b"second"
    );
    // On a directory handle too.
    assert_eq!(c.set_attribute(docs, b"user.dir", b""), 0);
    assert_eq!(
        c.named(file_system::Operation::REMOVEXATTR, h, b"user.new", 0)
            .0,
        0
    );
    assert_eq!(
        c.named(file_system::Operation::REMOVEXATTR, h, b"user.new", 0)
            .0,
        error_word(Code::AttributeNotFound)
    );
    assert_eq!(
        c.set_attribute(h, b"", b"x"),
        error_word(Code::InvalidAttributeName)
    );
    let longest = vec![7u8; extended_attribute::MAXIMUM_VALUE_BYTES];
    assert_eq!(c.set_attribute(h, b"user.longest", &longest), 0);
    assert_eq!(
        c.named(file_system::Operation::REMOVEXATTR, h, b"user.longest", 0)
            .0,
        0
    );
    let long = vec![7u8; extended_attribute::MAXIMUM_VALUE_BYTES + 1];
    assert_eq!(
        c.set_attribute(h, b"user.long", &long),
        error_word(Code::ValueTooLarge)
    );
    assert_eq!(
        c.set_attribute_of_kind(h, b"user.kind", b"x", extended_attribute::RAW + 1),
        error_word(Code::InvalidInput)
    );
    // A value that would run past the page is refused, not clamped.
    c.window[..6].copy_from_slice(b"user.x");
    let w1 = extended_attribute::specification(extended_attribute::RAW, 4091);
    assert_eq!(
        c.call(file_system::Operation::SETXATTR, h, 6, w1).0,
        error_word(Code::InvalidInput)
    );
    // Room for a new name runs out at the contract's limit; a held name can still change.
    let held = c.server.volume().get(4).unwrap().attributes.len();
    for i in held..extended_attribute::MAXIMUM_ATTRIBUTES {
        let name = alloc::format!("user.n{i}");
        assert_eq!(c.set_attribute(h, name.as_bytes(), b"1"), 0);
    }
    assert_eq!(
        c.set_attribute(h, b"user.over", b"1"),
        error_word(Code::StorageFull)
    );
    assert_eq!(c.set_attribute(h, b"user.comment", b"third"), 0);
}

#[test]
fn sectors_write_whole_and_partial_blocks() {
    let mut sectors = Sectors::new(
        Memory {
            blocks: vec![[0u8; block::BLOCK_BYTES]; 3],
            flushes: 0,
            logical_block_size_bytes: Ok(512),
            reads: 0,
        },
        512,
    )
    .unwrap();
    // Sectors 7 to 16: the end of block 0, all of block 1, the start of block 2.
    let data: Vec<u8> = (0..10 * 512).map(|i| (i % 253) as u8).collect();
    sectors.write(7, 10, &data).unwrap();
    let mut out = vec![0u8; 12 * 512];
    sectors.read(6, 12, &mut out).unwrap();
    assert_eq!(out[..512], [0u8; 512]);
    assert_eq!(out[512..11 * 512], data[..]);
    assert_eq!(out[11 * 512..], [0u8; 512]);
    // The device holds it too, not only the kept block.
    assert_eq!(sectors.device().blocks[1][..], data[512..512 + 4096]);
    assert_eq!(sectors.write(23, 2, &data), Err(INPUT_OUTPUT_ERROR));
    assert_eq!(sectors.write(0, 11, &data), Err(INPUT_OUTPUT_ERROR));
    assert_eq!(sectors.flush(), Ok(1));
    assert_eq!(sectors.flush(), Ok(2));
}

#[test]
fn a_sector_write_reads_a_block_only_when_it_keeps_part_of_it() {
    let mut sectors = Sectors::new(
        Memory {
            blocks: vec![[9u8; block::BLOCK_BYTES]; 3],
            flushes: 0,
            logical_block_size_bytes: Ok(512),
            reads: 0,
        },
        512,
    )
    .unwrap();
    // All of block 1: nothing of the old block survives, so it is not read.
    sectors.write(8, 8, &[1u8; 4096]).unwrap();
    assert_eq!(sectors.device().reads, 0);
    assert_eq!(sectors.device().blocks[1], [1u8; block::BLOCK_BYTES]);
    // The first sector of block 0: the rest of the block is read and kept.
    sectors.write(0, 1, &[2u8; 512]).unwrap();
    assert_eq!(sectors.device().reads, 1);
    assert_eq!(sectors.device().blocks[0][..512], [2u8; 512]);
    assert_eq!(sectors.device().blocks[0][512..], [9u8; 4096 - 512]);
    // The last sector of the device is inside it; one past is not.
    sectors.write(23, 1, &[3u8; 512]).unwrap();
    assert_eq!(sectors.device().blocks[2][4096 - 512..], [3u8; 512]);
    assert_eq!(sectors.write(24, 1, &[3u8; 512]), Err(INPUT_OUTPUT_ERROR));
}

/// A device that implements only the read half, so its writes take the trait's defaults.
struct ReadHalfOnlyBlocks;

impl BlockDevice for ReadHalfOnlyBlocks {
    fn read_block(
        &mut self,
        _: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        out.fill(0);
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        block::BLOCK_BYTES as u64
    }
}

#[test]
fn a_device_with_only_the_read_half_refuses_writes_and_flushes() {
    let mut device = ReadHalfOnlyBlocks;
    assert_eq!(
        device.write_block(0, &[0u8; block::BLOCK_BYTES]),
        Err(Code::ReadOnlyFilesystem)
    );
    assert_eq!(device.flush(), Err(Code::ReadOnlyFilesystem));
}

#[test]
fn a_device_with_only_the_read_half_cannot_say_its_logical_block_size() {
    let mut device = ReadHalfOnlyBlocks;
    assert_eq!(device.logical_block_size_bytes(), Err(Code::InvalidInput));
    // So a mount reads it as 512-byte sectors and never writes it.
    let sectors = Sectors::mount(ReadHalfOnlyBlocks).unwrap();
    assert_eq!(sectors.sector_size_bytes(), crate::SECTOR_BYTES);
    assert!(!sectors.is_writable());
}

#[test]
fn a_create_with_no_handle_free_leaves_no_file_behind() {
    let mut c = Client::writable();
    for _ in 1..crate::server::MAXIMUM_OPEN_HANDLES {
        assert!(c.open_directory(ROOT, b"docs") > 0);
    }
    assert_eq!(
        c.named(file_system::Operation::CREATE, ROOT, b"new", 0).0,
        error_word(crate::TOO_MANY_OPEN_HANDLES)
    );
    let root = c.server.volume().get(2).unwrap();
    assert!(!root.children.iter().any(|(name, _)| name == b"new"));
}

/// A writable device held in memory, counting its reads and flushes.
struct Memory {
    blocks: Vec<[u8; block::BLOCK_BYTES]>,
    flushes: u64,
    /// What `block::Operation::GET_LOGICAL_BLOCK_BYTES` answers.
    logical_block_size_bytes: Result<u32, ErrorNumber>,
    reads: u64,
}

impl BlockDevice for Memory {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        *out = *self.blocks.get(index as usize).ok_or(INPUT_OUTPUT_ERROR)?;
        self.reads += 1;
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        (self.blocks.len() * block::BLOCK_BYTES) as u64
    }

    fn write_block(
        &mut self,
        index: u64,
        data: &[u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        *self
            .blocks
            .get_mut(index as usize)
            .ok_or(INPUT_OUTPUT_ERROR)? = *data;
        Ok(())
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        self.flushes += 1;
        Ok(self.flushes)
    }

    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        self.logical_block_size_bytes
    }
}

fn memory(logical_block_size_bytes: Result<u32, ErrorNumber>) -> Memory {
    Memory {
        blocks: vec![[0u8; block::BLOCK_BYTES]; 2],
        flushes: 0,
        logical_block_size_bytes,
        reads: 0,
    }
}

/// **The default multi-block requests take whole blocks, and at least one.** A length that is not
/// a whole number of blocks, or no length, is `EIO` and moves nothing; whole blocks go one by one.
#[test]
fn the_default_block_runs_refuse_a_ragged_or_empty_request_and_move_whole_blocks() {
    let mut device = memory(Ok(4096));
    let two = [[7u8; block::BLOCK_BYTES], [9u8; block::BLOCK_BYTES]].concat();
    for bad in [0, 1, block::BLOCK_BYTES + 1] {
        assert_eq!(device.write_blocks(0, &two[..bad]), Err(INPUT_OUTPUT_ERROR));
        assert_eq!(
            device.read_blocks(0, &mut [0u8; 2 * block::BLOCK_BYTES][..bad]),
            Err(INPUT_OUTPUT_ERROR)
        );
    }
    assert_eq!(device.reads, 0);
    assert_eq!(device.blocks[0], [0u8; block::BLOCK_BYTES]);
    device.write_blocks(0, &two).unwrap();
    assert_eq!(
        device.blocks,
        [[7u8; block::BLOCK_BYTES], [9u8; block::BLOCK_BYTES]]
    );
    let mut out = [0u8; 2 * block::BLOCK_BYTES];
    device.read_blocks(0, &mut out).unwrap();
    assert_eq!(out[..], two[..]);
}

#[test]
fn a_mount_reads_in_the_logical_block_size_the_device_answers() {
    for bytes in [512, 4096] {
        let mut sectors = Sectors::mount(memory(Ok(bytes))).unwrap();
        assert_eq!(sectors.sector_size_bytes(), bytes);
        assert!(sectors.is_writable());
        let data = vec![7u8; bytes as usize];
        assert_eq!(sectors.write(1, 1, &data), Ok(()));
        assert_eq!(sectors.flush(), Ok(1));
    }
}

#[test]
fn a_device_that_cannot_say_its_logical_block_size_is_read_but_never_written() {
    let mut sectors = Sectors::mount(memory(Err(Code::InvalidInput))).unwrap();
    assert_eq!(sectors.sector_size_bytes(), crate::SECTOR_BYTES);
    assert!(!sectors.is_writable());
    let mut out = [0u8; 512];
    assert_eq!(sectors.read(0, 1, &mut out), Ok(()));
    assert_eq!(sectors.write(0, 1, &out), Err(Code::ReadOnlyFilesystem));
    assert_eq!(sectors.flush(), Err(Code::ReadOnlyFilesystem));
    // Nothing reached the device.
    assert_eq!(sectors.device().flushes, 0);
    assert_eq!(sectors.device().blocks, vec![[0u8; block::BLOCK_BYTES]; 2]);
}

#[test]
fn a_logical_block_size_the_contract_does_not_allow_refuses_the_mount() {
    for bytes in [0, 256, 768, 8192] {
        assert_eq!(
            Sectors::mount(memory(Ok(bytes))).err(),
            Some(INPUT_OUTPUT_ERROR)
        );
    }
    // An error other than the refusal is the device's, passed on.
    assert_eq!(
        Sectors::mount(memory(Err(INPUT_OUTPUT_ERROR))).err(),
        Some(INPUT_OUTPUT_ERROR)
    );
}

/// A volume that implements only the read half, so every write takes the trait's default.
struct ReadHalfOnly;

impl Volume for ReadHalfOnly {
    fn root(&self) -> NodeId {
        2
    }

    fn lookup(&mut self, _: NodeId, _: &[u8]) -> Result<Option<(NodeId, NodeKind)>, ErrorNumber> {
        Ok(None)
    }

    fn list(&mut self, _: NodeId) -> Result<Vec<DirectoryEntry>, ErrorNumber> {
        Ok(Vec::new())
    }

    fn status(&mut self, _: NodeId) -> Result<NodeStatus, ErrorNumber> {
        Ok(NodeStatus {
            kind: NodeKind::Directory,
            size_bytes: 0,
            modification_seconds: 0,
        })
    }

    fn read(&mut self, _: NodeId, _: u64, _: &mut [u8]) -> Result<usize, ErrorNumber> {
        Ok(0)
    }

    fn extended_attribute_names(&mut self, _: NodeId) -> Result<Vec<Vec<u8>>, ErrorNumber> {
        Ok(Vec::new())
    }

    fn extended_attribute(&mut self, _: NodeId, _: &[u8]) -> Result<Option<Vec<u8>>, ErrorNumber> {
        Ok(None)
    }

    fn statistics(&mut self) -> VolumeStatistics {
        VolumeStatistics {
            block_size_bytes: 4096,
            total_blocks: 1,
            free_blocks: 0,
        }
    }
}

#[test]
fn a_volume_with_only_the_read_half_refuses_every_write_read_only() {
    let mut v = ReadHalfOnly;
    let read_only = Code::ReadOnlyFilesystem;
    assert!(!v.is_writable());
    assert_eq!(v.create_file(2, b"a"), Err(read_only));
    assert_eq!(v.create_directory(2, b"a"), Err(read_only));
    assert_eq!(v.write(2, 0, b"a"), Err(read_only));
    assert_eq!(v.set_len(2, 0), Err(read_only));
    assert_eq!(v.rename(2, b"a", 2, b"b"), Err(read_only));
    assert_eq!(v.remove_file(2, b"a"), Err(read_only));
    assert_eq!(v.remove_directory(2, b"a"), Err(read_only));
    assert_eq!(v.release(2), Err(read_only));
    assert_eq!(v.set_extended_attribute(2, b"user.a", b"v"), Err(read_only));
    assert_eq!(v.remove_extended_attribute(2, b"user.a"), Err(read_only));
    assert_eq!(v.set_modified(2, None), Err(read_only));
    assert_eq!(v.set_modified(2, Some(0)), Err(read_only));
    assert_eq!(v.sync(), Err(read_only));
}

#[test]
fn the_server_refuses_every_write_to_a_read_half_volume() {
    let mut server = crate::Server::new(ReadHalfOnly);
    let mut window = vec![0u8; 16];
    window[..1].copy_from_slice(b"a");
    for operation in [
        file_system::Operation::CREATE,
        file_system::Operation::MKDIR,
        file_system::Operation::UNLINK,
        file_system::Operation::RMDIR,
        file_system::Operation::SYNC,
    ] {
        let w0 = file_system::request(operation, file_system::ROOT, 1)
            .expect("a request the contract packs");
        assert_eq!(
            server.handle(0, 0, w0, 0, &mut window).0,
            error_word(Code::ReadOnlyFilesystem)
        );
    }
}
