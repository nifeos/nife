#!/usr/bin/env python3
"""A CI job has a wall-time budget, and nothing may exceed it quietly.

    helpers/job_budget.py check <job> <started-epoch>   # the last step of the heavy jobs
    helpers/job_budget.py lint [WORKFLOW...]            # script/lint: every job carries the check
                                                        # (the workflows default to this template's)
    helpers/job_budget.py --selftest

Ported from nife's helpers/job-budget.py (milestone 721; the architect ruled on 2026-10-03 UTC
that 20 minutes is a decent target), with nife's workflow files swapped for this template's. A crate
repository raises a budget with one line and a reason in its own .github/ci-job-budgets.

# WHY

The failure this guards against is nife's, measured there (2026-09-19 to 2026-09-30): a job crept
from 12 to 22 minutes, hit a 30-minute bound 29 times, and nothing in the tree read CI wall time
until a budget with a warning line existed. The same creep happens on a crate's `clippy` or
`mutation` job, and nobody watches a crate repository's run list.

# THE RULE

- Every heavy job in this template's workflows opens with a step that records `JOB_STARTED_AT`,
  and closes with an `if: always()` step that runs `check`.
- `check` warns at 85% of the budget (17 of 20 minutes) and fails above it. The warning never
  changes the exit status; it is one line on the run, beside the step summary below.
- `check` also writes the job's time against its budget to the run's step summary, when
  `GITHUB_STEP_SUMMARY` names one, so a reader of a run starts from the number.
- The budget is `BUDGET_MINUTES` unless `.github/ci-job-budgets` raises it for that job. A line there
  is `<job> <minutes> <reason>`, and a line without a reason is refused, so a budget grows only by
  saying why in the diff that grows it.
- `timeout-minutes` is set on every job and is at most the budget plus `MARGIN_MINUTES`, so creep
  ends a job at 25 minutes rather than burning an hour. A job with no `timeout-minutes` gets
  GitHub's six hours, which is how nife's old bound was never a bound.
- A job with no `actions/checkout` has no `helpers/` to run, so it is exempt from the two steps and
  still needs the timeout.

`lint` is the rung-two mechanism: a new job added without the steps fails `script/lint`, so the
budget does not depend on anyone remembering to give the next job one.

# BUGS

- A crate repository has no merge-group medians to tune against, so the 20-minute default and the
  85% warning line arrive by adoption from nife, not by measurement. `.github/ci-job-budgets` in
  the caller is where a measured correction lands.
- The clock starts at the job's first step, so runner provisioning and image setup before it are not
  counted. That is seconds, not minutes, on hosted runners.
- A job that hits `timeout-minutes` is killed before its last step runs, so it reports the timeout
  rather than the budget. At 25 against 20 that is the intended behavior.
"""

import os
import re
import sys
import time

BUDGET_MINUTES = 20
WARN_FRACTION = 0.85
MARGIN_MINUTES = 5
WORKFLOWS = [".github/workflows/check.yml", ".github/workflows/proofs.yml",
             ".github/workflows/weekly.yml", ".github/workflows/fuzz.yml",
             ".github/workflows/release.yml", ".github/workflows/mutation.yml"]
RATCHET = ".github/ci-job-budgets"

START_MARK = "JOB_STARTED_AT"
CHECK_MARK = "helpers/job_budget.py check"


def parse_ratchet(text):
    """`{job: minutes}` and a list of problems. A raise needs a reason and has to be an increase."""
    budgets, problems = {}, []
    for n, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 2)
        if len(parts) < 3 or not parts[1].isdigit():
            problems.append("%s:%d: want `<job> <minutes> <reason>`, got %r" % (RATCHET, n, line))
            continue
        job, minutes, reason = parts[0], int(parts[1]), parts[2]
        if minutes <= BUDGET_MINUTES:
            problems.append("%s:%d: %s is raised to %d, which is not above the default %d"
                            % (RATCHET, n, job, minutes, BUDGET_MINUTES))
        if not reason.strip():
            problems.append("%s:%d: %s has no reason" % (RATCHET, n, job))
        budgets[job] = minutes
    return budgets, problems


def budget_for(job, ratchet):
    return ratchet.get(job, BUDGET_MINUTES)


def check(job, started, now, ratchet):
    """(exit code, message). `started` and `now` are epoch seconds."""
    minutes = (now - started) / 60.0
    budget = budget_for(job, ratchet)
    warn_at = budget * WARN_FRACTION
    if minutes > budget:
        return 1, ("::error::%s took %.1f minutes against a budget of %d. Make it faster or split it; "
                   "raising the budget is a line with a reason in %s." % (job, minutes, budget, RATCHET))
    if minutes >= warn_at:
        return 0, ("::warning::%s took %.1f minutes, past the %.0f-minute warning for its %d-minute "
                   "budget." % (job, minutes, warn_at, budget))
    return 0, "==> %s took %.1f minutes (budget %d)" % (job, minutes, budget)


def summary_line(job, started, now, ratchet):
    """The job's row in the step summary's budget table: minutes, budget, share, and a verdict."""
    minutes = (now - started) / 60.0
    budget = budget_for(job, ratchet)
    share = minutes / budget
    verdict = "over budget" if minutes > budget else ("warning" if share >= WARN_FRACTION else "")
    return ("| `%s` | %.1f | %d | %.0f%% | %s" % (job, minutes, budget, share * 100, verdict)).rstrip() + " |"


def write_summary(job, started, now, ratchet):
    """Append the budget table to `GITHUB_STEP_SUMMARY`, if the runner gave one. Best effort: a
    summary that cannot be written must not change the job's verdict."""
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if not path:
        return
    try:
        with open(path, "a") as f:
            f.write("### Wall time against the budget\n\n| job | minutes | budget | share | |\n"
                    "|---|---:|---:|---:|---|\n%s\n\nThe warning line is %d%% of the budget "
                    "(helpers/job-budget.py, §254).\n"
                    % (summary_line(job, started, now, ratchet), round(WARN_FRACTION * 100)))
    except OSError:
        pass


def jobs_of(text):
    """`{name: [lines]}` for the jobs under the top-level `jobs:` key, by indentation alone.

    No YAML library: this runs in `script/lint` on a bare checkout, and the file's job keys sit at two
    spaces, which is all that is needed to split them."""
    lines = text.splitlines()
    out, name, in_jobs = {}, None, False
    for line in lines:
        if re.match(r"^jobs:\s*$", line):
            in_jobs = True
            continue
        if in_jobs and re.match(r"^\S", line) and not line.startswith("#"):
            break
        if not in_jobs:
            continue
        m = re.match(r"^  ([A-Za-z0-9_-]+):\s*$", line)
        if m:
            name = m.group(1)
            out[name] = []
        elif name is not None:
            out[name].append(line)
    return out


def steps_of(body):
    """Each step of a job as its list of lines, or None when the job has no `steps:`."""
    start = next((i for i, l in enumerate(body) if re.match(r"^    steps:\s*$", l)), None)
    if start is None:
        return None
    steps, cur = [], None
    for line in body[start + 1:]:
        if line.strip() and not line.lstrip().startswith("#") and len(line) - len(line.lstrip()) <= 4:
            break
        if re.match(r"^      - ", line):
            cur = [line]
            steps.append(cur)
        elif cur is not None:
            cur.append(line)
    return steps


def timeout_of(body):
    for line in body:
        m = re.match(r"^    timeout-minutes:\s*(\d+)\s*$", line)
        if m:
            return int(m.group(1))
    return None


def lint_workflow(path, text, ratchet):
    problems = []
    for job, body in jobs_of(text).items():
        where = "%s job %s" % (path, job)
        budget = budget_for(job, ratchet)
        timeout = timeout_of(body)
        if timeout is None:
            problems.append("%s: no timeout-minutes; GitHub's default is six hours" % where)
        elif timeout > budget + MARGIN_MINUTES:
            problems.append("%s: timeout-minutes %d is over budget %d plus %d; lower it, or raise the "
                            "budget in %s with a reason" % (where, timeout, budget, MARGIN_MINUTES, RATCHET))
        steps = steps_of(body)
        if steps is None:
            problems.append("%s: no steps" % where)
            continue
        if not any("actions/checkout" in "\n".join(s) for s in steps):
            continue
        first, last = "\n".join(steps[0]), "\n".join(steps[-1])
        if START_MARK not in first or "GITHUB_ENV" not in first:
            problems.append("%s: the first step must record %s" % (where, START_MARK))
        if CHECK_MARK not in last or not re.search(r"^\s+if:\s*always\(\)\s*$", last, re.M):
            problems.append("%s: the last step must be `if: always()` running `%s`" % (where, CHECK_MARK))
    return problems


def lint(root=".", workflows=WORKFLOWS):
    ratchet_text = ""
    try:
        with open(os.path.join(root, RATCHET)) as f:
            ratchet_text = f.read()
    except FileNotFoundError:
        pass
    ratchet, problems = parse_ratchet(ratchet_text)
    seen = set()
    for wf in workflows:
        with open(os.path.join(root, wf)) as f:
            text = f.read()
        seen |= set(jobs_of(text))
        problems += lint_workflow(wf, text, ratchet)
    problems += ["%s: %s names no job in %s" % (RATCHET, j, ", ".join(workflows))
                 for j in ratchet if j not in seen]
    return problems


GOOD = """\
name: CI
jobs:
  quick:
    runs-on: x
    timeout-minutes: 25
    steps:
      - name: clock
        run: echo "JOB_STARTED_AT=$(date +%s)" >> "$GITHUB_ENV"
      - uses: actions/checkout@v5
      - run: make
      # a trailing comment
      - name: budget
        if: always()
        run: python3 .crate-workflows/helpers/job_budget.py check "${{ github.job }}" "$JOB_STARTED_AT"
  gate:
    runs-on: x
    timeout-minutes: 10
    steps:
      - run: gh api x
"""


def selftest():
    ok = True

    def expect(label, got, want):
        nonlocal ok
        if got != want:
            ok = False
            print("FAIL %s: got %r want %r" % (label, got, want), file=sys.stderr)

    # check(): quiet under 17, warns from 17 (85%, §254), fails above 20, and a ratchet moves both
    # lines. Milestone 808's exit criterion 4: fires above the line, silent below, never changes
    # the exit status.
    expect("quiet", (check("j", 0, 14 * 60, {})[0], check("j", 0, 14 * 60, {})[1][:3]), (0, "==>"))
    expect("quiet at 15 (the old 75% line)", check("j", 0, 15 * 60, {})[1][:3], "==>")
    expect("quiet just under 17", check("j", 0, 17 * 60 - 1, {})[1][:3], "==>")
    expect("warn at 17", check("j", 0, 17 * 60, {})[1].startswith("::warning::"), True)
    expect("a warning never fails", check("j", 0, 19 * 60, {})[0], 0)
    expect("edge ok", check("j", 0, 20 * 60, {})[0], 0)
    expect("fail", check("j", 0, 20 * 60 + 1, {})[0], 1)
    expect("22.3 minutes fails (the 2026-09-19 run)", check("j", 0, int(22.3 * 60), {})[0], 1)
    expect("ratchet raises", check("j", 0, 22 * 60, {"j": 24})[0], 0)
    expect("ratchet is per job", check("k", 0, 22 * 60, {"j": 24})[0], 1)
    expect("ratchet warn line moves", check("j", 0, 20 * 60, {"j": 24})[1][:3], "==>")
    expect("summary line", summary_line("j", 0, 17 * 60, {}), "| `j` | 17.0 | 20 | 85% | warning |")
    expect("summary line quiet", summary_line("j", 0, 6 * 60, {}), "| `j` | 6.0 | 20 | 30% | |")

    # The ratchet file refuses a raise with no reason, a non-raise, and junk.
    _, p = parse_ratchet("cpu-matrix 24\n")
    expect("no reason refused", len(p), 1)
    _, p = parse_ratchet("cpu-matrix 20 because\n")
    expect("not a raise refused", len(p), 1)
    b, p = parse_ratchet("# c\n\ncpu-matrix 24 split is owed\n")
    expect("good ratchet", (b, p), ({"cpu-matrix": 24}, []))

    # lint(): the good fixture passes, and each wrong form is named.
    expect("good fixture", lint_workflow("f", GOOD, {}), [])
    bad = GOOD.replace('      - name: clock\n        run: echo "JOB_STARTED_AT=$(date +%s)" >> "$GITHUB_ENV"\n', "")
    expect("missing clock", len(lint_workflow("f", bad, {})), 1)
    bad = GOOD.replace("        if: always()\n", "")
    expect("missing always()", len(lint_workflow("f", bad, {})), 1)
    bad = GOOD.replace("timeout-minutes: 25", "timeout-minutes: 45")
    expect("timeout too long", len(lint_workflow("f", bad, {})), 1)
    expect("ratchet lifts the timeout cap", lint_workflow("f", bad, {"quick": 40}), [])
    bad = GOOD.replace("    timeout-minutes: 25\n", "")
    expect("timeout missing", len(lint_workflow("f", bad, {})), 1)
    expect("gate with no checkout is exempt from the steps", [p for p in lint_workflow("f", GOOD, {}) if "gate" in p], [])

    # lint() reads the workflows it is given, not only this template's.
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        other = os.path.join(tmp, ".github", "workflows", "other.yml")
        os.makedirs(os.path.dirname(other))
        with open(other, "w") as f:
            f.write(GOOD)
        expect("other workflow, good", lint(tmp, [".github/workflows/other.yml"]), [])
        no_budget = GOOD.replace(
            "      # a trailing comment\n      - name: budget\n        if: always()\n"
            '        run: python3 .crate-workflows/helpers/job_budget.py check "${{ github.job }}" "$JOB_STARTED_AT"\n', "")
        with open(other, "w") as f:
            f.write(no_budget)
        expect("other workflow, no budget step", bool(lint(tmp, [".github/workflows/other.yml"])), True)

    print("job-budget selftest: %s" % ("ok" if ok else "FAILED"))
    return 0 if ok else 1


def main(argv):
    if argv[1:] == ["--selftest"]:
        return selftest()
    if len(argv) == 4 and argv[1] == "check":
        try:
            with open(RATCHET) as f:
                ratchet, problems = parse_ratchet(f.read())
        except FileNotFoundError:
            ratchet, problems = {}, []
        if problems:
            print("\n".join("::error::" + p for p in problems))
            return 1
        if not argv[3].isdigit():
            print("::error::JOB_STARTED_AT is %r; the first step of the job did not record it" % argv[3])
            return 1
        now = time.time()
        code, msg = check(argv[2], int(argv[3]), now, ratchet)
        print(msg)
        write_summary(argv[2], int(argv[3]), now, ratchet)
        return code
    if argv[1:2] == ["lint"]:
        problems = lint(workflows=argv[2:] or WORKFLOWS)
        for p in problems:
            print("job-budget: " + p, file=sys.stderr)
        return 1 if problems else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
