//! Host tests for the disk tree's namespace and block arithmetic.
//!
//! Name: provisional, minted 2026-10-18 (UTC) by lane/ioping-direct-io.

extern crate std;

use moho_abi::service_error::Code;

use super::*;

const SIZE: u64 = 256 << 20;
const BS: usize = block::BLOCK_BYTES;

fn call(t: &mut Tree, code: file_system::Operation, handle: u64, name: &[u8], w1: u64) -> Answer {
    let mut page = [0u8; file_system::MAXIMUM_TRANSFER_BYTES];
    page[..name.len()].copy_from_slice(name);
    t.handle(
        file_system::request(code, handle, name.len() as u64)
            .expect("a request the contract packs"),
        w1,
        &mut page,
    )
}

fn read(t: &mut Tree, handle: u64, len: u64, offset: u64) -> Answer {
    let mut page = [0u8; file_system::MAXIMUM_TRANSFER_BYTES];
    t.handle(
        file_system::request(file_system::Operation::READ, handle, len)
            .expect("a request the contract packs"),
        offset,
        &mut page,
    )
}

fn handle_of(a: Answer) -> u64 {
    match a {
        Answer::Reply(h, _) if h >= 0 => h as u64,
        other => panic!("expected a handle, got {other:?}"),
    }
}

/// The walk a C program behind a directory grant of [`DIRECTORY`] makes: its caretaker's one
/// `OPENDIR`, then `OPEN` of the file, which answers the disk's size in the second word.
fn opened(t: &mut Tree) -> u64 {
    let d = handle_of(call(
        t,
        file_system::Operation::OPENDIR,
        file_system::ROOT,
        DIRECTORY,
        directory::rights::READ,
    ));
    match call(t, file_system::Operation::OPEN, d, FILE, 0) {
        Answer::Reply(h, size) if h >= 0 => {
            assert_eq!(size, SIZE);
            h as u64
        }
        other => panic!("OPEN refused: {other:?}"),
    }
}

#[test]
fn ioping_at_one_mebibyte_reads_block_256_from_the_device() {
    let mut t = Tree::new(SIZE);
    let f = opened(&mut t);
    assert_eq!(
        call(&mut t, file_system::Operation::FSTAT, f, b"", 0),
        Answer::Reply(SIZE as i64, 0)
    );
    assert_eq!(
        read(&mut t, f, BS as u64, 1 << 20),
        Answer::Read(Read {
            block: 256,
            blocks: 1,
            skip: 0,
            len: BS
        })
    );
}

/// The property the whole tree exists for: nothing answers a read from memory. The same read
/// twice is two device reads, where `redoxfs_server` would answer the second from its memo.
#[test]
fn the_same_read_twice_goes_to_the_device_twice() {
    let mut t = Tree::new(SIZE);
    let f = opened(&mut t);
    let first = read(&mut t, f, BS as u64, 8 * BS as u64);
    assert!(matches!(first, Answer::Read(_)));
    assert_eq!(read(&mut t, f, BS as u64, 8 * BS as u64), first);
}

#[test]
fn an_unaligned_read_spans_the_blocks_it_touches() {
    let mut t = Tree::new(SIZE);
    let f = opened(&mut t);
    assert_eq!(
        read(&mut t, f, BS as u64, 3 * BS as u64 + 100),
        Answer::Read(Read {
            block: 3,
            blocks: 2,
            skip: 100,
            len: BS
        })
    );
}

#[test]
fn a_read_comes_back_short_at_the_window_and_at_the_end() {
    let mut t = Tree::new(SIZE);
    let f = opened(&mut t);
    let window = block::TRANSFER_BLOCKS * BS;
    assert_eq!(
        read(&mut t, f, file_system::MAXIMUM_TRANSFER_BYTES as u64, 10),
        Answer::Read(Read {
            block: 0,
            blocks: block::TRANSFER_BLOCKS,
            skip: 10,
            len: window - 10
        })
    );
    assert_eq!(
        read(&mut t, f, BS as u64, SIZE - 10),
        Answer::Read(Read {
            block: SIZE / BS as u64 - 1,
            blocks: 1,
            skip: BS - 10,
            len: 10
        })
    );
    assert_eq!(read(&mut t, f, BS as u64, SIZE), Answer::Reply(0, 0));
}

#[test]
fn a_path_reaches_the_file_from_the_root() {
    let mut t = Tree::new(SIZE);
    let path = [DIRECTORY, b"/", FILE].concat();
    assert!(
        matches!(call(&mut t, file_system::Operation::OPEN, file_system::ROOT, &path, directory::rights::READ), Answer::Reply(h, SIZE) if h > 0)
    );
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPEN,
            file_system::ROOT,
            b"nvme0/../n1",
            directory::rights::READ
        ),
        err(Code::InvalidInput)
    );
}

#[test]
fn nothing_writes() {
    let mut t = Tree::new(SIZE);
    let f = opened(&mut t);
    for code in [
        file_system::Operation::WRITE,
        file_system::Operation::TRUNCATE,
    ] {
        assert_eq!(call(&mut t, code, f, b"", 0), err(Code::ReadOnlyFilesystem));
    }
    for code in [
        file_system::Operation::CREATE,
        file_system::Operation::MKDIR,
        file_system::Operation::UNLINK,
        file_system::Operation::RMDIR,
        file_system::Operation::SET_MODIFICATION_TIME,
    ] {
        assert_eq!(
            call(&mut t, code, file_system::ROOT, b"x", 0),
            err(Code::ReadOnlyFilesystem)
        );
    }
    // A descent cannot ask for a right the root never had.
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPENDIR,
            file_system::ROOT,
            DIRECTORY,
            directory::rights::WRITE
        ),
        err(Code::PermissionDenied)
    );
}

#[test]
fn a_grant_without_read_cannot_open_the_file() {
    let mut t = Tree::new(SIZE);
    let d = handle_of(call(
        &mut t,
        file_system::Operation::OPENDIR,
        file_system::ROOT,
        DIRECTORY,
        directory::rights::ENUMERATE,
    ));
    assert_eq!(
        call(&mut t, file_system::Operation::OPEN, d, FILE, 0),
        err(Code::NotFound)
    );
}

#[test]
fn listings_name_what_is_there() {
    let mut t = Tree::new(SIZE);
    let mut page = [0u8; file_system::MAXIMUM_TRANSFER_BYTES];
    let Answer::Reply(n, _) = t.handle(
        file_system::request(file_system::Operation::READDIR, file_system::ROOT, 0)
            .expect("a request the contract packs"),
        0,
        &mut page,
    ) else {
        panic!()
    };
    let got: std::vec::Vec<_> = directory_entry::iter(&page[..n as usize])
        .map(|entry| (entry.name, entry.kind))
        .collect();
    assert_eq!(got, [(DIRECTORY, directory_entry::Kind::Directory)]);
    assert_eq!(
        t.handle(
            file_system::request(file_system::Operation::READDIR, file_system::ROOT, 0)
                .expect("a request the contract packs"),
            1,
            &mut page
        ),
        Answer::Reply(0, 0)
    );
}

/// The C library's reachability probe must get a server's refusal, not one of the kernel's
/// "not granted" errors (-1, -2, -3), or the program concludes it holds no directory.
#[test]
fn the_reachability_probe_is_refused_as_a_bad_handle() {
    let mut t = Tree::new(SIZE);
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::FSTAT,
            file_system::NEVER_MINTED_HANDLE,
            b"",
            0
        ),
        err(Code::BadHandle)
    );
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::CLOSE,
            file_system::ROOT,
            b"",
            0
        ),
        err(Code::InvalidInput)
    );
}

/// Names that are not in the tree are not there, at either level, and the two levels are not
/// interchangeable.
#[test]
fn only_the_two_names_resolve() {
    let mut t = Tree::new(SIZE);
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPENDIR,
            file_system::ROOT,
            b"nope",
            directory::rights::READ
        ),
        err(Code::NotFound)
    );
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPEN,
            file_system::ROOT,
            b"n1",
            directory::rights::READ
        ),
        err(Code::NotFound)
    );
    let d = handle_of(call(
        &mut t,
        file_system::Operation::OPENDIR,
        file_system::ROOT,
        DIRECTORY,
        directory::rights::READ,
    ));
    assert_eq!(
        call(&mut t, file_system::Operation::OPEN, d, b"nope", 0),
        err(Code::NotFound)
    );
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPEN,
            file_system::ROOT,
            DIRECTORY,
            directory::rights::READ
        ),
        err(Code::IsADirectory)
    );
    // A descent from `nvme0` needs `DESCEND` on it: without, `n1` is not there; with, it is a file.
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPENDIR,
            d,
            FILE,
            directory::rights::READ
        ),
        err(Code::NotFound)
    );
    let walkable = directory::rights::READ | directory::rights::DESCEND;
    let d = handle_of(call(
        &mut t,
        file_system::Operation::OPENDIR,
        file_system::ROOT,
        DIRECTORY,
        walkable,
    ));
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPENDIR,
            d,
            FILE,
            directory::rights::READ
        ),
        err(Code::NotADirectory)
    );
}

/// A path's every step is checked: an empty, `.` or `..` component is `EINVAL` wherever it is,
/// and a descent through the path asks for `DESCEND` beside what the caller asked.
#[test]
fn a_path_is_checked_at_every_step() {
    let mut t = Tree::new(SIZE);
    for name in [&b"."[..], b"..", b"nvme0/", b"../n1", b"./n1", b"/n1"] {
        assert_eq!(
            call(
                &mut t,
                file_system::Operation::OPEN,
                file_system::ROOT,
                name,
                directory::rights::READ
            ),
            err(Code::InvalidInput),
            "{name:?}"
        );
    }
    // Through `nvme0` asking `READ | DESCEND`, the last step needs `DESCEND` on `nvme0`, so the
    // answer is about `n1` being a file rather than about a right the walk dropped.
    let both = directory::rights::READ | directory::rights::DESCEND;
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPENDIR,
            file_system::ROOT,
            b"nvme0/n1",
            both
        ),
        err(Code::NotADirectory)
    );
}

/// The name rides in the page, at most 256 bytes and never more than the page holds.
#[test]
fn a_name_longer_than_the_buffer_or_the_page_is_refused() {
    let mut t = Tree::new(SIZE);
    let long = [b'x'; 256];
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPEN,
            file_system::ROOT,
            &long,
            directory::rights::READ
        ),
        err(Code::NotFound)
    );
    let longer = [b'x'; 257];
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::OPEN,
            file_system::ROOT,
            &longer,
            directory::rights::READ
        ),
        err(Code::InvalidInput)
    );
    let mut page = *b"nvme0";
    let w0 = file_system::request(file_system::Operation::OPENDIR, file_system::ROOT, 5)
        .expect("a request the contract packs");
    assert!(
        matches!(t.handle(w0, directory::rights::READ, &mut page), Answer::Reply(h, _) if h > 0)
    );
    let w0 = file_system::request(file_system::Operation::OPENDIR, file_system::ROOT, 6)
        .expect("a request the contract packs");
    assert_eq!(
        t.handle(w0, directory::rights::READ, &mut page),
        err(Code::InvalidInput)
    );
}

/// What the verbs that are neither a read nor a write answer.
#[test]
fn the_other_verbs_answer_what_a_read_only_disk_can_say() {
    let mut t = Tree::new(SIZE);
    let f = opened(&mut t);
    assert_eq!(
        call(&mut t, file_system::Operation::SYNC, f, b"", 0),
        Answer::Reply(0, 0)
    );
    assert_eq!(
        call(&mut t, file_system::Operation::LISTXATTR, f, b"", 0),
        Answer::Reply(0, 0)
    );
    assert_eq!(
        call(&mut t, file_system::Operation::GETXATTR, f, b"user.x", 0),
        err(Code::AttributeNotFound)
    );
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::GET_MODIFICATION_TIME_UNIX_SECONDS,
            file_system::ROOT,
            DIRECTORY,
            0
        ),
        err(Code::Unsupported)
    );
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::FSTAT,
            file_system::ROOT,
            b"",
            0
        ),
        Answer::Reply(0, 0)
    );
    assert_eq!(
        call(
            &mut t,
            file_system::Operation::from(0xfe),
            file_system::ROOT,
            b"",
            0
        ),
        err(Code::InvalidInput)
    );
    assert_eq!(
        read(&mut t, file_system::ROOT, BS as u64, 0),
        err(Code::IsADirectory)
    );
    assert_eq!(read(&mut t, f, 0, 0), Answer::Reply(0, 0));
    let mut page = [0u8; 64];
    assert_eq!(
        t.handle(
            file_system::request(file_system::Operation::READDIR, f, 0)
                .expect("a request the contract packs"),
            0,
            &mut page
        ),
        err(Code::NotADirectory)
    );
}

/// A listing needs `ENUMERATE`, and its absence is a refusal rather than an empty directory.
#[test]
fn a_listing_without_enumerate_is_refused() {
    let mut t = Tree::new(SIZE);
    let d = handle_of(call(
        &mut t,
        file_system::Operation::OPENDIR,
        file_system::ROOT,
        DIRECTORY,
        directory::rights::READ,
    ));
    let mut page = [0u8; 64];
    assert_eq!(
        t.handle(
            file_system::request(file_system::Operation::READDIR, d, 0)
                .expect("a request the contract packs"),
            0,
            &mut page
        ),
        err(Code::PermissionDenied)
    );
}

/// A closed handle is gone, the root cannot be closed, and a full table says so on `OPEN`
/// without a size.
#[test]
fn handles_close_and_run_out() {
    let mut t = Tree::new(SIZE);
    let f = opened(&mut t);
    assert_eq!(
        call(&mut t, file_system::Operation::CLOSE, f, b"", 0),
        Answer::Reply(0, 0)
    );
    assert_eq!(
        call(&mut t, file_system::Operation::FSTAT, f, b"", 0),
        err(Code::BadHandle)
    );
    let d = handle_of(call(
        &mut t,
        file_system::Operation::OPENDIR,
        file_system::ROOT,
        DIRECTORY,
        directory::rights::READ,
    ));
    while matches!(call(&mut t, file_system::Operation::OPEN, d, FILE, 0), Answer::Reply(h, _) if h >= 0)
    {
    }
    assert_eq!(
        call(&mut t, file_system::Operation::OPEN, d, FILE, 0),
        err(Code::TooManyOpenFiles)
    );
}
