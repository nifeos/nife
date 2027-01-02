#!/usr/bin/env python3
"""helpers/round_trip_division.py <log>: read the log of the round-trip division boot.

    script/bench --riscv64 --release --extra-features round_trip_division,single_hart > log 2>&1
    helpers/round_trip_division.py log
    helpers/round_trip_division.py --selftest

Takes the log of the `round_trip_division` image (nifeos/nife#5611), from radon's console or from
`script/bench`, and prints Markdown: the cycles per tick at both ends of the boot, each row under
each switch variant, what the fences cost, what the `ctx_switch_el0` peer adds to the row after it,
the unit costs, and for the marked rows the intervals a round trip divides into.

It exits 1, naming what is missing, when a run, a row or `division: done` is absent, and when the
cycles per tick at the two ends differ by more than 0.1 percent.

Name: provisional, minted 2027-01-02 (UTC) by lane/5611-round-trip-division.

# BUGS

- It knows the boot's shape (`kernel/src/bench/division.rs`): a run or row added there and not here
  goes unchecked.
- Cycles an iteration come from the row's ticks and the mean of the two cycles-per-tick probes, so
  they hold only as far as the core's clock did between them.
"""

import contextlib
import io
import re
import statistics
import sys

VARIANTS = ("as_shipped", "full", "full_twice", "user_only")
ROWS = ("ipc_rtt", "call_reply", "ctx_switch", "ipc_rtt_el0", "call_reply_el0")
ONLY_AS_SHIPPED = ("null_system_call",)
BEHIND = "behind_the_yielder"
BEHIND_ROWS = ("ctx_switch", "ipc_rtt_el0")
MARKED_VARIANTS = ("as_shipped", "user_only")
MARKED_ROWS = ("ipc_rtt_el0", "call_reply_el0")
RUNS = 5
SHORT_RUNS = 3
ROUND_TRIPS = 4000
UNITS = (
    "empty",
    "interrupts_disable_restore",
    "tables_lock",
    "satp_rewrite",
    "fence_full",
    "fence_user_only",
    "mark_off",
    "mark_armed",
    "pages_touched",
    "pages_touched_after_fence",
)
CLOCK_TOLERANCE = 0.001

CYCLES_PER_TICK = re.compile(r"^bench-probe: cycles_per_tick \S+ \((\d+) cycles over (\d+) ticks")
SECTION = re.compile(r"^division: run=(\d+) variant=(\S+) marks=(on|off)$")
ROW = re.compile(r"^bench: (\S+) (\d+) (\d+)$")
EDGE = re.compile(r"^division-edge: (\S+) (\S+) (\d+) (\d+)$")
INSIDE = re.compile(r"^division-inside: (\d+) (\d+)$")
UNIT = re.compile(r"^division-unit: (\S+) (\d+) (\d+)$")


def parse(text):
    """The log's facts, as a dict. Lines it does not know are skipped."""
    log = {
        "clock": [],
        "rows": {},  # (variant, row) -> {run: ticks an iteration}
        "marked": {},  # (variant, row) -> {run: {"edges": {(from, to): cycles}, "inside", "marks"}}
        "units": {},  # name -> cycles a turn
        "user_only": True,
        "done": False,
    }
    section = None
    marked = None
    for line in text.replace("\r", "").split("\n"):
        line = line.rstrip()
        if m := CYCLES_PER_TICK.match(line):
            log["clock"].append(int(m[1]) / int(m[2]))
        elif m := SECTION.match(line):
            section = (int(m[1]), m[2], m[3])
            marked = None
        elif line == "division: user_only unavailable":
            log["user_only"] = False
        elif line == "division: done":
            log["done"] = True
        elif section and (m := ROW.match(line)):
            run, variant, marks = section
            if marks == "off":
                log["rows"].setdefault((variant, m[1]), {})[run] = int(m[2]) / int(m[3])
            else:
                runs = log["marked"].setdefault((variant, m[1]), {})
                marked = runs[run] = {"edges": {}, "inside": None, "marks": None}
        elif marked is not None and (m := EDGE.match(line)):
            marked["edges"][(m[1], m[2])] = int(m[3])
        elif marked is not None and (m := INSIDE.match(line)):
            marked["inside"], marked["marks"] = int(m[1]), int(m[2])
        elif m := UNIT.match(line):
            log["units"][m[1]] = int(m[2]) / int(m[3])
    return log


def variants(log):
    return [v for v in VARIANTS if v != "user_only" or log["user_only"]]


def missing(log):
    """Every run, row and line the boot should have printed and did not."""
    out = []
    if not log["done"]:
        out.append("division: done")
    if len(log["clock"]) < 2:
        out.append(f"cycles_per_tick at both ends (found {len(log['clock'])})")
    expected = []
    for variant in variants(log):
        rows = ROWS + (ONLY_AS_SHIPPED if variant == "as_shipped" else ())
        expected += [(variant, row, RUNS) for row in rows]
    expected += [(BEHIND, row, SHORT_RUNS) for row in BEHIND_ROWS]
    for variant, row, runs in expected:
        found = log["rows"].get((variant, row), {})
        out += [f"run {k} of {row} under {variant}" for k in range(runs) if k not in found]
    for variant in MARKED_VARIANTS:
        if variant not in variants(log):
            continue
        for row in MARKED_ROWS:
            found = log["marked"].get((variant, row), {})
            out += [
                f"marked run {k} of {row} under {variant}"
                for k in range(SHORT_RUNS)
                if k not in found or not found[k]["edges"] or found[k]["marks"] is None
            ]
    out += [f"unit cost {name}" for name in UNITS if name not in log["units"]]
    return out


def report(log):
    """Print the Markdown. The log has passed `missing`."""
    first, last = log["clock"][0], log["clock"][-1]
    per_tick = (first + last) / 2
    print("## Cycles per tick\n")
    print(f"First {first:.2f}, last {last:.2f}.\n")

    def cycles(variant, row):
        return [t * per_tick for t in log["rows"][(variant, row)].values()]

    def median(variant, row):
        return statistics.median(cycles(variant, row))

    print("## Rows, cycles an iteration\n")
    print("| row | variant | median | min | max |")
    print("|---|---|---|---|---|")
    for row in ROWS + ONLY_AS_SHIPPED:
        for variant in variants(log) + [BEHIND]:
            if (variant, row) in log["rows"]:
                v = cycles(variant, row)
                print(
                    f"| {row} | {variant} | {statistics.median(v):.1f} | {min(v):.1f} "
                    f"| {max(v):.1f} |"
                )

    print("\n## What the fences cost, cycles an iteration\n")
    print("| row | full_twice - full | full - user_only |")
    print("|---|---|---|")
    for row in ROWS:
        twice = median("full_twice", row) - median("full", row)
        spared = (
            f"{median('full', row) - median('user_only', row):.1f}"
            if log["user_only"]
            else "unavailable"
        )
        print(f"| {row} | {twice:.1f} | {spared} |")

    extra = median(BEHIND, "ipc_rtt_el0") - median("as_shipped", "ipc_rtt_el0")
    print("\n## The ctx_switch_el0 peer\n")
    print(
        f"`ipc_rtt_el0` behind the yielder less the same row as shipped: {extra:.1f} cycles a "
        "round trip, which the figures recorded before nifeos/nife#5619 carry too much."
    )

    empty = log["units"]["empty"]
    print("\n## Unit costs, cycles a turn less `empty`\n")
    print("| unit | cycles |")
    print("|---|---|")
    for name in UNITS:
        if name != "empty":
            print(f"| {name} | {log['units'][name] - empty:.2f} |")

    # What a mark adds beyond the `mark_off` check, which the unmarked row pays too.
    added = log["units"]["mark_armed"] - log["units"]["mark_off"]
    print("\n## Marked rows, cycles a round trip\n")
    print(
        "`REPLY` is the only operation that goes from `entry` straight to `exit`, so that pair is "
        "its interval, decoding and lookup included."
    )
    for variant in MARKED_VARIANTS:
        if variant not in variants(log):
            continue
        for row in MARKED_ROWS:
            runs = list(log["marked"][(variant, row)].values())
            marks = statistics.median(r["marks"] for r in runs) / ROUND_TRIPS
            # No interval holds the time between a mark's two counter reads.
            inside = statistics.median(r["inside"] for r in runs) / ROUND_TRIPS
            share = marks * added - inside
            pairs = sorted({pair for r in runs for pair in r["edges"]})
            interval = {
                pair: statistics.median(r["edges"].get(pair, 0) for r in runs) / ROUND_TRIPS
                for pair in pairs
            }
            total = sum(interval.values())
            shipping = sum(c for (_, to), c in interval.items() if to != "grant_installed")
            unmarked = median(variant, row)
            print(f"\n### {row}, {variant}\n")
            print(
                f"{marks:.2f} marks a round trip; the instrument's share of the marked sum is "
                f"{share:.1f} cycles.\n"
            )
            print("| from | to | cycles |")
            print("|---|---|---|")
            for source, to in pairs:
                print(f"| {source} | {to} | {interval[(source, to)]:.1f} |")
            print(f"\n- Sum: {total:.1f}, {100 * total / unmarked:.1f}% of {unmarked:.1f} unmarked.")
            print(
                f"- Sum without `grant_installed`: {shipping:.1f}, "
                f"{100 * shipping / unmarked:.1f}% of unmarked."
            )


def run(text):
    """The exit status for the log `text`, printing the report or what is wrong."""
    log = parse(text)
    absent = missing(log)
    if absent:
        for item in absent:
            print(f"round_trip_division: missing: {item}", file=sys.stderr)
        return 1
    first, last = log["clock"][0], log["clock"][-1]
    if abs(last - first) > CLOCK_TOLERANCE * first:
        print(
            f"round_trip_division: the clock moved: {first:.2f} cycles per tick at the start, "
            f"{last:.2f} at the end",
            file=sys.stderr,
        )
        return 1
    report(log)
    return 0


def fixture():
    """A short good log: every run and row once each, with round numbers."""
    clock = "bench-probe: cycles_per_tick 250.00 (25000000 cycles over 100000 ticks at cntfrq 4000000)"
    lines = ["bench: cntfrq 4000000", "division: asid_bits 16 trusted true", clock]
    unit_cycles = {"mark_off": 20000, "mark_armed": 400000}
    lines += [f"division-unit: {name} {unit_cycles.get(name, 100000)} 10000" for name in UNITS]

    def section(k, variant, marks, rows):
        lines.append(f"division: run={k} variant={variant} marks={marks}")
        for row in rows:
            ticks = 60000 if variant == BEHIND else 40000
            lines.append(f"bench: {row} {ticks} 5000")
            if marks == "on":
                lines.append("division-edge: entry exit 400000 4000")
                lines.append("division-edge: root_installed grant_installed 40000 4000")
                lines.append("division-inside: 80000 8000")

    for k in range(RUNS):
        for variant in VARIANTS:
            section(k, variant, "off", ROWS + (ONLY_AS_SHIPPED if variant == "as_shipped" else ()))
    for k in range(SHORT_RUNS):
        section(k, BEHIND, "off", BEHIND_ROWS)
    for k in range(SHORT_RUNS):
        for variant in MARKED_VARIANTS:
            section(k, variant, "on", MARKED_ROWS)
    lines += [clock, "division: done", "bench: done"]
    return "\r\n".join(lines) + "\r\n"


def selftest():
    good = fixture()
    moved_clock = good.split("division: done")[0].rsplit("25000000 cycles", 1)
    moved_clock = "25100000 cycles".join(moved_clock) + "division: done\nbench: done\n"
    cases = (
        # 2 marks a round trip at 40 - 2 cycles each, less 20 cycles inside them.
        ("a good log", good, 0, "Sum: 110.0, 5.5% of 2000.0 unmarked."),
        ("its share", good, 0, "share of the marked sum is 56.0 cycles."),
        (
            "a missing run",
            good.replace("run=4 variant=full marks", "run=9 variant=full marks"),
            1,
            "missing: run 4 of ipc_rtt under full",
        ),
        ("a clock that moved", moved_clock, 1, "the clock moved"),
    )
    failures = 0
    for name, text, status, expected in cases:
        captured = io.StringIO()
        with contextlib.redirect_stdout(captured), contextlib.redirect_stderr(captured):
            got = run(text)
        if got != status or expected not in captured.getvalue():
            print(
                f"round_trip_division selftest: {name}: exit {got}, wanted {status} with "
                f"{expected!r}\n{captured.getvalue()}",
                file=sys.stderr,
            )
            failures += 1
    if not failures:
        print(f"round_trip_division selftest: {len(cases)} cases pass")
    return 1 if failures else 0


def main(argv):
    if argv == ["--selftest"]:
        return selftest()
    if len(argv) != 1:
        print("usage: round_trip_division.py <log> | --selftest", file=sys.stderr)
        return 2
    with open(argv[0], "rb") as log:
        return run(log.read().decode(errors="replace"))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
