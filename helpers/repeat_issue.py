#!/usr/bin/env python3
"""Open or update one issue per scheduled workflow whose failures say the same thing again.

    helpers/repeat_issue.py sync          # REPEAT rows on stdin; one issue per workflow
    helpers/repeat_issue.py sync --repo <owner>/<name>   # the same, in another repository
    helpers/repeat_issue.py --selftest

Milestone 422 (a cadence job whose healthy state is red, and nothing that notices it repeating),
provisional number and name.

# WHY

The repeat row alone is rung four with no reader named, and what it asks for ("run the audit") is
a lane and a day, not a fix applied between tasks. calef ruled the home on 2026-10-16 (UTC), option
2 of the ask on pull request #2227: one issue per distinct repeat, on the helpers/watcher_watch.py
pattern this workflow already runs, closed by the audit landing. What the ruling refused stands:
the row is not a gate, no empty pull request carries a label, and no audit-lane gate reads the row.

# THE RULE

Issues are read and written in nifeos/nife, or in the repository `--repo` names. That is the
repository whose runs the rows were read from (`helpers/trunk-health.sh --repeat --repo`), so an
issue lands beside the workflow it is about: nifeos/record runs both from its own weekly workflow,
through its link tree of nife (its helpers/nife_tree.py). `--repo` is provisional, minted
2026-11-24 (UTC) for nifeos/record#6.

sync reads REPEAT rows, one per workflow, in the format `helpers/trunk-health.sh` prints. CHURN
rows and everything else are ignored: a workflow whose failures disagree with each other gets no
issue, per the same ruling. Per workflow, then: no open issue with its title opens one; an open
issue whose body no longer matches the row's facts is edited to match; a matching open issue is
left alone. The state is GitHub's own, never a file, because the watcher that calls this holds
none either (trunk-health.yml's BUGS owns the re-announce every five minutes; the issue is what
makes that re-announce cheap to ignore).

Every repeat issue body opens with the six triage fields the repository's owner reads
(`**Customer:**` through `**Priority:**`), a new issue naming the lane that takes it as customer,
none as dependencies and medium as priority. An edit keeps the field lines an open issue already
carries, so a person's hand triage survives the row drifting, and fills any missing field from the
generated six.

A closed issue is read too, because the row outlives the close: it keeps firing until three of the
last six scheduled runs stop failing identically, days after the report lands for a daily workflow
and about three weeks after for a weekly one. No new issue opens for a workflow whose newest issue
closed on or after the row's last failure date (UTC dates, so a close on the same day as the last
failure counts as after). A failure on a later day than the close opens a fresh issue.

The close is deliberate and human, and never this script's: the report pull request for the lane
that takes the issue says `Closes #N` naming this issue. For `audit-cadence`, the workflow's step
summary in nifeos/record hands the audit lane out.

# BUGS

- Dedupe is by exact title, and the title carries only the workflow name. Two distinct findings
  for one workflow (a repeat of one line while another line fails differently) are one issue, on
  the ruling's "one open issue per workflow"; the body names the newest line.
- A workflow whose repeat issue stays open while its row disappears keeps its issue open. Only a
  close condition closes an issue; the row stopping is not the work being done, and the 2026-09-14
  FileNotFoundError run is the reason a missing row must not read as "fixed".
- The close-versus-failure comparison is by UTC date, not by time. A run that fails again later on
  the day of the close is read as the failure the close answered, and opens nothing until the next
  day's failure. Conservative on purpose: the alternative is the reopen every five minutes.
- Only the newest 200 closed issues matching the title search are read. A repository that closes
  more than that with this prefix would reopen an old one's workflow; that is far past today's
  count of one per workflow per audit.
- An edit keeps one line for each of the six fields, bold or plain, under any alias triage reads
  (What, Needs, Blocked-by), and every `Blocked-by:` line after the first Dependencies line. It
  drops everything else a person added: a field's second line, a
  `Severity:` or `Agent ID:` line, a note, and a field written as an issue form's `### Customer`
  heading, which the generated line replaces. Put such text in a comment.
"""

import json
import os
import re
import subprocess
import sys

REPO = "nifeos/nife"
TITLE_PREFIX = "scheduled failure repeats: "

# The six labeled lines the repository's owner triages an issue on
# (nifeos/agent_workflow:skills/writing/SKILL.md, "Filing an issue"), and the aliases triage reads
# for two of them (FIELDS and BLOCKED_NAMES in
# nifeos/agent_workflow:agents/repo-owner/scripts/triage.py).
TRIAGE_FIELDS = ("Customer", "Driver", "Scope", "Acceptance", "Dependencies", "Priority")
TRIAGE_ALIASES = {
    "customer": "Customer",
    "driver": "Driver",
    "scope": "Scope",
    "what": "Scope",
    "acceptance": "Acceptance",
    "dependencies": "Dependencies",
    "needs": "Dependencies",
    "blocked-by": "Dependencies",
    "blocked by": "Dependencies",
    "priority": "Priority",
}
TRIAGE_LINE = re.compile(
    r"^ {0,3}(?:\*\*)?([A-Za-z]+(?:[- ]by)?)(?:\*\*)?:\s*(?:\*\*)?(.*?)\s*$",
    re.IGNORECASE)

# One row as helpers/trunk-health.sh prints it: name, qualifier, then REPEAT: with the line and
# the span of dates. The span is anchored at the end, because the failing line itself may hold
# parentheses, pipes and dates of its own.
ROW = re.compile(
    r"^(?P<name>\S+)\s+(?P<qualifier>\d+ of last 6 failed)\s+REPEAT: "
    r"(?P<line>.*) \((?P<first>\d{4}-\d{2}-\d{2})\.\.(?P<last>\d{4}-\d{2}-\d{2}) UTC\)$"
)


def parse_rows(text):
    """`[(name, qualifier, line, first, last)]` for every REPEAT row in `text`. Pure.

    CHURN rows, DUE rows, cadence rows and anything else that reaches stdin are not findings this
    home owns, and are dropped here rather than trusted upstream."""
    rows = []
    for line in text.splitlines():
        m = ROW.match(line)
        if m:
            rows.append((m.group("name"), m.group("qualifier"), m.group("line"),
                         m.group("first"), m.group("last")))
    return rows


def triage_fields(body):
    """The triage field lines `body` carries, keyed by canonical field name. Pure.

    Matches the labeled lines triage reads, bold or plain, including its Scope/What,
    Dependencies/Needs and Blocked-by aliases. A field whose text after the colon is empty is
    absent. A `Blocked-by:` line after the first Dependencies line is kept with it, because the
    dependency graph reads it."""
    found = {}
    for line in body.splitlines():
        m = TRIAGE_LINE.match(line)
        if not m:
            continue
        label = TRIAGE_ALIASES.get(m.group(1).lower())
        if not label or not m.group(2).strip():
            continue
        if label not in found:
            found[label] = line
        elif m.group(1).lower().startswith("blocked"):
            found[label] += "\n" + line
    return found


def triage_lines(workflow, fields=None):
    """The six triage field lines a repeat issue opens with, keeping `fields` where present. Pure."""
    defaults = {
        "Customer": "**Customer:** the lane that takes the `%s` repeat row." % workflow,
        "Driver": "**Driver:** scheduled runs of `%s` keep failing with the same final line; that "
                  "can be the mechanism working, but a broken run can hide among correct reds."
                  % workflow,
        "Scope": "**Scope:** find why the `%s` runs repeat that line, say whether a broken run "
                 "hides among them, and land the report pull request." % workflow,
        "Acceptance": "**Acceptance:** the report pull request lands with `Closes #N` naming this "
                      "issue in its body.",
        "Dependencies": "**Dependencies:** none",
        "Priority": "**Priority:** medium",
    }
    fields = fields or {}
    return "\n".join(fields.get(label) or defaults[label] for label in TRIAGE_FIELDS)


def issue_body(name, qualifier, line, first, last, fields=None):
    """The issue body for one repeat: the triage lines, keeping `fields`, then the row's facts. Pure.

    The wording lives here and in `triage_lines`."""
    details = (
        "`%s` %s, failing with the same final line each time.\n\n"
        "The line, as the newest failing run's step printed it:\n\n"
        "    %s\n\n"
        "Span of the repeated runs: %s to %s (UTC). A repeat is not a color: the same red kept\n"
        "arriving on schedule. For `%s` a repeating red can be the mechanism working rather than\n"
        "a defect, but a broken run can hide among correct reds, which is why the line is named\n"
        "rather than only the count.\n\n"
        "**What closes this issue:** the report pull request for the lane that takes it lands with\n"
        "`Closes #N` naming this issue in its body. The close does not stop the row: it fires until\n"
        "fewer than three of the last six scheduled runs fail with the same line, days for a daily\n"
        "workflow and weeks for a weekly one. No new issue opens for failures dated before the close.\n\n"
        "Opened by `helpers/repeat_issue.py`, milestone 422 (a cadence job whose healthy state is red),\n"
        "provisional. The thresholds behind the row are in `helpers/trunk-health.sh`'s repeat section."
        % (name, qualifier, line, first, last, name)
    )
    return triage_lines(name, fields) + "\n\n" + details


def plan(rows, open_issues, closed=None):
    """Issue actions for `rows` given `{title: (number, body)}` of open issues and
    `{title: closedAt}` of the newest closed issue per title (ISO 8601, UTC). Pure.

    One action per workflow at most: `open` when none exists, `edit` when the body drifted from
    the row's facts, nothing when they agree. `open` is withheld when the newest closed issue of
    that title closed on or after the row's last failure date (compared as UTC dates, so a close
    on the same day counts as after): the row is still draining from the failures that close
    answered."""
    closed = closed or {}
    acts = []
    seen = set()
    for name, qualifier, line, first, last in rows:
        title = TITLE_PREFIX + name
        body = issue_body(name, qualifier, line, first, last)
        if title in open_issues:
            number, current = open_issues[title]
            if current != body:
                proposed = issue_body(name, qualifier, line, first, last,
                                      fields=triage_fields(current))
                if current.replace("\r\n", "\n").rstrip() != proposed:
                    acts.append(("edit", number, title, proposed))
        elif title not in seen and not (title in closed and closed[title][:10] >= last):
            acts.append(("open", None, title, body))
        seen.add(title)
    return acts


def gh(args, token=None):
    env = dict(os.environ)
    if token:
        env["GH_TOKEN"] = token
    return subprocess.run(["gh"] + args, capture_output=True, text=True, env=env)


def sync(text, repo=REPO):
    rows = parse_rows(text)
    if not rows:
        return 0
    write = os.environ.get("GH_TOKEN") or None
    fallback = os.environ.get("WATCHER_FALLBACK_TOKEN") or None
    # Reads go through the fallback, whose issues permission trunk-health.yml grants in its own
    # permissions block. GitHub's search answers a token without that permission with no issues
    # and exit 0, so the close never reaches plan() and a duplicate opens (#2435, #2448).
    read = fallback or write
    listed = gh(["issue", "list", "--repo", repo, "--state", "open", "--limit", "200",
                 "--json", "number,title,body"], read)
    if listed.returncode:
        print("repeat_issue: could not list issues: %s" % listed.stderr.strip(), file=sys.stderr)
        return 2
    open_issues = {i["title"]: (i["number"], i["body"] or "")
                   for i in (json.loads(listed.stdout) if listed.stdout.strip() else [])}
    closed_list = gh(["issue", "list", "--repo", repo, "--state", "closed", "--limit", "200",
                      "--search", '"%s" in:title' % TITLE_PREFIX.strip(),
                      "--json", "number,title,closedAt"], read)
    if closed_list.returncode:
        print("repeat_issue: could not list closed issues: %s" % closed_list.stderr.strip(),
              file=sys.stderr)
        return 2
    closed = {}
    for i in (json.loads(closed_list.stdout) if closed_list.stdout.strip() else []):
        if i["title"].startswith(TITLE_PREFIX) and i.get("closedAt"):
            closed[i["title"]] = max(closed.get(i["title"], ""), i["closedAt"])
    status = 0
    for action, number, title, body in plan(rows, open_issues, closed):
        if action == "open":
            args = ["issue", "create", "--repo", repo, "--title", title, "--body", body]
        else:
            args = ["issue", "edit", str(number), "--repo", repo, "--body", body]
        for who, token in (("GH_TOKEN", write), ("fallback token", fallback)):
            if token is None and who != "GH_TOKEN":
                continue
            done = gh(args, token)
            if done.returncode == 0:
                print("repeat_issue: %s %s as %s: %s"
                      % (action, title, who, (done.stdout or "").strip()))
                break
            print("repeat_issue: %s as %s failed: %s" % (action, who, done.stderr.strip()),
                  file=sys.stderr)
        else:
            status = 2
    return status


def selftest():
    ok = True

    def expect(label, got, want):
        nonlocal ok
        if got != want:
            ok = False
            print("FAIL %s: got %r want %r" % (label, got, want), file=sys.stderr)

    audit = ("audit-cadence                    5 of last 6 failed       REPEAT: design/audit-reports/"
             "README.md says how, and which lens the last one lacked. (2026-09-07..2026-10-12 UTC)")
    churn = ("falsifications                   2 of last 6 failed       CHURN: 2 of the last 6 "
             "failed, all 2 different")
    due = "audits                           2 overdue                DUE: documentation, security"

    # Only REPEAT rows are findings this home owns; every other line shape drops.
    rows = parse_rows("\n".join([audit, churn, due, "main is green at de74157d", ""]))
    expect("one row parsed", len(rows), 1)
    expect("row fields", rows,
           [("audit-cadence", "5 of last 6 failed",
             "design/audit-reports/README.md says how, and which lens the last one lacked.",
             "2026-09-07", "2026-10-12")])

    # A failing line with its own parentheses and dates must not confuse the trailing span.
    tricky = ("mutation                     3 of last 6 failed       REPEAT: or set it to 0 to run "
              "unbounded (helpers/memory-bounded-runner.sh) on 2026-09-07 (2026-09-07..2026-10-12 UTC)")
    expect("trailing span wins", parse_rows(tricky)[0][3:], ("2026-09-07", "2026-10-12"))

    body = issue_body("audit-cadence", "5 of last 6 failed", "the line", "2026-09-07", "2026-10-12")
    for needle in ("audit-cadence", "the line", "2026-09-07", "2026-10-12", "Closes #N"):
        expect("body names %s" % needle, needle in body, True)
    # Every generated body carries the six fields a new issue is triaged on.
    for field in ("Customer", "Driver", "Scope", "Acceptance", "Dependencies", "Priority"):
        expect("body carries %s field" % field, "**%s:** " % field in body, True)

    # A workflow other than audit-cadence has no audit due and no audit-cadence routing.
    tool = issue_body("toolchain-bump", "3 of last 6 failed", "the line",
                      "2026-12-16", "2026-12-19")
    for needle in ("toolchain-bump", "the line", "2026-12-16", "2026-12-19", "Closes #N"):
        expect("tool body names %s" % needle, needle in tool, True)
    for absent in ("audit being due", "audit-cadence"):
        expect("tool body omits %s" % absent, absent in tool, False)

    # One open issue per workflow: open, then leave alone, then edit only on drift. CHURN never
    # reaches here, but a row for a second workflow is independent.
    title = TITLE_PREFIX + "audit-cadence"
    rows = [("audit-cadence", "5 of last 6 failed", "the line", "2026-09-07", "2026-10-12")]
    expect("opens with none", plan(rows, {}), [("open", None, title, body)])
    expect("matching body is a no-op", plan(rows, {title: (7, body)}), [])
    drifted = issue_body("audit-cadence", "5 of last 6 failed", "the line", "2026-09-01", "2026-10-12")
    expect("drifted body edits", plan(rows, {title: (7, drifted)}), [("edit", 7, title, body)])
    both = rows + [("mutation", "3 of last 6 failed", "other", "2026-09-21", "2026-10-12")]
    expect("two workflows, two actions", len(plan(both, {})), 2)

    # A hand-triaged issue keeps its six field lines, and its generated text still updates.
    rest = body.split("\n\n", 1)[1]
    drifted_rest = drifted.split("\n\n", 1)[1]
    hand_fields = ("**Customer:** the person triaging repeats\n"
                   "**Driver:** a repeat\n"
                   "**Scope:** audit it\n"
                   "**Acceptance:** the audit lands\n"
                   "**Dependencies:** none\n"
                   "**Priority:** high")
    expect("hand-triaged matching body is a no-op",
           plan(rows, {title: (7, hand_fields + "\n\n" + rest)}), [])
    expect("drift keeps hand-triaged fields",
           plan(rows, {title: (7, hand_fields + "\n\n" + drifted_rest)}),
           [("edit", 7, title, hand_fields + "\n\n" + rest)])
    plain_fields = ("Customer: hand\nDriver: hand\nWhat: hand\n"
                    "Acceptance: hand\nNeeds: none\nPriority: low")
    expect("plain alias fields are kept",
           plan(rows, {title: (7, plain_fields + "\n\n" + rest)}), [])
    expect("old fieldless body gains the six fields",
           plan(rows, {title: (7, rest)}), [("edit", 7, title, body)])
    partial = "**Customer:** someone\n\n" + rest
    filled = ("**Customer:** someone\n" +
              "\n".join(line for line in body.split("\n\n", 1)[0].splitlines()
                        if not line.startswith("**Customer:**")) +
              "\n\n" + rest)
    expect("partial fields are filled from the generated six",
           plan(rows, {title: (7, partial)}), [("edit", 7, title, filled)])
    expect("a trailing newline or CRLF is not drift",
           plan(rows, {title: (7, (hand_fields + "\n\n" + rest + "\n").replace("\n", "\r\n"))}), [])
    expect("an indented first field is not drift",
           plan(rows, {title: (7, " " + hand_fields + "\n\n" + rest)}), [])
    blocked = hand_fields.replace("**Dependencies:** none", "**Blocked-by:** nifeos/nife#1")
    expect("a Blocked-by line is kept as Dependencies",
           plan(rows, {title: (7, blocked + "\n\n" + drifted_rest)}),
           [("edit", 7, title, blocked + "\n\n" + rest)])
    waits = hand_fields.replace("**Dependencies:** none",
                                "**Dependencies:** none\nBlocked-by: nifeos/nife#1")
    expect("a Blocked-by line beside Dependencies is kept",
           plan(rows, {title: (7, waits + "\n\n" + drifted_rest)}),
           [("edit", 7, title, waits + "\n\n" + rest)])
    expect("a Blocked-By line is read in any case",
           triage_fields("**Blocked-By:** nifeos/nife#1"),
           {"Dependencies": "**Blocked-By:** nifeos/nife#1"})
    expect("an indented failing line is not a field", triage_fields("    scope: denied"), {})

    # A close answers the failures up to its date. The row keeps firing after it, so a close on or
    # after the row's last failure date opens nothing; a later failure opens a fresh issue.
    expect("closed after last: no action", plan(rows, {}, {title: "2026-10-14T09:00:00Z"}), [])
    expect("closed same day as last: no action", plan(rows, {}, {title: "2026-10-12T00:00:01Z"}), [])
    expect("closed before last: opens", plan(rows, {}, {title: "2026-10-11T23:59:59Z"}),
           [("open", None, title, body)])
    expect("no closed issue: opens", plan(rows, {}, {}), [("open", None, title, body)])
    expect("other workflow's close is irrelevant",
           plan(rows, {}, {TITLE_PREFIX + "mutation": "2026-10-14T09:00:00Z"}),
           [("open", None, title, body)])
    expect("open issue and later close: matching body still a no-op",
           plan(rows, {title: (7, body)}, {title: "2026-10-14T09:00:00Z"}), [])
    expect("open issue and later close: drift still edits",
           plan(rows, {title: (7, drifted)}, {title: "2026-10-14T09:00:00Z"}),
           [("edit", 7, title, body)])

    # The case that opened #2435 and #2448, against a stub that answers search the way GitHub
    # answered the App token: no issues, exit 0.
    global gh
    real_gh, saved_env, calls = gh, dict(os.environ), []

    def stub(args, token=None):
        calls.append(args[:2])
        who = token or os.environ.get("GH_TOKEN")
        found = []
        if "--search" in args and who != "app-without-issues":
            found = [{"number": 2258, "title": title, "closedAt": "2026-10-19T20:40:26Z"}]
        return subprocess.CompletedProcess(args, 0, json.dumps(found), "")

    gh = stub
    os.environ.update(GH_TOKEN="app-without-issues", WATCHER_FALLBACK_TOKEN="actions-issues-write")
    try:
        with open(os.devnull, "w") as quiet:
            real_stdout, sys.stdout = sys.stdout, quiet
            try:
                sync("audit-cadence                    5 of last 6 failed       REPEAT: the line "
                     "(2026-09-21..2026-10-19 UTC)")
            finally:
                sys.stdout = real_stdout
    finally:
        gh = real_gh
        os.environ.clear()
        os.environ.update(saved_env)
    expect("close read past an App token without issues: nothing opens",
           ["issue", "create"] in calls, False)

    # `--repo` reaches every call, reads and the write alike, and nifeos/nife is never asked.
    asked = []

    def repo_stub(args, token=None):
        asked.append(args)
        return subprocess.CompletedProcess(args, 0, "[]" if args[:2] == ["issue", "list"] else "", "")

    gh = repo_stub
    try:
        with open(os.devnull, "w") as quiet:
            real_stdout, sys.stdout = sys.stdout, quiet
            try:
                sync("audit-cadence                    5 of last 6 failed       REPEAT: the line "
                     "(2026-09-21..2026-10-19 UTC)", "example/watched")
            finally:
                sys.stdout = real_stdout
    finally:
        gh = real_gh
    expect("--repo: list, list, create", [a[:2] for a in asked],
           [["issue", "list"], ["issue", "list"], ["issue", "create"]])
    expect("--repo: every call names the repository",
           [a[a.index("--repo") + 1] for a in asked], ["example/watched"] * 3)

    print("repeat_issue selftest: %s" % ("ok" if ok else "FAILED"))
    return 0 if ok else 1


def main(argv):
    if argv[1:] == ["--selftest"]:
        return selftest()
    if argv[1:] == ["sync"]:
        return sync(sys.stdin.read())
    if argv[1:2] == ["sync"] and len(argv) == 4 and argv[2] == "--repo" and "/" in argv[3]:
        return sync(sys.stdin.read(), argv[3])
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
