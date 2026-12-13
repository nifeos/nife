#!/usr/bin/env python3
"""Which pull request a merge commit landed, read from git alone, in either form GitHub writes.

    python3 helpers/pull_request_merges.py --selftest

THE RULE. A merge is a commit with two or more parents (`git log --merges`): that much needs no
message. Which pull request it landed is read from the text GitHub itself writes, in either of the
two forms these repositories have used:

- the subject `Merge pull request #N from <owner>/<branch>`, which names the number and the branch;
- the merge commit title `PR_TITLE` and message `PR_BODY` (in force from 2026-12-12): the subject is
  the pull request's title followed by ` (#N)`, which GitHub appends, and the branch is not in the
  message at all. The body is the pull request's body, and `script/claim` opens every draft with a
  `**Lane:** <branch>` line, which is read as the branch when present.

A third form, git's own `Merge branch '<branch>'`, names a branch and no number.

WHY THIS AND NOT THE ALTERNATIVES. The second parent alone cannot name a pull request or a branch:
the branch is deleted at merge (`delete_branch_on_merge` is true) and nothing local maps a commit to
a number. The GitHub API ("pull requests associated with a commit") can, but `script/metrics` is
derived from git alone by design and backfills to the first commit, and the mutation replay runs
offline. The ` (#N)` suffix and the old subject are both written by GitHub, not by a lane, so they
are as stable as the old subject ever was. A change of format is caught, not absorbed:
`unrecognized()` lets each caller fail loudly on a merge it cannot read, where a count of zero would
pass unnoticed.

CALLERS. nife: `script/metrics`, `helpers/mutation_gate_replay.py`. The record: `script/roadmap`.
The record's copy is kept byte for byte (nifeos/record#623).

BUGS
- A merge GitHub did not write (a local `git merge` pushed by hand) has no number and is not a pull
  request here, and the ruleset that forbids such a push is what makes that rare.
- The branch of a merge since 2026-12-12 is only as good as the body's `**Lane:**` line, which a
  person can edit away. A caller that must know the branch asks GitHub (the record's `script/roadmap`
  does).
"""

import collections
import datetime
import os
import re
import subprocess
import sys
import tempfile

Merge = collections.namedtuple("Merge", "sha second_parent committed subject number branch")

# In nifeos/nife's first-parent history every merge from this instant on is a pull request in one of
# the two GitHub forms (the last local merge, `Merge remote-tracking branch
# 'origin/milestone/63-names'`, was committed 2026-08-02T04:17Z). This constant is nife's; the
# record does not use it.
NIFE_EVERY_MERGE_A_PULL_REQUEST_SINCE = datetime.datetime(2026, 8, 3, tzinfo=datetime.timezone.utc)

_OLD_SUBJECT = re.compile(r"^Merge pull request #(\d+) from [^/\s]+/(\S+)$")
_TITLE_SUFFIX = re.compile(r"\(#(\d+)\)$")
_LANE_LINE = re.compile(r"^\*\*Lane:\*\*\s*`?([A-Za-z0-9._/-]+)", re.MULTILINE)
_LOCAL_BRANCH = re.compile(r"^Merge branch '([^']+)'")


def parse_message(subject, body):
    """(number, branch) of the pull request a merge's message names; either may be None."""
    m = _OLD_SUBJECT.match(subject)
    if m:
        return int(m.group(1)), m.group(2)
    m = _TITLE_SUFFIX.search(subject)
    if m:
        lane = _LANE_LINE.search(body)
        return int(m.group(1)), lane.group(1) if lane else None
    m = _LOCAL_BRANCH.match(subject)
    if m:
        return None, m.group(1)
    return None, None


def merges(rev, first_parent=True, limit=None, cwd=None):
    """[Merge] of the merge commits reachable from `rev`, newest first."""
    cmd = ["git", "log", "--merges"]
    if first_parent:
        cmd.append("--first-parent")
    if limit is not None:
        cmd += ["-n", str(limit)]
    cmd += ["--format=%H%x1f%P%x1f%cI%x1f%s%x1f%b%x1e", rev]
    out = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, check=True).stdout
    found = []
    for record in out.split("\x1e"):
        record = record.lstrip("\n")
        if not record:
            continue
        sha, parents, committed, subject, body = record.split("\x1f")
        number, branch = parse_message(subject, body)
        found.append(Merge(sha, parents.split()[1], committed, subject, number, branch))
    return found


def unrecognized(found, since):
    """The merges committed at or after `since` (an aware datetime) that name no pull request."""
    return [m for m in found
            if m.number is None and datetime.datetime.fromisoformat(m.committed) >= since]


def selftest():
    def fail(case, got, expected):
        print(f"pull_request_merges --selftest: {case}: got {got!r}, expected {expected!r}",
              file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory() as d:
        def git(*args, when=None):
            env = dict(os.environ)
            if when:
                env["GIT_COMMITTER_DATE"] = env["GIT_AUTHOR_DATE"] = when
            return subprocess.run(["git", *args], cwd=d, env=env, capture_output=True, text=True,
                                  check=True).stdout.strip()

        git("init", "-q", "-b", "main")
        git("config", "user.name", "selftest")
        git("config", "user.email", "selftest@example.invalid")
        git("config", "commit.gpgsign", "false")
        git("commit", "-q", "--allow-empty", "-m", "root", when="2026-07-01T00:00:00Z")

        def merge(n, when, *messages):
            git("checkout", "-q", "-b", f"side{n}")
            git("commit", "-q", "--allow-empty", "-m", f"side {n}", when=when)
            git("checkout", "-q", "main")
            args = []
            for message in messages:
                args += ["-m", message]
            git("merge", "--no-ff", "--no-edit", *args, f"side{n}", when=when)
            return git("rev-parse", "HEAD")

        shas = {}
        shas[1] = merge(1, "2026-08-01T12:00:00Z",
                        "Merge remote-tracking branch 'origin/milestone/63-names'")
        shas[2] = merge(2, "2026-08-04T00:00:00Z",
                        "Merge pull request #5 from calef/milestone/45-codeql-triage")
        shas[3] = merge(3, "2026-08-05T00:00:00Z", "Merge branch 'feature/x'")
        git("commit", "-q", "--allow-empty", "-m", "verify: proof scope (#50)",
            when="2026-08-06T00:00:00Z")
        shas[5] = merge(5, "2026-12-13T00:00:00Z", "Fix the thing (#4815)",
                        "**Lane:** `lane/merge-commit-title`\n\nCloses #4815")
        shas[6] = merge(6, "2026-12-13T01:00:00Z", 'Revert "Fix (#12)" (#13)', "no lane line here")

        found = merges("main", cwd=d)
        wanted = [(13, None), (4815, "lane/merge-commit-title"), (None, "feature/x"),
                  (5, "milestone/45-codeql-triage"), (None, None)]
        bad = [fail(f"merge {m.subject!r}", (m.number, m.branch), want)
               for m, want in zip(found, wanted) if (m.number, m.branch) != want]
        if bad:
            return 1
        numbers = [m.number for m in found]
        if numbers != [13, 4815, None, 5, None]:
            return fail("numbers", numbers, [13, 4815, None, 5, None])
        branches = [m.branch for m in found]
        expected = [None, "lane/merge-commit-title", "feature/x", "milestone/45-codeql-triage", None]
        if branches != expected:
            return fail("branches", branches, expected)
        limited = merges("main", cwd=d, limit=2)
        if len(limited) != 2:
            return fail("limit", len(limited), 2)
        for m in found:
            want = git("rev-parse", f"{m.sha}^2")
            if m.second_parent != want:
                return fail(f"second_parent of {m.subject}", m.second_parent, want)
        late = unrecognized(found, NIFE_EVERY_MERGE_A_PULL_REQUEST_SINCE)
        if [m.sha for m in late] != [shas[3]]:
            return fail("unrecognized", [m.subject for m in late], ["Merge branch 'feature/x'"])

    cases = [
        ("lane line ends at a comma", ("x (#7)", "**Lane:** toolchain/nightly-bump,\n"),
         (7, "toolchain/nightly-bump")),
        ("a suffix must end the subject", ("x (#7) ", ""), (None, None)),
        ("the old subject wins over a body",
         ("Merge pull request #9 from o/b", "**Lane:** `other`"), (9, "b")),
    ]
    for case, args, want in cases:
        got = parse_message(*args)
        if got != want:
            return fail(case, got, want)
    print("pull_request_merges: selftest ok")
    return 0


def main(argv):
    if argv == ["--selftest"]:
        return selftest()
    print("usage: pull_request_merges.py --selftest", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
