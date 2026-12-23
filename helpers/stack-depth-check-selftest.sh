#!/bin/sh
#
# helpers/stack-depth-check-selftest.sh: prove script/stack-depth-check does not let a zero-size
# linker symbol take a function's name at its address (nifeos/nife#5203).
#
#     helpers/stack-depth-check-selftest.sh
#
# The gate's Python is extracted from script/stack-depth-check and run against synthetic
# `.stack_sizes`, disassembly and `llvm-nm` fixtures, so no kernel is built. Cases:
#   1. `__text_hot_end` (zero size) shares an address with a `call_closure` shim: the gate passes,
#      `--report` names the shim and its whole chain, and not the linker symbol.
#   2. the same with `__text_hot_start`.
#   3. a call annotated with `__text_hot_start` at a function's address resolves to the function.

set -eu
cd "$(dirname "$0")/.."
work="$(mktemp -d "${TMPDIR:-/tmp}/stack-depth-check-selftest.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fail() { echo "stack-depth-check-selftest: $*" >&2; exit 1; }

awk "/<<'PYEOF'/ {on=1; next} on && /^PYEOF\$/ {exit} on {print}" script/stack-depth-check > "$work/gate.py"
[ -s "$work/gate.py" ] || fail "could not extract the Python from script/stack-depth-check"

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

base = 0xffff000040000000
thread, user, dispatch, body = base, base + 0x100, base + 0x200, base + 0x300
shim, callee = base + 0x1000, base + 0x2000
shim_name = "_RNvNtCs000_6kernel6thread12call_closureCshim"
shim_pretty = "kernel::thread::call_closure::<shim>"
callee_name = "_RNvNtCs000_6kernel6callee"
callee_pretty = "kernel::callee"
roots = [(thread, "thread_entry"), (user, "user_thread_entry"),
         (dispatch, "exception_dispatch"), (body, "exception_body")]

def write(case, label, on_shim):
    entries = [(thread, 0x20), (shim, 0x40), (callee, 0x100)]
    syms = [(addr, 0x20 if name == "thread_entry" else 0x8, "T", name)
            for addr, name in roots]
    syms_dem = list(syms)
    if on_shim:
        syms += [(shim, 0x40, "t", shim_name), (shim, 0, "T", label)]
        syms_dem += [(shim, 0x40, "t", shim_pretty), (shim, 0, "T", label)]
        shim_header, shim_pretty_header = label, label
        callee_header, callee_pretty_header = callee_name, callee_pretty
        target = callee_name
    else:
        syms += [(shim, 0x40, "t", shim_name), (callee, 0x100, "t", callee_name),
                 (callee, 0, "T", label)]
        syms_dem += [(shim, 0x40, "t", shim_pretty), (callee, 0x100, "t", callee_pretty),
                     (callee, 0, "T", label)]
        shim_header, shim_pretty_header = shim_name, shim_pretty
        callee_header, callee_pretty_header = label, label
        target = label

    with open(os.path.join(work, f"ss{case}.bin"), "wb") as f:
        for addr, size in entries:
            f.write(struct.pack("<Q", addr) + uleb(size))
    with open(os.path.join(work, f"syms{case}.txt"), "w") as f:
        for addr, size, kind, name in syms:
            f.write(f"{addr:016x} {size:016x} {kind} {name}\n")
    with open(os.path.join(work, f"syms-dem{case}.txt"), "w") as f:
        for addr, size, kind, name in syms_dem:
            f.write(f"{addr:016x} {size:016x} {kind} {name}\n")

    dis = []
    for addr, name in roots:
        dis += [f"{addr:016x} <{name}>:", f"{addr:016x}:      \tret", ""]
    dis += [f"{shim:016x} <{shim_header}>:",
            f"{shim:016x}:      \tbl\t{callee:#x} <{target}>", ""]
    dis += [f"{callee:016x} <{callee_header}>:", f"{callee:016x}:      \tret", ""]
    with open(os.path.join(work, f"dis{case}.txt"), "w") as f:
        f.write("\n".join(dis) + "\n")

    dem = []
    for addr, name in roots:
        dem += [f"{addr:016x} <{name}>:", ""]
    dem += [f"{shim:016x} <{shim_pretty_header}>:", ""]
    dem += [f"{callee:016x} <{callee_pretty_header}>:", ""]
    with open(os.path.join(work, f"dem{case}.txt"), "w") as f:
        f.write("\n".join(dem) + "\n")

write(1, "__text_hot_end", True)
write(2, "__text_hot_start", True)
write(3, "__text_hot_start", False)
PY

run_gate() { # run_gate <case> [report]
    if [ "${2:-}" = report ]; then
        ARCH=aarch64 SS="$work/ss$1.bin" DIS="$work/dis$1.txt" DEM="$work/dem$1.txt" \
            SYMS="$work/syms$1.txt" SYMS_DEM="$work/syms-dem$1.txt" REPORT=1 python3 "$work/gate.py"
    else
        ARCH=aarch64 SS="$work/ss$1.bin" DIS="$work/dis$1.txt" DEM="$work/dem$1.txt" \
            SYMS="$work/syms$1.txt" SYMS_DEM="$work/syms-dem$1.txt" python3 "$work/gate.py"
    fi
}

for case in 1 2; do
    out="$(run_gate "$case" report)" || fail "case $case: --report exited non-zero"
    printf '%s\n' "$out" | grep -q 'deepest chain from thread_entry: 352 bytes' \
        || fail "case $case: the shim's chain was not counted ($out)"
    printf '%s\n' "$out" | grep -q 'kernel::thread::call_closure::<shim>' \
        || fail "case $case: --report did not name the shim ($out)"
    if printf '%s\n' "$out" | grep -q '__text_hot_'; then
        fail "case $case: --report named the linker symbol"
    fi
    run_gate "$case" >/dev/null || fail "case $case: the gate refused a shim whose address carries a linker label"
done

out="$(run_gate 3 report)" || fail "case 3: --report exited non-zero"
printf '%s\n' "$out" | grep -q 'kernel::callee' \
    || fail "case 3: a call annotated with the linker label did not reach the function ($out)"
if printf '%s\n' "$out" | grep -q '__text_hot_start'; then
    fail "case 3: --report named the linker symbol"
fi
run_gate 3 >/dev/null || fail "case 3: the gate refused a graph whose call target is annotated with a linker label"

echo "stack-depth-check-selftest: ok"
