//! `ext4_oracle_crash`'s lying-device sweep, run against Linux's own filesystems: ext4 in its
//! default `data=ordered` mode, ext4 with `data=journal`, and btrfs on one device with its
//! defaults. Also a small benchmark of ext4 against btrfs on the same virtual machine and disk.
//!
//! The same program is the host and the guest. On the host it builds an initramfs holding itself,
//! boots a Linux kernel under QEMU and KVM once per step (each boot bounded by
//! `helpers/qemu-bounded.sh`), and judges what the guest reports. In the guest it does the one
//! step the kernel command line names. Per configuration:
//!
//! 1. One guest makes the pristine volume, with `motd` and `scratch` as `ext4_oracle_crash` has.
//! 2. One runs the twelve operations of that workload, each followed by `sync`, behind QEMU's
//!    `blklogwrites` driver, which records every write and flush. Replaying the whole log must
//!    rebuild the recorded image.
//! 3. Each write gives two lying-device points, as `write_log_damage` builds them: dropped, and torn
//!    after 2,048 bytes, with every later write stored. A power-cut sweep checks the harness.
//! 4. A fresh guest judges each point: mount, read every name back, unmount, then `e2fsck -fn` or
//!    `btrfs check --readonly`. A failed mount, a read error or a failed check is refused; a state
//!    the workload passed through is real; anything else is wrong.
//!
//! ```text
//! ext4_oracle_linux sweep <work> <kernel> <modules> [<expected>]
//! ext4_oracle_linux bench <work> <kernel> <modules> <tree.tar> [<runs>]
//! ```
//!
//! `<kernel>` is an x86_64 kernel image with ext4 and virtio block built in, `<modules>` its
//! `/lib/modules/<version>`, `<work>` a directory for images and logs, `<expected>` a table to hold
//! the sweep to (`linux-crash-expected.txt`), and `<tree.tar>` the tree the untar benchmark extracts.
//! The host needs KVM, QEMU, e2fsprogs, btrfs-progs, a static busybox, zstd and cpio, as a
//! GitHub-hosted Ubuntu runner can install. CI runs neither the sweep (about 2,700 boots) nor the
//! benchmark.
//!
//! `read` mounts each image of an ext4 read-oracle corpus read-only and writes its manifest, for
//! `kernel_compare.py` to hold to `debugfs` (see `read`). CI runs it where heavy gates run.
//!
//! `maturity` runs the maturity sweeps of `rsext4` against Linux ext4 (see `maturity`).
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-linux-lying-device. calef names programs.

mod guest;
mod host;
mod maturity;
mod model;
mod read;

use std::path::Path;

// Index exception (2026-11-29): the entry point only picks the role, and each role is a child.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let usage = "usage: ext4_oracle_linux sweep <work> <kernel> <modules> [<expected>]\n       \
                 ext4_oracle_linux bench <work> <kernel> <modules> <tree.tar> [<runs>]\n       \
                 ext4_oracle_linux maturity <work> <kernel> <modules> [<workload>|all] [<runs>]\n       \
                 ext4_oracle_linux read <work> <kernel> <modules> <corpus>";
    match args.get(1).map(String::as_str) {
        Some("guest") => guest::run(),
        Some("maturity") if args.len() >= 5 => {
            let work = Path::new(&args[2]);
            std::fs::create_dir_all(work).unwrap();
            let guest = host::Guest::build(
                work,
                Path::new(&args[3]),
                Path::new(&args[4]),
                &host::PROGRAMS,
                &host::MODULES,
            );
            let only = args.get(5).map(String::as_str).filter(|w| *w != "all");
            let runs = args.get(6).map_or(3, |r| r.parse().expect("a run count"));
            maturity::sweep(&guest, work, only, runs);
        }
        Some("read") if args.len() == 6 => {
            let work = Path::new(&args[2]);
            std::fs::create_dir_all(work).unwrap();
            let guest = host::Guest::build(
                work,
                Path::new(&args[3]),
                Path::new(&args[4]),
                &read::PROGRAMS,
                &read::MODULES,
            );
            read::read(&guest, work, Path::new(&args[5]));
        }
        Some(mode @ ("sweep" | "bench")) if args.len() >= 5 => {
            let work = Path::new(&args[2]);
            std::fs::create_dir_all(work).unwrap();
            let guest = host::Guest::build(
                work,
                Path::new(&args[3]),
                Path::new(&args[4]),
                &host::PROGRAMS,
                &host::MODULES,
            );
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
