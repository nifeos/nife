#![doc = include_str!("lib.md")]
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
