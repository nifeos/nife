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
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-ext4-maturity. calef names programs.

mod drive;
mod sweep;
mod work;

pub(crate) use sweep::sweep;

/// The guest side: run the role `parts` names.
pub(crate) fn guest(parts: &[&str]) {
    drive::run(parts);
}
