#!/usr/bin/env python3
"""A workflow says where somebody watched it fail, or says that nobody has.

    python3 observed_failing.py --cutoff-commit SHA --cutoff-date YYYY-MM-DD [--root DIR] [--note TEXT]
    python3 observed_failing.py --list [--root DIR]
    python3 observed_failing.py --verify-runs [--root DIR] [--repo OWNER/NAME]
    python3 observed_failing.py --selftest

The helper's name, the `Observed failing:` spelling and the cutoff are provisional. A repository
passes its own cutoff: the commit at which it began requiring the record, and the UTC date the rule
landed, which its message names beside the commit. `--note` is an optional document to name after a
missing record; `--repo` is the repository `--verify-runs` asks the API about, and defaults to
`GITHUB_REPOSITORY`.

# WHY

A new gate ships against a tree where its defect is absent, so its first result is green, and green
is also what it reports if it cannot fire at all. `falsifications.yml` replayed nothing for three
weeks and reported success; `coe-architect-label.yml` applied no label and reported pass. Neither
had been run once before it was trusted (nifeos/record:notes/corrections/2026-09-23-the-sweep-that-swept-nothing.md).
DECISIONS §134 (a harness carries a machine-replayable falsification record, or it is not
evidence) already makes a Kani harness carry the patch that turns it red. This is the same
demand made of a workflow, in a weaker form on purpose: a cited run, not a replayable patch.

# THE RULE

Every file in `.github/workflows/` carries at least one full-line, column-zero comment of one of
these shapes:

    # Observed failing: 2026-10-04, run 37226530740: what went red, or what fired, and why that is
    #   the thing this workflow exists to catch.
    # Observed failing: 2026-10-04, by script: what was broken on purpose, what was run against it,
    #   and why a real run could not be staged.
    # Observed failing: never. Why not, and what would stage it.

The first is the standard. "Failing" means the arm that carries the workflow's claim went off: a
red job for a gate, and for a workflow green by design (a labeler, a sweep that reports survivors
in its summary) the label applied or the finding reported.

**`never` is accepted only for a workflow this tree already had when the rule landed**, and that is
derived from git rather than written in the record: the file's earliest commit, following renames,
must be an ancestor of the cutoff commit. A new workflow therefore cannot ship with `never`, on any
branch however old; it ships with a run. That is the rung-two half. A clone too shallow to answer is
refused rather than guessed at.

A file with both an observation and a `never` contradicts itself and fails.

# BUGS

- **A cited run is not checked by the lint.** `script/lint` has no network, so a typo'd or invented
  run id passes it. `--verify-runs` checks each one against the API (it exists, and its workflow
  path is the file citing it) and was run over the whole backfill when this landed; nothing runs it
  on a schedule.
- **One record per file, not per job.** `ci.yml` has more than twenty jobs and its record is about
  one of them. A job added to an existing workflow, or a failure arm added to an existing step,
  inherits the file's record and carries no claim of its own. The milestone asks for the second;
  nothing here can tell a new arm from an edited line.
- **Whether the cited run failed for the right reason is a reading, not a check.** `--verify-runs`
  shows the conclusion; a red run that died on infrastructure (`ci-failing.yml`'s first run, on a
  `jq` argument limit) looks the same as one that caught its defect. The record's prose is where
  that difference is stated.

Name: provisional, minted 2026-10-04 (UTC) in nife as milestone 640's helper and shared from
2026-12-18 (UTC) for nifeos/record#619 step 4. `observed_failing` for the record it reads. calef
has not named it.
"""

import json
import os
import re
import subprocess
import sys
from datetime import datetime

WORKFLOW_DIR = ".github/workflows"

RECORD = re.compile(r"^#\s*Observed failing:\s*(.*)$")
OBSERVED_RUN = re.compile(r"^(\d{4}-\d{2}-\d{2}), run (\d+)\b(.*)$")
OBSERVED_SCRIPT = re.compile(r"^(\d{4}-\d{2}-\d{2}), by script:\s*(\S.*)$")
NEVER = re.compile(r"^never\.\s*(\S.*)?$")


def parse(text):
    """Return (observations, never_reasons, errors) for one workflow's text.

    An observation is (date, run_id or None); a never is its reason.
    """
    observed, never, errors = [], [], []
    for n, line in enumerate(text.splitlines(), 1):
        m = RECORD.match(line)
        if not m:
            continue
        body = m.group(1).strip()
        r = OBSERVED_RUN.match(body)
        s = OBSERVED_SCRIPT.match(body)
        v = NEVER.match(body)
        if r or s:
            date = (r or s).group(1)
            try:
                datetime.strptime(date, "%Y-%m-%d")
            except ValueError:
                errors.append(f"line {n}: '{date}' is not a date (YYYY-MM-DD, UTC)")
                continue
            if r and not r.group(3).strip(" :"):
                errors.append(f"line {n}: a run with no account of what it showed")
                continue
            observed.append((date, r.group(2) if r else None))
        elif v:
            if not v.group(1):
                errors.append(f"line {n}: `never.` with no reason after it")
                continue
            never.append(v.group(1))
        else:
            errors.append(
                f"line {n}: unreadable record; expected `<YYYY-MM-DD>, run <id>: ...`, "
                "`<YYYY-MM-DD>, by script: ...` or `never. <reason>`"
            )
    return observed, never, errors


def judge(name, text, predates, cutoff_commit, cutoff_date, note=None):
    """Return a list of failure messages for one workflow. Empty means it passes.

    `predates` is whether the tree already had this file at `cutoff_commit`.
    """
    observed, never, errors = parse(text)
    out = [f"{name}: {e}" for e in errors]
    if not (observed or never or errors):
        tail = f"; see {note}." if note else "."
        out.append(
            f"{name}: no `# Observed failing:` record. Cite a run where this workflow went red (or "
            f"fired) for the reason it exists{tail}"
        )
    if observed and never:
        out.append(f"{name}: says both that it was watched failing and that it never was")
    if never and not observed:
        if not predates:
            out.append(
                f"{name}: `never` is only for a workflow main already had at {cutoff_commit[:9]} "
                f"({cutoff_date}); this one is newer, so it ships with a run that watched it fail"
            )
    return out


def oldest_commits(paths, cwd=None):
    """Map each path to the oldest commit that touches it, following renames, or None.

    One `git log` over all history replaces a `git log --follow` per path. Commits come newest
    first, so walking them in order and keeping the last one seen for a path is the same answer as
    `--follow`'s last line: an `A` entry (the path appears) records the commit and a rename entry
    moves the path being tracked to its old name and records the commit. Only `A` and `R` entries
    are asked for, which is why the pass costs one process and not one per workflow.

    A path whose trail does not end in an `A` entry (a rename made inside a merge commit, which a
    plain `git log` does not show) falls back to `git log --follow` for that path alone, so the
    answer never differs from the per-path one.
    """
    out = subprocess.run(
        ["git", "-c", "core.quotepath=off", "log", "-M", "--diff-filter=AR", "--name-status",
         "--format=%x00%H"],
        capture_output=True, text=True, check=True, cwd=cwd,
    ).stdout
    tracked = {p: p for p in paths}  # path -> the name it had at the commit being read
    oldest = {p: None for p in paths}
    complete = set()  # paths whose trail ended in an `A` entry
    for chunk in out.split("\0")[1:]:
        sha, _, body = chunk.partition("\n")
        for line in body.splitlines():
            fields = line.split("\t")
            if fields[0] == "A":
                new = fields[1]
                old = None
            elif fields[0].startswith("R") and len(fields) == 3:
                old, new = fields[1], fields[2]
            else:
                continue
            for p, name in tracked.items():
                if name == new:
                    oldest[p] = sha
                    if old is None:
                        complete.add(p)
                    else:
                        tracked[p] = old
                        complete.discard(p)
    for p in paths:
        if p not in complete:
            oldest[p] = follow_oldest(p, cwd)
    return oldest


def follow_oldest(path, cwd=None):
    """The oldest commit touching `path`, following renames, by `git log --follow`; None if none."""
    out = subprocess.run(
        ["git", "log", "--follow", "--format=%H", "--", path],
        capture_output=True, text=True, check=True, cwd=cwd,
    ).stdout.split()
    return out[-1] if out else None


def predates(commit, cutoff, cwd=None):
    """Whether a file's oldest commit (None: uncommitted, so new) is an ancestor of the cutoff."""
    if commit is None:
        return False
    return subprocess.run(
        ["git", "merge-base", "--is-ancestor", commit, cutoff],
        capture_output=True, cwd=cwd,
    ).returncode == 0


def workflows(root="."):
    directory = os.path.join(root, WORKFLOW_DIR)
    names = sorted(f for f in os.listdir(directory) if f.endswith((".yml", ".yaml")))
    return [f"{WORKFLOW_DIR}/{f}" for f in names]


def lint(root, cutoff_commit, cutoff_date, note=None):
    shallow = subprocess.run(
        ["git", "rev-parse", "--is-shallow-repository"], capture_output=True, text=True,
        check=True, cwd=root,
    ).stdout.strip()
    if shallow == "true":
        print(
            "observed-failing: this clone is shallow, so a workflow's age cannot be read and `never` "
            "cannot be judged. Fetch full history (CI: `fetch-depth: 0`).",
            file=sys.stderr,
        )
        return 1
    if subprocess.run(["git", "cat-file", "-e", cutoff_commit + "^{commit}"],
                      capture_output=True, cwd=root).returncode != 0:
        print(f"observed-failing: {cutoff_commit} is not in this clone, so `never` cannot be judged",
              file=sys.stderr)
        return 1
    paths = workflows(root)
    if not paths:
        # Zero is loud: a rename of the directory must not turn this into a pass over nothing.
        print(f"observed-failing: no workflows under {WORKFLOW_DIR}; refusing to pass over nothing",
              file=sys.stderr)
        return 1
    failures, seen, unwatched = [], 0, 0
    oldest = oldest_commits(paths, cwd=root)
    for p in paths:
        with open(os.path.join(root, p)) as f:
            text = f.read()
        observed, never, _ = parse(text)
        old = predates(oldest[p], cutoff_commit, cwd=root)
        seen += bool(observed)
        unwatched += bool(never and not observed and old)
        failures += judge(p, text, old, cutoff_commit, cutoff_date, note)
    for msg in failures:
        print(msg, file=sys.stderr)
    print(f"observed-failing: {len(paths)} workflows, {seen} watched failing, "
          f"{unwatched} never (each on main by {cutoff_date}, at {cutoff_commit[:9]})")
    return 1 if failures else 0


def list_records(root="."):
    for p in workflows(root):
        with open(os.path.join(root, p)) as f:
            observed, never, errors = parse(f.read())
        if observed:
            what = "; ".join(f"{d} run {r}" if r else f"{d} by script" for d, r in observed)
        elif never:
            what = "never"
        else:
            what = "NO RECORD" if not errors else "UNREADABLE"
        print(f"{os.path.basename(p):32} {what}")
    return 0


def verify_runs(root, repo):
    bad = 0
    for p in workflows(root):
        with open(os.path.join(root, p)) as f:
            observed, _, _ = parse(f.read())
        for date, run in observed:
            if run is None:
                continue
            r = subprocess.run(["gh", "api", f"repos/{repo}/actions/runs/{run}"],
                               capture_output=True, text=True)
            if r.returncode != 0:
                print(f"{p}: run {run} not found", file=sys.stderr)
                bad += 1
                continue
            j = json.loads(r.stdout)
            ok = j.get("path") == p and j.get("created_at", "").startswith(date)
            bad += not ok
            print(f"{'ok ' if ok else 'BAD'} {os.path.basename(p):32} run {run} "
                  f"{j.get('created_at', '')[:10]} {j.get('event')} {j.get('conclusion')} "
                  f"({j.get('path')})")
    return 1 if bad else 0


def history_fixture():
    """Build a throwaway repository and return (failures, case count) for the one-pass history.

    The cutoff is the commit made after `old.yml`, `gone.yml` and `moved.yml` exist. The pass must
    agree with `git log --follow` on every path, and the verdict must follow: a workflow renamed
    after the cutoff keeps the age of its origin, and one added after it is new.
    """
    import tempfile

    env = dict(os.environ, GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@example.org",
               GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@example.org")

    def git(cwd, *args):
        return subprocess.run(["git", *args], cwd=cwd, env=env, capture_output=True, text=True,
                              check=True).stdout.strip()

    def write(cwd, name, text):
        with open(os.path.join(cwd, name), "w") as f:
            f.write(text)

    with tempfile.TemporaryDirectory() as d:
        git(d, "init", "-q")
        os.makedirs(os.path.join(d, WORKFLOW_DIR))
        for n in ("old", "gone", "moved"):
            write(d, f"{WORKFLOW_DIR}/{n}.yml", f"name: {n}\non: push\njobs: {{}}\n# {n * 40}\n")
        git(d, "add", "-A")
        git(d, "commit", "-qm", "before the cutoff")
        git(d, "rm", "-q", f"{WORKFLOW_DIR}/gone.yml")
        git(d, "commit", "-qm", "gone is deleted")
        cutoff = git(d, "rev-parse", "HEAD")
        write(d, f"{WORKFLOW_DIR}/gone.yml", "name: back\non: push\njobs: {}\n")
        write(d, f"{WORKFLOW_DIR}/new.yml", "name: new\non: push\njobs: {}\n# " + "n" * 40 + "\n")
        git(d, "add", "-A")
        git(d, "commit", "-qm", "gone returns, new arrives")
        git(d, "mv", f"{WORKFLOW_DIR}/moved.yml", f"{WORKFLOW_DIR}/renamed.yml")
        git(d, "mv", f"{WORKFLOW_DIR}/new.yml", f"{WORKFLOW_DIR}/newer.yml")
        git(d, "commit", "-qm", "two renames")
        write(d, f"{WORKFLOW_DIR}/draft.yml", "name: draft\n")
        paths = [f"{WORKFLOW_DIR}/{n}.yml" for n in
                 ("old", "gone", "renamed", "newer", "draft", "moved", "absent")]
        fast = oldest_commits(paths, cwd=d)
        failures = []
        for p in paths:
            if fast[p] != follow_oldest(p, cwd=d):
                failures.append(f"history of {p}: one pass and --follow disagree")
        # (path, predates the cutoff). `moved.yml` is gone from the tree but its history stays.
        want = {"old": True, "gone": True, "renamed": True, "newer": False, "draft": False,
                "moved": True, "absent": False}
        for n, expect in want.items():
            got = predates(fast[f"{WORKFLOW_DIR}/{n}.yml"], cutoff, cwd=d)
            if got != expect:
                failures.append(f"{n}.yml: predates the cutoff is {got}, expected {expect}")
        return failures, len(paths) + len(want)


def selftest():
    old, new = True, False
    cutoff = "4c9cae0a99e90e88163f74db6417981de0820b05"
    cutoff_date = "2026-10-04"
    note = "notes/observed-failing.md"
    run = "# Observed failing: 2026-10-04, run 123: went red on a stale record.\n"
    cases = [
        # (name, text, first commit, should pass)
        ("cited run", "name: x\n" + run, new, True),
        ("by script", "# Observed failing: 2026-10-04, by script: broke X, ran Y.\n", new, True),
        ("old never", "# Observed failing: never. Nobody has; a stub gh would stage it.\n", old, True),
        ("no record", "name: x\non: push\n", old, False),
        ("new never", "# Observed failing: never. Not yet.\n", new, False),
        ("never, no reason", "# Observed failing: never.\n", old, False),
        ("run, no account", "# Observed failing: 2026-10-04, run 123\n", new, False),
        ("bad date", "# Observed failing: 2026-13-40, run 1: x\n", new, False),
        ("garbled", "# Observed failing: yes, it did\n", new, False),
        ("both", run + "# Observed failing: never. x\n", old, False),
        ("indented is not a record", "jobs:\n  # Observed failing: never. x\n", old, False),
    ]
    wrong = [name for name, text, had_it, ok in cases
             if (not judge(name, text, had_it, cutoff, cutoff_date, note)) != ok]
    if wrong:
        print(f"observed-failing selftest: wrong verdict on {wrong}", file=sys.stderr)
        return 1
    custom = judge("f.yml", "name: x\n", False, "abcdef1234567890", "2031-02-03", "a note")
    if not custom or "a note" not in custom[0]:
        print("observed-failing selftest: the note is not the caller's", file=sys.stderr)
        return 1
    custom_never = judge("f.yml", "# Observed failing: never. Not yet.\n", False,
                         "abcdef1234567890", "2031-02-03")
    if not custom_never or "abcdef123" not in custom_never[0] \
            or "2031-02-03" not in custom_never[0]:
        print("observed-failing selftest: the cutoff is not the caller's", file=sys.stderr)
        return 1
    failures, count = history_fixture()
    if failures:
        print("observed-failing selftest: " + "; ".join(failures), file=sys.stderr)
        return 1
    print(f"observed-failing selftest: {len(cases) + 1} fixtures, each judged as expected; "
          f"{count} history checks agree with git log --follow")
    return 0


def main(argv):
    args = argv[1:]
    mode = "lint"
    opts = {"root": ".", "cutoff_commit": None, "cutoff_date": None, "note": None,
            "repo": os.environ.get("GITHUB_REPOSITORY")}
    flags = {"--root": "root", "--cutoff-commit": "cutoff_commit",
             "--cutoff-date": "cutoff_date", "--note": "note", "--repo": "repo"}
    i = 0
    while i < len(args):
        arg = args[i]
        if arg in ("--selftest", "--list", "--verify-runs"):
            if mode != "lint":
                print(f"observed-failing: choose one mode, got another {arg}", file=sys.stderr)
                return 2
            mode = arg[2:]
            i += 1
        elif arg in flags:
            if i + 1 >= len(args):
                print(f"observed-failing: {arg} wants a value", file=sys.stderr)
                return 2
            opts[flags[arg]] = args[i + 1]
            i += 2
        else:
            print(f"observed-failing: unknown argument {arg}; see the docstring", file=sys.stderr)
            return 2
    if mode == "selftest":
        return selftest()
    if mode == "list":
        return list_records(opts["root"])
    if mode == "verify-runs":
        if not opts["repo"]:
            print("observed-failing: --verify-runs needs --repo or GITHUB_REPOSITORY",
                  file=sys.stderr)
            return 2
        return verify_runs(opts["root"], opts["repo"])
    if not opts["cutoff_commit"] or not opts["cutoff_date"]:
        print("observed-failing: linting needs --cutoff-commit and --cutoff-date", file=sys.stderr)
        return 2
    return lint(opts["root"], opts["cutoff_commit"], opts["cutoff_date"], opts["note"])


if __name__ == "__main__":
    sys.exit(main(sys.argv))
