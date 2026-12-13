#!/usr/bin/env python3
r"""A survivor model for cargo-mutants: a triage ledger keyed by crate, function and mutation, with the inflow check, the per-pull-request gate and the census-wide check that read it. It is the second model here, opt-in; the first is `helpers/mutants_gate.py` with `.github/mutants-exempts`. Moved from nifeos/nife (nifeos/record#609, fork F4 ruled A on 2026-12-13); nife calls it at its pin.

    python3 helpers/mutation_ledger.py check --settings PATH --census DATE --run ID --sha SHA \
        [--survivors-dir DIR] [--triage CSV] [--renames CSV] \
        [--snapshot-out OUT.csv.gz] [--summary FILE] [--repo DIR] SHARD_DIR...
    python3 helpers/mutation_ledger.py snapshot [--settings PATH] --census DATE --run ID --sha SHA \
        --out OUT SHARD_DIR...
    python3 helpers/mutation_ledger.py orphans --settings PATH [--root DIR]
    python3 helpers/mutation_ledger.py gate --settings PATH [--run-dir DIR] [--triage CSV] \
        [--renames CSV] [--summary FILE] [--base-ref REV]
    python3 helpers/mutation_ledger.py cap --minutes N [--summary FILE]
    python3 helpers/mutation_ledger.py plan --count N --per-shard P --max-shards M
    python3 helpers/mutation_ledger.py census --settings PATH SHARD_DIR... [--summary FILE]  # the weekly job
    python3 helpers/mutation_ledger.py census --settings PATH --census DATE                  # a committed list
    python3 helpers/mutation_ledger.py lint --settings PATH    # the file's rules and baselines
    python3 helpers/mutation_ledger.py bank --settings PATH    # lower the baselines to the tree's counts
    python3 helpers/mutation_ledger.py rowless --settings PATH --census DATE   # (re)write the carried list
    python3 helpers/mutation_ledger.py --selftest              # fixtures, no git, no network, no cargo

Every subcommand but `plan`, `cap` and `snapshot` takes a required `--settings PATH`; `snapshot`
takes it optionally, for `by_module` only. `check` and `gate` take `--triage`, `--renames` and (for
`check`) `--survivors-dir` as overrides of the settings' paths. Exit 0: nothing to report. Exit 1:
problems, listed. Exit 2: bad input.

THE SETTINGS FILE is TOML. The caller passes it; what nife hardcoded lives here.

    triage = "notes/project-metrics/mutation-triage.csv"
    renames = "notes/project-metrics/mutation-census-renames.csv"
    survivors = "notes/project-metrics/mutation-survivors"
    carried = "notes/project-metrics/mutation-rowless-survivors.csv"
    baseline = "notes/project-metrics/mutation-triage-baseline.txt"
    by_module = ["driver_process_contract"]
    home = '^(?:milestone \d+|proposal [a-z0-9][a-z0-9-]*|BUGS \S+)$'
    home_forms = "`milestone N`, `proposal SLUG` or `BUGS PATH`"

- `triage`: the triage ledger, a CSV. Required, read relative to the current directory.
- `renames`: the crate rename table, a CSV. Required, read relative to the current directory.
- `survivors`: the directory of committed survivor lists, one `DATE.csv.gz` per census. Required.
- `carried`: the list of keys the census check carries until they get rows, a CSV. Required.
- `baseline`: the file holding the two legacy counts that only fall. Required.
- `by_module`: the crates keyed `<crate>::<module>` by the first path component under `src/`. One
  module per driver, each with its own `Handoff`, so the crate alone would merge two drivers'
  survivors under one key. Optional, empty by default.
- `home`: a pattern a `gap` row's home must match. Optional; with none, any home passes.
- `home_forms`: the words that name the allowed forms, printed when a home does not match. Given
  with `home` or not at all.

A missing required key, an unknown key or a lone `home` is an error that names the key.

THE INFLOW CHECK. A survivor a merged pull request adds on its own lines must have a triage row.

nifeos/record milestone 740 (the survivors a merged pull request adds are checked against a triage
record), provisional number minted by the mutation-inflow-check lane on 2026-10-04 UTC: the architect's
ruling of 2026-10-04 UTC to build the inflow check, on fatal risk 3, spec in nife's
notes/mutation-testing/inflow-2026-10-03.md. Before this, nothing could say whether the survivors
each merged pull request adds were triaged; nife's `script/mutation --report` prints per-crate
totals and the triage ledgers are prose.

`check` reads one census's `missed.txt` shard files, diffs them against the latest committed survivor
list that is older than this census, blames each new survivor's line to the commit and merged pull
request that wrote it, and looks the survivor up in the triage CSV. Exit 0: every inflow survivor has a
row. Exit 1: some do not, and they are listed with crate, function, mutation and pull request. Exit 2:
bad input. It never blocks a pull request: it runs in the weekly workflow only. The check that
blocks a pull request is the diff gate below (nifeos/record milestone 924 (a survivor
on a pull request's own lines cannot merge untriaged)).

THE KEY. A survivor is `(crate, function, mutation)`, never a line number, because lines move and a
triage row written on Tuesday must still match on Monday. cargo-mutants names a mutant
`path:line:col: replace < with <= in Type::fn`. The crate is the path component before `/src/`. The
function is what follows the last ` in ` when that tail holds no ` with `; a function-body replacement
(`replace Foo::bar -> u64 with 0`) has no ` in `, so its function is the name after `replace` and its
mutation is the whole text; a constant's operator (`replace | with ^`, no enclosing function) has
function empty. A crate in the settings' `by_module` keys by its top-level module instead
(`driver_process_contract::e1000e`), because it holds one module per driver and two drivers'
`Handoff::pack` are two functions, not one. Two mutants with one key (the same operator swapped on two lines of one function) share
a row, and a row covers all of them. The crate is resolved through
the settings' `renames` table (in nife, notes/project-metrics/mutation-census-renames.csv) on both sides of every comparison, so a renamed crate
is not a vanished one with a new one beside it.

WHAT COUNTS AS INFLOW. A key is new when this census holds more mutants under it than the previous
census did. A new key is **inflow** when at least one of its current lines was last written by a commit
that is not an ancestor of the previous census's commit; that commit's merged pull request is blamed.
A new key whose every line predates the previous census is **unattributed**: no pull request wrote it
in the window, so it is the work of something else (a mutant the tool did not generate before, a test
that was deleted, a shard lost from the previous census). Unattributed keys are reported and counted,
never failed, because failing a job on a cause nobody can act on teaches people to ignore it.

THE DIFF GATE. A surviving mutant on a line the pull request changed cannot merge untriaged.

nifeos/record milestone 924 (a survivor on a pull request's own lines cannot merge untriaged),
provisional number: the architect's ruling of 2026-10-15 UTC to reopen and build it, on nifeos/record milestone
479 (a blocking `--in-diff` mutation gate), whose evidence condition nifeos/record milestone 517
(what fraction of survivor growth arrives on lines a pull request touched) met and whose two
objections nifeos/record milestone 438 (would a diff-scoped mutation check have caught the 55, and
what would it cost) answers from its own findings. The rule the block states, and the subcommands
`gate`, `cap` and `plan` enforce:

`gate` reads a finished `cargo mutants --in-diff` run directory and the triage ledger, and fails
when a survivor of the diff has no row that clears it. `cap` is what the workflow runs when a
shard's mutant run hits its cap, and always fails: a cap is a failure, never a pass. `plan` prints
the zero-indexed shard list, as JSON, for a diff of N mutants: enough shards that none holds more
than P, at most M, and none for a diff of none, so a pull request with no mutants starts no shard.
The workflow that wires all three to a pull request is nife's .github/workflows/mutation-gate.yml.

A ROW EXPIRES WHEN ITS CODE CHANGES (part 2 of the proposal a survivor accepted once is not accepted
forever). With `--base-ref REV` the gate also reads the triage file as it stood at REV, and a survivor
on a changed line is cleared only by a row this pull request added or changed. The row said something
true of the function as it stood before the pull request rewrote it; the author reads it again, and
the proof that someone did is a diff in the row, normally its `verified` date. An unchanged row fails
as `stale`, and the summary says what clears it. Without `--base-ref` the rule is off, which is how
the workflow runs until the replay in nife's notes/mutation-testing/row-expiry-replay.md has been read.

EXIT CODES. 0: every survivor has an `equivalent` or `gap` row, or the diff produced none. 1:
some survivor has no row, only a `killed` one, or the cap fired. 2: bad input, which fails the
check too, because a required check that fails open is a check that examined nothing and reported
clean (empty-diff's rule). A run directory without `outcomes.json` is exit 2: the tool did not
complete, so this is a broken run and never a pass.

THE KEY is the same `(crate, function, mutation)` the weekly inflow check triages under, defined
once above and not restated, so the gate and the census cannot disagree
about what a row covers. The rename chain applies to both sides, so a row written under a crate's
old name still matches after the crate is renamed.

A `killed` ROW NEVER CLEARS A SURVIVOR. The gate has just run the mutant and watched it live, so a
`killed` row for it is false here whatever it meant for the census that wrote it: one function's
`cfg!` branch is measured caught on macOS and missed in every Linux census, and the ledger keeps
those rows for that reconciliation. The gate names the row and says so, rather than passing on a
verdict it has direct evidence against.

A TIMEOUT IS UNTRIAGED, THE SAME AS A SURVIVOR. A mutant that hangs is one the gate cannot tell
from a slow test, and a triage row is the only way it clears: the author either kills it with a
test, records the gap, or rules it equivalent.

THE CENSUS CHECK. The census-wide check, and the shape rules for the triage file's `kind`, `verified` and `home` columns.

Part 2 of the proposal nifeos/record's design/roadmap/0954-a-survivor-accepted-once-is-not-accepted-forever.md
(milestone number provisional, minted by the integrator when the proposal is promoted). Part 1 is
nife's helpers/mutation_real_holes.py. The inflow check fails only on a
survivor it can blame to a pull request merged since the last census, and the diff gate reads only a
pull request's own lines, so a survivor on an older line
with no row failed nothing: 91 of the 2026-10-26 census's 712 sat that way. This check closes it.

`census` walks every survivor key the census holds through CENSUS_RULES, a list of
`(name, rule)` pairs, each `rule(key, outcomes, row) -> problem or None`. Today there is one rule,
`row`: the key needs an `equivalent` or `gap` row, and a `killed` row for a live survivor is the
census contradicting it, the gate's own rule. A later rule is one more pair in that list and, when it
reads an outcome other than `missed`, one more pair in OUTCOME_FILES (the timeouts proposal adds
`timeout.txt`). Exit 0: no problem. Exit 1: problems, listed. Exit 2: bad input.

THE CARRIED LIST, nife's notes/project-metrics/mutation-rowless-survivors.csv, holds the keys that fail the
`row` rule today (the 91 unrowed mutants and the 3 stale `killed` rows, as 50 keys). They are carried so the
weekly job is red only for a new problem. Part 3's driver-crate lanes empty it: a key leaves the list
in the pull request that gives it a live row, and `lint` fails a listed key that has one. A rule other
than `row` has no carried list; add one only with its own file.

THE TRIAGE COLUMNS. The shape of each row (`row_problem`) is enforced on every read.
`lint` adds what needs the tree:

- a `gap` row's `home` names something that exists: `milestone N` (a block in nifeos/record's
  design/roadmap/), `proposal SLUG` (a file in design/roadmap/proposals/) or `BUGS PATH` (a file with
  a BUGS section). That check reads nife's design record, so it stays in nife: `lint_problems` takes
  it as `home_check`, a function from a home to a problem or None, and the `lint` subcommand passes none;
- two counts are held to a baseline, nife's notes/project-metrics/mutation-triage-baseline.txt, that only
  falls: `unclassified` (`equivalent` rows nobody has read, kind `unclassified`) and `homeless_gap`
  (`gap` rows with no home). Both are above zero only for rows that predate the columns. A new row
  must arrive classified and, if a gap, housed. `bank` lowers the baseline after a lane improves it.

Name: provisional, minted 2026-12-13 for nifeos/record#609, which ruled that this model moves here.
The file `helpers/mutation_ledger.py`, `Settings`, `load_settings`, `points`, `render_inflow`,
`render_gate`, `render_census` and the settings keys (`triage`, `renames`, `survivors`, `carried`,
`baseline`, `by_module`, `home`, `home_forms`) are named by that lane, and calef has not ruled on
them. Every other name keeps nife's, and with it the status nife gave it (`kind`, `verified`, `home`,
`unclassified` and the two files were provisional there).

BUGS

- A key with several lines is judged by its newest line, so a pull request that adds a third copy of an
  operator pattern to a function already holding two triaged ones is covered by the existing row. The
  row's reason is the place to say so; the check cannot.
- The blame is at the census's own commit (`--sha`), by `git blame`, so a line a later refactor moved
  between files is attributed to the move, as it is everywhere in this tree.
- Pull request lookup is `gh api commits/SHA/pulls`. A commit with no pull request (a direct push) is
  named by its abbreviated hash.
- A census with fewer than eight shards is not diffed: a lost shard reads as a crate that got better
  and then worse. The workflow decides that, not this module.
- The census check reads the committed survivor list or a census's `missed.txt`, so a mutant that timed out
  is not a survivor here. The timeouts proposal adds that outcome through OUTCOME_FILES.
- `verified` is a date the author writes. Nothing checks that the author read the code; the diff gate
  checks only that a row for a survivor on a changed line changed in the same pull request.
- A `BUGS PATH` home is checked for a BUGS heading in the file, not for an entry about the row.
"""

import argparse
import collections
import csv
import gzip
import io
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import tomllib
import typing

SETTINGS_PATHS = ("triage", "renames", "survivors", "carried", "baseline")
SETTINGS_KEYS = SETTINGS_PATHS + ("by_module", "home", "home_forms")


class Settings(typing.NamedTuple):
    """What nife hardcoded and a caller now passes: the five files, the crates keyed by module, and
    the pattern a `gap` row's home must match with the words that name its forms. Names provisional."""

    triage: pathlib.Path
    renames: pathlib.Path
    survivors: pathlib.Path
    carried: pathlib.Path
    baseline: pathlib.Path
    by_module: frozenset
    home: typing.Optional[re.Pattern]
    home_forms: str


def load_settings(path):
    """Read the TOML settings file at `path`. A missing required key, an unknown key or a lone
    `home` or `home_forms` is a ValueError that names the key."""
    with open(path, "rb") as fh:
        data = tomllib.load(fh)
    for key in data:
        if key not in SETTINGS_KEYS:
            raise ValueError(f"{path}: unknown key `{key}`")
    for key in SETTINGS_PATHS:
        if key not in data:
            raise ValueError(f"{path}: missing key `{key}`")
    if "home" in data and "home_forms" not in data:
        raise ValueError(f"{path}: `home` needs `home_forms`")
    if "home_forms" in data and "home" not in data:
        raise ValueError(f"{path}: `home_forms` needs `home`")
    try:
        home = re.compile(data["home"]) if "home" in data else None
    except re.error as e:
        raise ValueError(f"{path}: `home` is not a pattern: {e}") from e
    return Settings(
        **{key: pathlib.Path(data[key]) for key in SETTINGS_PATHS},
        by_module=frozenset(data.get("by_module", [])),
        home=home,
        home_forms=data.get("home_forms", "") if home is not None else "",
    )


DISPOSITIONS = ("killed", "equivalent", "gap")
# Part 2 of the survivor proposal (a survivor accepted once is not accepted forever) added the last
# three columns. `kind` says what an `equivalent` row claims: `algebraic` holds in every caller,
# `caller` holds only for today's callers and the reason names them, `unclassified` is a legacy row
# nobody has read yet. `verified` is the UTC date someone last read the row against its code. `home`
# is a `gap` row's tracked home: `milestone N`, `proposal SLUG` or `BUGS PATH`. Names provisional.
TRIAGE_FIELDS = ["crate", "function", "mutation", "disposition", "reason", "kind", "verified", "home"]
OLD_TRIAGE_FIELDS = TRIAGE_FIELDS[:5]
KINDS = ("algebraic", "caller", "unclassified")
DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")


class Row(typing.NamedTuple):
    """A triage row. Indexing [0] and [1] still give disposition and reason, as before the columns."""

    disposition: str
    reason: str
    kind: str = ""
    verified: str = ""
    home: str = ""


def row_problem(row, home=None, home_forms=""):
    """Why a row is malformed, or None. The shape rules of the three part-2 columns."""
    if row.kind not in ("",) + KINDS:
        return f"kind {row.kind!r} is not one of {KINDS}"
    if row.disposition == "equivalent" and not row.kind:
        return "an `equivalent` row needs a kind"
    if row.disposition != "equivalent" and row.kind:
        return f"a `{row.disposition}` row has no kind; only `equivalent` rows do"
    if row.verified and not DATE.match(row.verified):
        return f"verified {row.verified!r} is not a YYYY-MM-DD date"
    if row.kind in ("algebraic", "caller") and not row.verified:
        return f"a `{row.kind}` row needs the date it was verified"
    if row.kind == "unclassified" and row.verified:
        return "an `unclassified` row has not been read, so it has no verified date; give it a kind"
    if row.home and row.disposition != "gap":
        return "only a `gap` row has a home"
    if row.home and home is not None and not home.match(row.home):
        return f"home {row.home!r} is not {home_forms}"
    return None
SNAPSHOT_FIELDS = ["crate", "function", "mutation", "count"]
LINE = re.compile(r"^(?P<path>[^:]+):(?P<line>\d+):(?P<col>\d+): (?P<text>.+)$")


def parse_mutant(raw, by_module=frozenset()):
    """One missed.txt line to (crate, function, mutation, path, line), or None for a blank line."""
    raw = raw.strip()
    if not raw:
        return None
    m = LINE.match(raw)
    if not m:
        raise ValueError(f"not a cargo-mutants line: {raw!r}")
    path, text = m["path"], m["text"]
    crate = path.split("/src/")[0].split("/")[-1]
    if crate in by_module and "/src/" in path:
        module = path.split("/src/", 1)[1].split("/")[0].removesuffix(".rs")
        if module not in ("lib", "main"):
            crate = f"{crate}::{module}"
    head, sep, tail = text.rpartition(" in ")
    if sep and " with " not in tail and head.startswith(("replace ", "delete ")):
        function, mutation = tail, head
    else:
        mutation = text
        fm = re.match(r"replace (\S+?)(?: -> .*)? with ", text)
        function = fm.group(1) if fm and _is_name(fm.group(1)) else ""
    return crate, function, mutation, path, int(m["line"])


def _is_name(s):
    """A function-body replacement names a path (`Foo::bar`, `bar`); an operator swap names a symbol."""
    return re.fullmatch(r"[A-Za-z_][\w:<>']*", s) is not None


def read_shards(dirs, by_module=frozenset()):
    """Every missed mutant of every shard directory, as parsed tuples."""
    out = []
    found = False
    for d in dirs:
        p = pathlib.Path(d) / "missed.txt"
        if not p.exists():
            continue
        found = True
        for raw in p.read_text().splitlines():
            parsed = parse_mutant(raw, by_module)
            if parsed:
                out.append(parsed)
    if not found:
        raise FileNotFoundError(f"no missed.txt under {' '.join(map(str, dirs))}")
    return out


def load_renames(path):
    chain = {}
    p = pathlib.Path(path)
    if p.exists():
        for row in csv.DictReader(p.open()):
            chain[row["old"]] = row["new"]
    return chain


def resolve(name, chain):
    seen = set()
    while name in chain and name not in seen:
        seen.add(name)
        name = chain[name]
    return name


def is_package(name, root):
    """Whether `root` holds a package called `name`: a directory `root/name` or `root/*/name` with
    a `Cargo.toml` and a `src/`. `root` is a pathlib.Path."""
    return any((d / "Cargo.toml").is_file() and (d / "src").is_dir()
               for d in [root / name, *root.glob(f"*/{name}")])


def orphans(triage_path, chain, root):
    """Triage-row crate names that, through the rename table, name no package in the tree.

    A row is keyed by crate name, so a crate renamed without a row in the rename table strands every
    row it had: the next census reports its survivors under the new name, none of them matches, and
    because their lines predate the previous census `check` files them as unattributed rather than
    failing. The 2026-10-18 `_contract` rename stranded 75 survivors that way. A package is a
    directory holding `Cargo.toml` and `src/`, at the root or one level down (cargo-mutants takes
    the crate name from the path component before `/src/`). A deleted crate's rows go with it.
    """
    root = pathlib.Path(root)
    seen = set()
    for row in csv.DictReader(pathlib.Path(triage_path).open()):
        seen.add(resolve(row["crate"], chain).split("::")[0])
    return sorted(n for n in seen if not is_package(n, root))


def counts(mutants, chain):
    c = collections.Counter()
    for crate, function, mutation, _p, _l in mutants:
        c[(resolve(crate, chain), function, mutation)] += 1
    return c


def write_snapshot(path, mutants, meta):
    """A committed survivor list: key and count only, sorted, gzip with mtime 0 so a rerun is
    byte-identical and a PR diff means the survivors moved. `meta` is the census's date, run and sha."""
    c = counts(mutants, {})
    buf = io.StringIO()
    buf.write(f"# census={meta['census']} run={meta['run']} sha={meta['sha']}\n")
    w = csv.writer(buf, lineterminator="\n")
    w.writerow(SNAPSHOT_FIELDS)
    for (crate, function, mutation), n in sorted(c.items()):
        w.writerow([crate, function, mutation, n])
    pathlib.Path(path).parent.mkdir(parents=True, exist_ok=True)
    with open(path, "wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9) as gz:
            gz.write(buf.getvalue().encode())
    return len(buf.getvalue())


def read_snapshot(path):
    """(meta, Counter) from a committed survivor list."""
    with gzip.open(path, "rt") as fh:
        first = fh.readline()
        meta = dict(kv.split("=", 1) for kv in first.lstrip("# ").split())
        c = collections.Counter()
        for row in csv.DictReader(fh):
            c[(row["crate"], row["function"], row["mutation"])] = int(row["count"])
    return meta, c


def latest_before(survivors_dir, census):
    """The newest committed survivor list strictly older than `census`, or None."""
    d = pathlib.Path(survivors_dir)
    if not d.is_dir():
        return None
    older = sorted(p for p in d.glob("*.csv.gz") if p.name.split(".")[0] < census)
    return older[-1] if older else None


def read_triage(path, chain, strict=True, home=None, home_forms=""):
    """key -> Row. A malformed file is an error, because a row that silently fails to match turns
    a triaged survivor into a red job nobody can explain. `strict=False` also reads the older
    five-column file and skips the part-2 shape rules: the gate reads the base commit's copy that
    way, since the base predates whatever the pull request changed."""
    out = {}
    p = pathlib.Path(path)
    if not p.exists():
        return out
    rows = list(csv.DictReader(p.open()))
    if rows:
        header = list(rows[0].keys())
        if header != TRIAGE_FIELDS and not (not strict and header == OLD_TRIAGE_FIELDS):
            raise ValueError(f"{path}: header must be {','.join(TRIAGE_FIELDS)}")
    for i, row in enumerate(rows, start=2):
        if row["disposition"] not in DISPOSITIONS:
            raise ValueError(f"{path}:{i}: disposition {row['disposition']!r} is not one of {DISPOSITIONS}")
        if not row["reason"].strip():
            raise ValueError(f"{path}:{i}: a row with no reason is a verdict nobody can check")
        key = (resolve(row["crate"], chain), row["function"], row["mutation"])
        if key in out:
            raise ValueError(f"{path}:{i}: duplicate key {key}")
        out[key] = Row(row["disposition"], row["reason"], row.get("kind") or "",
                       row.get("verified") or "", row.get("home") or "")
        if strict:
            bad = row_problem(out[key], home, home_forms)
            if bad:
                raise ValueError(f"{path}:{i}: {bad}")
    return out


class GitBlame:
    """Blame at one revision, cached per file, and pull request lookup cached per commit."""

    def __init__(self, rev, old_sha, repo="."):
        self.rev, self.old_sha, self.repo = rev, old_sha, repo
        self._files, self._ancestor, self._pr = {}, {}, {}

    def _git(self, *args):
        return subprocess.run(["git", "-C", self.repo, *args], capture_output=True, text=True)

    def commit_of(self, path, line):
        if path not in self._files:
            r = self._git("blame", "--porcelain", self.rev, "--", path)
            lines = {}
            if r.returncode == 0:
                for ln in r.stdout.splitlines():
                    m = re.match(r"^([0-9a-f]{40}) \d+ (\d+)", ln)
                    if m:
                        lines[int(m.group(2))] = m.group(1)
            self._files[path] = lines
        return self._files[path].get(line)

    def predates(self, sha):
        """True when `sha` is an ancestor of the previous census's commit."""
        if sha not in self._ancestor:
            self._ancestor[sha] = self._git("merge-base", "--is-ancestor", sha, self.old_sha).returncode == 0
        return self._ancestor[sha]

    def pr_of(self, sha):
        if sha not in self._pr:
            name = sha[:8]
            if os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN"):
                r = subprocess.run(
                    ["gh", "api", f"repos/{{owner}}/{{repo}}/commits/{sha}/pulls", "--jq", ".[0].number"],
                    capture_output=True, text=True, cwd=self.repo,
                )
                if r.returncode == 0 and r.stdout.strip().isdigit():
                    name = "#" + r.stdout.strip()
            self._pr[sha] = name
        return self._pr[sha]


def classify(new_mutants, old_counts, triage, chain, blamer):
    """Split the new survivors into inflow (triaged or not) and unattributed."""
    new_counts = counts(new_mutants, chain)
    lines = collections.defaultdict(list)
    for crate, function, mutation, path, line in new_mutants:
        lines[(resolve(crate, chain), function, mutation)].append((path, line))
    inflow, unattributed = [], []
    for key in sorted(new_counts):
        if new_counts[key] <= old_counts.get(key, 0):
            continue
        prs = set()
        for path, line in lines[key]:
            sha = blamer.commit_of(path, line)
            if sha and not blamer.predates(sha):
                prs.add(blamer.pr_of(sha))
        row = {"key": key, "prs": sorted(prs), "triage": triage.get(key)}
        (inflow if prs else unattributed).append(row)
    return new_counts, inflow, unattributed


def render_inflow(meta, old_meta, new_counts, inflow, unattributed, triage):
    untriaged = [r for r in inflow if r["triage"] is None]
    out = [f"### Mutation inflow: census {meta['census']}", ""]
    if old_meta is None:
        out.append("No earlier survivor list is committed, so there is nothing to diff against.")
    else:
        out.append(
            f"Against the census of {old_meta['census']} (run {old_meta['run']}): "
            f"{sum(new_counts.values())} survivors now."
        )
        out.append("")
        out.append(
            f"- new on lines a merged pull request wrote: {len(inflow)} "
            f"({len(inflow) - len(untriaged)} triaged, **{len(untriaged)} untriaged**)"
        )
        out.append(f"- new on lines older than the previous census (unattributed, not failed): {len(unattributed)}")
    if untriaged:
        out += ["", f"Untriaged inflow, each needs a row in {triage}:", "",
                "| crate | function | mutation | pull request |", "|---|---|---|---|"]
        for r in untriaged:
            crate, function, mutation = r["key"]
            out.append(f"| {crate} | `{function}` | `{mutation}` | {', '.join(r['prs'])} |")
    return "\n".join(out) + "\n", len(untriaged)


def run_check(args, settings, blamer=None):
    meta = {"census": args.census, "run": args.run, "sha": args.sha}
    chain = load_renames(args.renames)
    mutants = read_shards(args.shards, settings.by_module)
    triage = read_triage(args.triage, chain, home=settings.home, home_forms=settings.home_forms)
    if args.snapshot_out:
        write_snapshot(args.snapshot_out, mutants, meta)
    prev = latest_before(args.survivors_dir, args.census)
    if prev is None:
        text, _ = render_inflow(meta, None, counts(mutants, chain), [], [], args.triage)
        return 0, text
    old_meta, old_raw = read_snapshot(prev)
    old_counts = collections.Counter()
    for (crate, function, mutation), n in old_raw.items():
        old_counts[(resolve(crate, chain), function, mutation)] += n
    blamer = blamer or GitBlame(args.sha, old_meta["sha"], args.repo)
    new_counts, inflow, unattributed = classify(mutants, old_counts, triage, chain, blamer)
    text, bad = render_inflow(meta, old_meta, new_counts, inflow, unattributed, args.triage)
    return (1 if bad else 0), text


def cap_text(minutes):
    """The summary a capped shard writes. The plan gave the shard a mutant count measured to finish
    inside the cap, so a capped shard ran slower than that measurement: the per-shard figure in the
    workflow wants re-measuring, or the pull request splitting, or the survivors triaging by hand."""
    return (
        "### Mutation gate: this shard's mutants did not finish inside the cap\n\n"
        f"A shard whose mutants do not finish in {minutes} minutes fails, never passes. The plan "
        "sized the shards from a measured rate (the per-shard count the calling workflow passes to "
        "`plan`), so this shard ran slower than that rate: re-measure and lower the count, or split "
        "this pull request or triage by hand.\n"
    )


def plan(count, per_shard, max_shards):
    """The zero-indexed shard list for `count` mutants: ceil(count / per_shard), at least one when
    there is any mutant, at most `max_shards`, and none for none."""
    if count < 0 or per_shard < 1 or max_shards < 1:
        raise ValueError(f"plan wants count >= 0 and per-shard, max-shards >= 1; got {count}, "
                         f"{per_shard}, {max_shards}")
    n = min(-(-count // per_shard), max_shards)
    return list(range(n))


def read_survivors(run_dir, by_module=frozenset()):
    """A completed run's survivors as (key, kind) pairs, key resolved through no chain yet.

    `kind` is `missed` or `timeout`, the two outcomes a survivor can have. The evidence that the
    run completed is `outcomes.json`, which cargo-mutants writes last; the per-kind text files are
    absent when their set is empty, so a missing file is an empty set and not an error.
    """
    d = pathlib.Path(run_dir)
    if not (d / "outcomes.json").exists():
        raise FileNotFoundError(f"{run_dir}: no outcomes.json; this is a broken run, not a pass")
    out = []
    for name, kind in (("missed.txt", "missed"), ("timeout.txt", "timeout")):
        p = d / name
        if not p.exists():
            continue
        for raw in p.read_text().splitlines():
            parsed = parse_mutant(raw, by_module)
            if parsed:
                out.append((parsed, kind))
    return out


def decide(survivors, triage, chain, base=None):
    """Split survivors into (cleared, untriaged, keys). A row clears a key only at `equivalent` or
    `gap`; `killed` names a verdict the gate's own run just disproved, and no row names one nobody
    made. With a `base` ledger (the triage file at the pull request's base), a live row identical to
    the base's is `stale`: it was written for the function before this pull request changed it."""
    by_key = collections.OrderedDict()
    for (crate, function, mutation, _path, _line), kind in sorted(
        survivors, key=lambda s: (resolve(s[0][0], chain), s[0][1], s[0][2], s[1])
    ):
        key = (resolve(crate, chain), function, mutation)
        by_key.setdefault(key, set()).add(kind)
    cleared, untriaged = 0, []
    for key, kinds in by_key.items():
        row = triage.get(key)
        if row is not None and row[0] in ("equivalent", "gap"):
            if base is not None and base.get(key) == row:
                untriaged.append((key, kinds, "stale"))
            else:
                cleared += 1
        elif row is not None and row[0] == "killed":
            untriaged.append((key, kinds, "killed"))
        else:
            untriaged.append((key, kinds, "none"))
    return cleared, untriaged, len(by_key)


def render_gate(untriaged, keys, cleared, triage):
    """The step summary: what failed, and what clears each kind of failure."""
    kinds = " and ".join(sorted({k for _k, kinds, _w in untriaged for k in kinds}))
    out = [
        "### Mutation gate: {} untriaged survivor key{} on the changed lines ({})".format(
            len(untriaged), "" if len(untriaged) == 1 else "s", kinds or "no run"
        ),
        "",
        f"{keys} survivor key(s) in the diff, {cleared} cleared by the ledger.",
        "",
        "| crate | function | mutation | kinds | what is missing |",
        "|---|---|---|---|---|",
    ]
    for (crate, function, mutation), kinds, why in untriaged:
        missing = {
            "none": f"a row in {triage} (`equivalent` or `gap`), or a test that kills it",
            "killed": "the gate ran this mutant and saw it live, so its `killed` row is false here: kill it with a test, or write the `equivalent` or `gap` row",
            "stale": "its row is unchanged, and this pull request changed the function it describes: read the row against the new code and update it (`verified` to today's UTC date, with a new `kind` or reason if it changed), or kill the mutant with a test",
        }[why]
        out.append(f"| {crate} | `{function}` | `{mutation}` | {', '.join(sorted(kinds))} | {missing} |")
    return "\n".join(out) + "\n"


def base_triage(rev, triage_path, chain):
    """The triage ledger as it stood at `rev`, read leniently (the base may predate a column), or an
    empty ledger when the base has no such file."""
    r = subprocess.run(["git", "show", f"{rev}:{triage_path}"], capture_output=True, text=True)
    if r.returncode != 0:
        return {}
    with tempfile.NamedTemporaryFile("w", suffix=".csv") as fh:
        fh.write(r.stdout)
        fh.flush()
        return read_triage(fh.name, chain, strict=False)


def run_gate(run_dir, triage_path, renames_path, settings, base_ref=None):
    chain = load_renames(renames_path)
    triage = read_triage(triage_path, chain, home=settings.home, home_forms=settings.home_forms)
    survivors = read_survivors(run_dir, settings.by_module)
    base = base_triage(base_ref, triage_path, chain) if base_ref else None
    cleared, untriaged, keys = decide(survivors, triage, chain, base)
    if not untriaged:
        text = (
            "### Mutation gate: clean\n\n"
            f"Every survivor key the diff produced is cleared by the ledger ({cleared} key(s)), "
            "or the diff produced none.\n"
        )
        return 0, text
    return 1, render_gate(untriaged, keys, cleared, triage_path)


CARRIED_FIELDS = ["crate", "function", "mutation"]
# The outcome files of a cargo-mutants shard, and the outcome each one names. The timeouts proposal
# appends ("timeout.txt", "timeout"); a rule below then sees it in `outcomes`.
OUTCOME_FILES = (("missed.txt", "missed"),)


def live(row):
    return row is not None and row.disposition in ("equivalent", "gap")


def rule_row(key, outcomes, row):
    """Every survivor needs a live row. A `killed` row is contradicted by the census itself."""
    if row is None:
        return "no row"
    if row.disposition == "killed":
        return "only a `killed` row, which this census contradicts"
    return None


# Each rule is `(name, function)`; the name is what the carried list and the report call it.
CENSUS_RULES = [("row", rule_row)]


def read_outcomes(dirs, by_module=frozenset()):
    """key -> set of outcomes, from shard directories. Keys are not yet through the rename chain."""
    out = collections.defaultdict(set)
    found = False
    for d in dirs:
        for name, outcome in OUTCOME_FILES:
            p = pathlib.Path(d) / name
            if not p.exists():
                continue
            found = True
            for raw in p.read_text().splitlines():
                parsed = parse_mutant(raw, by_module)
                if parsed:
                    out[parsed[:3]].add(outcome)
    if not found:
        raise FileNotFoundError(f"no {' or '.join(n for n, _ in OUTCOME_FILES)} under {' '.join(map(str, dirs))}")
    return out


def read_committed(date, settings):
    path = settings.survivors / f"{date}.csv.gz" if date else sorted(settings.survivors.glob("*.csv.gz"))[-1]
    meta, counts = read_snapshot(path)
    return meta, {key: {"missed"} for key in counts}


def read_carried(path, chain):
    out = set()
    p = pathlib.Path(path)
    if not p.exists():
        return out
    rows = list(csv.DictReader(p.open()))
    if rows and list(rows[0].keys()) != CARRIED_FIELDS:
        raise ValueError(f"{path}: header must be {','.join(CARRIED_FIELDS)}")
    for i, r in enumerate(rows, start=2):
        key = (resolve(r["crate"], chain), r["function"], r["mutation"])
        if key in out:
            raise ValueError(f"{path}:{i}: duplicate key {key}")
        out.add(key)
    return out


def census_check(survivors, triage, carried, chain):
    """Problems as (key, outcomes, rule, why), sorted. `survivors` is key -> set of outcomes."""
    merged = collections.defaultdict(set)
    for (crate, function, mutation), outcomes in survivors.items():
        merged[(resolve(crate, chain), function, mutation)] |= outcomes
    problems = []
    for key in sorted(merged):
        row = triage.get(key)
        for name, rule in CENSUS_RULES:
            why = rule(key, merged[key], row)
            if why and not (name == "row" and key in carried):
                problems.append((key, merged[key], name, why))
    return problems


def render_census(label, total, problems, carried_n, settings):
    out = [f"### Mutation census rows: {label}", ""]
    out.append(f"{total} survivor key(s); {carried_n} carried in {settings.carried} (to be emptied by giving them rows).")
    if not problems:
        out += ["", "Every other survivor has a live row."]
        return "\n".join(out) + "\n"
    out += ["", f"**{len(problems)} survivor key(s) fail**, each needs a row in {settings.triage} "
            "(`equivalent` with a kind, or `gap` with a home), or a test that kills it:", "",
            "| crate | function | mutation | outcomes | rule | why |", "|---|---|---|---|---|---|"]
    for (crate, function, mutation), outcomes, name, why in problems:
        out.append(f"| {crate} | `{function}` | `{mutation}` | {', '.join(sorted(outcomes))} | {name} | {why} |")
    return "\n".join(out) + "\n"


def counts_of(triage):
    c = collections.Counter()
    for row in triage.values():
        if row.kind == "unclassified":
            c["unclassified"] += 1
        if row.disposition == "gap" and not row.home:
            c["homeless_gap"] += 1
    return c


def read_baseline(path):
    out = {}
    p = pathlib.Path(path)
    if p.exists():
        for line in p.read_text().splitlines():
            if line.strip() and not line.startswith("#"):
                name, _, n = line.partition("=")
                out[name.strip()] = int(n)
    return out


def lint_problems(settings, home_check=None):
    """Problems for the tree the settings name: the homes (when `home_check` is given), the
    baselines, the carried list. `home_check` is a function from a home to a problem or None."""
    chain = load_renames(settings.renames)
    triage = read_triage(settings.triage, chain, home=settings.home,
                         home_forms=settings.home_forms)  # raises on a malformed row
    problems = []
    if home_check is not None:
        for key, row in sorted(triage.items()):
            if row.home:
                why = home_check(row.home)
                if why:
                    problems.append(f"{'/'.join(key[:2])}: {why}")
    have, ceiling = counts_of(triage), read_baseline(settings.baseline)
    for name in ("unclassified", "homeless_gap"):
        if name not in ceiling:
            problems.append(f"{settings.baseline}: no `{name}=N` line")
        elif have[name] > ceiling[name]:
            what = ("an `equivalent` row with kind `unclassified`; give each new row `algebraic` or "
                    "`caller` and the date you verified it" if name == "unclassified" else
                    "a `gap` row with no home; name a `milestone N`, `proposal SLUG` or `BUGS PATH`")
            problems.append(f"{name} is {have[name]}, above its baseline {ceiling[name]}: the tree gained {what}")
    for key in sorted(read_carried(settings.carried, chain)):
        if live(triage.get(key)):
            problems.append(f"{settings.carried}: {'/'.join(key[:2])} {key[2]!r} now has a row; remove it from the list")
    return problems


def bank(settings):
    chain = load_renames(settings.renames)
    have = counts_of(read_triage(settings.triage, chain, home=settings.home, home_forms=settings.home_forms))
    ceiling = read_baseline(settings.baseline)
    for name in ("unclassified", "homeless_gap"):
        if name in ceiling and have[name] > ceiling[name]:
            raise ValueError(f"{name} is {have[name]}, above its baseline {ceiling[name]}; fix the rows, never bank up")
    text = ("# The triage file's two legacy counts. They only fall: `mutation_ledger.py bank`\n"
            "# lowers them after a lane improves the tree, and `lint` fails a count above its line.\n"
            + "".join(f"{n}={have[n]}\n" for n in ("unclassified", "homeless_gap")))
    settings.baseline.write_text(text)
    return have


def write_carried(date, settings):
    chain = load_renames(settings.renames)
    triage = read_triage(settings.triage, chain, home=settings.home, home_forms=settings.home_forms)
    _meta, surv = read_committed(date, settings)
    keys = sorted({key for key, _o, name, _w in census_check(surv, triage, set(), chain) if name == "row"})
    with settings.carried.open("w", newline="") as fh:
        w = csv.writer(fh, lineterminator="\n")
        w.writerow(CARRIED_FIELDS)
        w.writerows(keys)
    return len(keys)


def viable(c):
    return c["caught"] + c["missed"] + c["timeout"]


def killed(c):
    """Caught plus timeout over viable, as nifeos/record:notes/mutation-testing.md defines it."""
    v = viable(c)
    return 100.0 * (c["caught"] + c["timeout"]) / v if v else 0.0


def total(crates):
    t = collections.Counter()
    for c in crates:
        t.update(c)
    return t


def points(before, after, rate_before, corpus_viable):
    """The exact additive decomposition of the corpus move. Summed over crates this telescopes to
    rate_b - rate_a, so the column is an attribution rather than a ranking: a crate's points are
    what the corpus rate would have lost or gained had only that crate changed."""
    ka = before["caught"] + before["timeout"]
    kb = after["caught"] + after["timeout"]
    return 100.0 * ((kb - ka) - (rate_before / 100.0) * (viable(after) - viable(before))) / corpus_viable


CENSUS_COMMANDS = ("census", "lint", "bank", "rowless")


def emit(text, summary, exact=False):
    """Print a report and, when asked, append it to the summary file. `exact` keeps a final newline
    as it is, where the other reports end with the blank line `print` adds."""
    print(text, end="" if exact and text.endswith("\n") else "\n")
    if summary:
        with open(summary, "a") as fh:
            fh.write(text)


def run_orphans(args):
    settings = load_settings(args.settings)
    lost = orphans(settings.triage, load_renames(settings.renames), args.root)
    for name in lost:
        print(f"mutation_ledger: triage rows name `{name}`, which is no package in the tree; "
              f"if it was renamed, add a row for it to {settings.renames}, and if it was deleted, "
              "remove its rows", file=sys.stderr)
    return 1 if lost else 0


def run_snapshot(args):
    by_module = load_settings(args.settings).by_module if args.settings else frozenset()
    n = write_snapshot(args.out, read_shards(args.shards, by_module),
                       {"census": args.census, "run": args.run, "sha": args.sha})
    print(f"wrote {args.out} ({os.path.getsize(args.out)} bytes gzipped, {n} raw)")
    return 0


def run_check_command(args):
    settings = load_settings(args.settings)
    args.triage = args.triage or str(settings.triage)
    args.renames = args.renames or str(settings.renames)
    args.survivors_dir = args.survivors_dir or str(settings.survivors)
    code, text = run_check(args, settings)
    emit(text, args.summary)
    return code


def run_gate_command(args):
    settings = load_settings(args.settings)
    code, text = run_gate(args.run_dir, args.triage or str(settings.triage),
                          args.renames or str(settings.renames), settings, args.base_ref)
    emit(text, args.summary, exact=True)
    return code


def run_census_command(args):
    settings = load_settings(args.settings)
    if args.cmd == "lint":
        problems = lint_problems(settings)
        for p in problems:
            print(f"mutation_ledger: {p}", file=sys.stderr)
        return 1 if problems else 0
    if args.cmd == "bank":
        print("mutation_ledger: banked", dict(bank(settings)))
        return 0
    if args.cmd == "rowless":
        print(f"mutation_ledger: {write_carried(args.census, settings)} key(s) carried")
        return 0
    chain = load_renames(settings.renames)
    triage = read_triage(settings.triage, chain, home=settings.home, home_forms=settings.home_forms)
    carried = read_carried(settings.carried, chain)
    if args.shards:
        surv, label = read_outcomes(args.shards, settings.by_module), "this census"
    else:
        meta, surv = read_committed(args.census, settings)
        label = f"census {meta['census']}"
    problems = census_check(surv, triage, carried, chain)
    emit(render_census(label, len(surv), problems, len(carried), settings), args.summary)
    return 1 if problems else 0


def main(argv):
    if argv[:1] == ["--selftest"]:
        return selftest()
    ap = argparse.ArgumentParser(description=" ".join(__doc__.split("\n\n")[0].split()))
    sub = ap.add_subparsers(dest="cmd", required=True)

    def settings_option(p, required=True):
        p.add_argument("--settings", required=required, metavar="PATH", help="the settings file")

    o = sub.add_parser("orphans", help="fail when a triage row's crate names no package")
    settings_option(o)
    o.add_argument("--root", default=".")
    for name in ("check", "snapshot"):
        p = sub.add_parser(name)
        settings_option(p, required=name == "check")
        p.add_argument("--census", required=True)
        p.add_argument("--run", required=True)
        p.add_argument("--sha", required=True)
        p.add_argument("shards", nargs="+")
        if name == "check":
            p.add_argument("--survivors-dir")
            p.add_argument("--triage")
            p.add_argument("--renames")
            p.add_argument("--snapshot-out")
            p.add_argument("--summary")
            p.add_argument("--repo", default=".")
        else:
            p.add_argument("--out", required=True)
    gate_p = sub.add_parser("gate", help="decide a finished run against the triage ledger")
    settings_option(gate_p)
    gate_p.add_argument("--run-dir", default="mutants.out")
    gate_p.add_argument("--triage")
    gate_p.add_argument("--renames")
    gate_p.add_argument("--summary")
    gate_p.add_argument("--base-ref", help="a revision whose triage file a cleared row must differ from")
    cap_p = sub.add_parser("cap", help="report the cap failure; always exits 1")
    cap_p.add_argument("--minutes", type=int, required=True)
    cap_p.add_argument("--summary")
    plan_p = sub.add_parser("plan", help="print the shard list for a diff of N mutants")
    plan_p.add_argument("--count", type=int, required=True)
    plan_p.add_argument("--per-shard", type=int, required=True)
    plan_p.add_argument("--max-shards", type=int, required=True)
    c = sub.add_parser("census")
    settings_option(c)
    c.add_argument("shards", nargs="*")
    c.add_argument("--census")
    c.add_argument("--summary")
    settings_option(sub.add_parser("lint"))
    settings_option(sub.add_parser("bank"))
    r = sub.add_parser("rowless")
    settings_option(r)
    r.add_argument("--census")
    args = ap.parse_args(argv)
    caught = (ValueError, FileNotFoundError, IndexError) if args.cmd in CENSUS_COMMANDS \
        else (ValueError, FileNotFoundError)
    try:
        if args.cmd == "plan":
            print(json.dumps(plan(args.count, args.per_shard, args.max_shards), separators=(",", ":")))
            return 0
        if args.cmd == "cap":
            emit(cap_text(args.minutes), args.summary, exact=True)
            return 1
        return {
            "orphans": run_orphans, "snapshot": run_snapshot, "check": run_check_command,
            "gate": run_gate_command,
        }.get(args.cmd, run_census_command)(args)
    except caught as e:
        print(f"mutation_ledger: {e}", file=sys.stderr)
        return 2


def selftest_inflow():
    class Fake:
        """Commit `old` predates the previous census; `new` does not. PR 12 wrote `new`."""

        def __init__(self, table):
            self.table = table

        def commit_of(self, path, line):
            return self.table.get((path, line))

        def predates(self, sha):
            return sha == "old"

        def pr_of(self, sha):
            return "#12"

    def mk(root, name, lines):
        d = pathlib.Path(root) / name
        d.mkdir()
        (d / "missed.txt").write_text("\n".join(lines) + "\n")
        return str(d)

    # A `by_module` crate keys each driver module apart, so two `Handoff::pack`s are two keys.
    by = frozenset({"driver_process_contract"})
    a = parse_mutant("crates/driver_process_contract/src/e1000e.rs:9:5: replace | with ^ in Handoff::pack", by)
    b = parse_mutant("crates/driver_process_contract/src/extensible_host_controller_interface/"
                     "proofs.rs:3:5: replace | with ^ in Handoff::pack", by)
    assert a[0] == "driver_process_contract::e1000e", a
    assert b[0] == "driver_process_contract::extensible_host_controller_interface", b
    assert parse_mutant("crates/driver_process_contract/src/lib.rs:1:1: replace f -> u8 with 0", by)[0] \
        == "driver_process_contract"
    assert parse_mutant("crates/e1000e/src/descriptor.rs:9:5: replace | with ^ in f")[0] == "e1000e"

    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        ren = tmp / "renames.csv"
        ren.write_text("old,new,commit,date\nlinedisc,lineedit,abc,2026-07-30\n")
        # The previous census: one survivor that stays, one in a crate that will be renamed, and a
        # function holding one copy of an operator swap.
        old = mk(tmp, "old", [
            "crates/stays/src/lib.rs:10:5: replace < with <= in keep",
            "crates/linedisc/src/lib.rs:7:5: replace + with - in shift",
            "crates/dup/src/lib.rs:5:5: replace > with >= in twice",
        ])
        sd = tmp / "survivors"
        write_snapshot(sd / "2026-09-21.csv.gz", read_shards([old]),
                       {"census": "2026-09-21", "run": "1", "sha": "oldsha"})
        # This census: the three above (the renamed crate under its new name, the duplicate now
        # twice), a triaged new survivor, an untriaged one, a new one on a line that predates the
        # previous census, and a constant's operator swap with no enclosing function.
        new = mk(tmp, "new", [
            "crates/stays/src/lib.rs:11:5: replace < with <= in keep",
            "crates/lineedit/src/lib.rs:7:5: replace + with - in shift",
            "crates/dup/src/lib.rs:5:5: replace > with >= in twice",
            "crates/dup/src/lib.rs:50:5: replace > with >= in twice",
            "crates/fresh/src/lib.rs:3:5: replace == with != in checked",
            "crates/fresh/src/lib.rs:9:5: replace Fresh::get -> u8 with 0",
            "crates/ancient/src/lib.rs:4:5: replace - with / in ancient_fn",
            "crates/fresh/src/lib.rs:20:5: replace | with ^",
        ])
        tri = tmp / "triage.csv"
        tri.write_text(
            "crate,function,mutation,disposition,reason,kind,verified,home\n"
            "fresh,checked,replace == with !=,killed,a_test_names_it,,,\n"
            "fresh,Fresh::get,replace Fresh::get -> u8 with 0,gap,needs a clock,,,\n"
        )
        table = {
            ("crates/stays/src/lib.rs", 11): "old",
            ("crates/lineedit/src/lib.rs", 7): "old",
            ("crates/dup/src/lib.rs", 5): "old",
            ("crates/dup/src/lib.rs", 50): "new",
            ("crates/fresh/src/lib.rs", 3): "new",
            ("crates/fresh/src/lib.rs", 9): "new",
            ("crates/fresh/src/lib.rs", 20): "new",
            ("crates/ancient/src/lib.rs", 4): "old",
        }

        st = Settings(triage=tmp / "triage.csv", renames=ren, survivors=sd, carried=tmp / "carried.csv",
                      baseline=tmp / "baseline.txt", by_module=frozenset(), home=None, home_forms="")

        def go(triage_path):
            ns = argparse.Namespace(census="2026-10-03", run="2", sha="newsha", survivors_dir=str(sd),
                                    triage=str(triage_path), renames=str(ren), snapshot_out=str(tmp / "o.csv.gz"),
                                    shards=[new], repo=".")
            return run_check(ns, st, Fake(table))

        code, text = go(tri)
        assert code == 1, text
        # untriaged: the duplicate's second copy and the constant's swap; triaged: two in `fresh`
        assert "| dup | `twice` | `replace > with >=` | #12 |" in text, text
        assert "| fresh | `` | `replace | with ^` | #12 |" in text, text
        assert "2 untriaged" in text, text
        # a renamed crate is not new, an old line is not inflow, a triaged row is not listed
        assert "shift" not in text and "keep" not in text and "checked" not in text, text
        assert "unattributed, not failed): 1" in text, text
        assert "ancient_fn" not in text, text
        # with every inflow key triaged the check passes, and the snapshot round-trips
        full = tmp / "full.csv"
        full.write_text(tri.read_text()
                        + "dup,twice,replace > with >=,equivalent,both arms refuse,algebraic,2026-10-01,\n"
                        + "fresh,,replace | with ^,equivalent,disjoint bits,algebraic,2026-10-01,\n")
        code, text = go(full)
        assert code == 0 and "0 untriaged" in text.replace("**", ""), text
        meta, c = read_snapshot(tmp / "o.csv.gz")
        assert meta["sha"] == "newsha" and sum(c.values()) == 8, (meta, c)
        # no earlier list: nothing to diff, never red
        ns = argparse.Namespace(census="2026-09-01", run="0", sha="s", survivors_dir=str(sd),
                                triage=str(tri), renames=str(ren), snapshot_out=None, shards=[new], repo=".")
        code, text = run_check(ns, st, Fake(table))
        assert code == 0 and "nothing to diff" in text, text
        # a bad disposition is an input error, not a silent non-match
        bad = tmp / "bad.csv"
        bad.write_text("crate,function,mutation,disposition,reason,kind,verified,home\nx,f,m,fixed,because\n")
        try:
            read_triage(bad, {})
        except ValueError:
            pass
        else:
            raise AssertionError("a bad disposition was accepted")
        # a crate renamed without a rename row strands its triage rows; the row un-strands them
        for name in ("lib_now", "kept"):
            (tmp / "crates" / name / "src").mkdir(parents=True)
            (tmp / "crates" / name / "Cargo.toml").write_text("")
        rows = tmp / "rows.csv"
        rows.write_text("crate,function,mutation,disposition,reason,kind,verified,home\n"
                        "lib_was,f,m,equivalent,r\nkept,f,m,equivalent,r,algebraic,2026-10-01,\n")
        assert orphans(rows, {}, tmp) == ["lib_was"]
        assert orphans(rows, {"lib_was": "lib_now"}, tmp) == []
    # the key's three shapes
    assert parse_mutant("crates/a/src/lib.rs:1:2: replace < with <= in T<'a>::f")[:3] == ("a", "T<'a>::f", "replace < with <=")
    assert parse_mutant("crates/a/src/lib.rs:1:2: replace X::g -> u64 with 0")[:3] == ("a", "X::g", "replace X::g -> u64 with 0")
    assert parse_mutant("crates/a/src/lib.rs:1:2: replace | with ^")[:3] == ("a", "", "replace | with ^")
    assert parse_mutant("crates/a/src/lib.rs:1:2: replace verify with ()")[:3] == ("a", "verify", "replace verify with ()")


def selftest_diff_gate():
    def mk_run(root, name, missed=(), timed_out=(), complete=True):
        d = root / name
        d.mkdir()
        if complete:
            (d / "outcomes.json").write_text("[]")
        if missed:
            (d / "missed.txt").write_text("\n".join(missed) + "\n")
        if timed_out:
            (d / "timeout.txt").write_text("\n".join(timed_out) + "\n")
        return str(d)

    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        tri = root / "triage.csv"
        tri.write_text(
            "crate,function,mutation,disposition,reason,kind,verified,home\n"
            "fresh,checked,replace == with !=,equivalent,both arms refuse,algebraic,2026-10-01,\n"
            "fresh,loader,replace ! with =,gap,needs a clock,,,\n"
            "fresh,dup,replace * with /,killed,a census on another host saw it die,,,\n"
        )
        renames = root / "renames.csv"
        renames.write_text("old,new,commit,date\nstale,fresh,abc,2026-10-01\n")
        no_renames = str(root / "absent.csv")
        st = Settings(triage=tri, renames=renames, survivors=root / "survivors", carried=root / "carried.csv",
                      baseline=root / "baseline.txt", by_module=frozenset(), home=None, home_forms="")
        settings_file = root / "settings.toml"
        settings_file.write_text(
            f'triage = "{st.triage}"\nrenames = "{st.renames}"\nsurvivors = "{st.survivors}"\n'
            f'carried = "{st.carried}"\nbaseline = "{st.baseline}"\n')
        sf = str(settings_file)

        # An equivalent row and a gap row clear their survivors; a killed row and a missing row
        # do not, and the summary says which failure each is.
        run = mk_run(root, "run", missed=[
            "crates/fresh/src/lib.rs:3:5: replace == with != in checked",
            "crates/fresh/src/lib.rs:9:5: replace ! with = in loader",
            "crates/fresh/src/lib.rs:12:5: replace < with <= in strict",
            "crates/fresh/src/lib.rs:30:5: replace + with - in plus",
            "crates/fresh/src/lib.rs:33:5: replace * with / in dup",
        ])
        code, text = run_gate(run, str(tri), no_renames, st)
        assert code == 1, text
        assert "| fresh | `strict` | `replace < with <=` | missed |" in text, text
        assert "| fresh | `plus` | `replace + with -` | missed |" in text, text
        assert "3 untriaged" in text, text
        assert "`killed` row is false here" in text, text

        full = root / "full.csv"
        full.write_text(
            "crate,function,mutation,disposition,reason,kind,verified,home\n"
            "fresh,checked,replace == with !=,equivalent,both arms refuse,algebraic,2026-10-01,\n"
            "fresh,loader,replace ! with =,gap,needs a clock,,,\n"
            "fresh,dup,replace * with /,equivalent,both orders refuse,algebraic,2026-10-01,\n"
            "fresh,strict,replace < with <=,equivalent,disjoint arms,algebraic,2026-10-01,\n"
            "fresh,plus,replace + with -,equivalent,wraps anyway,algebraic,2026-10-01,\n"
        )
        code, text = run_gate(run, str(full), no_renames, st)
        assert code == 0 and "clean" in text, text

        # A timeout is untriaged the same as a survivor: the gate cannot tell a hang from a slow
        # test, so only a row clears it.
        hung = mk_run(root, "hung", timed_out=[
            "crates/fresh/src/lib.rs:40:5: replace < with <= in walks",
        ])
        code, text = run_gate(hung, str(tri), no_renames, st)
        assert code == 1 and "timeout" in text, text
        code, text = run_gate(hung, str(full), no_renames, st)
        assert code == 1, text
        full.write_text(full.read_text() + "fresh,walks,replace < with <=,gap,guards a real hang,,,\n")
        code, text = run_gate(hung, str(full), no_renames, st)
        assert code == 0, text

        # The key is crate-renamed on both sides, so a row under the old name still matches.
        stale = mk_run(root, "stale", missed=[
            "crates/stale/src/lib.rs:3:5: replace == with != in checked",
        ])
        code, _text = run_gate(stale, str(tri), str(renames), st)
        assert code == 0

        # A run that never completed is exit 2, never a pass; so is a malformed ledger row. Both
        # go through main, because the exit code is the contract the workflow consumes.
        assert main(["gate", "--run-dir", mk_run(root, "empty", complete=False),
                     "--triage", str(tri), "--renames", no_renames, "--settings", sf]) == 2
        assert main(["gate", "--run-dir", mk_run(root, "clean"),
                     "--triage", str(tri), "--renames", no_renames, "--settings", sf]) == 0
        bad = root / "bad.csv"
        bad.write_text("crate,function,mutation,disposition,reason,kind,verified,home\nx,f,m,fixed,because\n")
        assert main(["gate", "--run-dir", run, "--triage", str(bad), "--renames", no_renames, "--settings", sf]) == 2

        # An expiring row: with a base ledger, a live row identical to the base's is stale, and a
        # row the pull request added or changed clears. `decide` takes the ledgers directly, so no git.
        chain = {}
        now = read_triage(str(full), chain)
        survivors = read_survivors(run)
        assert decide(survivors, now, chain, None)[1] == []
        _c, stale, _k = decide(survivors, now, chain, dict(now))
        assert {w for _k2, _kinds, w in stale} == {"stale"} and len(stale) == 5, stale
        older = dict(now)
        key = ("fresh", "strict", "replace < with <=")
        older[key] = now[key]._replace(verified="2026-09-01")
        _c, stale, _k = decide(survivors, now, chain, older)
        assert key not in [k for k, _kinds, _w in stale] and len(stale) == 4, stale
        del older[("fresh", "plus", "replace + with -")]
        _c, stale, _k = decide(survivors, now, chain, older)
        assert len(stale) == 3, stale
        assert "its row is unchanged" in render_gate(stale, 5, 2, "triage.csv")

        # The cap always fails, with the message that names the ways out and the shard's minutes.
        assert main(["cap", "--minutes", "16"]) == 1
        assert "split this pull request or triage by hand" in cap_text(16)
        assert "in 16 minutes" in cap_text(16)

        # The plan: no shard for no mutants, one for a small diff, enough that none holds more
        # than the per-shard figure, and never more than the bound.
        assert plan(0, 200, 16) == []
        assert plan(1, 200, 16) == [0]
        assert plan(200, 200, 16) == [0]
        assert plan(201, 200, 16) == [0, 1]
        assert plan(1600, 200, 16) == list(range(8))
        assert plan(10_000, 200, 16) == list(range(16))
        for bad in ((-1, 200, 16), (5, 0, 16), (5, 200, 0)):
            try:
                plan(*bad)
            except ValueError:
                pass
            else:
                raise AssertionError(f"plan{bad} was accepted")


def selftest_survivor_rows():
    MS = "mile" + "stone"  # keeps the citation lint from reading fixtures as citations
    R = Row
    key = lambda f: ("c", f, "replace < with <=")  # noqa: E731
    triage = {
        key("ok"): R("equivalent", "r", "algebraic", "2026-10-27"),
        key("gap"): R("gap", "r", "", "", f"{MS} 1"),
        key("stale"): R("killed", "r"),
    }
    surv = {key(f): {"missed"} for f in ("ok", "gap", "stale", "none", "carried")}
    got = census_check(surv, triage, {key("carried")}, {})
    assert [(p[0][1], p[2]) for p in got] == [("none", "row"), ("stale", "row")], got
    # a renamed crate's survivor meets the row written under the new name
    assert census_check({("old", "ok", "replace < with <="): {"missed"}},
                        {("c", "ok", "replace < with <="): triage[key("ok")]}, set(), {"old": "c"}) == []
    plain = Settings(*(pathlib.Path(n) for n in ("t.csv", "r.csv", "s", "c.csv", "b.txt")), frozenset(), None, "")
    assert "2 survivor key(s) fail" in render_census("x", 5, got, 1, plain)

    # the shape rules of the three columns
    ok = lambda **kw: row_problem(R(**kw), *NIFE_HOME)  # noqa: E731
    assert ok(disposition="equivalent", reason="r", kind="unclassified") is None
    assert ok(disposition="equivalent", reason="r", kind="caller", verified="2026-10-27") is None
    assert "needs a kind" in ok(disposition="equivalent", reason="r")
    assert "needs the date" in ok(disposition="equivalent", reason="r", kind="algebraic")
    assert "has not been read" in ok(disposition="equivalent", reason="r", kind="unclassified", verified="2026-10-27")
    assert "no kind" in ok(disposition="gap", reason="r", kind="caller")
    assert "only a `gap` row" in ok(disposition="killed", reason="r", home=f"{MS} 3")
    assert "not `milestone N`" in ok(disposition="gap", reason="r", home="soon")
    assert ok(disposition="gap", reason="r", home="BUGS notes/x.md") is None
    assert "YYYY-MM-DD" in ok(disposition="gap", reason="r", verified="yesterday")

    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        st = Settings(triage=root / "triage.csv", renames=root / "renames.csv", survivors=root / "survivors",
                      carried=root / "carried.csv", baseline=root / "baseline.txt", by_module=frozenset(),
                      home=NIFE_HOME[0], home_forms=NIFE_HOME[1])
        dangling = lambda home: f"home {home!r}: no such record" if home == f"{MS} 9" else None  # noqa: E731

        head = ",".join(TRIAGE_FIELDS) + "\n"
        tri = st.triage
        tri.write_text(head + "c,f,replace < with <=,equivalent,r,unclassified,,\n"
                       "c,g,replace < with <=,gap,r,,,\n"
                       f"c,h,replace < with <=,gap,r,,,{MS} 7\n")
        assert dict(counts_of(read_triage(tri, {}))) == {"unclassified": 1, "homeless_gap": 1}
        st.baseline.write_text("unclassified=1\nhomeless_gap=1\n")
        assert lint_problems(st, dangling) == []
        # a new unclassified row, a new homeless gap and a dangling home each fail
        tri.write_text(tri.read_text() + "c,i,replace < with <=,equivalent,r,unclassified,,\n"
                       f"c,j,replace < with <=,gap,r,,,{MS} 9\n"
                       "c,k,replace < with <=,gap,r,,,\n")
        got = lint_problems(st, dangling)
        assert len(got) == 3 and any("unclassified is 2" in p for p in got) \
            and any("homeless_gap is 2" in p for p in got) and any(f"{MS} 9" in p for p in got), got
        # banking up is refused, banking down is not
        try:
            bank(st)
        except ValueError:
            pass
        else:
            raise AssertionError("banked up")
        tri.write_text(head + "c,f,replace < with <=,equivalent,r,unclassified,,\n")
        assert bank(st)["unclassified"] == 1 and read_baseline(st.baseline) == {"unclassified": 1, "homeless_gap": 0}
        # a carried key that now has a row must leave the list
        st.carried.write_text("crate,function,mutation\nc,f,replace < with <=\nc,zz,replace < with <=\n")
        got = lint_problems(st, dangling)
        assert len(got) == 1 and "now has a row" in got[0], got

        # shards: missed.txt lines key like the inflow check, and no outcome file is an input error
        shard = root / "shard"
        shard.mkdir()
        (shard / "missed.txt").write_text("crates/c/src/lib.rs:3:5: replace < with <= in f\n")
        assert read_outcomes([shard]) == {("c", "f", "replace < with <="): {"missed"}}
        try:
            read_outcomes([root / "nothing"])
        except FileNotFoundError:
            pass
        else:
            raise AssertionError("an empty input passed")



# nife's pattern for a `gap` row's home and the words that name its forms, for the fixtures that
# relied on them before they became settings.
NIFE_HOME = (re.compile(r"^(?:milestone \d+|proposal [a-z0-9][a-z0-9-]*|BUGS \S+)$"),
             "`milestone N`, `proposal SLUG` or `BUGS PATH`")


def selftest_settings():
    toml = r'''triage = "notes/project-metrics/mutation-triage.csv"
renames = "notes/project-metrics/mutation-census-renames.csv"
survivors = "notes/project-metrics/mutation-survivors"
carried = "notes/project-metrics/mutation-rowless-survivors.csv"
baseline = "notes/project-metrics/mutation-triage-baseline.txt"
by_module = ["driver_process_contract"]
home = '^(?:milestone \d+|proposal [a-z0-9][a-z0-9-]*|BUGS \S+)$'
home_forms = "`milestone N`, `proposal SLUG` or `BUGS PATH`"
'''

    def refused(text, word):
        with tempfile.TemporaryDirectory() as tmp:
            p = pathlib.Path(tmp) / "settings.toml"
            p.write_text(text)
            try:
                load_settings(p)
            except ValueError as e:
                return word in str(e) and str(e).startswith(f"{p}: ")
            return False

    with tempfile.TemporaryDirectory() as tmp:
        p = pathlib.Path(tmp) / "settings.toml"
        p.write_text(toml)
        s = load_settings(p)
        assert s.triage == pathlib.Path("notes/project-metrics/mutation-triage.csv"), s
        assert s.renames == pathlib.Path("notes/project-metrics/mutation-census-renames.csv"), s
        assert s.survivors == pathlib.Path("notes/project-metrics/mutation-survivors"), s
        assert s.carried == pathlib.Path("notes/project-metrics/mutation-rowless-survivors.csv"), s
        assert s.baseline == pathlib.Path("notes/project-metrics/mutation-triage-baseline.txt"), s
        assert s.by_module == frozenset({"driver_process_contract"}), s
        assert s.home.pattern == NIFE_HOME[0].pattern and s.home_forms == NIFE_HOME[1], s
        # the optional keys default to none
        p.write_text("".join(ln + "\n" for ln in toml.splitlines()[:5]))
        s = load_settings(p)
        assert s.by_module == frozenset() and s.home is None and s.home_forms == "", s
    assert refused(toml.replace('triage = "notes/project-metrics/mutation-triage.csv"\n', ""), "triage")
    assert refused(toml + 'extra = "x"\n', "extra")
    assert refused("".join(ln + "\n" for ln in toml.splitlines() if not ln.startswith("home_forms")), "home")
    assert refused("".join(ln + "\n" for ln in toml.splitlines() if not ln.startswith("home =")), "home_forms")


def selftest_arithmetic():
    c = collections.Counter(caught=6, missed=2, timeout=2, unviable=5)
    assert viable(c) == 10 and killed(c) == 80.0, (viable(c), killed(c))
    assert killed(collections.Counter()) == 0.0
    # the points of two crates sum to the corpus rate move
    before = [collections.Counter(caught=6, missed=2, timeout=2, unviable=5),
              collections.Counter(caught=30, missed=10, timeout=0)]
    after = [collections.Counter(caught=9, missed=1, timeout=2, unviable=5),
             collections.Counter(caught=33, missed=17, timeout=1)]
    tb, ta = total(before), total(after)
    rate_before = killed(tb)
    summed = sum(points(b, a, rate_before, viable(ta)) for b, a in zip(before, after))
    assert abs(summed - (killed(ta) - rate_before)) < 1e-9, (summed, killed(ta) - rate_before)


def selftest():
    selftest_inflow()
    selftest_diff_gate()
    selftest_survivor_rows()
    selftest_settings()
    selftest_arithmetic()
    print("mutation_ledger selftest: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
