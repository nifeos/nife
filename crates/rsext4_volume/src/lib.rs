//! **An `rsext4` mount as `ext4_server`'s [`Volume`]**, over any block device the server can read.
//! The oracle's server path (`tools/ext4_oracle`, `bin/ext4_oracle_server.rs`) serves an image
//! file through it, the ext4 fuzz targets (`tools/ext4_oracle_fuzz`) serve the generated corpus
//! through it, and the ext4 server program (`ext4_server_program`) serves a block device through
//! it, under QEMU today, so all three judge the same adapter. The oracle's write path
//! (`bin/ext4_oracle_server_write.rs`), the server program and this crate's own `ext4_from_tree`,
//! which writes base-image's launch volume and every boot disk, mount it writable.
//!
//! The device is read and written as the block capability serves one, in whole 4,096-byte blocks,
//! through [`Sectors`], which asks the device its logical block size once
//! ([`ext4_server::SECTOR_BYTES`] when the device cannot say). [`mount`] mounts read-only with
//! journal replay off, and every write `rsext4` asks for is refused before it reaches the sectors.
//! [`mount_writable`] mounts read-write, replaying the journal, and refuses a device whose sectors
//! do not take writes.
//!
//! This crate is the one place `rsext4` meets `ext4_server`: that crate links no ext4 code. It is
//! `no_std` with `alloc`, so the program that runs it on target links the same adapter the host
//! tools judge. `rsext4` is adopted as the ext4 server's implementation (record#420, ruled
//! 2026-12-04 UTC) through this crate, which is in the `ext4` package; `deny.toml` names it the one
//! wrapper of `rsext4` outside the oracle and fuzz workspaces.
//!
//! Name: provisional, minted 2026-11-26 (UTC) by lane/ext4-fuzz-rotation as the oracle's
//! `volume` module; the crate name is provisional, minted 2026-12-01 (UTC) by
//! lane/190-ext4-server-qemu. calef names crates.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use ext4_server::{
    BlockDevice, DirectoryEntry, ErrorNumber, NodeId, NodeKind, NodeStatus, Removed, Sectors,
    VALUE_TOO_LARGE, Volume, VolumeStatistics,
};
use file_system_contract::directory;
use rsext4::error::Ext4Result;
use rsext4::*;

/// The prefix an attribute's name carries in its namespace, or its whole name for the two
/// access-control lists of POSIX (the Portable Operating System Interface), which have no name of
/// their own.
///
/// Name: provisional, minted 2026-11-26 (UTC) by milestone/190-ext4-server-read-only.
pub fn namespace(attribute_namespace: XattrNamespace) -> String {
    match attribute_namespace {
        XattrNamespace::User => "user.".into(),
        XattrNamespace::Trusted => "trusted.".into(),
        XattrNamespace::Security => "security.".into(),
        XattrNamespace::System => "system.".into(),
        XattrNamespace::PosixAclAccess => "system.posix_acl_access".into(),
        XattrNamespace::PosixAclDefault => "system.posix_acl_default".into(),
        other => format!("{other:?}."),
    }
}

/// **Mount `blocks` read-only, with journal replay off**, as the server's volume, or the error
/// `rsext4` refuses the mount with. `Ext4Error::io` when the device answers its logical block
/// size with an error other than `EINVAL`, or with a size the contract does not allow.
///
/// Name: provisional, minted 2026-11-26 (UTC) by lane/ext4-fuzz-rotation.
pub fn mount<B: BlockDevice>(blocks: B) -> Result<Ext4Volume<B>, Ext4Error> {
    let sectors = Sectors::mount(blocks).map_err(|_| Ext4Error::io())?;
    open(sectors, false, FixedClock)
}

/// **Mount `blocks` read-write**, replaying the journal, as a writable volume: what `rsext4`
/// refuses the mount with, `Ext4Error::io` as [`mount`] answers it, or `Ext4Error::read_only`
/// when the device cannot say its logical block size, since [`Sectors`] then takes no writes.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/190-ext4-server-write-oracle.
pub fn mount_writable<B: BlockDevice>(blocks: B) -> Result<Ext4Volume<B>, Ext4Error> {
    mount_writable_with_clock(blocks, FixedClock)
}

/// **[`mount_writable`], with the times of every change read from `clock`**: what a server that
/// can read the wall clock mounts with, so an inode it writes, or a `UTIMENS` that asks for now,
/// carries the time it was written.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-server-shipped.
pub fn mount_writable_with_clock<B: BlockDevice, C: WallClock + Clone + Send + 'static>(
    blocks: B,
    clock: C,
) -> Result<Ext4Volume<B>, Ext4Error> {
    let sectors = Sectors::mount(blocks).map_err(|_| Ext4Error::io())?;
    if !sectors.is_writable() {
        return Err(Ext4Error::read_only());
    }
    open(sectors, true, clock)
}

fn open<B: BlockDevice, C: WallClock + Clone + Send + 'static>(
    sectors: Sectors<B>,
    writable: bool,
    clock: C,
) -> Result<Ext4Volume<B>, Ext4Error> {
    let flushes = Rc::new(Cell::new(0));
    let device = Device {
        sectors,
        writable,
        flushes: Rc::clone(&flushes),
    };
    let stamps: Box<dyn WallClock> = Box::new(clock.clone());
    let services = MountServices::new(ReadClock(clock), (), NoopObserver);
    let options = if writable {
        MountOptions::read_write()
    } else {
        MountOptions::read_only_no_journal_replay()
    };
    Ext4::mount(device, services, options).map(|file_system| Ext4Volume {
        file_system,
        writable,
        flushes,
        clock: stamps,
    })
}

/// `rsext4`'s device: the sectors the server adapts from the block capability. On a read-only
/// mount every write is refused before it reaches them.
///
/// Name: provisional, minted 2026-11-26 (UTC) by lane/ext4-fuzz-rotation.
pub struct Device<B> {
    sectors: Sectors<B>,
    writable: bool,
    /// The block server's count of completed flushes, as the last flush answered it.
    flushes: Rc<Cell<u64>>,
}

impl<B: BlockDevice> BlockIo for Device<B> {
    fn read(&mut self, buffer: &mut [u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        self.sectors
            .read(sector.raw(), count, buffer)
            .map_err(|_| Ext4Error::io())
    }
    fn write(&mut self, buffer: &[u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        if !self.writable {
            return Err(Ext4Error::read_only());
        }
        self.sectors
            .write(sector.raw(), count, buffer)
            .map_err(|_| Ext4Error::io())
    }
    fn flush(&mut self) -> Ext4Result<()> {
        if !self.writable {
            return Ok(());
        }
        let count = self.sectors.flush().map_err(|_| Ext4Error::io())?;
        self.flushes.set(count);
        Ok(())
    }
    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(self.sectors.sector_bytes(), self.sectors.sectors())
    }
    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities {
            read_only: !self.writable,
            flush: self.writable,
            ..DeviceCapabilities::default()
        }
    }
}

/// **The wall clock a writable mount stamps its changes with**: nanoseconds since the Unix epoch,
/// or `None` while the clock is not yet set, when the change gets [`FIXED_SECONDS`] instead.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-server-shipped, after
/// `redoxfs_server::WallClock`, the same reading for the other server.
pub trait WallClock {
    /// The time now, or `None` when it is not known.
    fn wall_nanoseconds(&self) -> Option<u64>;
}

/// The time a change is stamped with when no clock can say: the corpus's own `SOURCE_DATE_EPOCH`,
/// which is also the time the write oracle tells `e2fsck` it is, so no inode reads as written in
/// the future.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/1131-ext4-server-shipped.
pub const FIXED_SECONDS: u64 = 1_600_000_000;

/// The clock [`mount`] and [`mount_writable`] are given: always [`FIXED_SECONDS`].
#[derive(Clone)]
struct FixedClock;
impl WallClock for FixedClock {
    fn wall_nanoseconds(&self) -> Option<u64> {
        None
    }
}

/// A [`WallClock`] as `rsext4` reads one.
struct ReadClock<C>(C);
impl<C: WallClock> Clock for ReadClock<C> {
    fn now(&self) -> Ext4Result<Ext4Timestamp> {
        Ok(timestamp(self.0.wall_nanoseconds()))
    }
}

/// The timestamp for a clock's reading: whole seconds and the nanoseconds past them, or
/// [`FIXED_SECONDS`] when the clock could not say.
fn timestamp(reading: Option<u64>) -> Ext4Timestamp {
    match reading {
        Some(nanoseconds) => Ext4Timestamp::new(
            (nanoseconds / 1_000_000_000) as i64,
            (nanoseconds % 1_000_000_000) as u32,
        ),
        None => Ext4Timestamp::new(FIXED_SECONDS as i64, 0),
    }
}

type Mounted<B> = Ext4<Device<B>, MountedServices<(), NoopObserver, ()>>;

/// An `rsext4` mount as the server's [`Volume`].
///
/// Name: provisional, minted 2026-11-26 (UTC) by lane/ext4-fuzz-rotation.
pub struct Ext4Volume<B: BlockDevice> {
    file_system: Mounted<B>,
    writable: bool,
    flushes: Rc<Cell<u64>>,
    /// A copy of the clock `rsext4` stamps changes with, for a `UTIMENS` that asks for now.
    clock: Box<dyn WallClock>,
}

impl<B: BlockDevice> Ext4Volume<B> {
    /// Unmount: on a writable mount, commit the journal and flush, as `rsext4` unmounts.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/190-ext4-server-write-oracle.
    pub fn unmount(mut self) -> Result<(), Ext4Error> {
        self.file_system.unmount()
    }
}

/// `ENOSPC`: the volume has no free block or inode for the change.
const NO_SPACE: ErrorNumber = 28;
/// `EMLINK`: the node holds as many links as ext4 allows.
const TOO_MANY_LINKS: ErrorNumber = 31;
/// `ENOTEMPTY`: the directory still names something.
const NOT_EMPTY: ErrorNumber = 66;
/// `EOPNOTSUPP`: an attribute name in no namespace ext4 stores.
const NOT_SUPPORTED: ErrorNumber = 45;

/// The mode bits a created file gets: no client names any, and these are what a umask of 022
/// leaves of 0666.
const FILE_PERMISSIONS: u16 = 0o644;
/// The mode bits a created directory gets, by the same umask from 0777.
const DIRECTORY_PERMISSIONS: u16 = 0o755;
/// The owner, group and umask a change is made as: root, and no mask beyond the bits above.
const CONTEXT: MutationContext = MutationContext::new(0, 0, 0, 0);

/// The errno a client sees for an `rsext4` error: the ones the contract tells apart, and `EIO`
/// for every other, corruption and checksum failures included.
fn error_number(error: Ext4Error) -> ErrorNumber {
    match error.kind() {
        Ext4ErrorKind::NotFound => 2,
        Ext4ErrorKind::NotDirectory => directory::ENOTDIR,
        Ext4ErrorKind::IsDirectory => directory::EISDIR,
        Ext4ErrorKind::AlreadyExists => ext4_server::ALREADY_EXISTS,
        Ext4ErrorKind::NoSpace => NO_SPACE,
        Ext4ErrorKind::NotEmpty => NOT_EMPTY,
        Ext4ErrorKind::TooManyLinks => TOO_MANY_LINKS,
        Ext4ErrorKind::FileTooLarge => ext4_server::FILE_TOO_LARGE,
        Ext4ErrorKind::ReadOnly => directory::EROFS,
        _ => ext4_server::INPUT_OUTPUT_ERROR,
    }
}

fn kind_of(file_type: DirectoryEntryType) -> NodeKind {
    match file_type {
        DirectoryEntryType::Directory => NodeKind::Directory,
        DirectoryEntryType::RegularFile => NodeKind::RegularFile,
        DirectoryEntryType::Symlink => NodeKind::SymbolicLink,
        _ => NodeKind::Special,
    }
}

fn removed(outcome: UnlinkOutcome) -> Removed {
    Removed {
        node: u64::from(outcome.inode.raw()),
        last_link: outcome.requires_reap(),
    }
}

fn inode_number(node: NodeId) -> Result<InodeNumber, ErrorNumber> {
    InodeNumber::from_u64(node).map_err(error_number)
}

impl<B: BlockDevice> Ext4Volume<B> {
    /// The namespace and the name within it of a full attribute name, as `rsext4` stores it.
    fn split_attribute(name: &[u8]) -> Option<(XattrNamespace, &[u8])> {
        let spaces = [
            XattrNamespace::PosixAclAccess,
            XattrNamespace::PosixAclDefault,
            XattrNamespace::User,
            XattrNamespace::Trusted,
            XattrNamespace::Security,
            XattrNamespace::System,
        ];
        spaces.into_iter().find_map(|space| {
            let prefix = namespace(space);
            let rest = name.strip_prefix(prefix.as_bytes())?;
            let whole = !prefix.ends_with('.');
            (whole == rest.is_empty()).then_some((space, rest))
        })
    }
}

impl<B: BlockDevice> Volume for Ext4Volume<B> {
    fn root(&self) -> NodeId {
        u64::from(self.file_system.root_inode().raw())
    }

    fn lookup(
        &mut self,
        directory: NodeId,
        name: &[u8],
    ) -> Result<Option<(NodeId, NodeKind)>, ErrorNumber> {
        let name = FileName::new(name).map_err(|_| directory::EINVAL)?;
        let found = self
            .file_system
            .lookup_child(inode_number(directory)?, name)
            .map_err(error_number)?;
        Ok(found.map(|information| {
            (
                u64::from(information.number.raw()),
                kind_of(information.file_type()),
            )
        }))
    }

    fn list(&mut self, directory: NodeId) -> Result<Vec<DirectoryEntry>, ErrorNumber> {
        let directory = inode_number(directory)?;
        let mut entries = Vec::new();
        let mut cursor = DirectoryCursor::Start;
        loop {
            let batch = self
                .file_system
                .read_directory(directory, cursor, 256)
                .map_err(error_number)?;
            let Some(last) = batch.last() else { break };
            cursor = last.next_cursor;
            for entry in batch {
                let kind = match entry.file_type {
                    DirectoryEntryType::Unknown => kind_of(
                        self.file_system
                            .inode(entry.inode)
                            .map_err(error_number)?
                            .file_type(),
                    ),
                    known => kind_of(known),
                };
                entries.push(DirectoryEntry {
                    name: entry.name,
                    node: u64::from(entry.inode.raw()),
                    kind,
                });
            }
            if cursor == DirectoryCursor::End {
                break;
            }
        }
        Ok(entries)
    }

    fn status(&mut self, node: NodeId) -> Result<NodeStatus, ErrorNumber> {
        let information = self
            .file_system
            .inode(inode_number(node)?)
            .map_err(error_number)?;
        Ok(NodeStatus {
            kind: kind_of(information.file_type()),
            size_bytes: information.size,
            modification_seconds: information.mtime.sec,
        })
    }

    fn read(&mut self, node: NodeId, offset: u64, out: &mut [u8]) -> Result<usize, ErrorNumber> {
        self.file_system
            .read_inode(inode_number(node)?, offset, out)
            .map_err(error_number)
    }

    fn extended_attribute_names(&mut self, node: NodeId) -> Result<Vec<Vec<u8>>, ErrorNumber> {
        let names = self
            .file_system
            .list_xattrs(inode_number(node)?)
            .map_err(error_number)?;
        Ok(names
            .into_iter()
            .map(|n| [namespace(n.namespace).into_bytes(), n.name].concat())
            .collect())
    }

    fn extended_attribute(
        &mut self,
        node: NodeId,
        name: &[u8],
    ) -> Result<Option<Vec<u8>>, ErrorNumber> {
        if !self
            .extended_attribute_names(node)?
            .iter()
            .any(|n| n == name)
        {
            return Ok(None);
        }
        let Some((space, within)) = Self::split_attribute(name) else {
            return Ok(None);
        };
        self.file_system
            .get_xattr(inode_number(node)?, space, within)
            .map(Some)
            .map_err(error_number)
    }

    fn statistics(&mut self) -> VolumeStatistics {
        let s = self.file_system.statfs();
        VolumeStatistics {
            block_bytes: s.block_size,
            total_blocks: s.total_blocks,
            free_blocks: s.free_blocks,
        }
    }

    fn is_writable(&self) -> bool {
        self.writable
    }

    fn create_file(&mut self, directory: NodeId, name: &[u8]) -> Result<NodeId, ErrorNumber> {
        let name = FileName::new(name).map_err(|_| directory::EINVAL)?;
        let permissions = FilePermissions::new(FILE_PERMISSIONS).map_err(error_number)?;
        let information = self
            .file_system
            .create_regular_file(CONTEXT, inode_number(directory)?, name, permissions)
            .map_err(error_number)?;
        Ok(u64::from(information.number.raw()))
    }

    fn create_directory(&mut self, directory: NodeId, name: &[u8]) -> Result<NodeId, ErrorNumber> {
        let name = FileName::new(name).map_err(|_| directory::EINVAL)?;
        let permissions = FilePermissions::new(DIRECTORY_PERMISSIONS).map_err(error_number)?;
        let information = self
            .file_system
            .create_directory(CONTEXT, inode_number(directory)?, name, permissions)
            .map_err(error_number)?;
        Ok(u64::from(information.number.raw()))
    }

    fn create_symbolic_link(
        &mut self,
        directory: NodeId,
        name: &[u8],
        target: &[u8],
    ) -> Result<NodeId, ErrorNumber> {
        let name = FileName::new(name).map_err(|_| directory::EINVAL)?;
        let information = self
            .file_system
            .create_symlink(CONTEXT, inode_number(directory)?, name, target)
            .map_err(error_number)?;
        Ok(u64::from(information.number.raw()))
    }

    fn write(&mut self, node: NodeId, offset: u64, data: &[u8]) -> Result<usize, ErrorNumber> {
        self.file_system
            .write_inode(inode_number(node)?, offset, data)
            .map_err(error_number)?;
        Ok(data.len())
    }

    fn set_len(&mut self, node: NodeId, size: u64) -> Result<(), ErrorNumber> {
        self.file_system
            .truncate_inode(inode_number(node)?, size)
            .map_err(error_number)
    }

    fn rename(
        &mut self,
        from_directory: NodeId,
        from_name: &[u8],
        to_directory: NodeId,
        to_name: &[u8],
    ) -> Result<Option<Removed>, ErrorNumber> {
        let from_name = FileName::new(from_name).map_err(|_| directory::EINVAL)?;
        let to_name = FileName::new(to_name).map_err(|_| directory::EINVAL)?;
        let outcome = self
            .file_system
            .rename(
                inode_number(from_directory)?,
                from_name,
                inode_number(to_directory)?,
                to_name,
                RenameOptions::REPLACE,
            )
            .map_err(error_number)?;
        Ok(outcome.replaced.map(removed))
    }

    fn remove_file(&mut self, directory: NodeId, name: &[u8]) -> Result<Removed, ErrorNumber> {
        let name = FileName::new(name).map_err(|_| directory::EINVAL)?;
        self.file_system
            .unlink(inode_number(directory)?, name)
            .map(removed)
            .map_err(error_number)
    }

    fn remove_directory(&mut self, directory: NodeId, name: &[u8]) -> Result<Removed, ErrorNumber> {
        let name = FileName::new(name).map_err(|_| directory::EINVAL)?;
        self.file_system
            .remove_empty_directory(inode_number(directory)?, name)
            .map(removed)
            .map_err(error_number)
    }

    fn release(&mut self, node: NodeId) -> Result<(), ErrorNumber> {
        self.file_system
            .reap_unlinked_inode(inode_number(node)?)
            .map_err(error_number)
    }

    fn set_extended_attribute(
        &mut self,
        node: NodeId,
        name: &[u8],
        value: &[u8],
    ) -> Result<(), ErrorNumber> {
        let (space, within) = Self::split_attribute(name).ok_or(NOT_SUPPORTED)?;
        self.file_system
            .set_xattr(
                inode_number(node)?,
                space,
                within,
                value,
                XattrSetMode::Upsert,
            )
            .map_err(error_number)
    }

    fn remove_extended_attribute(
        &mut self,
        node: NodeId,
        name: &[u8],
    ) -> Result<bool, ErrorNumber> {
        if !self
            .extended_attribute_names(node)?
            .iter()
            .any(|n| n == name)
        {
            return Ok(false);
        }
        let (space, within) = Self::split_attribute(name).ok_or(NOT_SUPPORTED)?;
        self.file_system
            .remove_xattr(inode_number(node)?, space, within)
            .map_err(error_number)?;
        Ok(true)
    }

    fn set_modified(&mut self, node: NodeId, seconds: Option<u64>) -> Result<(), ErrorNumber> {
        let time = match seconds {
            None => timestamp(self.clock.wall_nanoseconds()),
            Some(s) => Ext4Timestamp::new(i64::try_from(s).map_err(|_| VALUE_TOO_LARGE)?, 0),
        };
        let update = InodeMetadataUpdate {
            mtime: Some(time),
            ..InodeMetadataUpdate::default()
        };
        self.file_system
            .update_inode_metadata(inode_number(node)?, update)
            .map(|_| ())
            .map_err(|e| match e.kind() {
                Ext4ErrorKind::Overflow | Ext4ErrorKind::InvalidInput => VALUE_TOO_LARGE,
                _ => error_number(e),
            })
    }

    fn sync(&mut self) -> Result<u64, ErrorNumber> {
        self.file_system.sync().map_err(error_number)?;
        Ok(self.flushes.get())
    }
}
