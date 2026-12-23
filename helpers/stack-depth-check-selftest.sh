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
#   4. a graph with a cycle reports the longest path, with the same figures under several
#      PYTHONHASHSEED values.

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

# A cycle: thread_entry calls cycle_a and cycle_b, which call each other and each have an exit.
# Longest simple path: thread_entry -> cycle_b -> cycle_a -> cycle_d = 16 + 512 + 16 + 1000.
cyc = {
    "cycle_a": (base + 0x1000, 0x10),
    "cycle_b": (base + 0x2000, 0x200),
    "cycle_c": (base + 0x3000, 0x10),
    "cycle_d": (base + 0x4000, 0x3e8),
    # The same frame as cycle_d, so only the sorted order decides which one the report names.
    "cycle_e": (base + 0x4800, 0x3e8),
    # tail_n tail-calls tail_a, which calls tail_n. Longest from user_thread_entry:
    # user_thread_entry -> tail_z -> tail_n (tail) -> tail_a -> tail_x = 8 + 300 + 16 + 512.
    "tail_a": (base + 0x4900, 0x10),
    "tail_n": (base + 0x4a00, 0x8),
    "tail_x": (base + 0x4b00, 0x200),
    "tail_z": (base + 0x4c00, 0x12c),
}
# Eleven functions that all call each other: a walk that keeps no result under a cycle visits
# every one of their orderings and does not finish.
clique = [f"clique_{i}" for i in range(11)]
for i, name in enumerate(clique):
    cyc[name] = (base + 0x5000 + i * 0x1000, 0x8)
entries = [(thread, 0x10), (user, 0x8), (dispatch, 0x8), (body, 0x8)] + list(cyc.values())
syms = [(thread, 0x10, "T", "thread_entry"), (user, 0x8, "T", "user_thread_entry"),
        (dispatch, 0x8, "T", "exception_dispatch"), (body, 0x8, "T", "exception_body")]
syms_dem = list(syms)
for name, (addr, size) in cyc.items():
    syms.append((addr, size, "t", name))
    syms_dem.append((addr, size, "t", "kernel::" + name))
with open(os.path.join(work, "ss4.bin"), "wb") as f:
    for addr, size in entries:
        f.write(struct.pack("<Q", addr) + uleb(size))
for suffix, rows in (("syms4.txt", syms), ("syms-dem4.txt", syms_dem)):
    with open(os.path.join(work, suffix), "w") as f:
        for addr, size, kind, name in rows:
            f.write(f"{addr:016x} {size:016x} {kind} {name}\n")

cycle_edges = {"cycle_a": ("cycle_b", "cycle_d", "cycle_e"), "cycle_b": ("cycle_a", "cycle_c"),
               "tail_a": ("tail_n", "tail_x"), "tail_n": ("tail_a",), "tail_z": ("tail_n",)}
root_edges = {"thread_entry": ("cycle_a", "cycle_b", "clique_0"),
              "user_thread_entry": ("tail_a", "tail_z")}
cycle_edges.update({n: tuple(c for c in clique if c != n) for n in clique})
dis4 = []
for addr, name in roots:
    dis4.append(f"{addr:016x} <{name}>:")
    targets = root_edges.get(name, ())
    if not targets:
        dis4.append(f"{addr:016x}:      \tret")
    for target in targets:
        dis4.append(f"{addr:016x}:      \tbl\t{cyc[target][0]:#x} <{target}>")
    dis4.append("")
for name, (addr, size) in cyc.items():
    dis4.append(f"{addr:016x} <{name}>:")
    targets = cycle_edges.get(name, ())
    if not targets:
        dis4.append(f"{addr:016x}:      \tret")
    for target in targets:
        op = "b" if name == "tail_n" else "bl"
        dis4.append(f"{addr:016x}:      \t{op}\t{cyc[target][0]:#x} <{target}>")
    dis4.append("")
with open(os.path.join(work, "dis4.txt"), "w") as f:
    f.write("\n".join(dis4) + "\n")

dem4 = []
for addr, name in roots:
    dem4 += [f"{addr:016x} <{name}>:", ""]
for name, (addr, size) in cyc.items():
    dem4 += [f"{addr:016x} <kernel::{name}>:", ""]
with open(os.path.join(work, "dem4.txt"), "w") as f:
    f.write("\n".join(dem4) + "\n")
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

# Case 4: a cycle in the graph reports the longest path, and the report is identical under any
# PYTHONHASHSEED (nifeos/nife#5207).
first=""
for seed in 0 1 2 3 4 5 6 7 8 9; do
    out="$(PYTHONHASHSEED="$seed" ARCH=aarch64 SS="$work/ss4.bin" DIS="$work/dis4.txt" \
        DEM="$work/dem4.txt" SYMS="$work/syms4.txt" SYMS_DEM="$work/syms-dem4.txt" \
        REPORT=1 python3 "$work/gate.py")" || fail "case 4: --report exited non-zero under PYTHONHASHSEED=$seed"
    printf '%s\n' "$out" | grep -q 'deepest chain from thread_entry: 1544 bytes' \
        || fail "case 4: seed $seed did not report the longest path ($out)"
    printf '%s\n' "$out" | grep -q 'deepest chain from user_thread_entry: 836 bytes' \
        || fail "case 4: seed $seed did not report the longest path through a tail call ($out)"
    printf '%s\n' "$out" | grep -q 'kernel::cycle_d' \
        || fail "case 4: seed $seed did not name the cycle_d exit ($out)"
    printf '%s\n' "$out" | grep -q 'cycles cut at:' \
        || fail "case 4: seed $seed did not report the cut cycle ($out)"
    if [ -n "$first" ] && [ "$out" != "$first" ]; then
        fail "case 4: output changed under PYTHONHASHSEED=$seed"
    fi
    first="$out"
done

echo "stack-depth-check-selftest: ok"
