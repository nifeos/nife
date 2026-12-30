#!/bin/sh
# build.sh: build the jh7110_clock board-check payload and stage it for script/board-netboot.
#
#   tools/jh7110_clock_board_check/build.sh                         # the release Cargo.lock names
#   tools/jh7110_clock_board_check/build.sh --crate-commit <sha>    # another commit, for one build
#   tools/jh7110_clock_board_check/build.sh --self-reset            # resets the board when done or hung
#   tools/jh7110_clock_board_check/build.sh --clock-rate-probe      # measured rates, the UART3 divider and the identification words
#   tools/jh7110_clock_board_check/build.sh --model                 # the QEMU rehearsal build
#   tools/jh7110_clock_board_check/build.sh --model --rehearse      # ...and run it under QEMU virt
#
# The board build ends in target/jh7110-clock-board-check/serve/, which holds the payload under
# the file name the board's network-first boot script asks for (nife-vf2.img) and a placeholder
# beside it under the archive's name, because that script falls back to the card unless both
# transfers succeed. The payload ignores the placeholder. Serve the directory with
# `sudo script/board-netboot --root target/jh7110-clock-board-check/serve`.
#
# --crate-commit clones partsfoundry/jh7110_clock_and_reset at that commit under target/ and builds
# against the clone through a one-build `[patch]`. Cargo rewrites Cargo.lock during that build (it
# drops the crate's `source` line once the patch resolves it to the clone), so the script saves the
# lock first and restores it on every exit, and the tracked tree stays as it was. The payload prints
# the commit it was built against on its first record either way, and this tree's commit beside it.
#
# --rehearse boots the model build under QEMU virt for at most ten minutes and runs
# `results.py summarize` and `results.py check --allow-model` on its log. It needs
# qemu-system-riscv64 on PATH.
#
# Name: provisional.
set -eu
cd "$(dirname "$0")/../.."
. helpers/qemu-path.sh

TOOL=tools/jh7110_clock_board_check
OUT=target/jh7110-clock-board-check
TARGET=riscv64imac-unknown-none-elf
COMMIT=""
MODEL=no
REHEARSE=no
SELF_RESET=no
CLOCK_RATE_PROBE=no
while [ $# -gt 0 ]; do
    case "$1" in
        --crate-commit)
            [ $# -ge 2 ] || { echo "build.sh: --crate-commit needs a commit" >&2; exit 2; }
            COMMIT="$2"; shift 2 ;;
        --model) MODEL=yes; shift ;;
        --rehearse) REHEARSE=yes; shift ;;
        --self-reset) SELF_RESET=yes; shift ;;
        --clock-rate-probe) CLOCK_RATE_PROBE=yes; shift ;;
        *) echo "build.sh: unknown argument $1 (--crate-commit <sha>, --model, --rehearse, --self-reset, --clock-rate-probe)" >&2; exit 2 ;;
    esac
done
if [ "$REHEARSE" = yes ] && [ "$MODEL" = no ]; then
    echo "build.sh: --rehearse runs the model build under QEMU; add --model" >&2
    exit 2
fi
mkdir -p "$OUT"

# Cargo rewrites the lock under a [patch]; put it back however this script ends.
LOCK="$TOOL/Cargo.lock"
cp "$LOCK" "$OUT/Cargo.lock.saved"
trap 'cp "$OUT/Cargo.lock.saved" "$LOCK"' EXIT
trap 'exit 130' INT TERM HUP

set --
if [ -n "$COMMIT" ]; then
    CLONE="$PWD/$OUT/crate"
    rm -rf "$CLONE"
    git clone --quiet https://github.com/partsfoundry/jh7110_clock_and_reset "$CLONE"
    git -C "$CLONE" checkout --quiet --detach "$COMMIT"
    RESOLVED="$(git -C "$CLONE" rev-parse HEAD)"
    set -- --config "patch.crates-io.jh7110_clock_and_reset.path=\"$CLONE\""
    cargo metadata --format-version 1 --manifest-path "$TOOL/Cargo.toml" "$@" | python3 -I -c '
import json, sys
if not any(p["name"] == "jh7110_clock_and_reset" and p["source"] is None for p in json.load(sys.stdin)["packages"]):
    sys.exit("build.sh: cargo did not take the clone; its version does not meet the one Cargo.toml asks for")
'
else
    RESOLVED="$(cargo metadata --locked --format-version 1 --manifest-path "$TOOL/Cargo.toml" | python3 -I -c '
import json, os, sys
for package in json.load(sys.stdin)["packages"]:
    if package["name"] == "jh7110_clock_and_reset":
        record = os.path.join(os.path.dirname(package["manifest_path"]), ".cargo_vcs_info.json")
        print(json.load(open(record))["git"]["sha1"])
')"
fi
[ -n "$RESOLVED" ] || { echo "build.sh: could not tell which crate commit this build uses" >&2; exit 1; }
GIT_COMMIT="$(git rev-parse HEAD)"

FEATURES=""
[ "$MODEL" = yes ] && FEATURES="--features model"
[ "$SELF_RESET" = yes ] && FEATURES="$FEATURES --features self_reset"
[ "$CLOCK_RATE_PROBE" = yes ] && FEATURES="$FEATURES --features clock_rate_probe"
# shellcheck disable=SC2086 # FEATURES is empty or one flag and its value
BOARD_CHECK_CRATE_COMMIT="$RESOLVED" BOARD_CHECK_GIT_COMMIT="$GIT_COMMIT" cargo build --quiet --release --target "$TARGET" \
    --manifest-path "$TOOL/Cargo.toml" $FEATURES "$@"
ELF="$TOOL/target/$TARGET/release/jh7110_clock_board_check"

if [ "$MODEL" = yes ]; then
    echo "build.sh: model build of crate commit $RESOLVED at $ELF (not a board payload)"
    if [ "$REHEARSE" = yes ]; then
        LOG="$OUT/rehearsal.log"
        helpers/qemu-bounded.sh 600 qemu-system-riscv64 -machine virt -smp 1 -m 256M \
            -display none -serial stdio -kernel "$ELF" > "$LOG" || true
        python3 -I "$TOOL/results.py" summarize "$LOG" > "$OUT/rehearsal-results.md"
        python3 -I "$TOOL/results.py" check --allow-model "$OUT/rehearsal-results.md"
    fi
    exit 0
fi

SYSROOT="$(rustc --print sysroot)"
HOST="$(rustc -vV | sed -n 's/^host: //p')"
OBJCOPY="$SYSROOT/lib/rustlib/$HOST/bin/llvm-objcopy"
[ -x "$OBJCOPY" ] || { echo "build.sh: no llvm-objcopy at $OBJCOPY (the llvm-tools component)" >&2; exit 1; }
mkdir -p "$OUT/serve"
IMG="$OUT/serve/nife-vf2.img"
"$OBJCOPY" -O binary "$ELF" "$IMG"
# The one field booti checks, as script/board-image checks it.
MAGIC="$(od -An -t x4 -j 56 -N 4 "$IMG" | tr -d ' \n')"
[ "$MAGIC" = "05435352" ] || { echo "build.sh: $IMG has no RISC-V Image header magic (got '$MAGIC')" >&2; exit 1; }
printf 'jh7110_clock board check: a placeholder so the boot script takes both files from the network\n' \
    > "$OUT/serve/nife-initial-ramdisk.img"
if command -v shasum >/dev/null 2>&1; then SUM="$(shasum -a 256 "$IMG")"; else SUM="$(sha256sum "$IMG")"; fi
echo "build.sh: crate commit $RESOLVED"
echo "build.sh: payload $SUM"
echo "build.sh: serve it with: sudo script/board-netboot --root $OUT/serve"
