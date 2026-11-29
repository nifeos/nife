//! The maturity sweeps: `rsext4` against Linux ext4 on workloads the twelve-operation sweep does
//! not reach (delayed allocation, concurrent writers, files past 4 GiB and sparse files, a full
//! device and recovery from it, a journal that wraps), each under four faults: a power cut, a torn
//! write, a dropped write and a flush that lies. Both drivers run in the same guest over the same
//! disk, and each damaged image is judged the same way: the kernel mounts it and reads every name
//! back, `e2fsck -fn` checks it, and `debugfs` reads it again from the raw image.
//!
//! ```text
//! ext4_oracle_linux maturity <work> <kernel> <modules> [<workload>] [<runs>]
//! ```
//!
//! The tables it prints are held in `linux-maturity-expected.txt`, with the versions and options
//! they were measured with.
//!
//! # BUGS
//!
//! - A wrong point names only the model state nearest the files as read, by count of differing
//!   names, not the files themselves, so a wrong point is explained only by rerunning it. Linux
//!   ext4 with delayed allocation is wrong at eight power-cut points of the concurrent workload,
//!   where nodelalloc and `rsext4` are not, and the report does not show why.
//! - `rsext4` runs the concurrent workload's writers interleaved on one thread, as one library
//!   value; Linux runs them on threads. The two schedules differ.
//! - The lying flush is this harness's own model (the writes before the flush are lost, those after
//!   it land, then the power cuts), not a measured device's behavior.
//! - Each fault is sampled to at most 200 points (`MATURITY_POINTS` changes it), with the journal
//!   superblock's writes kept up to half of them.
//! - A judge guest with no verdict is judged once more with four times the bound; on a host loaded
//!   past its processor count both tries can still time out, and the point counts as no verdict.
//! - Throughput is measured on a host other work shares; the medians move from run to run, and
//!   only the verdict tables are held.
//! - The file past 4 GiB is written and read once, with no fault: 4.5 GiB of log per point would
//!   not fit the sweep.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-ext4-maturity. calef names programs.

mod drive;
mod sweep;
mod work;

pub(crate) use sweep::sweep;

/// The guest side: run the role `parts` names.
pub(crate) fn guest(parts: &[&str]) {
    drive::run(parts);
}
