#!/usr/bin/env python3
"""Put nife's filesystem rows beside Linux's, one table, medians over the runs given.

    fs_operations_table.py --nife run1.log [run2.log ...] --linux run1.log [run2.log ...]

A nife log is the output of `script/bench --real --smp --release` (or its `--x86` / `--riscv64`
form): the table's lines `name ticks iterations ticks/iteration ns/iteration`, of which the last
column is read. A Linux log is the output of `linux_fs_operations.rs`: lines
`linuxfs <name> <nanoseconds> ns/op`. Every figure is nanoseconds per operation; a data row is one
64 KiB transfer. The medians are of one figure per run, and the spread column is min to max across
the runs, because a wall-clock figure under TCG moves by a large factor from run to run.

Name: provisional (lane `lane/1133-ext4-operations-bench`, 2026-12-09 UTC).
"""
import argparse
import re
import statistics

# nife row -> the Linux rows it is compared with, in the order the table shows them: the
# apples-to-apples row first (O_DIRECT, since nife's server caches no data), then buffered.
PAIRS = [
    ("fs_seq_write", ["fs_direct_seq_write", "fs_buffered_seq_write"]),
    ("fs_seq_read", ["fs_direct_seq_read", "fs_buffered_seq_read"]),
    ("fs_rand_read", ["fs_direct_rand_read", "fs_buffered_rand_read"]),
    ("fs_rand_write", ["fs_direct_rand_write", "fs_buffered_rand_write"]),
    ("fs_ops_create", ["fs_ops_create", "sync_fs_ops_create"]),
    ("fs_ops_stat", ["fs_ops_stat", "fs_ops_stat_path"]),
    ("fs_ops_list", ["fs_ops_list", "fs_ops_list_cold"]),
    ("fs_ops_rename", ["fs_ops_rename", "sync_fs_ops_rename"]),
    ("fs_ops_unlink", ["fs_ops_unlink", "sync_fs_ops_unlink"]),
    ("fs_ops_fsync", ["fs_ops_fsync", "sync_fs_ops_fsync"]),
]


def nife_rows(path):
    rows = {}
    for line in open(path, errors="replace"):
        parts = line.split()
        if len(parts) == 5 and parts[0].startswith("fs_") and all(p.isdigit() for p in parts[1:]):
            rows[parts[0]] = int(parts[4])
    return rows


def linux_rows(path):
    rows = {}
    for line in open(path, errors="replace"):
        m = re.match(r"linuxfs (\S+) (\d+) ns/op", line)
        if m:
            rows[m.group(1)] = int(m.group(2))
    return rows


def summary(runs, name):
    values = [r[name] for r in runs if name in r]
    if not values:
        return None
    return statistics.median(values), min(values), max(values), len(values)


def show(value):
    if value is None:
        return "n/a"
    median, low, high, count = value
    return f"{median:,.0f} ({low:,.0f} to {high:,.0f}, n={count})"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--nife", nargs="+", required=True)
    parser.add_argument("--linux", nargs="+", required=True)
    args = parser.parse_args()
    nife = [nife_rows(p) for p in args.nife]
    linux = [linux_rows(p) for p in args.linux]
    print("| operation | nife ns/op | Linux row | Linux ns/op | nife / Linux |")
    print("|---|---|---|---|---|")
    for name, others in PAIRS:
        n = summary(nife, name)
        for other in others:
            l = summary(linux, other)
            ratio = f"{n[0] / l[0]:.1f}x" if n and l and l[0] else "n/a"
            print(f"| {name} | {show(n)} | {other} | {show(l)} | {ratio} |")


main()
