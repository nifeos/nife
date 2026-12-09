#!/bin/sh
# Milestone 1133 (filesystem operations on one ext4 volume, through nife and through Linux): run the
# filesystem rows on nife and on Linux against copies of one ext4 volume, and print one table.
#
#     sh bench/host/run_fs_operations_comparison.sh <aarch64|x86_64|riscv64> [runs]
#
# What it does, in order:
#
# 1. Builds nife's bench boot with only the filesystem rows (`--extra-features filesystem_rows_only`)
#    and runs it, saving the volume image as `xtask` built it (`NIFE_FILE_DISK_COPY`) before the
#    boot writes to it. That image is the one volume; every later run starts from a copy of it.
# 2. Runs nife `runs` times in all, each from a fresh copy of that image.
# 3. Boots Linux `runs` times under the same QEMU, each on a fresh copy of that image
#    (`run_linux_fs_operations.sh`).
# 4. Prints the medians side by side (`fs_operations_table.py`).
#
# **The accelerator is the same on both sides.** `ACCEL` (default `tcg`) is `kvm` only for x86_64 on
# an x86_64 host; aarch64 and riscv64 guests run plain TCG on such a host, so those figures say how
# the two systems compare under emulation and say little about silicon. nife's own runners fix the
# machine, CPU, memory and hart count; `run_linux_fs_operations.sh` copies them.
#
# `REUSE_NIFE=1` skips step 1 and 2 when `OUT` already holds them. Raw logs stay on the machine that ran them (`OUT`, default `$HOME/.cache/nife-fsops/results/<arch>`),
# not in the tree. Heavy: it builds nife's kernel and userspace for the architecture and boots QEMU
# `2 * runs` times, so run it under `systemd-run --user --scope -p MemoryMax=...` and one at a time.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
ARCH=${1:?architecture: aarch64, x86_64 or riscv64}
RUNS=${2:-3}
ACCEL=${ACCEL:-tcg}
OUT=${OUT:-$HOME/.cache/nife-fsops/results/$ARCH}
mkdir -p "$OUT"
cd "$ROOT"

case "$ARCH" in
aarch64) FLAG="" ;;
x86_64) FLAG="--x86" ;;
riscv64) FLAG="--riscv64" ;;
*) echo "unknown architecture $ARCH" >&2; exit 2 ;;
esac

PRISTINE="$OUT/volume.pristine"
run=1
# `REUSE_NIFE=1` keeps the nife logs and image a previous run left in OUT and repeats only Linux's.
while [ -z "$REUSE_NIFE" ] && [ "$run" -le "$RUNS" ]; do
    if [ "$run" -eq 1 ]; then
        export NIFE_FILE_DISK_COPY="$PRISTINE"
        unset NIFE_KEEP_FILE_DISK
    else
        unset NIFE_FILE_DISK_COPY
        cp "$PRISTINE" target/nifefs-file.img
        export NIFE_KEEP_FILE_DISK=1
    fi
    echo "--- nife $ARCH run $run of $RUNS ---"
    # shellcheck disable=SC2086
    NIFE_ACCEL="$ACCEL" script/bench $FLAG --real --smp --release \
        --extra-features filesystem_rows_only > "$OUT/nife-$run.log" 2>&1
    run=$((run + 1))
done
unset NIFE_FILE_DISK_COPY NIFE_KEEP_FILE_DISK

ACCEL="$ACCEL" WORK="$ROOT/target/fsops-linux" \
    sh "$HERE/run_linux_fs_operations.sh" "$ARCH" "$PRISTINE" "$RUNS" > "$OUT/linux.log"
# One file per run for the table: split the combined log at its run markers.
awk -v out="$OUT" '/^--- linux/ { n++ } /^linuxfs/ { print > (out "/linux-" n ".log") }' "$OUT/linux.log"

python3 -I "$HERE/fs_operations_table.py" \
    --nife "$OUT"/nife-[0-9]*.log --linux "$OUT"/linux-[0-9]*.log | tee "$OUT/table.md"
