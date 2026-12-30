#!/bin/sh
# build.sh: build the jh7110_entropy board-check payload and stage it for script/board-netboot.
#
#   tools/jh7110_entropy_board_check/build.sh                         # the crate commit Cargo.lock pins
#   tools/jh7110_entropy_board_check/build.sh --crate-commit <sha>    # another commit, for one build
#   tools/jh7110_entropy_board_check/build.sh --self-reset            # resets the board when done or hung
#   tools/jh7110_entropy_board_check/build.sh --force-lockup          # the LFSR_LOCKUP probe, not checks 4 to 9
#   tools/jh7110_entropy_board_check/build.sh --model                 # the QEMU rehearsal build
#   tools/jh7110_entropy_board_check/build.sh --model --rehearse      # ...and run it under QEMU virt
#
# BOARD_CHECK_LONG_RUN_GENERATIONS=<n> in the environment sets check 8's length, a positive decimal
# count; unset, it is 1048576. The payload prints it on its `begin` record and results.py judges
# check 8 against it. src/checks.rs gives the time a longer run costs on the board.
#
# The board build ends in target/jh7110-entropy-board-check/serve/, which holds the payload under
# the file name the board's network-first boot script asks for (nife-vf2.img) and a placeholder
# beside it under the archive's name, because that script falls back to the card unless both
# transfers succeed. The payload ignores the placeholder. Serve the directory with
# `sudo script/board-netboot --root target/jh7110-entropy-board-check/serve`.
#
# --crate-commit clones partsfoundry/jh7110_entropy at that commit under target/ and builds against the
# clone through a one-build `[patch]`. Cargo rewrites Cargo.lock during that build (it drops the
# crate's `source` line once the patch resolves it to the clone), so the script saves the lock
# first and restores it on every exit, and the tracked tree stays as it was. The payload prints the
# commit it was built against on its first record either way.
#
# --rehearse boots the model build under QEMU virt for at most ten minutes and runs
# `results.py summarize` and `results.py check --allow-model` on its log. It needs
# qemu-system-riscv64 on PATH. See nifeos/record:notes/jh7110-entropy-board-check.md.
#
# Name: provisional.
set -eu
cd "$(dirname "$0")/../.."
. helpers/qemu-path.sh

TOOL=tools/jh7110_entropy_board_check
OUT=target/jh7110-entropy-board-check
TARGET=riscv64imac-unknown-none-elf
COMMIT=""
MODEL=no
REHEARSE=no
SELF_RESET=no
FORCE_LOCKUP=no
while [ $# -gt 0 ]; do
    case "$1" in
        --crate-commit)
            [ $# -ge 2 ] || { echo "build.sh: --crate-commit needs a commit" >&2; exit 2; }
            COMMIT="$2"; shift 2 ;;
        --model) MODEL=yes; shift ;;
        --rehearse) REHEARSE=yes; shift ;;
        --self-reset) SELF_RESET=yes; shift ;;
        --force-lockup) FORCE_LOCKUP=yes; shift ;;
        *) echo "build.sh: unknown argument $1 (--crate-commit <sha>, --model, --rehearse, --self-reset, --force-lockup)" >&2; exit 2 ;;
    esac
done
if [ "$REHEARSE" = yes ] && [ "$MODEL" = no ]; then
    echo "build.sh: --rehearse runs the model build under QEMU; add --model" >&2
    exit 2
fi
GENERATIONS="${BOARD_CHECK_LONG_RUN_GENERATIONS:-1048576}"
case "$GENERATIONS" in
    ''|*[!0-9]*|0*) echo "build.sh: BOARD_CHECK_LONG_RUN_GENERATIONS must be a positive decimal count without a leading zero, not '$GENERATIONS'" >&2; exit 2 ;;
esac
[ "$GENERATIONS" -le 4294967295 ] || { echo "build.sh: BOARD_CHECK_LONG_RUN_GENERATIONS must fit in 32 bits" >&2; exit 2; }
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
    git clone --quiet https://github.com/partsfoundry/jh7110_entropy "$CLONE"
    git -C "$CLONE" checkout --quiet --detach "$COMMIT"
    RESOLVED="$(git -C "$CLONE" rev-parse HEAD)"
    set -- --config "patch.'https://github.com/partsfoundry/jh7110_entropy'.jh7110_entropy.path=\"$CLONE\""
    cargo metadata --format-version 1 --manifest-path "$TOOL/Cargo.toml" "$@" | python3 -I -c '
import json, sys
if not any(p["name"] == "jh7110_entropy" and p["source"] is None for p in json.load(sys.stdin)["packages"]):
    sys.exit("build.sh: cargo did not take the clone; its version does not meet the one Cargo.toml asks for")
'
else
    RESOLVED="$(sed -n 's|^source = "git+https://github.com/partsfoundry/jh7110_entropy?[^#]*#\([0-9a-f]*\)"$|\1|p' "$TOOL/Cargo.lock")"
fi
[ -n "$RESOLVED" ] || { echo "build.sh: could not tell which crate commit this build uses" >&2; exit 1; }

FEATURES=""
[ "$MODEL" = yes ] && FEATURES="--features model"
[ "$SELF_RESET" = yes ] && FEATURES="$FEATURES --features self_reset"
[ "$FORCE_LOCKUP" = yes ] && FEATURES="$FEATURES --features force_lockup"
# shellcheck disable=SC2086 # FEATURES is empty or one flag and its value
BOARD_CHECK_CRATE_COMMIT="$RESOLVED" BOARD_CHECK_LONG_RUN_GENERATIONS="$GENERATIONS" cargo build --quiet --release --target "$TARGET" \
    --manifest-path "$TOOL/Cargo.toml" $FEATURES "$@"
ELF="$TOOL/target/$TARGET/release/jh7110_entropy_board_check"

if [ "$MODEL" = yes ]; then
    echo "build.sh: model build of crate commit $RESOLVED, long run $GENERATIONS, at $ELF (not a board payload)"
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
printf 'jh7110_entropy board check: a placeholder so the boot script takes both files from the network\n' \
    > "$OUT/serve/nife-initial-ramdisk.img"
if command -v shasum >/dev/null 2>&1; then SUM="$(shasum -a 256 "$IMG")"; else SUM="$(sha256sum "$IMG")"; fi
echo "build.sh: crate commit $RESOLVED"
echo "build.sh: long run $GENERATIONS generations"
echo "build.sh: payload $SUM"
echo "build.sh: serve it with: sudo script/board-netboot --root $OUT/serve"
