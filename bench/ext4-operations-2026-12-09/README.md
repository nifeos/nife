# File system operations on one ext4 volume, through nife and through Linux (2026-12-09, UTC)

Milestone 1133 (filesystem operations on one ext4 volume, through nife and through Linux), step 8
of journey 6. Each architecture runs the same workload on a fresh copy of one ext4 image, once
through nife's `ext4_server` and once through the Linux kernel's ext4 driver. The runs are guests
of the same QEMU on the same host at the same accelerator. A difference in a row belongs to the
system under the file system, not to the file system.

The method choices below (which operations, which sizes, which cache state, `O_DIRECT` as the
matching Linux row, the `sync` mount) are provisional. The milestone left them open, and they
follow the common practice of a `fio` direct-I/O run for data and an `mdtest`-style loop for
metadata.

## Host and tier

- A two-socket x86_64 server with 80 logical CPUs visible to the run, QEMU 11.1.2 (the build
  `script/ci-qemu` pins), one QEMU at a time.
- x86_64: KVM on both sides. The guest runs on the host's cores.
- aarch64 and riscv64: plain TCG on both sides. An x86_64 host cannot virtualize either, so
  both columns are emulated CPUs on the wall clock. They compare the two systems under emulation
  and say little about silicon, where the same comparison waits for the ext4 launch store.
- Machines are the ones nife's own runners use: aarch64 `virt` with a Cortex-A72, GICv2, 256 MiB,
  four harts, virtio-blk on the MMIO bus. On x86_64 they are `q35`, `-cpu max`, 256 MiB, two
  harts, virtio-blk on PCI; on riscv64 they are `virt`, `rv64`, 256 MiB, two harts, virtio-blk on
  MMIO with OpenSBI. The image is a raw file on the host's disk with QEMU's default cache mode, the
  same for both guests.

## The volume

`xtask` builds the file disk (32 MiB, `ext4_from_tree`) as it does for every bench boot, and
`NIFE_FILE_DISK_COPY` saves it before any boot writes to it. That image is the one volume for an
architecture. Every nife run and every Linux run starts from a byte-for-byte copy of it. The x86_64,
aarch64 and riscv64 images differ in the programs they carry and in nothing the workload touches.

## The workload

Constants are in the `file_system_fixture` crate (`operations`, `throughput`) and repeated by hand in
`bench/host/linux_fs_operations.rs`, which `rustc` builds alone.

| row | what one operation is | count |
|---|---|---|
| `fs_seq_write` | a 64 KiB write at the next offset; the first phase creates the file | 16 |
| `fs_seq_read` | a 64 KiB read at the next offset | 16 |
| `fs_rand_read` | a 64 KiB read at a pseudo-random aligned offset, fixed seed | 16 |
| `fs_rand_write` | the same offsets, written in place | 16 |
| `fs_ops_create` | create an empty file in one new directory, then close it | 256 |
| `fs_ops_stat` | open a file, read its size, close it (the three requests nife's stat is) | 256 |
| `fs_ops_list` | list the directory of 256 entries to its end | 16 |
| `fs_ops_rename` | rename a file within the directory | 256 |
| `fs_ops_unlink` | remove a file | 256 |
| `fs_ops_fsync` | a 4 KiB write at a new offset, then flush the volume, timed together | 16 |

The data rows are milestone 38 (filesystem throughput, and the comparison)'s four phases at the 64 KiB transfer the contract now allows, 1 MiB
a phase, with eight untimed warm-up transfers before each read phase. `fs_record_read` is left out
because it is a RedoxFS record geometry that ext4 has no analogue of (nife's `BUGS` on
`fs_throughput`).

Linux rows. Every row prints in ns per operation (a data row is one 64 KiB transfer).

- Data rows run twice. `fs_direct_*` opens with `O_DIRECT`: nife's server caches no data, so this is
  the matching row. `fs_buffered_*` is how an ordinary program reads and writes a file.
- Metadata rows run twice. `fs_ops_*` is the default mount, where ext4 defers its journal commit.
  `sync_fs_ops_*` repeats them after a remount with `sync`, which makes each operation durable
  before it returns, the property nife's server gives each metadata operation. It is the matching row
  for those.
- `fs_ops_stat_path` is the one-call `stat(2)`. `fs_ops_list_cold` lists after `drop_caches`; nife
  has no way to drop its caches, so it has no matching row. Every other `fs_ops_*` row is warm: it
  runs on a directory the run just made.

What is held equal and what is not. Equal: image bytes, QEMU and its flags, accelerator, memory,
hart count, offsets, payload generator, operation counts. Not equal, and worth a reader's weight:

- nife's x86_64 runner puts its virtio devices behind an emulated IOMMU; the Linux guest has none.
- The Linux kernels are Alpine's `virt` 6.12.115 (aarch64, x86_64) and Debian's 6.12.117 (riscv64,
  for which Alpine has no kernel). ext4 and virtio-blk load as modules in all three.
- Each side's figure is the median of five runs of one boot each, in the order nife then Linux, not
  interleaved. The spread column is the minimum to the maximum. A TCG figure moves by a large
  factor from run to run (nife's `fs_ops_fsync` on aarch64 spans 9 to 619 ms), so a TCG ratio under
  about 2 says nothing. Host disk flushes are shared with whatever else the host does.
- nife's whole bench boot, not a bare kernel, ran the rows (`filesystem_rows_only` drops the
  primitive rows before them).

## Results

Medians and, in brackets, the minimum to the maximum over five runs. `nife / Linux` divides
medians. The three tables are `table-x86_64.md` (KVM), `table-aarch64.md` and `table-riscv64.md`
(TCG) beside this file.

### x86_64 under KVM, ns per operation

| operation | nife | Linux, default mount | Linux, `sync` mount | Linux, `O_DIRECT` |
|---|---|---|---|---|
| create | 8,169,915 | 37,527 | 3,647,130 | |
| stat | 73,740 | 5,110 (one call: 2,403) | | |
| list (256 entries) | 576,259 | 93,521 | | |
| rename | 4,724,170 | 25,093 | 3,173,618 | |
| unlink | 5,594,019 | 13,979 | 6,682,274 | |
| 4 KiB write and flush | 5,337,988 | 3,788,324 | 4,965,264 | |
| 64 KiB sequential write | 11,573,655 | 199,934 (buffered) | | 441,875 |
| 64 KiB sequential read | 4,323,790 | 29,203 (buffered) | | 264,557 |
| 64 KiB random read | 4,226,454 | 19,106 (buffered) | | 263,120 |
| 64 KiB random write | 8,535,485 | 62,586 (buffered) | | 252,599 |

The tables beside this file carry every row with its range and the other Linux rows.

### What the numbers say

- Against Linux's default mount, nife is slow on every operation that changes the volume. Under
  KVM it is 200 times slower on create, 190 times on rename and 400 times on unlink. Under TCG it
  is 14 to 24 times slower on create and rename and 23 to 51 times on unlink. Linux answers those
  from memory and commits the journal seconds later.
- Against Linux's `sync` mount, which commits each operation as nife appears to, the same rows are
  within a factor of one to three on x86_64 (rename 1.5, create 2.2, unlink 0.8). They are at 0.5 to
  1.0 times on aarch64 and riscv64 (create 0.9 to 1.0, rename 0.8, unlink 0.5 to 0.7). So most of
  the metadata gap is that nife makes an operation durable before it replies, and a device flush
  dominates under both.
- The data path is 16 to 34 times Linux's `O_DIRECT` on x86_64 under KVM (sequential write 26,
  random write 34, reads 16), and 5 to 18 times under TCG. The cause is not measured here.
- Listing is the one place nife is ahead under TCG (0.3 to 0.5 times Linux's time), where Linux's
  per-entry `readdir` cost is high on an emulated CPU, and 6 times behind under KVM.
- `fs_ops_fsync` is within 1.4 times Linux's on x86_64 and 3 to 10 times behind under TCG, where
  nife's figure swings by a factor of 70 between runs.

### Gaps and their likely cause

Recorded as a `BUGS` entry on `fs_operations` in `kernel/src/bench/filesystem.rs`; nothing here
fixes them.

- Metadata operations that change the volume cost 4.7 to 8.2 ms each under KVM and 8 to 12 ms
  under TCG. The crate documentation of
  `ext4_server` says writes are deferred to a commit interval, as on Linux, yet a create costs about
  what Linux's synchronous mount costs. The likely cause is a write-through of every changed block
  (inode, bitmaps, directory block, journal) to the block server for each operation, and a device
  flush per operation. Counting block requests and flushes per operation in `ext4_server` would show
  which; no such counter exists.
- A 64 KiB transfer costs 4 to 16 ms. The block server's per-4 KiB cost, which milestone 38
  measured at tens of microseconds on another host, accounts for about a tenth of it. The rest is not located.

## Reproduce

On a Linux host with the pinned QEMU, `unsquashfs`, `cpio`, `python3` and the rustup targets
`<arch>-unknown-linux-musl` (and `dpkg-deb`, `depmod` for riscv64):

```sh
ACCEL=kvm systemd-run --user --scope -p MemoryMax=24G \
    sh bench/host/run_fs_operations_comparison.sh x86_64 5
ACCEL=tcg systemd-run --user --scope -p MemoryMax=24G \
    sh bench/host/run_fs_operations_comparison.sh aarch64 5
ACCEL=tcg systemd-run --user --scope -p MemoryMax=24G \
    sh bench/host/run_fs_operations_comparison.sh riscv64 5
```

The script builds nife's bench boot (`script/bench --real --smp --release --extra-features
filesystem_rows_only`, with `--x86` or `--riscv64`). It runs it five times from copies of one
image and boots Linux five times from copies of the same image (`run_linux_fs_operations.sh`). Then
it prints the table (`fs_operations_table.py`). Raw logs stay in `$OUT` (default `$HOME/.cache/nife-fsops/results/<arch>`),
off the tree.
