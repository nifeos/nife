#!/bin/sh
#
# helpers/stack-frame-check-selftest.sh: prove script/stack-frame-check does not let a zero-size
# linker symbol take a function's name at its address (nifeos/nife#5199).
#
#     helpers/stack-frame-check-selftest.sh
#
# The gate's Python is extracted from script/stack-frame-check and run against synthetic
# `.stack_sizes` and `llvm-nm` fixtures, so no kernel is built. Cases:
#   1. `__text_hot_end` (zero size) shares an address with an over-ceiling test body: the gate
#      passes, and `--report` names the test body.
#   2. a zero-size symbol shares an address with an over-ceiling ordinary function: the gate fails
#      and names the function, not the linker symbol.
#   3. a zero-size symbol alone at an address is not a frame.

set -eu
cd "$(dirname "$0")/.."
work="$(mktemp -d "${TMPDIR:-/tmp}/stack-frame-check-selftest.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fail() { echo "stack-frame-check-selftest: $*" >&2; exit 1; }

awk "/<<'PYEOF'/ {on=1; next} on && /^PYEOF\$/ {exit} on {print}" script/stack-frame-check > "$work/gate.py"
[ -s "$work/gate.py" ] || fail "could not extract the Python from script/stack-frame-check"

python3 - "$work" <<'PY'
import os, struct, sys
work = sys.argv[1]

def uleb(n):
    out = bytearray()
    while True:
        b = n & 0x7f
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)

def write(case, entries, syms):
    with open(os.path.join(work, f"ss{case}.bin"), "wb") as f:
        for addr, size in entries:
            f.write(struct.pack("<Q", addr) + uleb(size))
    with open(os.path.join(work, f"syms{case}.txt"), "w") as f:
        for addr, size, kind, name in syms:
            f.write(f"{addr:016x} {size:016x} {kind} {name}\n")

# The case the gate hit: __text_hot_end shares the address of a test body over the ceiling.
hot = 0xffff000040087340
write(1, [(hot, 8720)], [
    (hot, 0xb4b0, "t", "ripgrep_threads_tests::threaded_run"),
    (hot, 0, "T", "__text_hot_end"),
])
# An ordinary function at the address keeps its name and is refused, not the linker symbol.
write(2, [(hot, 5000)], [
    (hot, 0x100, "T", "kernel::some_function"),
    (hot, 0, "T", "__text_hot_end"),
])
# A zero-size symbol alone names no frame.
write(3, [(hot, 5000)], [
    (hot, 0, "T", "__text_hot_end"),
])
PY

run_gate() { # run_gate <case> [report]
    if [ "${2:-}" = report ]; then
        ARCH=aarch64 SS="$work/ss$1.bin" SYMS="$work/syms$1.txt" REPORT=1 python3 "$work/gate.py"
    else
        ARCH=aarch64 SS="$work/ss$1.bin" SYMS="$work/syms$1.txt" python3 "$work/gate.py"
    fi
}

out="$(run_gate 1 report)" || fail "case 1: --report exited non-zero"
printf '%s\n' "$out" | grep -q 'threaded_run' || fail "case 1: --report did not name the test body ($out)"
if printf '%s\n' "$out" | grep -q '__text_hot_end'; then
    fail "case 1: --report named the linker symbol"
fi
run_gate 1 >/dev/null || fail "case 1: the gate refused a test body named by a zero-size linker symbol"

set +e
err="$(run_gate 2 2>&1)"
rc=$?
set -e
[ "$rc" -eq 1 ] || fail "case 2: gate exited $rc, wanted 1"
printf '%s\n' "$err" | grep -q 'kernel::some_function' || fail "case 2: gate did not name the function ($err)"
if printf '%s\n' "$err" | grep -q '__text_hot_end'; then
    fail "case 2: gate named the linker symbol"
fi

run_gate 3 >/dev/null || fail "case 3: a zero-size symbol alone was counted as a frame"

echo "stack-frame-check-selftest: ok"
