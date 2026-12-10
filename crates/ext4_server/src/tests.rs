use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use moho_abi::file_system::directory::rights;
use moho_abi::file_system::{directory_entry, extended_attribute, verb, volume_statistics};
use moho_abi::service_error::Code;
use moho_abi::{block, file_system};

use crate::server::{MAXIMUM_LISTING_CACHE_BYTES, MAXIMUM_OPEN_HANDLES};
use crate::{
    BAD_HANDLE, BlockDevice, DirectoryEntry, ErrorNumber, INPUT_OUTPUT_ERROR, NO_SUCH_DEVICE,
    NO_SUCH_ENTRY, NodeId, NodeKind, NodeStatus, Removed, Sectors, Server, TOO_MANY_OPEN_HANDLES,
    TOO_MANY_SYMBOLIC_LINKS, VALUE_TOO_LARGE, Volume, VolumeStatistics,
};

/// One node of the fake volume.
pub(crate) struct Node {
    pub(crate) kind: NodeKind,
    pub(crate) bytes: Vec<u8>,
    pub(crate) children: Vec<(Vec<u8>, NodeId)>,
    pub(crate) attributes: Vec<(Vec<u8>, Vec<u8>)>,
    pub(crate) seconds: i64,
}

/// **An in-memory volume**: root 2 (as ext4's is) holding `docs/` with `a.txt` and `b.txt`, a
/// symbolic link `link`, a named pipe `pipe`, a file `old` dated before 1970, and the attribute store's
/// reserved name, which the server must never show.
pub(crate) struct Fake {
    pub(crate) nodes: BTreeMap<NodeId, Node>,
    /// How many times [`Volume::list`] was called.
    pub(crate) lists: usize,
    /// An error [`Volume::status`] answers in place of a status, when set.
    pub(crate) status_error: Option<ErrorNumber>,
    /// Whether the write half is served; a read-only fake keeps every default.
    pub(crate) writable: bool,
    /// The nodes [`Volume::release`] was called on, in order.
    pub(crate) released: Vec<NodeId>,
    /// How many times [`Volume::sync`] was called.
    pub(crate) syncs: u64,
    /// An error [`Volume::sync`] answers in place of a flush count, when set.
    pub(crate) sync_error: Option<ErrorNumber>,
}

/// The fake volume's clock, in Unix seconds, for a modification time set to now.
pub(crate) const FAKE_NOW: i64 = 1_600_000_000;

fn node(kind: NodeKind, bytes: &[u8], seconds: i64) -> Node {
    Node {
        kind,
        bytes: bytes.to_vec(),
        children: Vec::new(),
        attributes: Vec::new(),
        seconds,
    }
}

impl Fake {
    pub(crate) fn new() -> Self {
        let mut nodes = BTreeMap::new();
        let mut root = node(NodeKind::Directory, b"", 100);
        root.children = vec![
            (b".".to_vec(), 2),
            (b"..".to_vec(), 2),
            (b"pipe".to_vec(), 6),
            (b"docs".to_vec(), 3),
            (b"link".to_vec(), 5),
            (b"old".to_vec(), 7),
            (extended_attribute::STORE_DIRECTORY.as_bytes().to_vec(), 8),
        ];
        let mut docs = node(NodeKind::Directory, b"", 200);
        docs.children = vec![(b"b.txt".to_vec(), 9), (b"a.txt".to_vec(), 4)];
        let mut a = node(NodeKind::RegularFile, b"hello, ext4", 300);
        a.attributes = vec![
            (b"user.comment".to_vec(), b"first".to_vec()),
            (b"security.selinux".to_vec(), b"label".to_vec()),
        ];
        nodes.insert(2, root);
        nodes.insert(3, docs);
        nodes.insert(4, a);
        nodes.insert(5, node(NodeKind::SymbolicLink, b"docs", 0));
        nodes.insert(6, node(NodeKind::Special, b"", 0));
        nodes.insert(7, node(NodeKind::RegularFile, b"", -1));
        nodes.insert(8, node(NodeKind::Directory, b"", 0));
        nodes.insert(9, node(NodeKind::RegularFile, b"b", 400));
        Fake {
            nodes,
            lists: 0,
            status_error: None,
            writable: false,
            released: Vec::new(),
            syncs: 0,
            sync_error: None,
        }
    }

    /// The same volume with the write half served.
    pub(crate) fn writable() -> Self {
        Fake {
            writable: true,
            ..Fake::new()
        }
    }

    fn get_mut(&mut self, n: NodeId) -> Result<&mut Node, ErrorNumber> {
        self.nodes.get_mut(&n).ok_or(INPUT_OUTPUT_ERROR)
    }

    /// How many names, other than `.` and `..`, lead to `n`.
    fn links(&self, n: NodeId) -> usize {
        self.nodes
            .values()
            .flat_map(|d| d.children.iter())
            .filter(|(name, c)| *c == n && name != b"." && name != b"..")
            .count()
    }

    /// Take `name` out of directory `d`, and say whether that was its node's last name.
    fn take_name(&mut self, d: NodeId, name: &[u8]) -> Result<Removed, ErrorNumber> {
        let children = &mut self.get_mut(d)?.children;
        let at = children
            .iter()
            .position(|(n, _)| n == name)
            .ok_or(NO_SUCH_ENTRY)?;
        let (_, node) = children.remove(at);
        Ok(Removed {
            node,
            last_link: self.links(node) == 0,
        })
    }

    fn insert(&mut self, d: NodeId, name: &[u8], kind: NodeKind) -> Result<NodeId, ErrorNumber> {
        let n = self.nodes.keys().max().map_or(2, |m| m + 1);
        let mut created = node(kind, b"", FAKE_NOW);
        if kind == NodeKind::Directory {
            created.children = vec![(b".".to_vec(), n), (b"..".to_vec(), d)];
        }
        self.nodes.insert(n, created);
        self.get_mut(d)?.children.push((name.to_vec(), n));
        Ok(n)
    }

    pub(crate) fn get(&self, n: NodeId) -> Result<&Node, ErrorNumber> {
        self.nodes.get(&n).ok_or(INPUT_OUTPUT_ERROR)
    }
}

impl Volume for Fake {
    fn root(&self) -> NodeId {
        2
    }

    fn lookup(
        &mut self,
        d: NodeId,
        name: &[u8],
    ) -> Result<Option<(NodeId, NodeKind)>, ErrorNumber> {
        let parent = self.get(d)?;
        if parent.kind != NodeKind::Directory {
            return Err(Code::NotADirectory);
        }
        Ok(parent
            .children
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, c)| (*c, self.nodes[c].kind)))
    }

    fn list(&mut self, d: NodeId) -> Result<Vec<DirectoryEntry>, ErrorNumber> {
        self.lists += 1;
        Ok(self
            .get(d)?
            .children
            .iter()
            .map(|(name, c)| DirectoryEntry {
                name: name.clone(),
                node: *c,
                kind: self.nodes[c].kind,
            })
            .collect())
    }

    fn status(&mut self, n: NodeId) -> Result<NodeStatus, ErrorNumber> {
        if let Some(e) = self.status_error {
            return Err(e);
        }
        let node = self.get(n)?;
        Ok(NodeStatus {
            kind: node.kind,
            size_bytes: node.bytes.len() as u64,
            modification_seconds: node.seconds,
        })
    }

    fn read(&mut self, n: NodeId, offset: u64, out: &mut [u8]) -> Result<usize, ErrorNumber> {
        let bytes = &self.get(n)?.bytes;
        let start = (offset as usize).min(bytes.len());
        let take = (bytes.len() - start).min(out.len());
        out[..take].copy_from_slice(&bytes[start..start + take]);
        Ok(take)
    }

    fn extended_attribute_names(&mut self, n: NodeId) -> Result<Vec<Vec<u8>>, ErrorNumber> {
        Ok(self
            .get(n)?
            .attributes
            .iter()
            .map(|(k, _)| k.clone())
            .collect())
    }

    fn extended_attribute(
        &mut self,
        n: NodeId,
        name: &[u8],
    ) -> Result<Option<Vec<u8>>, ErrorNumber> {
        Ok(self
            .get(n)?
            .attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone()))
    }

    fn statistics(&mut self) -> VolumeStatistics {
        VolumeStatistics {
            block_size_bytes: 4096,
            total_blocks: 1000,
            free_blocks: 250,
        }
    }

    fn is_writable(&self) -> bool {
        self.writable
    }

    fn create_file(&mut self, d: NodeId, name: &[u8]) -> Result<NodeId, ErrorNumber> {
        self.insert(d, name, NodeKind::RegularFile)
    }

    fn create_directory(&mut self, d: NodeId, name: &[u8]) -> Result<NodeId, ErrorNumber> {
        self.insert(d, name, NodeKind::Directory)
    }

    fn write(&mut self, n: NodeId, offset: u64, data: &[u8]) -> Result<usize, ErrorNumber> {
        let bytes = &mut self.get_mut(n)?.bytes;
        let end = offset as usize + data.len();
        if bytes.len() < end {
            bytes.resize(end, 0);
        }
        bytes[offset as usize..end].copy_from_slice(data);
        Ok(data.len())
    }

    fn set_len(&mut self, n: NodeId, size: u64) -> Result<(), ErrorNumber> {
        if size > 1 << 20 {
            return Err(crate::FILE_TOO_LARGE);
        }
        self.get_mut(n)?.bytes.resize(size as usize, 0);
        Ok(())
    }

    fn rename(
        &mut self,
        from_directory: NodeId,
        from_name: &[u8],
        to_directory: NodeId,
        to_name: &[u8],
    ) -> Result<Option<Removed>, ErrorNumber> {
        let moved = self.take_name(from_directory, from_name)?.node;
        let replaced = match self.lookup(to_directory, to_name)? {
            Some(_) => Some(self.take_name(to_directory, to_name)?),
            None => None,
        };
        self.get_mut(to_directory)?
            .children
            .push((to_name.to_vec(), moved));
        Ok(replaced)
    }

    fn remove_file(&mut self, d: NodeId, name: &[u8]) -> Result<Removed, ErrorNumber> {
        self.take_name(d, name)
    }

    fn remove_directory(&mut self, d: NodeId, name: &[u8]) -> Result<Removed, ErrorNumber> {
        self.take_name(d, name)
    }

    fn release(&mut self, n: NodeId) -> Result<(), ErrorNumber> {
        self.nodes.remove(&n).ok_or(INPUT_OUTPUT_ERROR)?;
        self.released.push(n);
        Ok(())
    }

    fn set_extended_attribute(
        &mut self,
        n: NodeId,
        name: &[u8],
        value: &[u8],
    ) -> Result<(), ErrorNumber> {
        let attributes = &mut self.get_mut(n)?.attributes;
        attributes.retain(|(k, _)| k != name);
        attributes.push((name.to_vec(), value.to_vec()));
        Ok(())
    }

    fn remove_extended_attribute(&mut self, n: NodeId, name: &[u8]) -> Result<bool, ErrorNumber> {
        let attributes = &mut self.get_mut(n)?.attributes;
        let before = attributes.len();
        attributes.retain(|(k, _)| k != name);
        Ok(attributes.len() != before)
    }

    fn set_modified(&mut self, n: NodeId, seconds: Option<u64>) -> Result<(), ErrorNumber> {
        let seconds = match seconds {
            None => FAKE_NOW,
            Some(s) => i64::try_from(s).map_err(|_| VALUE_TOO_LARGE)?,
        };
        self.get_mut(n)?.seconds = seconds;
        Ok(())
    }

    fn sync(&mut self) -> Result<u64, ErrorNumber> {
        if let Some(e) = self.sync_error {
            return Err(e);
        }
        self.syncs += 1;
        Ok(self.syncs)
    }
}

/// A client: one window, and requests sent through it.
pub(crate) struct Client {
    pub(crate) server: Server<Fake>,
    pub(crate) window: Vec<u8>,
    /// The monotonic nanoseconds each request is served at.
    pub(crate) now: u64,
    /// The badge each request arrives under: 0, the unbadged caller, unless a test changes it.
    pub(crate) badge: u64,
}

impl Client {
    fn new() -> Self {
        Self::with(Fake::new())
    }

    pub(crate) fn with(fake: Fake) -> Self {
        Client {
            server: Server::new(fake),
            window: vec![0; file_system::MAXIMUM_TRANSFER_BYTES],
            now: 0,
            badge: 0,
        }
    }

    pub(crate) fn call(
        &mut self,
        operation: file_system::Operation,
        handle: u64,
        len: u64,
        w1: u64,
    ) -> (i64, u64) {
        let w0 =
            file_system::request(operation, handle, len).expect("a request the contract packs");
        self.server
            .handle(self.now, self.badge, w0, w1, &mut self.window)
    }

    pub(crate) fn named(
        &mut self,
        operation: file_system::Operation,
        handle: u64,
        name: &[u8],
        w1: u64,
    ) -> (i64, u64) {
        self.window[..name.len()].copy_from_slice(name);
        self.call(operation, handle, name.len() as u64, w1)
    }

    pub(crate) fn open_directory(&mut self, handle: u64, path: &[u8]) -> i64 {
        self.named(
            file_system::Operation::OPENDIR,
            handle,
            path,
            rights::PARENT_RIGHTS,
        )
        .0
    }
}

pub(crate) fn error_word(e: ErrorNumber) -> i64 {
    e.word()
}

#[test]
fn every_mutating_verb_is_refused_read_only() {
    let mutating: Vec<file_system::Operation> = verb::iter()
        .filter(|v| v.mutates())
        .map(|v| v.operation())
        .collect();
    assert_eq!(
        mutating,
        [
            file_system::Operation::WRITE,
            file_system::Operation::CREATE,
            file_system::Operation::TRUNCATE,
            file_system::Operation::MKDIR,
            file_system::Operation::RENAME,
            file_system::Operation::UNLINK,
            file_system::Operation::RMDIR,
            file_system::Operation::SETXATTR,
            file_system::Operation::REMOVEXATTR,
            file_system::Operation::SYNC,
            file_system::Operation::SET_MODIFICATION_TIME,
            file_system::Operation::SET_MODIFICATION_TIME_AT_UNIX_SECONDS,
        ]
    );
    let mut c = Client::new();
    for operation in mutating {
        // On the root, on a handle that does not exist, and with a name: always EROFS.
        assert_eq!(
            c.named(operation, file_system::ROOT, b"docs", 0).0,
            error_word(Code::ReadOnlyFilesystem)
        );
        assert_eq!(
            c.call(operation, 999, 0, 0).0,
            error_word(Code::ReadOnlyFilesystem)
        );
    }
}

/// A volume that does not build symbolic links, as the fake does not, refuses one as read-only.
#[test]
fn a_volume_without_symbolic_links_refuses_one_as_read_only() {
    let mut fake = Fake::writable();
    let root = fake.root();
    assert_eq!(
        fake.create_symbolic_link(root, b"link", b"target"),
        Err(Code::ReadOnlyFilesystem)
    );
}

#[test]
fn unknown_codes_are_invalid() {
    let mut c = Client::new();
    for operation in [
        file_system::Operation::from(40),
        file_system::Operation::from(200),
    ] {
        assert_eq!(
            c.call(operation, file_system::ROOT, 0, 0).0,
            error_word(Code::InvalidInput)
        );
    }
}

/// **A closed handle sent again after its slot is reused names nothing**: the slot's generation
/// moved on at the close, so the old handle is a bad handle rather than the newer file the slot now
/// holds.
#[test]
fn a_closed_handle_is_refused_after_its_slot_is_reused() {
    let mut c = Client::new();
    let open = |c: &mut Client, path: &[u8]| {
        c.named(
            file_system::Operation::OPEN,
            file_system::ROOT,
            path,
            rights::READ,
        )
        .0 as u64
    };
    let old = open(&mut c, b"docs/a.txt");
    assert_eq!(c.call(file_system::Operation::CLOSE, old, 0, 0).0, 0);
    let new = open(&mut c, b"docs/b.txt");
    assert_ne!(new, old, "the reopened slot carries a new generation");
    assert_eq!(new & 0xff, old & 0xff, "the slot is reused");
    for operation in [
        file_system::Operation::FSTAT,
        file_system::Operation::READ,
        file_system::Operation::CLOSE,
    ] {
        assert_eq!(
            c.call(operation, old, 0, 0).0,
            error_word(BAD_HANDLE),
            "{operation:?} on the closed handle"
        );
    }
    assert!(c.call(file_system::Operation::FSTAT, new, 0, 0).0 >= 0);
    assert!(new != file_system::NEVER_MINTED_HANDLE);
}

/// **No handle is the never-minted value**, and a request naming it is a bad handle.
#[test]
fn the_never_minted_handle_names_nothing() {
    let mut c = Client::new();
    assert_eq!(
        c.call(
            file_system::Operation::FSTAT,
            file_system::NEVER_MINTED_HANDLE,
            0,
            0
        )
        .0,
        error_word(BAD_HANDLE)
    );
}

#[test]
fn open_reads_a_file_by_path() {
    let mut c = Client::new();
    let (h, size) = c.named(
        file_system::Operation::OPEN,
        file_system::ROOT,
        b"docs/a.txt",
        rights::READ,
    );
    assert!(h > 0);
    assert_eq!(size, 11);
    assert_eq!(c.call(file_system::Operation::FSTAT, h as u64, 0, 0).0, 11);
    let n = c.call(file_system::Operation::READ, h as u64, 5, 7).0;
    assert_eq!(&c.window[..n as usize], b"ext4");
    assert_eq!(c.call(file_system::Operation::READ, h as u64, 100, 11).0, 0);
    assert_eq!(c.call(file_system::Operation::CLOSE, h as u64, 0, 0).0, 0);
    assert_eq!(
        c.call(file_system::Operation::READ, h as u64, 5, 0).0,
        error_word(BAD_HANDLE)
    );
    assert_eq!(
        c.call(file_system::Operation::CLOSE, h as u64, 0, 0).0,
        error_word(BAD_HANDLE)
    );
    // A path's steps carry only DESCEND and what w1 asks for, so a walk asking nothing more
    // lands where READ is gone.
    let bare = c
        .named(
            file_system::Operation::OPEN,
            file_system::ROOT,
            b"docs/a.txt",
            0,
        )
        .0;
    assert_eq!(bare, error_word(NO_SUCH_ENTRY));
}

#[test]
fn open_refuses_what_is_not_a_regular_file() {
    let mut c = Client::new();
    let root = file_system::ROOT;
    assert_eq!(
        c.named(file_system::Operation::OPEN, root, b"docs", 0).0,
        error_word(Code::IsADirectory)
    );
    assert_eq!(
        c.named(file_system::Operation::OPEN, root, b"link", 0).0,
        error_word(TOO_MANY_SYMBOLIC_LINKS)
    );
    assert_eq!(
        c.named(
            file_system::Operation::OPEN,
            root,
            b"link/a.txt",
            rights::READ
        )
        .0,
        error_word(TOO_MANY_SYMBOLIC_LINKS)
    );
    assert_eq!(
        c.named(file_system::Operation::OPEN, root, b"pipe", 0).0,
        error_word(NO_SUCH_DEVICE)
    );
    assert_eq!(
        c.named(file_system::Operation::OPEN, root, b"pipe/x", 0).0,
        error_word(Code::NotADirectory)
    );
    assert_eq!(
        c.named(file_system::Operation::OPEN, root, b"missing", 0).0,
        error_word(NO_SUCH_ENTRY)
    );
    assert_eq!(
        c.named(file_system::Operation::OPEN, root, b"../docs", 0).0,
        error_word(Code::InvalidInput)
    );
    assert_eq!(
        c.named(file_system::Operation::OPEN, root, b"", 0).0,
        error_word(Code::InvalidInput)
    );
    let store = extended_attribute::STORE_DIRECTORY.as_bytes();
    assert_eq!(
        c.named(file_system::Operation::OPEN, root, store, 0).0,
        error_word(Code::InvalidInput)
    );
}

#[test]
fn a_path_cannot_ask_for_a_write_right_the_root_lacks() {
    let mut c = Client::new();
    let asked = c.named(
        file_system::Operation::OPEN,
        file_system::ROOT,
        b"docs/a.txt",
        rights::WRITE,
    );
    assert_eq!(asked.0, error_word(Code::PermissionDenied));
    let asked = c.named(
        file_system::Operation::OPENDIR,
        file_system::ROOT,
        b"docs",
        rights::ALL,
    );
    assert_eq!(asked.0, error_word(Code::PermissionDenied));
}

#[test]
fn read_directory_is_sorted_and_hides_dot_entries_and_the_store() {
    let mut c = Client::new();
    let n = c
        .call(file_system::Operation::READDIR, file_system::ROOT, 0, 0)
        .0;
    let names: Vec<(Vec<u8>, directory_entry::Kind)> =
        directory_entry::iter(&c.window[..n as usize])
            .map(|entry| (entry.name.to_vec(), entry.kind))
            .collect();
    assert_eq!(
        names,
        [
            (b"docs".to_vec(), directory_entry::Kind::Directory),
            (b"link".to_vec(), directory_entry::Kind::SymbolicLink),
            (b"old".to_vec(), directory_entry::Kind::RegularFile),
            (b"pipe".to_vec(), directory_entry::Kind::Other),
        ]
    );
    // The cursor counts entries: from 2 on is the last two.
    let n = c
        .call(file_system::Operation::READDIR, file_system::ROOT, 0, 2)
        .0;
    let rest: Vec<&[u8]> = directory_entry::iter(&c.window[..n as usize])
        .map(|entry| entry.name)
        .collect();
    assert_eq!(rest, [&b"old"[..], b"pipe"]);
    assert_eq!(
        c.call(file_system::Operation::READDIR, file_system::ROOT, 0, 99)
            .0,
        0
    );
}

#[test]
fn a_directory_handle_carries_no_more_than_it_was_narrowed_to() {
    let mut c = Client::new();
    let docs = c.open_directory(file_system::ROOT, b"docs");
    assert!(docs > 0);
    let blind = c
        .call(
            file_system::Operation::NARROW,
            docs as u64,
            0,
            rights::DESCEND,
        )
        .0;
    assert!(blind > 0);
    assert_eq!(
        c.call(file_system::Operation::READDIR, blind as u64, 0, 0)
            .0,
        error_word(Code::PermissionDenied)
    );
    assert_eq!(
        c.named(
            file_system::Operation::OPEN,
            blind as u64,
            b"a.txt",
            rights::READ
        )
        .0,
        error_word(NO_SUCH_ENTRY)
    );
    let widen = c
        .call(
            file_system::Operation::NARROW,
            blind as u64,
            0,
            rights::READ,
        )
        .0;
    assert_eq!(widen, error_word(Code::PermissionDenied));
    let (file, _) = c.named(
        file_system::Operation::OPEN,
        docs as u64,
        b"a.txt",
        rights::READ,
    );
    assert_eq!(
        c.call(file_system::Operation::NARROW, file as u64, 0, 0).0,
        error_word(Code::NotADirectory)
    );
    assert_eq!(
        c.call(file_system::Operation::READ, docs as u64, 4, 0).0,
        error_word(Code::IsADirectory)
    );
    assert_eq!(
        c.call(file_system::Operation::CLOSE, file_system::ROOT, 0, 0)
            .0,
        error_word(Code::InvalidInput)
    );
    assert_eq!(
        c.open_directory(file_system::ROOT, b"old"),
        error_word(Code::NotADirectory)
    );
    assert_eq!(
        c.open_directory(file_system::ROOT, b"link"),
        error_word(TOO_MANY_SYMBOLIC_LINKS)
    );
}

#[test]
fn extended_attributes_are_listed_sorted_and_read() {
    let mut c = Client::new();
    let (h, _) = c.named(
        file_system::Operation::OPEN,
        file_system::ROOT,
        b"docs/a.txt",
        rights::READ,
    );
    let n = c.call(file_system::Operation::LISTXATTR, h as u64, 0, 0).0;
    let names: Vec<&[u8]> = extended_attribute::list::iter(&c.window[..n as usize]).collect();
    assert_eq!(names, [&b"security.selinux"[..], b"user.comment"]);
    let r = c
        .named(
            file_system::Operation::GETXATTR,
            h as u64,
            b"user.comment",
            0,
        )
        .0;
    assert_eq!(extended_attribute::reply_kind(r), extended_attribute::RAW);
    let len = extended_attribute::reply_value_len(r);
    assert_eq!(&c.window[..len], b"first");
    let missing = c
        .named(file_system::Operation::GETXATTR, h as u64, b"user.none", 0)
        .0;
    assert_eq!(missing, error_word(Code::AttributeNotFound));
    let empty = c.call(file_system::Operation::GETXATTR, h as u64, 0, 0).0;
    assert_eq!(empty, error_word(Code::InvalidAttributeName));
    // A directory handle without READ cannot read attributes.
    let blind = c
        .call(
            file_system::Operation::NARROW,
            file_system::ROOT,
            0,
            rights::DESCEND,
        )
        .0;
    assert_eq!(
        c.call(file_system::Operation::LISTXATTR, blind as u64, 0, 0)
            .0,
        error_word(BAD_HANDLE)
    );
}

#[test]
fn volume_statistics_and_modification_times() {
    let mut c = Client::new();
    let n = c
        .call(
            file_system::Operation::GET_VOLUME_STATISTICS,
            file_system::ROOT,
            0,
            0,
        )
        .0;
    assert_eq!(n as usize, volume_statistics::RECORD_BYTES);
    assert_eq!(
        volume_statistics::decode(&c.window).map(|s| (
            s.block_size_bytes,
            s.total_blocks,
            s.free_blocks
        )),
        Some((4096, 1000, 250))
    );
    let time = |c: &mut Client, name: &[u8]| {
        c.named(
            file_system::Operation::GET_MODIFICATION_TIME_UNIX_SECONDS,
            file_system::ROOT,
            name,
            0,
        )
        .0
    };
    assert_eq!(time(&mut c, b"docs"), 200);
    assert_eq!(time(&mut c, b"link"), 0);
    assert_eq!(time(&mut c, b"old"), error_word(VALUE_TOO_LARGE));
    assert_eq!(time(&mut c, b"missing"), error_word(NO_SUCH_ENTRY));
    assert_eq!(time(&mut c, b"docs/a.txt"), error_word(Code::InvalidInput));
}

#[test]
fn handles_run_out_at_the_limit() {
    let mut c = Client::new();
    for _ in 1..MAXIMUM_OPEN_HANDLES {
        assert!(c.open_directory(file_system::ROOT, b"docs") > 0);
    }
    assert_eq!(
        c.open_directory(file_system::ROOT, b"docs"),
        error_word(TOO_MANY_OPEN_HANDLES)
    );
}

#[test]
fn a_short_window_is_never_read_past() {
    let mut server = Server::new(Fake::new());
    let mut window = *b"docs/a.txt";
    let w0 = file_system::request(file_system::Operation::OPEN, file_system::ROOT, 4096)
        .expect("a request the contract packs");
    // The length asks for a page; the window is 10 bytes, so the name is those 10.
    assert_eq!(server.handle(0, 0, w0, rights::READ, &mut window).1, 11);
}

/// The byte a [`Device`] holds at `position`: it changes with every byte and every sector, so a
/// read from the wrong place within a block shows.
fn device_byte(position: u64) -> u8 {
    (position / 512) as u8 ^ (position % 251) as u8
}

/// The bytes a [`Device`] holds from sector `first` of 512 bytes, `count` sectors long.
fn device_bytes(first: u64, count: u64) -> Vec<u8> {
    (first * 512..(first + count) * 512)
        .map(device_byte)
        .collect()
}

/// A device of `blocks` blocks holding [`device_byte`] at each position, counting its reads.
struct Device {
    blocks: u64,
    reads: usize,
}

impl BlockDevice for Device {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        if index >= self.blocks {
            return Err(INPUT_OUTPUT_ERROR);
        }
        self.reads += 1;
        let base = index * block::BLOCK_BYTES as u64;
        for (offset, byte) in out.iter_mut().enumerate() {
            *byte = device_byte(base + offset as u64);
        }
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        self.blocks * block::BLOCK_BYTES as u64
    }
}

#[test]
fn sectors_of_512_bytes_span_blocks() {
    let device = Device {
        blocks: 4,
        reads: 0,
    };
    let mut sectors = Sectors::new(device, 512).unwrap();
    assert_eq!(sectors.sectors(), 32);
    let mut out = [0u8; 1024];
    // Sectors 7 and 8: the last of block 0 and the first of block 1.
    sectors.read(7, 2, &mut out).unwrap();
    assert_eq!(out[..], device_bytes(7, 2)[..]);
    assert_eq!(sectors.read(31, 2, &mut out), Err(INPUT_OUTPUT_ERROR));
    assert_eq!(sectors.read(0, 3, &mut out), Err(INPUT_OUTPUT_ERROR));
    assert_eq!(sectors.write(0, 1, &out), Err(Code::ReadOnlyFilesystem));
}

#[test]
fn sectors_of_4096_bytes_are_blocks_and_repeats_are_cached() {
    let device = Device {
        blocks: 2,
        reads: 0,
    };
    let mut sectors = Sectors::new(device, 4096).unwrap();
    let mut out = [0u8; 4096];
    sectors.read(1, 1, &mut out).unwrap();
    sectors.read(1, 1, &mut out).unwrap();
    assert_eq!(out[..], device_bytes(8, 8)[..]);
    assert_eq!(sectors.device_reads(), 1);
}

#[test]
fn sector_sizes_are_checked() {
    for bad in [0, 256, 768, 8192] {
        assert!(
            Sectors::new(
                Device {
                    blocks: 1,
                    reads: 0
                },
                bad
            )
            .is_none()
        );
    }
    for good in [512, 1024, 2048, 4096] {
        assert!(
            Sectors::new(
                Device {
                    blocks: 1,
                    reads: 0
                },
                good
            )
            .is_some()
        );
    }
}

impl Sectors<Device> {
    fn device_reads(&self) -> usize {
        self.device().reads
    }
}

#[test]
fn sectors_read_from_any_offset_within_a_block() {
    let device = Device {
        blocks: 4,
        reads: 0,
    };
    let mut sectors = Sectors::new(device, 512).unwrap();
    assert_eq!(sectors.sector_size_bytes(), 512);
    let mut out = [0u8; 4096 * 3];
    // From the very first sector, from inside a block, across two block boundaries, and none.
    for (first, count) in [(0, 1), (0, 8), (1, 3), (3, 10), (6, 20), (31, 1)] {
        sectors.read(first, count, &mut out).unwrap();
        let length = count as usize * 512;
        assert_eq!(out[..length], device_bytes(first, u64::from(count))[..]);
    }
    let before = out;
    sectors.read(5, 0, &mut out).unwrap();
    assert_eq!(out, before);
    let sectors = Sectors::new(
        Device {
            blocks: 1,
            reads: 0,
        },
        4096,
    )
    .unwrap();
    assert_eq!(sectors.sector_size_bytes(), 4096);
    assert_eq!(sectors.sectors(), 1);
}

/// A writable device in memory that logs each request it gets: `(write, first block, blocks)`.
/// It moves several blocks in one request, as the confined server's block channel does.
struct Disk {
    bytes: Vec<u8>,
    requests: Vec<(bool, u64, usize)>,
}

impl Disk {
    fn new(blocks: u64) -> Self {
        Disk {
            bytes: (0..blocks * block::BLOCK_BYTES as u64)
                .map(device_byte)
                .collect(),
            requests: Vec::new(),
        }
    }

    fn range(&self, first: u64, length: usize) -> Result<core::ops::Range<usize>, ErrorNumber> {
        let start = first as usize * block::BLOCK_BYTES;
        if !length.is_multiple_of(block::BLOCK_BYTES) || start + length > self.bytes.len() {
            return Err(INPUT_OUTPUT_ERROR);
        }
        Ok(start..start + length)
    }
}

impl BlockDevice for Disk {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        self.read_blocks(index, out)
    }

    fn size_bytes(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn write_block(
        &mut self,
        index: u64,
        data: &[u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        self.write_blocks(index, data)
    }

    fn flush(&mut self) -> Result<u64, ErrorNumber> {
        Ok(0)
    }

    fn logical_block_size_bytes(&mut self) -> Result<u32, ErrorNumber> {
        Ok(512)
    }

    fn read_blocks(&mut self, first: u64, out: &mut [u8]) -> Result<(), ErrorNumber> {
        // A request for no blocks never advances `Sectors`' loop; failing here turns a wrong run
        // test into a failed test, not a hang.
        assert!(!out.is_empty(), "a block request for no blocks");
        let range = self.range(first, out.len())?;
        self.requests
            .push((false, first, out.len() / block::BLOCK_BYTES));
        out.copy_from_slice(&self.bytes[range]);
        Ok(())
    }

    fn write_blocks(&mut self, first: u64, data: &[u8]) -> Result<(), ErrorNumber> {
        assert!(!data.is_empty(), "a block request for no blocks");
        let range = self.range(first, data.len())?;
        self.requests
            .push((true, first, data.len() / block::BLOCK_BYTES));
        self.bytes[range].copy_from_slice(data);
        Ok(())
    }
}

impl Sectors<Disk> {
    fn requests(&self) -> &[(bool, u64, usize)] {
        &self.device().requests
    }
}

/// **A run of whole blocks is one device request.** A read from inside block 0 to inside block 3
/// takes block 0 and block 3 alone, through the kept block, and blocks 1 and 2 in one request; a
/// lone whole block is still one block's request.
#[test]
fn sectors_read_a_run_of_whole_blocks_in_one_request() {
    let mut sectors = Sectors::mount(Disk::new(4)).unwrap();
    let mut out = vec![0u8; 4 * block::BLOCK_BYTES];
    sectors.read(3, 27, &mut out).unwrap();
    assert_eq!(out[..27 * 512], device_bytes(3, 27)[..]);
    assert_eq!(
        sectors.requests(),
        [(false, 0, 1), (false, 1, 2), (false, 3, 1)]
    );
    sectors.read(8, 8, &mut out).unwrap();
    assert_eq!(out[..4096], device_bytes(8, 8)[..]);
    assert_eq!(sectors.requests()[3..], [(false, 1, 1)]);
}

/// **A write of whole blocks is one device request, and the kept block follows it.** The last
/// block written is kept, so reading it back asks the device nothing; a block before it is read
/// from the device, which holds what was written.
#[test]
fn sectors_write_a_run_of_whole_blocks_in_one_request() {
    let mut sectors = Sectors::mount(Disk::new(4)).unwrap();
    let data: Vec<u8> = (0..3 * block::BLOCK_BYTES)
        .map(|i| (i % 253) as u8)
        .collect();
    // Sectors 8 to 31: blocks 1, 2 and 3, whole.
    sectors.write(8, 24, &data).unwrap();
    assert_eq!(sectors.requests(), [(true, 1, 3)]);
    let mut out = vec![0u8; block::BLOCK_BYTES];
    sectors.read(24, 8, &mut out).unwrap();
    assert_eq!(out[..], data[2 * block::BLOCK_BYTES..]);
    assert_eq!(sectors.requests().len(), 1);
    sectors.read(8, 8, &mut out).unwrap();
    assert_eq!(out[..], data[..block::BLOCK_BYTES]);
    assert_eq!(sectors.requests()[1..], [(false, 1, 1)]);
    // A write that starts inside block 0 and ends inside block 3 reads both ends first.
    sectors.write(4, 24, &data).unwrap();
    assert_eq!(
        sectors.requests()[2..],
        [
            (false, 0, 1),
            (true, 0, 1),
            (true, 1, 2),
            (false, 3, 1),
            (true, 3, 1)
        ]
    );
    let mut whole = vec![0u8; 4 * block::BLOCK_BYTES];
    sectors.read(0, 32, &mut whole).unwrap();
    assert_eq!(whole[2048..2048 + 24 * 512], data[..24 * 512]);
    assert_eq!(whole[..2048], device_bytes(0, 4)[..]);
}

/// **The one-block defaults refuse a length that is not whole blocks**, rather than drop its tail.
#[test]
fn the_default_multi_block_requests_refuse_a_partial_block() {
    let mut device = Device {
        blocks: 2,
        reads: 0,
    };
    let mut out = vec![0u8; block::BLOCK_BYTES + 512];
    assert_eq!(device.read_blocks(0, &mut out), Err(INPUT_OUTPUT_ERROR));
    assert_eq!(device.reads, 0);
    out.truncate(2 * block::BLOCK_BYTES - 512);
    out.resize(2 * block::BLOCK_BYTES, 0);
    device.read_blocks(0, &mut out).unwrap();
    assert_eq!(out[..], device_bytes(0, 16)[..]);
    assert_eq!(device.reads, 2);
    assert_eq!(device.write_blocks(0, &out[..512]), Err(INPUT_OUTPUT_ERROR));
}

#[test]
fn a_file_handle_without_the_read_right_cannot_be_read() {
    let mut c = Client::new();
    c.server
        .rebind_root(rights::ENUMERATE | rights::DESCEND | rights::WRITE);
    let (h, size) = c.named(
        file_system::Operation::OPEN,
        file_system::ROOT,
        b"docs/a.txt",
        rights::WRITE,
    );
    assert!(h > 0);
    assert_eq!(size, 11);
    assert_eq!(
        c.call(file_system::Operation::READ, h as u64, 5, 0).0,
        error_word(BAD_HANDLE)
    );
    assert_eq!(
        c.call(file_system::Operation::LISTXATTR, h as u64, 0, 0).0,
        error_word(BAD_HANDLE)
    );
}

#[test]
fn a_directory_is_listed_once_and_continued_from_the_cursor() {
    let mut c = Client::new();
    let docs = c.open_directory(file_system::ROOT, b"docs") as u64;
    let names = |c: &mut Client, cursor: u64| -> Vec<Vec<u8>> {
        let n = c.call(file_system::Operation::READDIR, docs, 0, cursor).0;
        directory_entry::iter(&c.window[..n as usize])
            .map(|entry| entry.name.to_vec())
            .collect()
    };
    assert_eq!(names(&mut c, 0), [b"a.txt".to_vec(), b"b.txt".to_vec()]);
    assert_eq!(names(&mut c, 1), [b"b.txt".to_vec()]);
    assert_eq!(names(&mut c, 2), Vec::<Vec<u8>>::new());
    assert_eq!(c.server.volume().lists, 1);
}

/// **Every handle open on one large directory and read does not hold a copy each.** Before the
/// bound, 255 handles on a directory of 2048 names cached 255 listings, about 24 MiB against the
/// server program's 8 MiB heap: one client could end the server for every other. The cached bytes
/// now stay under [`MAXIMUM_LISTING_CACHE_BYTES`], and a handle whose listing was dropped still
/// reads the same names from where its cursor stands.
#[test]
fn listings_cached_across_handles_stay_under_the_bound() {
    let mut fake = Fake::new();
    let mut names: Vec<Vec<u8>> = (0..2048u32)
        .map(|i| alloc::format!("entry-{i:010}").into_bytes())
        .collect();
    for name in &names {
        fake.insert(3, name, NodeKind::RegularFile)
            .expect("a name in docs");
    }
    names.extend([b"a.txt".to_vec(), b"b.txt".to_vec()]);
    names.sort();
    let mut c = Client::with(fake);
    let handles: Vec<u64> = (1..MAXIMUM_OPEN_HANDLES)
        .map(|_| c.open_directory(file_system::ROOT, b"docs") as u64)
        .collect();
    let first_names = |c: &mut Client, handle: u64, cursor: u64| -> Vec<Vec<u8>> {
        let n = c.call(file_system::Operation::READDIR, handle, 0, cursor).0;
        assert!(n > 0, "READDIR answered {n}");
        directory_entry::iter(&c.window[..n as usize])
            .map(|entry| entry.name.to_vec())
            .collect()
    };
    for &handle in &handles {
        first_names(&mut c, handle, 0);
        assert!(
            c.server.cached_listing_size_bytes() <= MAXIMUM_LISTING_CACHE_BYTES,
            "{} bytes of listings cached after handle {handle}",
            c.server.cached_listing_size_bytes(),
        );
    }
    // The first handle's listing was dropped along the way; continuing it re-reads the volume and
    // answers the names that follow its cursor.
    let lists = c.server.volume().lists;
    let page = first_names(&mut c, handles[0], 1000);
    assert_eq!(
        c.server.volume().lists,
        lists + 1,
        "the first listing was dropped"
    );
    assert_eq!(page[0], names[1000]);
    assert_eq!(&page[..], &names[1000..1000 + page.len()]);
}

/// The bytes one read of `docs` caches when the directory holds `fake`'s names.
fn one_listing_bytes(fake: Fake) -> usize {
    let mut c = Client::with(fake);
    let docs = c.open_directory(file_system::ROOT, b"docs") as u64;
    assert!(c.call(file_system::Operation::READDIR, docs, 0, 0).0 > 0);
    c.server.cached_listing_size_bytes()
}

/// Two handles on `docs`, each read once and then continued: how many times the volume listed it.
fn lists_for_two_handles(fake: Fake) -> usize {
    let mut c = Client::with(fake);
    let a = c.open_directory(file_system::ROOT, b"docs") as u64;
    let b = c.open_directory(file_system::ROOT, b"docs") as u64;
    for (handle, cursor) in [(a, 0), (b, 0), (a, 1), (b, 1)] {
        assert!(c.call(file_system::Operation::READDIR, handle, 0, cursor).0 > 0);
    }
    c.server.volume().lists
}

/// **Listings that fit the bound together are all kept**: two handles on a directory of 2048
/// names each list it once, however often they continue.
#[test]
fn listings_that_fit_the_bound_together_are_kept() {
    let mut fake = Fake::new();
    for i in 0..2048u32 {
        fake.insert(
            3,
            alloc::format!("entry-{i:010}").as_bytes(),
            NodeKind::RegularFile,
        )
        .expect("a name in docs");
    }
    assert_eq!(lists_for_two_handles(fake), 2);
}

/// **A listing that brings the cache to exactly the bound is kept**, since the bound is the most
/// the cache may hold, not the first size it refuses.
#[test]
fn listings_that_reach_the_bound_exactly_are_kept() {
    let half = MAXIMUM_LISTING_CACHE_BYTES / 2;
    let slot = core::mem::size_of::<(Vec<u8>, directory_entry::Kind)>();
    let mut names = Vec::new();
    let mut deficit = half - one_listing_bytes(Fake::new());
    while deficit > 0 {
        // Each name costs its slot and its bytes; leave a remainder a nonempty name can fill.
        let length = if deficit - slot <= 255 {
            deficit - slot
        } else {
            (deficit - slot - (slot + 1)).min(255)
        };
        let mut name = alloc::format!("fill-{:06}-", names.len()).into_bytes();
        name.resize(length, b'x');
        names.push(name);
        deficit -= slot + length;
    }
    let filled = || {
        let mut fake = Fake::new();
        for name in &names {
            fake.insert(3, name, NodeKind::RegularFile)
                .expect("a name in docs");
        }
        fake
    };
    assert_eq!(one_listing_bytes(filled()), half);
    assert_eq!(lists_for_two_handles(filled()), 2);
}

#[test]
fn a_listing_ends_before_a_name_a_record_cannot_carry() {
    let longest = vec![b'c'; 255];
    let too_long = vec![b'd'; 256];
    let listed = |extra: &[&[u8]], cursor: u64| -> Vec<Vec<u8>> {
        let mut fake = Fake::new();
        let docs = fake.nodes.get_mut(&3).unwrap();
        for name in extra {
            docs.children.push((name.to_vec(), 9));
        }
        let mut c = Client::with(fake);
        let docs = c.open_directory(file_system::ROOT, b"docs") as u64;
        let n = c.call(file_system::Operation::READDIR, docs, 0, cursor).0;
        directory_entry::iter(&c.window[..n as usize])
            .map(|entry| entry.name.to_vec())
            .collect()
    };
    // A name of 255 bytes is carried; one of 256 ends the listing, so nothing after it is served
    // even from a cursor past it.
    let extra: [&[u8]; 3] = [&longest, &too_long, b"e"];
    assert_eq!(
        listed(&extra, 0),
        [b"a.txt".to_vec(), b"b.txt".to_vec(), longest.clone()]
    );
    assert_eq!(listed(&extra, 4), Vec::<Vec<u8>>::new());
    // An empty name sorts first, so it ends the listing before everything.
    assert_eq!(listed(&[b""], 1), Vec::<Vec<u8>>::new());
}

#[test]
fn an_attribute_value_is_bounded_by_the_contract_and_by_the_window() {
    let limit = extended_attribute::MAXIMUM_VALUE_BYTES;
    let mut fake = Fake::new();
    fake.nodes.get_mut(&9).unwrap().attributes = vec![
        (b"user.at_limit".to_vec(), vec![1; limit]),
        (b"user.past_limit".to_vec(), vec![2; limit + 1]),
        (b"user.far_past_limit".to_vec(), vec![3; limit + 500]),
        (b"user.ten".to_vec(), vec![4; 10]),
    ];
    let mut c = Client::with(fake);
    let (h, _) = c.named(
        file_system::Operation::OPEN,
        file_system::ROOT,
        b"docs/b.txt",
        rights::READ,
    );
    let h = h as u64;
    let r = c
        .named(file_system::Operation::GETXATTR, h, b"user.at_limit", 0)
        .0;
    assert_eq!(extended_attribute::reply_value_len(r), limit);
    assert!(c.window[..limit].iter().all(|&b| b == 1));
    for name in [&b"user.past_limit"[..], b"user.far_past_limit"] {
        assert_eq!(
            c.named(file_system::Operation::GETXATTR, h, name, 0).0,
            error_word(Code::ValueTooLarge)
        );
    }
    // The value is written into the window, so a window of exactly its length holds it and one
    // byte less is refused.
    let mut server = c.server;
    let w0 = file_system::request(file_system::Operation::GETXATTR, h, 8)
        .expect("a request the contract packs");
    let mut window = *b"user.ten\0\0";
    let r = server.handle(0, 0, w0, 0, &mut window).0;
    assert_eq!(extended_attribute::reply_value_len(r), 10);
    assert_eq!(window, [4; 10]);
    let mut window = *b"user.ten\0";
    let r = server.handle(0, 0, w0, 0, &mut window).0;
    assert_eq!(r, error_word(Code::ValueTooLarge));
}

#[test]
fn attribute_names_are_listed_up_to_the_contract_limit() {
    let limit = extended_attribute::MAXIMUM_ATTRIBUTES;
    let listed = |count: usize| -> i64 {
        let mut fake = Fake::new();
        fake.nodes.get_mut(&9).unwrap().attributes = (0..count)
            .map(|i| (alloc::format!("user.{i:02}").into_bytes(), Vec::new()))
            .collect();
        let mut c = Client::with(fake);
        let (h, _) = c.named(
            file_system::Operation::OPEN,
            file_system::ROOT,
            b"docs/b.txt",
            rights::READ,
        );
        let n = c.call(file_system::Operation::LISTXATTR, h as u64, 0, 0).0;
        if n > 0 {
            assert_eq!(
                extended_attribute::list::iter(&c.window[..n as usize]).count(),
                count
            );
        }
        n
    };
    assert!(listed(limit) > 0);
    assert_eq!(listed(limit + 1), error_word(Code::InvalidAttributeName));
    assert_eq!(listed(limit + 2), error_word(Code::InvalidAttributeName));
}
