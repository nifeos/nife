"""Classify a census's survivors by mutation shape and by what their triage row claims, and count the real holes.

Part 1 of the proposal nifeos/record:design/roadmap/0954-a-survivor-accepted-once-is-not-accepted-forever.md
(milestone number provisional, minted by the integrator when the proposal is promoted). A census
counts every missed mutant alike, but most are mutants no test can kill: an OR swapped for an
exclusive OR over operands that share no bit, a value shifted by zero or zero shifted. The number
that matters is the real holes, the survivors that no algebraic argument answers. This script
computes it from the census's survivor list and the triage file, so the number can be regenerated.

    python3 helpers/mutation_real_holes.py write [--census DATE] [--record DIR]  # regenerate the two committed outputs
    python3 helpers/mutation_real_holes.py check [--census DATE] [--record DIR]  # fail when they differ from a regeneration
    python3 helpers/mutation_real_holes.py --selftest              # fixtures only; script/lint

Inputs are the ones vendor/crate-workflows/helpers/mutation_ledger.py reads, under its key and rename table: the committed
survivor list notes/project-metrics/mutation-survivors/DATE.csv.gz (default: the newest) and
notes/project-metrics/mutation-triage.csv. Outputs: notes/project-metrics/mutation-survivor-classes.csv
(one row per survivor key) and `nifeos/record:notes/mutation-testing/survivor-classification.md` (the per-crate
table). The record page is read at the commit basalt pins through `helpers/record_root.py`; `--record DIR`
names a checkout of `nifeos/record` to write or compare it in.

THE SHAPE comes from the mutation text alone: `replace | with ^` is an `or_xor` swap, `replace << with
>>` or the reverse is a `shift`, and so on. Text cannot say whether the operands share a bit or the
shift is by zero, so a shape is evidence and a row's reason is the claim. The class of a survivor:

- `noise`: the shape is `or_xor` or a zero `shift`, and its row is `equivalent` with a reason that
  states the argument (disjoint or distinct bits, no shared bit, a shift of `1 << 0` or by zero).
- `noise_unargued`: the same shapes with an `equivalent` row whose reason does not state it. Counted
  as noise, flagged for a better reason.
- `algebraic`: any other `equivalent` row whose reason names no caller and no harness.
- `caller`: an `equivalent` row whose reason rests on today's callers (a bound or case no caller reaches).
- `harness`: an `equivalent` row whose reason rests on this test harness (a release-only guard, a
  register or a path no host test observes). The proposal calls this a gap with a better name.
- `gap`: a `gap` row.
- `stale_killed`: a `killed` row for a mutant the census just showed alive.
- `unrowed`: no row, and a shape that is not `or_xor` or a shift.
- `unrowed_noise_candidate`: no row, and shape `or_xor` or shift. Not counted as a real hole, because
  the shape is likely noise, and not counted as noise, because nobody has argued it.

REAL HOLES = gap + stale_killed + unrowed + caller + harness. The upper bound adds
unrowed_noise_candidate. `copied` is a flag, not a class: a row's reason text appears under more than
one crate, it cites a `crates/<other>` path, or it names an ALL_CAPS constant that its own crate's
source never mentions, so the reason was written for another crate and nobody has read it against
this one.

A survivor of a crate that is no longer a package in the tree (through the rename table) is left
out of both outputs and counted by crate under the table. The census is a dated measurement, and
the tree no longer holds the crate's code, which moved to its own repository or was deleted; its
triage rows go with it (`mutation_ledger.py orphans`).

BUGS

- A crate renamed without a row in the rename table reads as departed, and its survivors leave the
  table. The left-out line names it, and `mutation_ledger.py orphans` refuses its stranded triage
  rows.
- The caller and harness classes of a row whose `kind` is still `unclassified` come from keywords in
  the reason (CALLER_WORDS, HARNESS_WORDS). A reason that rests on callers without one of those words
  reads as `algebraic`. A row with a verified `kind` (`algebraic` or `caller`) never reads the
  keywords, and a harness-only claim is a `gap` row. The `unclassified` column counts the survivors
  still on the keywords; the crate lanes of part 5 bring it to zero, and then the keywords go.
- The shape of a row with no line number is the operator alone, so a `<<` with a nonzero shift reads
  as a noise shape until its row's reason says otherwise.
- Counts are mutants (the snapshot's `count`), not keys, so a key with four mutants weighs four.
"""

import collections
import csv
import gzip
import io
import pathlib
import re
import subprocess
import sys
import tarfile
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "vendor/crate-workflows/helpers"))
import mutation_ledger as mi  # noqa: E402
import qualified_paths  # noqa: E402
import record_root  # noqa: E402

SETTINGS = mi.load_settings(pathlib.Path(__file__).resolve().parents[1] / "notes/project-metrics/mutation-ledger.toml")
SURVIVORS = pathlib.Path("notes/project-metrics/mutation-survivors")
TRIAGE = pathlib.Path("notes/project-metrics/mutation-triage.csv")
RENAMES = pathlib.Path("notes/project-metrics/mutation-census-renames.csv")
CLASSES_CSV = pathlib.Path("notes/project-metrics/mutation-survivor-classes.csv")
REPORT_MD = pathlib.Path("notes/mutation-testing/survivor-classification.md")


def report_path(record=None):
    """Where the per-crate table lives: the `--record` checkout, or the record at its pin."""
    if record is not None:
        return pathlib.Path(record) / REPORT_MD
    if record_root.here(record_root.work_tree()):
        return REPORT_MD
    return pathlib.Path(record_root.path("notes", "mutation-testing",
                                         "survivor-classification.md"))

FIELDS = ["crate", "function", "mutation", "count", "shape", "disposition", "kind", "class", "copied"]
REAL = ("gap", "stale_killed", "unrowed", "caller", "harness")
CLASSES = ("noise", "noise_unargued", "algebraic", "caller", "harness", "gap", "stale_killed",
           "unrowed", "unrowed_noise_candidate")

# A reason that states the argument for a noise shape.
NOISE_ARGUMENT = re.compile(
    r"disjoint|distinct|share no bit|shares no bit|do not overlap|no bit in common|single bit|"
    r"<< ?0\b|by zero|>> ?0\b|zero shift|0b00 << 6", re.I)
CALLER_WORDS = re.compile(
    r"\bno caller|\bevery caller|\ball callers|\bcallers? (?:never|only|always|pass)|\bnever called|"
    r"\bno call site|\bevery call site|\bonly called|\bthe only caller|\bon every entry", re.I)
HARNESS_WORDS = re.compile(
    r"debug_assert|release-only|release build|\bin release\b|host test|no host test|\bharness\b|"
    r"real tty|real hardware|only on hardware|hardware only|\bwatchdog\b", re.I)
OTHER_CRATE = re.compile(r"crates/([a-z0-9_]+)")
# An ALL_CAPS name in a reason: a constant the reason's author read in some crate's source.
CONSTANT = re.compile(r"\b[A-Z][A-Z0-9]*_[A-Z0-9_]+\b|\b[A-Z]{4,}\b")


def shape(mutation):
    """The mutation's operator family, from its text alone."""
    m = re.match(r"replace (\S+) with (\S+)$", mutation)
    if m:
        a, b = m.groups()
        if {a, b} == {"|", "^"}:
            return "or_xor"
        if {a, b} == {"<<", ">>"}:
            return "shift"
        if a in ("&", "|", "^") or b in ("&", "|", "^"):
            return "bitwise"
        if a in ("<", ">", "<=", ">=", "==", "!=") and b in ("<", ">", "<=", ">=", "==", "!="):
            return "comparison"
        if a in ("&&", "||") and b in ("&&", "||"):
            return "logic"
        if re.fullmatch(r"[-+*/%]=?", a) and re.fullmatch(r"[-+*/%]=?", b):
            return "arithmetic"
    return "other"


def classify_one(shp, row, rows_for_noise=True):
    """(class, reason_text) for one survivor given its triage row or None."""
    noise_shape = shp in ("or_xor", "shift")
    if row is None:
        return ("unrowed_noise_candidate" if noise_shape else "unrowed"), ""
    disposition, reason, kind = row[0], row[1], getattr(row, "kind", "")
    if disposition == "gap":
        return "gap", reason
    if disposition == "killed":
        return "stale_killed", reason
    # A kind someone verified (part 2's `kind` column) decides; the keywords below only read the
    # rows nobody has classified yet.
    if kind == "caller":
        return "caller", reason
    if kind == "algebraic":
        return ("noise" if noise_shape and NOISE_ARGUMENT.search(reason) else "algebraic"), reason
    if HARNESS_WORDS.search(reason):
        return "harness", reason
    # A stated disjoint-bits or zero-shift argument is algebra even when it mentions callers.
    if noise_shape and NOISE_ARGUMENT.search(reason):
        return "noise", reason
    if CALLER_WORDS.search(reason):
        return "caller", reason
    if noise_shape:
        return "noise_unargued", reason
    return "algebraic", reason


def normal(reason):
    """A reason with its dates, run numbers and hashes removed, so two copies compare equal."""
    return re.sub(r"\b\d[\d-]*\b|\b[0-9a-f]{8,}\b", "#", reason).strip().lower()


def load(census=None, root="."):
    root = pathlib.Path(root)
    chain = mi.load_renames(root / RENAMES)
    triage = mi.read_triage(root / TRIAGE, chain, home=SETTINGS.home, home_forms=SETTINGS.home_forms)
    if census is None:
        path = sorted((root / SURVIVORS).glob("*.csv.gz"))[-1]
    else:
        path = root / SURVIVORS / f"{census}.csv.gz"
    meta, raw = mi.read_snapshot(path)
    merged = collections.Counter()
    for (crate, function, mutation), n in raw.items():
        merged[(mi.resolve(crate, chain), function, mutation)] += n
    return meta, merged, triage


def departed(merged, root):
    """(kept, gone): `merged` split by whether the survivor's crate is still a package under `root`.

    `kept` holds the keys of present crates; `gone` counts the survivors of the others by crate.
    `merged` keys are already resolved through the rename table, so a renamed crate stays.
    """
    root = pathlib.Path(root)
    kept, gone = collections.Counter(), collections.Counter()
    for key, n in merged.items():
        name = key[0].split("::")[0]
        if mi.is_package(name, root):
            kept[key] = n
        else:
            gone[name] += n
    return kept, gone


def crate_source(crate, root):
    """All Rust source text of a crate, or None when the tree has no such package."""
    root = pathlib.Path(root)
    name = crate.split("::")[0]
    for d in [root / name, *root.glob(f"*/{name}")]:
        if (d / "Cargo.toml").is_file() and (d / "src").is_dir():
            return "\n".join(p.read_text(errors="replace") for p in sorted(d.rglob("*.rs")))
    return None


def classify(merged, triage, root=None):
    """Rows of FIELDS values for every survivor key, sorted. With `root`, a reason that names a
    constant its own crate's source never mentions is flagged copied, since that is a reason
    written for another crate."""
    sources = {}
    crates_of = collections.defaultdict(set)
    for (crate, _f, _m), row in triage.items():
        reason = row[1]
        crates_of[normal(reason)].add(crate)
    out = []
    for (crate, function, mutation), n in sorted(merged.items()):
        shp = shape(mutation)
        row = triage.get((crate, function, mutation))
        cls, reason = classify_one(shp, row)
        copied = ""
        if row and row[0] == "equivalent":
            cited = {c for c in OTHER_CRATE.findall(reason) if c != crate}
            if len(crates_of[normal(reason)]) > 1 or cited:
                copied = "yes"
            elif root is not None:
                if crate not in sources:
                    sources[crate] = crate_source(crate, root)
                src = sources[crate]
                if src is not None and any(c not in src for c in set(CONSTANT.findall(reason))):
                    copied = "yes"
        out.append([crate, function, mutation, n, shp, row[0] if row else "none",
                    getattr(row, "kind", "") if row else "", cls, copied])
    return out


def per_crate(rows):
    t = collections.defaultdict(collections.Counter)
    for crate, _f, _m, n, _s, _d, kind, cls, copied in rows:
        t[crate]["missed"] += n
        t[crate][cls] += n
        if copied:
            t[crate]["copied"] += n
        if kind == "unclassified":
            t[crate]["unclassified"] += n
    return t


def real(counter):
    return sum(counter[c] for c in REAL)


def real_holes_from_shards(dirs, root="."):
    """crate (resolved) -> real-hole count, from one census's own shard directories.

    script/mutation-census --add calls this as it records a census, so the record carries each
    census's real holes beside its counts, read against the triage file of the recording day. The
    outcome files hold the census's own missed mutants; a timeout is the companion proposal's
    survivor and is not read here.
    """
    root = pathlib.Path(root)
    chain = mi.load_renames(root / RENAMES)
    triage = mi.read_triage(root / TRIAGE, chain, home=SETTINGS.home, home_forms=SETTINGS.home_forms)
    counts = mi.counts(mi.read_shards(dirs, by_module=SETTINGS.by_module), chain)
    return {crate: real(c) for crate, c in per_crate(classify(counts, triage)).items()}


def render_csv(rows):
    buf = io.StringIO()
    w = csv.writer(buf, lineterminator="\n")
    w.writerow(FIELDS)
    w.writerows(rows)
    return buf.getvalue()


def render_report(meta, rows, gone=None):
    t = per_crate(rows)
    total = collections.Counter()
    for c in t.values():
        total.update(c)
    head = ["crate", "missed", "noise", "algebraic", "caller", "harness", "gap", "stale killed",
            "unrowed", "unrowed noise?", "real holes", "unclassified", "copied"]

    def line(name, c):
        return "| " + " | ".join(str(x) for x in [
            name, c["missed"], c["noise"] + c["noise_unargued"], c["algebraic"], c["caller"],
            c["harness"], c["gap"], c["stale_killed"], c["unrowed"], c["unrowed_noise_candidate"],
            real(c), c["unclassified"], c["copied"]]) + " |"

    held = " in the crates this tree holds" if gone else ""
    lines = [
        "# Survivor classification: real holes per crate",
        "",
        f"The census of {meta['census']} (run {meta['run']}) has {total['missed']} missed mutants{held}. "
        f"{real(total)} are real holes and at most {real(total) + total['unrowed_noise_candidate']} "
        "if every unrowed or-versus-xor and shift candidate turns out to be a hole.",
        "",
        "This page is generated by `python3 helpers/mutation_real_holes.py write`, and `script/lint` "
        "fails when it differs from a regeneration. The classes, and what counts as a real hole, are "
        "in that script's docstring. The per-survivor rows are in "
        "`notes/project-metrics/mutation-survivor-classes.csv`.",
        "",
        "| " + " | ".join(head) + " |",
        "|" + "---|" * len(head),
    ]
    for crate in sorted(t, key=lambda k: (-real(t[k]), -t[k]["missed"], k)):
        lines.append(line(crate, t[crate]))
    lines.append(line("**all**", total))
    lines.append("")
    if gone:
        names = ", ".join(f"`{c}` ({n})" for c, n in sorted(gone.items()))
        lines += [
            f"The census also counts {sum(gone.values())} missed mutants in crates that are no longer "
            "packages in this tree, left out above because the tree no longer holds their code: "
            f"{names}.",
            "",
        ]
    lines += [
        "`noise` is the count of survivors whose operator is an or-versus-xor swap or a shift and whose "
        "row argues disjoint bits or a zero shift (including the rows that do not state it). "
        "`unclassified` counts survivors whose row has no verified kind yet; their class is the "
        "keyword reading of the reason, the guess that a verified `kind` replaces row by row. `copied` "
        "counts survivors whose row reason appears under more than one crate or cites another crate's "
        "path, so nobody has read it against this crate. It is a flag on top of the other columns and "
        "does not add to them.",
        "",
    ]
    return "\n".join(lines)


def outputs(census, root="."):
    meta, merged, triage = load(census, root)
    kept, gone = departed(merged, root)
    rows = classify(kept, triage, root)
    return render_csv(rows), render_report(meta, rows, gone), meta, rows, gone


def pinned_nife_root(tmp, pin):
    """Extract the crates and mutation data at nife's pin into `tmp`, for the record-pin check."""
    dirs = subprocess.run(("git", "ls-tree", "-d", "--name-only", pin), capture_output=True,
                          text=True, check=True).stdout.split()
    paths = ["crates", "notes/project-metrics"]
    for d in dirs:
        if subprocess.run(("git", "cat-file", "-e", f"{pin}:{d}/Cargo.toml"),
                           capture_output=True).returncode == 0:
            paths.append(d)
    archive = subprocess.run(("git", "archive", pin, "--", *paths),
                             capture_output=True, check=True).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(tmp, filter="data")


def main(argv):
    if argv[:1] == ["--selftest"]:
        return selftest()
    if not argv or argv[0] not in ("write", "check"):
        print(__doc__.split("\n")[0], file=sys.stderr)
        return 2
    census = argv[argv.index("--census") + 1] if "--census" in argv else None
    record = argv[argv.index("--record") + 1] if "--record" in argv else None
    report = report_path(record)
    csv_text, md_text, meta, rows, gone = outputs(census)
    total = collections.Counter()
    for c in per_crate(rows).values():
        total.update(c)
    if argv[0] == "write":
        if record is None and not record_root.here(record_root.work_tree()):
            print("mutation_real_holes: the report lives in nifeos/record; pass --record DIR",
                  file=sys.stderr)
            return 2
        CLASSES_CSV.write_text(csv_text)
        report.write_text(md_text)
        left = f", {sum(gone.values())} left out (no longer packages)" if gone else ""
        print(f"mutation_real_holes: census {meta['census']}: {total['missed']} missed, "
              f"{real(total)} real holes{left}")
        return 0
    expected = md_text
    if record is None and not record_root.here(record_root.work_tree()):
        # The record at its pin goes with the nife commit basalt pins beside it; regenerate the
        # report from that commit's data, so a nife change after the pin does not fail this gate.
        pin = qualified_paths._pins().get("nife")
        if pin:
            with tempfile.TemporaryDirectory() as tmp:
                pinned_nife_root(tmp, pin)
                expected = outputs(census, root=tmp)[1]
    stale = [str(p) for p, text in ((CLASSES_CSV, csv_text), (report, expected))
             if not p.exists() or p.read_text() != text]
    for p in stale:
        print(f"mutation_real_holes: {p} differs from a regeneration; run "
              "`python3 helpers/mutation_real_holes.py write`", file=sys.stderr)
    return 1 if stale else 0


def selftest():
    assert shape("replace | with ^") == "or_xor"
    assert shape("replace >> with <<") == "shift"
    assert shape("replace < with <=") == "comparison"
    assert shape("replace Foo::bar -> u64 with 0") == "other"
    eq = lambda r: mi.Row("equivalent", r, "unclassified")  # noqa: E731
    assert classify_one("or_xor", eq("the bits are disjoint"))[0] == "noise"
    assert classify_one("or_xor", eq("argued in a note"))[0] == "noise_unargued"
    assert classify_one("comparison", eq("a tie gives the same value"))[0] == "algebraic"
    assert classify_one("comparison", eq("no caller passes zero"))[0] == "caller"
    assert classify_one("comparison", eq("guarded by a debug_assert"))[0] == "harness"
    assert classify_one("shift", None)[0] == "unrowed_noise_candidate"
    assert classify_one("arithmetic", None)[0] == "unrowed"
    assert classify_one("arithmetic", mi.Row("gap", "x"))[0] == "gap"
    assert classify_one("arithmetic", mi.Row("killed", "x"))[0] == "stale_killed"
    # A verified kind decides over the keywords, in both directions.
    ver = lambda k, r: mi.Row("equivalent", r, k, "2026-10-27")  # noqa: E731
    assert classify_one("comparison", ver("algebraic", "no caller passes zero"))[0] == "algebraic"
    assert classify_one("comparison", ver("caller", "a tie gives the same value"))[0] == "caller"
    assert classify_one("or_xor", ver("algebraic", "the bits are disjoint"))[0] == "noise"
    merged = collections.Counter({("a", "f", "replace | with ^"): 2, ("b", "g", "replace < with <="): 1,
                                  ("b", "h", "replace + with -"): 1})
    triage = {("a", "f", "replace | with ^"): mi.Row("equivalent", "same reason, disjoint bits", "unclassified"),
              ("b", "g", "replace < with <="): mi.Row("equivalent", "same reason, disjoint bits", "unclassified"),
              ("b", "z", "replace < with <="): mi.Row("gap", "x")}
    rows = classify(merged, triage)
    assert [r[7] for r in rows] == ["noise", "algebraic", "unrowed"], rows
    assert [r[8] for r in rows] == ["yes", "yes", ""], rows
    t = per_crate(rows)
    assert real(t["b"]) == 1 and real(t["a"]) == 0
    assert normal("run 39238962856 on 2026-10-12") == normal("run 1 on 2026-10-13")
    # the count a census records, from its own shard output: a gap row is a hole, a disjoint-bits
    # row is not, and a renamed crate's mutant meets the row written under the new name
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        (root / "notes/project-metrics").mkdir(parents=True)
        (root / TRIAGE).write_text(
            "crate,function,mutation,disposition,reason,kind,verified,home\n"
            "c,f,replace < with <=,gap,unowned,,,\n"
            "d,g,replace | with ^,equivalent,disjoint bits,algebraic,2026-10-27,\n")
        shard = root / "shard"
        shard.mkdir()
        (shard / "missed.txt").write_text(
            "crates/c/src/lib.rs:1:1: replace < with <= in f\n"
            "crates/c/src/lib.rs:2:1: replace < with <= in f\n"
            "crates/old_name/src/lib.rs:3:1: replace | with ^\n")
        (root / RENAMES).write_text("old,new,commit,date\nold_name,d,,\n")
        got = real_holes_from_shards([shard], root)
        assert got == {"c": 2, "d": 0}, got
    # a crate that is no longer a package leaves the table and is counted under it
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        (root / "keep/src").mkdir(parents=True)
        (root / "keep/Cargo.toml").write_text("")
        (root / "keep/src/lib.rs").write_text("")
        merged = collections.Counter({("keep", "f", "replace + with -"): 1,
                                      ("gone", "g", "replace + with -"): 3,
                                      ("gone", "h", "replace + with -"): 1})
        kept, gone = departed(merged, root)
        assert gone == collections.Counter({"gone": 4}), gone
        assert list(kept) == [("keep", "f", "replace + with -")], kept
        meta = {"census": "2026-01-01", "run": "1"}
        rows = classify(kept, {})
        text = render_report(meta, rows, gone)
        assert "`gone` (4)" in text and "in the crates this tree holds" in text, text
        plain = render_report(meta, rows)
        assert "`gone`" not in plain and "in the crates this tree holds" not in plain
    print("mutation_real_holes: selftest ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
