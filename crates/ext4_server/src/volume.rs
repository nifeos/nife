//! **What the server asks of an ext4 implementation**: the [`Volume`] trait, and the nodes,
//! entries and statistics it answers with.
//!
//! Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.

use alloc::vec::Vec;

use crate::ErrorNumber;

/// A node on the volume: an inode number, for ext4.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub type NodeId = u64;

/// What a node is, as far as the contract can tell the difference.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// A directory.
    Directory,
    /// A regular file.
    RegularFile,
    /// A symbolic link, which is listed and never followed.
    SymbolicLink,
    /// A character or block device, a named pipe or a socket.
    Special,
}

/// One name in a directory, as the volume lists it.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    /// The name's bytes, without a `/` or a zero byte.
    pub name: Vec<u8>,
    /// The node it names.
    pub node: NodeId,
    /// What that node is.
    pub kind: NodeKind,
}

/// The facts about one node the contract carries.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeStatus {
    /// What the node is.
    pub kind: NodeKind,
    /// Its size in bytes.
    pub size_bytes: u64,
    /// Its modification time in whole Unix seconds, negative before 1970.
    pub modification_seconds: i64,
}

/// The volume's size, as `GET_VOLUME_STATISTICS` reports it.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeStatistics {
    /// One block of the filesystem, in bytes.
    pub block_size_bytes: u64,
    /// How many blocks the volume has.
    pub total_blocks: u64,
    /// How many of them are free.
    pub free_blocks: u64,
}

/// **A name taken out of a directory**: the node it named, and whether that was the node's last
/// link. A node whose last link is gone stays on the volume until [`Volume::release`] reclaims it,
/// which the server calls once no handle holds the node.
///
/// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Removed {
    /// The node the name named.
    pub node: NodeId,
    /// Whether the name was the node's last link.
    pub last_link: bool,
}

/// **An ext4 volume**: what the server asks of an implementation.
///
/// The read half is required. The write half has defaults that answer `EROFS`, and
/// [`Volume::is_writable`] defaults to `false`: an implementation mounted read-only implements
/// the read half alone, and a server over it refuses every mutating verb before reading the
/// request, so no request reaches a write method. The server checks rights, names, kinds and
/// existence before it calls a write method; each method is told only what the contract has
/// already allowed.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub trait Volume {
    /// The root directory's node.
    fn root(&self) -> NodeId;

    /// The node `name` names in `directory`, with its kind, or `None` when there is no such name.
    /// `name` is one component, already checked by the server.
    fn lookup(
        &mut self,
        directory: NodeId,
        name: &[u8],
    ) -> Result<Option<(NodeId, NodeKind)>, ErrorNumber>;

    /// Every entry of `directory`, `.` and `..` included or not, in any order. The server sorts
    /// them and drops the two.
    fn list(&mut self, directory: NodeId) -> Result<Vec<DirectoryEntry>, ErrorNumber>;

    /// The node's status.
    fn status(&mut self, node: NodeId) -> Result<NodeStatus, ErrorNumber>;

    /// Read the file's bytes at `offset` into `out`, returning how many were read; 0 at or past
    /// the end.
    fn read(&mut self, node: NodeId, offset: u64, out: &mut [u8]) -> Result<usize, ErrorNumber>;

    /// The full name of every extended attribute on the node, its namespace prefix included
    /// (`user.comment`, `security.selinux`, `system.posix_acl_access`), in any order.
    fn extended_attribute_names(&mut self, node: NodeId) -> Result<Vec<Vec<u8>>, ErrorNumber>;

    /// The value of the attribute with the full name `name`, or `None` when it is not set.
    fn extended_attribute(
        &mut self,
        node: NodeId,
        name: &[u8],
    ) -> Result<Option<Vec<u8>>, ErrorNumber>;

    /// The volume's size.
    fn statistics(&mut self) -> VolumeStatistics;

    /// Whether the volume takes writes. `false` unless an implementation says otherwise.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn is_writable(&self) -> bool {
        false
    }

    /// Create an empty regular file `name` in `directory`, which has no such name, and return
    /// its node.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn create_file(&mut self, directory: NodeId, name: &[u8]) -> Result<NodeId, ErrorNumber> {
        let _ = (directory, name);
        Err(file_system_contract::directory::EROFS)
    }

    /// Create an empty directory `name` in `directory`, which has no such name, and return its
    /// node.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn create_directory(&mut self, directory: NodeId, name: &[u8]) -> Result<NodeId, ErrorNumber> {
        let _ = (directory, name);
        Err(file_system_contract::directory::EROFS)
    }

    /// Create a symbolic link `name` in `directory`, which has no such name, holding `target`,
    /// and return its node. No verb of the file-system contract reaches it: a host tool that
    /// builds a volume from a directory tree calls it.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-cut-over.
    fn create_symbolic_link(
        &mut self,
        directory: NodeId,
        name: &[u8],
        target: &[u8],
    ) -> Result<NodeId, ErrorNumber> {
        let _ = (directory, name, target);
        Err(file_system_contract::directory::EROFS)
    }

    /// Write `data` into the regular file at `offset`, growing it as needed, and return how many
    /// bytes were written. `offset + data.len()` does not overflow.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn write(&mut self, node: NodeId, offset: u64, data: &[u8]) -> Result<usize, ErrorNumber> {
        let _ = (node, offset, data);
        Err(file_system_contract::directory::EROFS)
    }

    /// Set the regular file's size to exactly `size` bytes: shrinking discards the tail, growing
    /// reads as zeroes. `std::fs::File::set_len`'s meaning.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn set_len(&mut self, node: NodeId, size: u64) -> Result<(), ErrorNumber> {
        let _ = (node, size);
        Err(file_system_contract::directory::EROFS)
    }

    /// Move `from_name` in `from_directory` to `to_name` in `to_directory`, replacing what that
    /// names, and return the name replaced, if any. The server has checked that the source exists,
    /// that a replaced name is of the source's kind and a replaced directory is empty, that a
    /// directory stays in its parent, and that the two names are not the same node.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn rename(
        &mut self,
        from_directory: NodeId,
        from_name: &[u8],
        to_directory: NodeId,
        to_name: &[u8],
    ) -> Result<Option<Removed>, ErrorNumber> {
        let _ = (from_directory, from_name, to_directory, to_name);
        Err(file_system_contract::directory::EROFS)
    }

    /// Take the name of a file, which is not a directory, out of `directory`.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn remove_file(&mut self, directory: NodeId, name: &[u8]) -> Result<Removed, ErrorNumber> {
        let _ = (directory, name);
        Err(file_system_contract::directory::EROFS)
    }

    /// Take the name of an empty directory out of `directory`.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn remove_directory(&mut self, directory: NodeId, name: &[u8]) -> Result<Removed, ErrorNumber> {
        let _ = (directory, name);
        Err(file_system_contract::directory::EROFS)
    }

    /// Reclaim a node whose last link is gone and which no handle holds.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn release(&mut self, node: NodeId) -> Result<(), ErrorNumber> {
        let _ = node;
        Err(file_system_contract::directory::EROFS)
    }

    /// Set the attribute with the full name `name` to `value`, creating or replacing it.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn set_extended_attribute(
        &mut self,
        node: NodeId,
        name: &[u8],
        value: &[u8],
    ) -> Result<(), ErrorNumber> {
        let _ = (node, name, value);
        Err(file_system_contract::directory::EROFS)
    }

    /// Remove the attribute with the full name `name`, returning whether it was set.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn remove_extended_attribute(
        &mut self,
        node: NodeId,
        name: &[u8],
    ) -> Result<bool, ErrorNumber> {
        let _ = (node, name);
        Err(file_system_contract::directory::EROFS)
    }

    /// Set the node's modification time: to the volume's clock for `None`, or to `Some` Unix
    /// seconds, which the volume refuses with `EOVERFLOW` when it cannot hold them.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn set_modified(&mut self, node: NodeId, seconds: Option<u64>) -> Result<(), ErrorNumber> {
        let _ = (node, seconds);
        Err(file_system_contract::directory::EROFS)
    }

    /// Make every change so far durable on the device, and return the block server's count of
    /// completed flushes, as `file_system::Operation::SYNC` replies.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.
    fn sync(&mut self) -> Result<u64, ErrorNumber> {
        Err(file_system_contract::directory::EROFS)
    }
}
