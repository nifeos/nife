# ext4 server: what each operation costs the block service, and runs of blocks in one request (2026-12-09, UTC)

The cost of each file-system operation through nife's ext4 server, counted, and the effect of
moving a run of whole blocks in one block request instead of one request per 4 KiB block. Same
host, QEMU, image and workload as `bench/ext4-operations-2026-12-09/`. The Linux rows are that
directory's.

## Counts per operation

`tools/ext4_oracle`'s `ext4_oracle_operation_counts` replays `fs_test_client`'s throughput and
operations workloads through `ext4_server::Server` over `rsext4_volume`, on a copy of the bench's
x86_64 volume, committing after each request as the program does. Per operation:

| phase | requests | block calls before | block calls after | blocks read | blocks written (journal) | flushes | commits |
|---|---|---|---|---|---|---|---|
| fs_seq_write | 1 | 24.1 | 9.1 | 0.1 | 22.0 (6.0) | 2.0 | 1 |
| fs_seq_read | 1 | 16.0 | 1.0 | 16.0 | 0 | 0 | 0 |
| fs_rand_read | 1 | 16.0 | 1.0 | 16.0 | 0 | 0 | 0 |
| fs_rand_write | 1 | 21.0 | 6.0 | 0 | 19.0 (3.0) | 2.0 | 1 |
| fs_ops_create | 2 | 10.9 | 10.9 | 0.4 | 8.4 (8.0) | 2.1 | 1 |
| fs_ops_stat | 3 | 0.05 | 0.05 | 0.05 | 0 | 0 | 0 |
| fs_ops_rename | 1 | 9.1 | 9.1 | 0.2 | 6.8 (6.5) | 2.1 | 1 |
| fs_ops_unlink | 1 | 10.9 | 10.9 | 0.4 | 8.4 (8.0) | 2.1 | 1 |
| fs_ops_fsync | 2 | 11.2 | 11.2 | 0.4 | 7.7 (6.1) | 3.1 | 1 |

A block call is a flush, or up to 64 KiB of blocks read or written. Every change is one commit:
the journal's blocks, written one call each, and two flushes. Fitting the first comparison's medians
to the before counts gives about 0.3 ms per block call, whatever its size, and 1.5 ms per flush.

## Before and after, x86_64 under KVM, ns per operation

Both columns ran on the same host in one session, five boots each, the before column at the
lane's base with only the block-request change reverted. Medians, and in brackets the minimum to
the maximum.

| operation | before | after | Linux, matching row |
|---|---|---|---|
| 64 KiB sequential read | 3,520,938 (2,978,741 to 3,661,403) | 308,382 (196,244 to 348,775) | 264,557 (`O_DIRECT`) |
| 64 KiB random read | 3,349,055 (3,137,411 to 3,661,224) | 296,274 (195,729 to 313,156) | 263,120 (`O_DIRECT`) |
| 64 KiB sequential write | 8,935,913 (8,652,754 to 12,699,957) | 5,284,438 (4,022,155 to 8,386,387) | 441,875 (`O_DIRECT`) |
| 64 KiB random write | 9,410,115 (7,050,522 to 9,859,185) | 4,710,843 (3,402,694 to 5,339,023) | 252,599 (`O_DIRECT`) |
| create | 6,063,769 (4,568,859 to 8,662,018) | 4,878,620 (4,462,461 to 5,292,919) | 3,647,130 (`sync` mount) |
| stat | 71,348 (66,122 to 95,384) | 62,786 (59,267 to 115,850) | 5,110 |
| list (256 entries) | 492,799 (431,895 to 544,146) | 466,594 (438,776 to 762,875) | 93,521 |
| rename | 5,089,995 (3,863,008 to 5,429,613) | 4,252,614 (3,927,598 to 4,831,505) | 3,173,618 (`sync` mount) |
| unlink | 4,878,963 (4,595,576 to 5,979,449) | 4,733,467 (4,475,773 to 4,967,498) | 6,682,274 (`sync` mount) |
| 4 KiB write and flush | 5,989,590 (4,418,694 to 6,576,873) | 4,459,727 (4,259,322 to 5,145,778) | 3,788,324 |

The reads fall elevenfold, to within 1.2 times Linux's `O_DIRECT`, and the writes by about half.
The metadata rows make the same block calls before and after, so their movement is within the
spread: the before column's ranges overlap the after column's.

## Reproduce

Counts: `cargo run --release --manifest-path tools/ext4_oracle/Cargo.toml --bin
ext4_oracle_operation_counts -- <copy of the volume>`, where the volume is the one
`bench/host/run_fs_operations_comparison.sh` saves as `volume.pristine`. Timings: that script, as
`bench/ext4-operations-2026-12-09/README.md` runs it.
