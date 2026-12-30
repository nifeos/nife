#!/usr/bin/env python3
"""results.py: read a jh7110_clock board-check log, fill in the results table, and judge it.

    results.py summarize <log>          # the filled results table, on stdout
    results.py check [--allow-model] <results.md>   # judge a filled table against its criteria
    results.py fill <results.md> <row> <value>      # set a row the person fills, in place
    results.py template                 # the empty table (results-template.md)
    results.py --selftest               # what this file promises, on synthetic logs

`summarize` keeps only `board-check:` records whose CRC-32 matches (the payload's console.rs writes
them), takes the last run in the log, and prints the table with every value and verdict filled in.
The `begin` record's format must be this file's FORMAT. Three rows are the person's to fill: how the
payload was loaded (R8), how the board came up before the run (R9), and the firmware answer when the
tree names none (R6 stays RECORDED either way). `fill` sets one of them.

`check` reads the values back out of a table, recomputes every verdict from them, and exits 1 when
a row fails, a judged row is blank, a verdict in the table disagrees with the recomputed one, or the
run was the QEMU model (unless --allow-model). A verdict is PASS or FAIL against the row's criterion,
or RECORDED for a row that answers a question rather than meeting a bar; a recorded row is never
blank-failed, since a rehearsal has no session facts to record.

Name: provisional.
"""

import os
import re
import sys
import zlib

FORMAT = 1
RECORD = re.compile(r"board-check: (.*) \*([0-9a-f]{8})$")
TEMPLATE_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), "results-template.md")
# Rows a person fills after the run, and the one row that only records.
RECORDED_ROWS = {"R6", "R8", "R9"}


def parse_log(text):
    """The verified records of the last run in `text`, the count of damaged ones in it, and what the
    boot script reported about the payload's source (`nife: payload came from ...`), if it said."""
    runs, damaged, came_from = [[]], 0, None
    for raw in text.split("\n"):
        line = raw.rstrip("\r")
        if "nife: payload came from " in line:
            came_from = line.rsplit(" ", 1)[-1].strip()
        at = line.find("board-check: ")
        if at < 0:
            continue
        match = RECORD.match(line[at:])
        if not match or zlib.crc32(match[1].encode()) & 0xFFFFFFFF != int(match[2], 16):
            damaged += 1
            continue
        payload = match[1]
        if payload.startswith("begin "):
            runs.append([])
        runs[-1].append(payload)
    return runs[-1], damaged, came_from


def fields(payload):
    """One record payload as (kind, {key: value}); tokens without `=` are dropped."""
    parts = payload.split()
    out = {}
    for token in parts[1:]:
        if "=" in token:
            key, value = token.split("=", 1)
            out[key] = value
    return parts[0], out


def integer(values, key):
    try:
        return int(values.get(key, ""), 0)
    except ValueError:
        return None


def extract(records):
    """The values the table judges, gathered from one run's records."""
    got = {
        "begin": {}, "board": {}, "firmware": {}, "windows": set(),
        "pmu": {}, "probe": {}, "bring_up": {}, "tear_down": {}, "gated": {},
        "readbacks": {}, "nogate": {}, "device": {}, "pll2": {},
        "rates_ok": 0, "rate_total": 0, "rate_raw_all": True,
        "plan_errors": 0, "refused": 0, "gated_short": 0, "access": 0,
        "complete": None,
    }
    for payload in records:
        kind, values = fields(payload)
        if kind == "begin":
            got["begin"] = values
        elif kind == "board":
            got["board"] = values
        elif kind == "firmware":
            got["firmware"] = values
        elif kind == "window":
            got["windows"].add(values.get("name", ""))
        elif kind == "pmu_power":
            got["pmu"][values.get("domain", "")] = values
        elif kind == "window_probe":
            got["probe"][values.get("domain", "")] = values
        elif kind == "bring_up":
            got["bring_up"][values.get("plan", "")] = values
        elif kind == "tear_down":
            got["tear_down"][values.get("plan", "")] = values
        elif kind == "gated_start":
            got["gated"][values.get("plan", "")] = values
            if integer(values, "done") != integer(values, "steps"):
                got["gated_short"] += 1
        elif kind == "readback":
            key = (values.get("plan", ""), values.get("after", ""))
            got["readbacks"].setdefault(key, []).append(values)
            if values.get("refused") == "1":
                got["refused"] += 1
        elif kind == "nogate":
            got["nogate"][(values.get("domain", ""), values.get("index", ""))] = values
        elif kind == "device_id":
            got["device"][values.get("device", "")] = values
        elif kind == "pll2":
            got["pll2"] = values
        elif kind in ("rate", "rate_error"):
            got["rate_total"] += 1
            if kind == "rate":
                got["rates_ok"] += 1
            if not all(k in values for k in ("word", "divider", "mux")):
                got["rate_raw_all"] = False
        elif kind == "plan_error":
            got["plan_errors"] += 1
        elif kind == "access":
            got["access"] += 1
        elif kind == "end":
            got["complete"] = values.get("complete")
    return got


def plan_value(got, plan, kind="bring_up"):
    """One plan's `steps=N was...=B readbacks=K ok=B` summary, or `missing`."""
    record = got[kind].get(plan)
    if record is None:
        return "missing"
    backs = got["readbacks"].get((plan, "bring_up" if kind == "bring_up" else "tear_down"), [])
    up = kind == "bring_up"
    ok = all(
        (b.get("enabled") == "1" if up else b.get("enabled") == "0")
        if b.get("kind") == "clock" else
        (b.get("deasserted") == "1" if up else b.get("deasserted") == "0")
        for b in backs if "refused" not in b
    ) and backs
    key = "was_already_up" if up else "was_already_down"
    return (f"steps={record.get('steps_taken', '?')} {key}={record.get(key, '?')} "
            f"readbacks={len(backs)} ok={1 if ok else 0}")


def readback_value(got, keys, after):
    """The combined readbacks of several (plan, after) groups as `records=K ok=B`."""
    backs = [b for key in keys for b in got["readbacks"].get((key, after), [])]
    up = after == "bring_up"
    ok = bool(backs) and all(
        (b.get("enabled") == "1" if up else b.get("enabled") == "0")
        if b.get("kind") == "clock" else
        (b.get("deasserted") == "1" if up else b.get("deasserted") == "0")
        for b in backs if "refused" not in b
    )
    return f"records={len(backs)} ok={1 if ok else 0}"


def values_for(got, dropped):
    """Every row's value cell, from the extracted run."""
    begin = got["begin"]
    values = {
        "R1": begin.get("crate_commit", "missing"),
        "R2": begin.get("model", "missing"),
        "R3": begin.get("git_commit", "missing"),
        "R4": f"hertz={begin.get('timebase_hertz', '?')} from_tree={begin.get('timebase_from_tree', '?')}",
        "R5": got["board"].get("compatible", "missing"),
        "R6": got["firmware"].get("value", "missing"),
        "R7": got["complete"] if got["complete"] is not None else "missing",
        "R8": got.get("came_from") or "_",
        "W1": f"{len(got['windows'])} windows",
        "P2": (f"nonzero={got['probe'].get('isp', {}).get('nonzero', '?')} "
               f"words={got['probe'].get('isp', {}).get('words', '?')}"),
        "P4": (f"nonzero={got['probe'].get('vout', {}).get('nonzero', '?')} "
               f"words={got['probe'].get('vout', {}).get('words', '?')}"),
        "G4": readback_value(got, ["gmac0_bring_up_1", "gmac0_bring_up_2"], "bring_up"),
        "G5": readback_value(got, ["gmac0_tear_down"], "tear_down"),
        "N1": " ".join(f"isp{i}={got['nogate'].get(('isp', str(i)), {}).get('bit31', '?')}"
                        for i in (0, 1, 7)),
        "N2": f"present={sum(1 for i in (0, 1, 2, 3, 4, 5, 7, 12) if ('isp', str(i)) in got['nogate'])}",
        "N3": f"vout1={got['nogate'].get(('vout', '1'), {}).get('bit31', '?')}",
        "N4": f"present={sum(1 for i in (0, 1, 2, 3) if ('vout', str(i)) in got['nogate'])}",
        "D1": got["device"].get("csi2rx", {}).get("value", "missing"),
        "D2": got["device"].get("dc8200", {}).get("value", "missing"),
        "T1": got["pll2"].get("hertz", "missing"),
        "T2": f"ok={got['rates_ok']} of {got['rate_total']}",
        "T3": f"records={got['rate_total']} raw={1 if got['rate_raw_all'] and got['rate_total'] else 0} clock_rate_probe={begin.get('clock_rate_probe', '0')}",
        "E1": f"plan_errors={got['plan_errors']}",
        "E2": f"refused={got['refused']} gated_short={got['gated_short']}",
        "A1": f"writes={got['access']} dropped={dropped}",
    }
    for domain, row in (("isp", "P1"), ("vout", "P3")):
        rec = got["pmu"].get(domain)
        values[row] = ("missing" if rec is None else
                       f"on={1 if integer(rec, 'after') is not None and integer(rec, 'after') & integer(rec, 'mask') else 0} "
                       f"before={rec.get('before', '?')} after={rec.get('after', '?')} sequence={rec.get('sequence', '?')}")
    values["G1"] = plan_value(got, "gmac0_bring_up_1")
    values["G2"] = plan_value(got, "gmac0_tear_down", "tear_down")
    values["G3"] = plan_value(got, "gmac0_bring_up_2")
    values["S1"] = plan_value(got, "sd0_bring_up")
    values["S2"] = plan_value(got, "sd1_bring_up")
    values["S3"] = plan_value(got, "pcie_bring_up")
    values["I1"] = plan_value(got, "isp_system_bring_up_1")
    values["I2"] = plan_value(got, "vout_system_bring_up_1")
    values["I3"] = plan_value(got, "csi_receiver_bring_up_1")
    values["I4"] = plan_value(got, "display_controller_bring_up_1")
    values["I5"] = plan_value(got, "csi_receiver_tear_down", "tear_down")
    values["I6"] = plan_value(got, "isp_system_tear_down", "tear_down")
    values["I7"] = plan_value(got, "display_controller_tear_down", "tear_down")
    values["I8"] = plan_value(got, "vout_system_tear_down", "tear_down")
    values["I9"] = plan_value(got, "isp_system_bring_up_2")
    values["I10"] = plan_value(got, "vout_system_bring_up_2")
    values["I11"] = plan_value(got, "csi_receiver_bring_up_2")
    values["I12"] = plan_value(got, "display_controller_bring_up_2")
    return values


def kv(text):
    return dict(re.findall(r"(\w+)=([^\s]+)", text))


def verdict(row, value, allow_model):
    """PASS, FAIL or RECORDED for one row's value cell."""
    if row in ("R8", "R9"):
        return "RECORDED"
    if row in RECORDED_ROWS:
        return "RECORDED" if value not in ("", "_", "missing") else "FAIL"
    pairs = kv(value)
    def need(**want):
        return all(str(pairs.get(k)) == str(v) for k, v in want.items())
    def at_least(key, bound):
        try:
            return int(str(pairs.get(key)), 0) >= bound
        except (TypeError, ValueError):
            return False
    hex40 = re.fullmatch(r"[0-9a-f]{40}", value or "") is not None
    checks = {
        "R1": lambda: hex40,
        "R2": lambda: value == "0" or (allow_model and value == "1"),
        "R3": lambda: hex40,
        "R4": lambda: need(from_tree=1),
        "R5": lambda: value not in ("", "_", "unknown", "missing"),
        "R7": lambda: value == "1",
        "W1": lambda: bool(value and value[0].isdigit() and int(value.split()[0]) >= 9),
        "P1": lambda: need(on=1),
        "P2": lambda: at_least("nonzero", 1),
        "P3": lambda: need(on=1),
        "P4": lambda: at_least("nonzero", 1),
        "G1": lambda: need(steps=8, was_already_up=0),
        "G2": lambda: need(steps=8, was_already_down=0),
        "G3": lambda: need(steps=8, was_already_up=0),
        "G4": lambda: need(records=16, ok=1),
        "G5": lambda: need(records=8, ok=1),
        "S1": lambda: need(steps=3, was_already_up=0, readbacks=3, ok=1),
        "S2": lambda: need(steps=3, was_already_up=0, readbacks=3, ok=1),
        "S3": lambda: need(steps=2, was_already_up=0, readbacks=2, ok=1),
        "I1": lambda: need(steps=6, was_already_up=0, readbacks=6, ok=1),
        "I2": lambda: need(steps=7, was_already_up=0, readbacks=7, ok=1),
        "I3": lambda: need(steps=11, was_already_up=0, readbacks=11, ok=1),
        "I4": lambda: need(steps=8, was_already_up=0, readbacks=8, ok=1),
        "I5": lambda: need(steps=11, was_already_down=0, readbacks=11, ok=1),
        "I6": lambda: need(steps=5, was_already_down=0, readbacks=5, ok=1),
        "I7": lambda: need(steps=8, was_already_down=0, readbacks=8, ok=1),
        "I8": lambda: need(steps=7, was_already_down=0, readbacks=7, ok=1),
        "I9": lambda: need(steps=6, was_already_up=0, readbacks=6, ok=1),
        "I10": lambda: need(steps=7, was_already_up=0, readbacks=7, ok=1),
        "I11": lambda: need(steps=11, was_already_up=0, readbacks=11, ok=1),
        "I12": lambda: need(steps=8, was_already_up=0, readbacks=8, ok=1),
        "N1": lambda: need(isp0=0, isp1=0, isp7=0),
        "N2": lambda: need(present=8),
        "N3": lambda: need(vout1=0),
        "N4": lambda: need(present=4),
        "D1": lambda: device_word_ok(value),
        "D2": lambda: device_word_ok(value),
        "T1": lambda: (int(value) > 0) if re.fullmatch(r"\d+", value or "") else False,
        "T2": lambda: at_least("ok", 3),
        "T3": lambda: need(raw=1) and str(pairs.get("records")) == ("16" if pairs.get("clock_rate_probe") == "1" else "14"),
        "E1": lambda: need(plan_errors=0),
        "E2": lambda: need(refused=0, gated_short=0),
        "A1": lambda: at_least("writes", 1),
    }
    rule = checks.get(row)
    if rule is None:
        return "FAIL"
    return "PASS" if rule() else "FAIL"


def device_word_ok(value):
    try:
        word = int(value, 0)
    except (TypeError, ValueError):
        return False
    return word != 0 and word != 0xFFFFFFFF


def parse_table(text):
    """A results table as {row id: (measure, value, criterion, verdict)}."""
    rows = {}
    for line in text.split("\n"):
        if not line.startswith("|"):
            continue
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if len(cells) != 5 or cells[0] in ("id", "---") or set(cells[0]) <= {"-", " "}:
            continue
        rows[cells[0]] = (cells[1], cells[2], cells[3], cells[4])
    return rows


def template_rows():
    with open(TEMPLATE_PATH) as handle:
        rows = parse_table(handle.read())
    return rows


def render(got, dropped):
    """The filled table for one extracted run, with verdicts judged allowing the model."""
    rows = template_rows()
    values = values_for(got, dropped)
    out = ["| id | measure | value | criterion | verdict |",
           "|---|---|---|---|---|"]
    for row in rows:
        measure, _, criterion, _ = rows[row]
        value = values.get(row, "_")
        out.append(f"| {row} | {measure} | {value} | {criterion} | {verdict(row, value, True)} |")
    return "\n".join(out) + "\n"


def summarize(text):
    records, dropped, came_from = parse_log(text)
    got = extract(records)
    got["came_from"] = came_from
    if got["begin"].get("format") != str(FORMAT):
        raise ValueError(f"begin format is {got['begin'].get('format')!r}, this checker wants {FORMAT}")
    return "# jh7110_clock board check: results\n\n" + render(got, dropped)


def check(text, allow_model=False):
    """Every row of a filled table against its criterion; a list of failures (empty is clean)."""
    rows = parse_table(text)
    failures = []
    for row, (_, value, _, said) in rows.items():
        if value in ("", "_") and row not in ("R8", "R9"):
            failures.append(f"{row}: blank value")
            continue
        want = verdict(row, value, allow_model)
        if want == "FAIL":
            failures.append(f"{row}: value {value!r} fails its criterion")
        elif said != want:
            failures.append(f"{row}: verdict says {said!r}, recomputed {want!r}")
    return failures


def fill(text, row, value):
    """Set one row's value in place, and its verdict to the recomputed one."""
    lines = text.split("\n")
    for at, line in enumerate(lines):
        if line.startswith(f"| {row} |"):
            cells = [c.strip() for c in line.strip().strip("|").split("|")]
            cells[2] = value
            cells[4] = verdict(row, value, True)
            lines[at] = "| " + " | ".join(cells) + " |"
            return "\n".join(lines)
    raise ValueError(f"no row {row}")


def record_line(payload):
    return f"board-check: {payload} *{zlib.crc32(payload.encode()) & 0xFFFFFFFF:08x}"


def synthetic_log(model=0, steps_taken=8, clock_rate_probe=0):
    """A complete passing run, as payloads the checker accepts."""
    out = [
        f"begin format={FORMAT} model={model} clock_rate_probe={clock_rate_probe} crate_commit={'a' * 40} git_commit={'b' * 40} "
        "hart=0 device_tree=0x80000000 tree_parsed=1 timebase_hertz=10000000 timebase_from_tree=1",
        "board model=StarFive_VisionFive_2 compatible=starfive,visionfive-2-v1.3b",
        "firmware value=unknown",
    ]
    out += [f"window name={n} base=0x10000000 size=0x10000 source=fallback"
            for n in ("sys", "aon", "stg", "isp", "vout", "pmu", "syscon", "csi2rx", "dc8200")]
    out.append("pmu_power domain=isp mask=0x20 before=0x00000000 after=0x00000020 polls=3 sequence=ran on=1")
    out.append("window_probe domain=isp words=14 nonzero=9 first=0x00000001")
    out.append("pmu_power domain=vout mask=0x10 before=0x00000010 after=0x00000010 polls=0 sequence=already_on on=1")
    out.append("window_probe domain=vout words=18 nonzero=12 first=0x80000001")

    def gated(plan, window, steps):
        out.append(f"gated_start plan={plan} window={window} steps={steps} done={steps}")
        out.append(f"access plan={plan} window={window} op=write offset=0x0 value=0x00000001")

    def readbacks(plan, after, clocks, resets):
        for i in clocks:
            state = "1" if after == "bring_up" else "0"
            out.append(f"readback plan={plan} after={after} kind=clock index={i} "
                       f"word=0x80000001 enabled={state} divider=1 mux=0")
        for i in resets:
            state = "1" if after == "bring_up" else "0"
            out.append(f"readback plan={plan} after={after} kind=reset_status index={i} "
                       f"word=0xffffffff assert=0x00000000 deasserted={state}")

    def bring(plan, steps, clocks, resets, already=0, taken=None):
        out.append(f"bring_up plan={plan} plan_steps={steps} steps_taken={taken if taken is not None else steps} "
                   f"was_already_up={already}")
        readbacks(plan, "bring_up", clocks, resets)

    gated("gmac0_bring_up_1", "mixed", 8)
    bring("gmac0_bring_up_1", 8, [108, 109, 111, 2, 3, 5], [0, 1], taken=steps_taken)
    out.append("access plan=gmac0_bring_up_1 window=sys op=write offset=0x1b0 value=0x80000001")
    out.append("tear_down plan=gmac0_tear_down plan_steps=8 steps_taken=8 was_already_down=0")
    readbacks("gmac0_tear_down", "tear_down", [108, 109, 111, 2, 3, 5], [0, 1])
    bring("gmac0_bring_up_2", 8, [108, 109, 111, 2, 3, 5], [0, 1])
    def down(plan, steps, clocks, resets):
        out.append(f"tear_down plan={plan} plan_steps={steps} steps_taken={steps} "
                   "was_already_down=0")
        readbacks(plan, "tear_down", clocks, resets)

    for plan, steps, clocks, resets in [
        ("sd0_bring_up", 3, [40, 41], [60]),
        ("sd1_bring_up", 3, [43, 44], [61]),
        ("pcie_bring_up", 2, [150], [100]),
        ("isp_system_bring_up_1", 6, [30, 31, 32], [40, 41, 42]),
        ("vout_system_bring_up_1", 7, [33, 34, 35, 36, 37], [43, 44]),
        ("csi_receiver_bring_up_1", 11, [6, 8, 9, 10, 11], [0, 1, 2, 3, 4, 5]),
        ("display_controller_bring_up_1", 8, [4, 5, 6, 7, 8], [8, 10, 11]),
    ]:
        gated(plan, "sys", steps)
        bring(plan, steps, clocks, resets)
    for plan, steps, clocks, resets in [
        ("csi_receiver_tear_down", 11, [6, 8, 9, 10, 11], [0, 1, 2, 3, 4, 5]),
        ("isp_system_tear_down", 5, [30, 31, 32], [41, 42]),
        ("display_controller_tear_down", 8, [4, 5, 6, 7, 8], [8, 10, 11]),
        ("vout_system_tear_down", 7, [33, 34, 35, 36, 37], [43, 44]),
    ]:
        down(plan, steps, clocks, resets)
    for plan, steps, clocks, resets in [
        ("isp_system_bring_up_2", 6, [30, 31, 32], [40, 41, 42]),
        ("vout_system_bring_up_2", 7, [33, 34, 35, 36, 37], [43, 44]),
        ("csi_receiver_bring_up_2", 11, [6, 8, 9, 10, 11], [0, 1, 2, 3, 4, 5]),
        ("display_controller_bring_up_2", 8, [4, 5, 6, 7, 8], [8, 10, 11]),
    ]:
        gated(plan, "sys", steps)
        bring(plan, steps, clocks, resets)
    out += [f"nogate domain=isp index={i} word=0x00000001 bit31=0" for i in (0, 1, 2, 3, 4, 5, 7, 12)]
    out += [f"nogate domain=vout index={i} word=0x00000001 bit31=0" for i in (0, 1, 2, 3)]
    out.append("device_id device=csi2rx offset=0x0 value=0x19800001")
    out.append("device_id device=dc8200 offset=0x0 value=0x29400001")
    out.append("pll2 word_2c=0x000b8000 word_30=0x00000000 word_34=0x00000002 hertz=1188000000 base=0x13030000")
    out += [f"rate clock=sys{i} index={i} word=0x80000001 divider=1 mux=0 enabled=1 hertz=594000000"
            for i in (5, 6, 7, 8, 9, 11)]
    out += [f"rate clock=isp{i} index={i} word=0x80000001 divider=1 mux=0 enabled=1 hertz=594000000"
            for i in (0, 1, 6, 8)]
    out += [f"rate clock=vout{i} index={i} word=0x80000001 divider=1 mux=0 enabled=1 hertz=594000000"
            for i in (0, 1, 4, 5)]
    out.append("end complete=1")
    return "\n".join(record_line(p) for p in out) + "\n"


def selftest():
    clean = summarize(synthetic_log())
    for row in ("R8", "R9"):
        clean = fill(clean, row, "synthetic")
    failures = check(clean)
    assert not failures, failures
    # A damaged line is dropped, not misread, and the run still judges clean.
    lines = synthetic_log().split("\n")
    for at, line in enumerate(lines):
        if "access" in line:
            lines[at] = line[:-1] + ("0" if line[-1] != "0" else "1")
            break
    judged = summarize("\n".join(lines))
    assert "dropped=1" in judged, judged
    # The model passes only with --allow-model.
    modeled = fill(fill(summarize(synthetic_log(model=1)), "R8", "synthetic"), "R9", "synthetic")
    assert check(modeled), "model log passed without --allow-model"
    assert not check(modeled, allow_model=True)
    # A wrong step count fails its row.
    short = fill(fill(summarize(synthetic_log(steps_taken=7)), "R8", "synthetic"), "R9", "synthetic")
    assert any(f.startswith("G1") for f in check(short)), check(short)
    # A clock_rate_probe build prices two more SYS clocks and prints the identification words;
    # the checker requires the 16 records and ignores the id_word records.
    unextended = fill(fill(summarize(synthetic_log(clock_rate_probe=1)), "R8", "synthetic"), "R9", "synthetic")
    assert any(f.startswith("T3") for f in check(unextended)), check(unextended)
    lines = synthetic_log(clock_rate_probe=1).split("\n")
    extra = [
        record_line("rate clock=sys4 index=4 word=0x80000001 divider=1 mux=0 enabled=1 hertz=594000000"),
        record_line("rate clock=sys121 index=121 word=0x80000001 divider=1 mux=0 enabled=1 hertz=594000000"),
        record_line("id_word device=dc8200 register=chip_model offset=0x20 value=0x00000000"),
    ]
    at = next(i for i, line in enumerate(lines) if "end complete=1" in line)
    lines[at:at] = extra
    measured = fill(fill(summarize("\n".join(lines)), "R8", "synthetic"), "R9", "synthetic")
    assert not check(measured), check(measured)
    # The template file and this checker agree on the row ids.
    assert set(template_rows()) == {r for r in (
        "R1 R2 R3 R4 R5 R6 R7 R8 R9 W1 P1 P2 P3 P4 G1 G2 G3 G4 G5 S1 S2 S3 I1 I2 I3 I4 "
        "I5 I6 I7 I8 I9 I10 I11 I12 N1 N2 N3 N4 D1 D2 T1 T2 T3 E1 E2 A1".split())}


def main(argv):
    if argv[:1] == ["summarize"] and len(argv) == 2:
        with open(argv[1]) as handle:
            sys.stdout.write(summarize(handle.read()))
        return 0
    if argv[:1] == ["check"]:
        allow = "--allow-model" in argv
        paths = [a for a in argv[1:] if a != "--allow-model"]
        if len(paths) != 1:
            return usage()
        with open(paths[0]) as handle:
            failures = check(handle.read(), allow_model=allow)
        for failure in failures:
            print(failure, file=sys.stderr)
        return 1 if failures else 0
    if argv[:1] == ["fill"] and len(argv) == 4:
        _, path, row, value = argv
        with open(path) as handle:
            text = fill(handle.read(), row, value)
        with open(path, "w") as handle:
            handle.write(text)
        return 0
    if argv == ["template"]:
        with open(TEMPLATE_PATH) as handle:
            sys.stdout.write(handle.read())
        return 0
    if argv == ["--selftest"]:
        selftest()
        print("selftest ok")
        return 0
    return usage()


def usage():
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
