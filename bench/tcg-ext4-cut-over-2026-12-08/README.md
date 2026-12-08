# The filesystem benchmark moves from RedoxFS to ext4 (2026-12-08, UTC)

Milestone 1131 (ext4 becomes the launch store) pointed `fs_service::FILE_SERVER` at
`ext4_server_program` and built the file disk with `ext4_from_tree`, so `kernel/src/bench/filesystem.rs`
has run through `ext4_server` since `4ffb5382b8`. This directory holds the rows on either side of that
change, so a reader of the series sees a change of backend and not a regression or a gain.

**The backend changed here, and the two columns are not one series.** The operations are the same
(`fs_read`, the six `fs_throughput` phases, `fs_walk`, `fs_walk_bound`: same client roles, same file,
same fixed-seed offsets, same 16 transfers of 64 KiB). The device is the same virtio-blk disk, the
block server is the same, and the file server and the volume format are the ones that differ.

| item | before | after |
|---|---|---|
| nife commit | `cbca5fb8c5` (the parent of #4589, the last RedoxFS boot disk) | `main` at `d05232e8b9` |
| file server and volume | `redoxfs_server`, a RedoxFS image | `ext4_server_program`, an ext4 image from `ext4_from_tree` |
| command | `NIFE_ACCEL=tcg script/bench --real --smp --release` | the same |
| host | an x86_64 Linux host, QEMU 11.1.1 `virt`, 4 harts, plain TCG, wall clock | the same |

Both runs carry one local edit that is not committed: the primitive rows before `fs_read` are skipped,
because under TCG with four harts `ipc_rtt` asserts that no send blocked and panics before any
filesystem row prints. One run each, so the numbers are indicative; TCG wall-clock figures move by a
large factor from run to run (`fs_walk`'s five runs in `after-probes.txt` span 346 to 1150 ms). No
Hypervisor.framework host was available; the HVF figures, when someone runs `script/bench --real
--smp` on one, belong in the next dated directory and continue from the `after` column.

| row | RedoxFS ns/iter | ext4 ns/iter | RedoxFS MiB/s | ext4 MiB/s |
|---|---|---|---|---|
| fs_read (2000 iters, warm) | 68045 | 252065 | n/a | n/a |
| fs_payload_fill | 1018645 | 838663 | 61.35 | 74.52 |
| fs_seq_write | 66646044 | 18290049 | 0.93 | 3.41 |
| fs_seq_read | 64644636 | 6814481 | 0.96 | 9.17 |
| fs_rand_read | 4188336 | 8216544 | 14.92 | 7.60 |
| fs_record_read | 3722584 | 250702008 | 16.78 | 0.24 |
| fs_rand_write | 71455933 | 125204670 | 0.87 | 0.49 |
| fs_walk | 103785536 | 409888832 | n/a | n/a |
| fs_walk_bound | 64338032 | 785788192 | n/a | n/a |

The full rows and probes are `before-rows.txt`, `before-probes.txt`, `after-rows.txt` and
`after-probes.txt`.

## What the change of backend explains, and what it does not

- `fs_record_read` is defined by RedoxFS's 128 KiB record, which ext4 has no analogue of; its
  "record-aligned" read is an ordinary aligned read there. Its 67-fold slowdown is the one figure here
  that is large and not understood, and is recorded as a BUGS entry on `fs_throughput`.
- `fs_seq_read` and `fs_seq_write` run faster on ext4, and `fs_rand_write`, `fs_rand_read`, `fs_read`
  and the two walks slower. The cause of each is not separated here.
