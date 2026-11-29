//! `ext4_oracle_crash`'s lying-device sweep, run against Linux's own filesystems: ext4 in its
//! default `data=ordered` mode, ext4 with `data=journal`, and btrfs on one device with its
//! defaults. Also a small benchmark of ext4 against btrfs on the same virtual machine and disk.
//!
//! The same program is the host and the guest. On the host it builds an initramfs holding itself,
//! boots a Linux kernel under QEMU and KVM once per step, and judges what the guest reports. In the
//! guest (`/init` runs it as `ext4_oracle_linux guest`) it does the one step the kernel command
//! line names.
//!
//! The sweep, per configuration:
//!
//! 1. A guest makes the pristine volume: `mkfs`, then `motd` and `scratch` as
//!    `ext4_oracle_crash`'s fixture holds them.
//! 2. A guest runs the twelve operations of `ext4_oracle_crash`'s workload on a copy, each followed
//!    by `sync`, behind QEMU's `blklogwrites` driver, which records every write and flush the
//!    kernel issues. The log is split into 4,096-byte block writes, and replaying it whole must
//!    rebuild the recorded image.
//! 3. For each write, two lying-device points, as `ext4_oracle_crash` builds them with
//!    `write_log_damage`: the write dropped, and the write torn after 2,048 bytes, with every
//!    later write stored. A power-cut sweep (stop after write `n`) runs too, as a check of the
//!    harness: a kernel filesystem should read back a real state at every cut.
//! 4. A fresh guest judges each point: mount (the kernel replays its journal or tree log), read
//!    every name back, unmount, then `e2fsck -fn` or `btrfs check --readonly`. A failed mount, a
//!    read error or a failed check is refused; a clean read of a state the workload passed through
//!    (or an overwrite caught in place) is real; anything else is wrong.
//!
//! Usage:
//!
//! ```text
//! ext4_oracle_linux sweep <work> <kernel> <modules> [<expected>]
//! ext4_oracle_linux bench <work> <kernel> <modules> <tree.tar> [<runs>]
//! ```
//!
//! `<kernel>` is a bootable x86_64 kernel image with ext4 and virtio block built in; `<modules>`
//! its module directory (`/lib/modules/<version>`), from which the btrfs modules are taken.
//! `<work>` holds the images and logs. The programs the guest needs are copied from the host.
//! `<expected>` is a table to hold the sweep to (`tools/ext4_oracle/linux-crash-expected.txt`);
//! `<tree.tar>` is the tree the untar benchmark extracts (`git archive` of a fixed commit).
//!
//! It needs an x86_64 Linux host with KVM, QEMU (with `blklogwrites`), e2fsprogs, btrfs-progs, a
//! static busybox, zstd and cpio, as a GitHub-hosted Ubuntu runner has or can install. CI does not
//! run it: the sweep boots a guest per point (about 2,700 boots, a quarter of an hour on 16 at
//! once) and needs a kernel package. Every boot is bounded by `helpers/qemu-bounded.sh`.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-linux-lying-device. calef names programs.

mod guest;
mod host;
mod model;

use std::path::Path;

// Index exception (2026-11-29): the entry point only picks the role, and each role is a child.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let usage = "usage: ext4_oracle_linux sweep <work> <kernel> <modules> [<expected>]\n       \
                 ext4_oracle_linux bench <work> <kernel> <modules> <tree.tar> [<runs>]";
    match args.get(1).map(String::as_str) {
        Some("guest") => guest::run(),
        Some(mode @ ("sweep" | "bench")) if args.len() >= 5 => {
            let work = Path::new(&args[2]);
            std::fs::create_dir_all(work).unwrap();
            let guest = host::Guest::build(work, Path::new(&args[3]), Path::new(&args[4]));
            if mode == "sweep" {
                host::sweep(&guest, work, args.get(5).map(Path::new));
            } else {
                let tree = Path::new(args.get(5).expect(usage));
                let runs = args.get(6).map_or(5, |r| r.parse().expect("a run count"));
                host::bench(&guest, work, tree, runs);
            }
        }
        _ => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    }
}
