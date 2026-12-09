//! **An ext4 server's contract side**: one confined server holding one block-device capability,
//! answering the file-service contract (`file_system_contract::file_system`) over an ext4 volume.
//! Milestone 190 (ext4, read and write).
//!
//! The crate does no input or output of its own and holds no ext4 code. [`Server`] decodes each request, checks the
//! rights a directory capability carries, and asks a [`Volume`] for what is on the disk. A
//! [`Volume`] is an ext4 implementation; [`Sectors`] adapts the block capability's 4,096-byte
//! blocks to the sectors such an implementation reads and writes. Until the adoption
//! ruling on `rsext4`, the only [`Volume`] is the one in `tools/ext4_oracle`, which drives this
//! server through contract requests and compares what it answers with what `debugfs` reads.
//!
//! A read-only [`Volume`] answers every mutating verb `EROFS`; [`Server`] says how a writable
//! one is served.
//!
//! [`Sectors::mount`] asks the block server its device's logical block size once. A server that
//! cannot say (`block::GET_LOGICAL_BLOCK_BYTES` answers `EINVAL`) is read as sectors of
//! [`SECTOR_BYTES`], and every write to it answers `EROFS`.
//!
//! # BUGS
//!
//! - Symbolic links and special files are listed but cannot be opened: the contract has no verb
//!   that reads a link's target, and opening one answers `ELOOP` (a link) or `ENXIO` (a device,
//!   a named pipe or a socket).
//! - A modification time before 1970 answers `EOVERFLOW`, because the contract's reply is a
//!   non-negative word of Unix seconds.
//! - A node with more than `extended_attribute::MAXIMUM_ATTRIBUTES` attributes, or more names
//!   than one page holds, answers `LISTXATTR` with `ERANGE`, and a value longer than
//!   `extended_attribute::MAXIMUM_VALUE_BYTES` answers `GETXATTR` with `E2BIG`. ext4 allows both.
//! - A power cut loses up to [`COMMIT_INTERVAL_NANOSECONDS`] of acknowledged writes that no
//!   `SYNC` covered, as on Linux: the server commits that long after the first uncommitted change.
//!   The deadline is the serving loop's to wait on, with a timer held to it by [`CommitTimer`].
//! - No boot check refuses a commit, so no boot arms `tools/ext4_server_program`'s commit timer:
//!   its wake-up is proven only by [`CommitTimer`]'s host tests. A probe that refuses one commit,
//!   as the program's crash injector tears a write, would prove the retry at its deadline.
//! - A commit the volume makes on its own (a full journal) leaves the server's deadline running,
//!   so the deadline then commits once more, with less or nothing to carry.
//! - `SETXATTR` of a kind other than `RAW` answers `EINVAL`: an ext4 attribute keeps no kind.
//!
//! Name: provisional (milestone 190 phase 1's lane). The crate, [`Server`], [`Volume`],
//! [`Sectors`], [`BlockDevice`] and every public item below are the lane's proposals; calef names
//! crates, modules and public functions.

#![no_std]

extern crate alloc;

mod commit_timer;
mod error_number;
mod sectors;
mod server;
mod volume;

#[cfg(test)]
mod binding_tests;
#[cfg(test)]
mod commit_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod write_tests;

pub use commit_timer::{CommitTimer, TimerChange};
pub use error_number::{
    ALREADY_EXISTS, BAD_HANDLE, ErrorNumber, FILE_TOO_LARGE, INPUT_OUTPUT_ERROR, NO_SUCH_DEVICE,
    NO_SUCH_ENTRY, TOO_MANY_OPEN_HANDLES, TOO_MANY_SYMBOLIC_LINKS, VALUE_TOO_LARGE,
};
pub use sectors::{BlockDevice, SECTOR_BYTES, Sectors};
pub use server::{COMMIT_INTERVAL_NANOSECONDS, Server};
pub use volume::{DirectoryEntry, NodeId, NodeKind, NodeStatus, Removed, Volume, VolumeStatistics};
