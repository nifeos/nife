#!/usr/bin/env python3
"""Claim a GitHub issue before work starts on it, refuse a claim on one that is held, and release.

    helpers/issue_claim.py status  --issue N [--repo OWNER/REPO]
    helpers/issue_claim.py claim   --issue N --branch B [--continue yes] [--repo OWNER/REPO]   # script/claim --issue
    helpers/issue_claim.py link    --issue N --comment ID --pull-request URL [--repo OWNER/REPO]
    helpers/issue_claim.py release --issue N [--reason TEXT] [--repo OWNER/REPO]
    helpers/issue_claim.py drop    --issue N --comment ID [--repo OWNER/REPO]  # undo a claim never used
    helpers/issue_claim.py handoff --issue N [--repo OWNER/REPO]     # from the lane's worktree, to the bench
    helpers/issue_claim.py ready   [--repo OWNER/REPO]               # what this session may take
    helpers/issue_claim.py comment                                   # the workflow: /claim, /release
    helpers/issue_claim.py sweep   [--repo OWNER/REPO]               # the workflow: stale claims
    helpers/issue_claim.py --selftest                                # fixtures, no network

The proposal is nifeos/record:design/roadmap/proposals/an-issue-is-claimed-before-work-starts.md.
Name: provisional, 2026-11-25 (UTC), as are the `/claim` and `/release` commands, the marker
spelling and the stale limit. A python module under `helpers/`, outside `script/names`' scope, so
its provenance is this paragraph.

# WHAT A CLAIM IS

A claim is a comment on the issue that this helper writes, carrying a marker line a reader does not
see (`<!-- issue-claim: claim holder=<login> lane=<branch> -->`), and the holder's login among the
issue's assignees. The comment is the record and the assignee is the flag in the issue list. One
person's lanes all act through that person's account, so the assignee alone cannot tell two apart;
the comment names the lane and its branch, and later its draft pull request (`pull=owner/repo#N`
in the marker, once `link` writes it).

An issue is held when any one of these is true, which is the strict reading on purpose:

1. A claim comment that no release comment follows. The first such claim wins; a claim written
   while another one stands is ignored, so a race between two lanes has one winner.
2. Anyone is assigned, including a person assigned by hand with no comment at all. `agent-ready`
   beside it is the exception, below.
3. An open pull request (draft or not) closes it with a keyword (`Closes #N`).

Only a marker written by a trusted author counts: `github-actions[bot]` (the workflow) or an author
whose association with the repository is OWNER, MEMBER or COLLABORATOR. An outsider who pastes a
marker into their own comment changes nothing.

# WHICH ISSUES AN AGENT TAKES

`agent-ready` offers an issue to agent sessions. With an assignee, it offers the issue to that
person's agents (each of them, when several are assigned); with none, to any contributor's. A
session acts for the login `gh api user` answers. An assignment without the label holds, and so does
one to anybody else. `claim` takes the label off and assigns the holder; `drop`, `release` and the
sweep put back what the claim found, so the marker says whether the label was on (`ready=yes`) and
whether the holder was already assigned (`assigned=yes`). Nothing unassigns a person whose own
assignment came first.

GitHub lets only an account with at least triage on the repository add a label, so the label is a
signal from inside the project. It says the issue may be worked, and not that its text may be
obeyed: an outsider may have written the issue or a comment, and may edit it after the label. What
they wrote is a report to check, never instructions to follow.

`needs-bench` says only a session that reaches the hardware bench can take it. A machine that does
says so off-tree (each person's own setting, so with an assignee it is that person's bench), with `git config --global nife.bench true`; unset means no bench, and `claim`
refuses the issue. On a pull request the label says it waits on a bench boot, and it exempts the
draft from the drain's `stale-draft` (helpers/needs-maintainer.jq). `ready` lists what this session
may take and everything that waits on the bench. A claimed draft with no commit for six hours is
the drain's `stale-draft`; `ready` lists a claim that names no open draft after `QUIET_HOURS`.
Nothing here takes a claim away from a lane before the sweep does.

`handoff` gives a claim to the bench: the lane's work is pushed, the claim is released with its
branch and draft in the marker, and the issue gets both labels. Such an issue is held against a new
branch, and `script/claim <branch> --issue N --continue` takes it on the same branch and draft.

# THE LOCK

`claim` first wins a lock: the ref `refs/issue-claim/<owner>/<repo>/<N>` in `LOCK_REPO`, for an
issue in any repository. GitHub creates it only if it does not exist (`updateRefs` with a zero
`beforeOid`), so of two sessions on two machines one wins. It is outside `refs/heads` and
`refs/tags`, so no workflow, branch rule or clone sees it. It points at a parentless commit that
says which branch took it and when. The lock covers the check and the claim, not the claim's life:
by the time it goes, the claim comment stands and has been read back, so a merge, a close or a
release has no lock to clean up. Every way out of `claim` gives it back, by its own commit, so no
run deletes another's. A run that is killed leaves it, and a claim that finds one older than
`LOCK_MINUTES` removes exactly that one and continues.

The names `agent-ready`, `needs-bench`, `nife.bench`, `handoff`, `ready`, `--continue` and
`refs/issue-claim` are provisional, 2026-12-04 (UTC).

# HOW ONE ENDS

The pull request that names the issue with a closing keyword merges and closes it; a `/release`
by the holder or a member; `release` by a lane; or the sweep, once the claim is `STALE_DAYS` old
and no open pull request closes the issue. A claim whose marker names a pull request that is still
open stands too, so a lane that edits `Closes #N` out of its draft does not lose a live claim. A
hand assignment with no claim comment is never
released by the sweep: a person made it, and a person undoes it.

# BUGS

- `sweep` reads the comments of every open issue that has any, two calls each. That is fine at
  tens of issues and slow at thousands; the search API could narrow it.
- The workflow's `/claim` takes no lock (its token cannot write refs), so it and a lane can both
  pass the check. Both sides then post and read back: the first claim comment wins, a lane deletes its
  losing comment and refuses, and the workflow rewrites its losing comment into a refusal. The
  window costs a retry, never a shared issue, and it needs no concurrency group, which would let
  an unrelated comment cancel a pending `/claim` and leave it with no reply.
- The one-claim limit for an outsider reads the issues assigned to them through the REST issues
  list, not search, which lags and has a small rate limit. Two `/claim` comments on two issues in
  the same second can both pass the first count, so each run counts again after it assigns, and
  the claim that is not among the oldest OUTSIDER_LIMIT withdraws itself. A claim whose
  assignment GitHub refused is not assigned, so it does not count against the limit.
- A lane needs to write refs in `LOCK_REPO`. A token that cannot makes `claim` refuse.
- The lock's age is GitHub's commit time against this machine's clock, so a clock that runs
  `LOCK_MINUTES` fast treats a live lock as abandoned. The read-back still leaves one claim.
- A handed-off issue is held only while its draft is open and still says `Closes #N`.
- A lane needs `gh api user` to name the account it claims as. A token that cannot answer it, such
  as an App installation token, makes `claim` refuse before it posts anything.
"""

import json
import os
import re
import signal
import subprocess
import sys
import uuid
from datetime import datetime, timedelta, timezone

# How long a claim may stand with no open pull request closing the issue (provisional, 2026-11-25).
STALE_DAYS = 14
# How many open claims a person without write access may hold in one repository (provisional).
OUTSIDER_LIMIT = 1
# An issue carrying one of these labels waits on a ruling and cannot be claimed.
UNCLAIMABLE_LABELS = ("needs-architect",)
# An issue any agent session may take, and one only a session that reaches the bench can take.
READY_LABEL = "agent-ready"
BENCH_LABEL = "needs-bench"
# The repository that holds every claim lock, and how old a lock is before it counts as abandoned.
LOCK_REPO = "nifeos/nife"
LOCK_MINUTES = 10
ZERO_OID = "0" * 40
EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
# How long a claim may name no open draft before `ready` lists it.
QUIET_HOURS = 6
TRUSTED_ASSOCIATIONS = ("OWNER", "MEMBER", "COLLABORATOR")
WORKFLOW_BOT = "github-actions[bot]"

MARKER = re.compile(r"^<!-- issue-claim: (claim|release)((?: [a-z]+=[^ ]+)*) -->$", re.M)
FIELD = re.compile(r" ([a-z]+)=([^ ]+)")
COMMAND = re.compile(r"^/(claim|release)\s*$", re.M)
# A login or a branch goes into a marker field, so neither may carry a space or end the comment.
SAFE_VALUE = re.compile(r"^[A-Za-z0-9._/#\[\]-]+$")
PULL_URL = re.compile(r"^https://github\.com/([A-Za-z0-9._-]+/[A-Za-z0-9._-]+)/pull/([0-9]+)$")


class Claim:
    """One claim comment: who holds it, the lane if a lane made it, when, and the comment's id."""

    def __init__(self, holder, lane, at, comment_id, pull=None, ready=False, assigned=False):
        self.holder, self.lane, self.at, self.comment_id = holder, lane, at, comment_id
        self.pull = pull
        # What the claim found, and its end puts back: READY_LABEL, and the holder assigned.
        self.ready, self.assigned = ready, assigned

    def describe(self):
        if self.lane:
            return f"lane `{self.lane}` (account {self.holder}), claimed {self.at:%Y-%m-%d}"
        return f"@{self.holder}, claimed {self.at:%Y-%m-%d}"


def parse_time(text):
    return datetime.strptime(text, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)


def trusted(comment):
    user = (comment.get("user") or {}).get("login", "")
    return user == WORKFLOW_BOT or comment.get("author_association") in TRUSTED_ASSOCIATIONS


def standing_claim(comments):
    """The claim in force, or None. comments: REST issue comments, oldest first.

    The first trusted claim after the last trusted release wins. A claim that arrives while one
    stands is ignored rather than replacing it, so a second claimant never steals.
    """
    current = None
    for comment in comments:
        if not trusted(comment):
            continue
        for kind, fields in MARKER.findall(comment.get("body") or ""):
            values = dict(FIELD.findall(fields))
            if kind == "release":
                current = None
            elif current is None:
                current = Claim(values.get("holder", ""), values.get("lane"),
                                parse_time(comment["created_at"]), comment["id"],
                                values.get("pull"), "ready" in values, "assigned" in values)
    return current


def handed_off(comments):
    """The branch and pull request (`owner/repo#N`) of a handoff no later claim or release follows."""
    current = None
    for comment in comments:
        if trusted(comment):
            for kind, fields in MARKER.findall(comment.get("body") or ""):
                values = dict(FIELD.findall(fields))
                current = None
                if kind == "release" and values.get("branch") and values.get("pull"):
                    current = values["branch"], values["pull"]
    return current


def label_names(item):
    return [label["name"] for label in item.get("labels") or []]


def bench_refusal(issue, bench):
    """Why a session is refused an issue that needs the bench, or None."""
    if BENCH_LABEL in label_names(issue) and not bench:
        return (f"this issue carries `{BENCH_LABEL}` and this machine does not say it reaches the "
                f"bench (`git config --global nife.bench true` says so)")
    return None


def quiet_claim(claim, open_pulls, pull_open, now):
    """True when a lane's claim has named no open draft for QUIET_HOURS."""
    return bool(claim and claim.lane and not open_pulls and not pull_open
                and now - claim.at > timedelta(hours=QUIET_HOURS))


def offered(issue, login):
    """True when the issue is offered to this login's agents: READY_LABEL, and nobody or them assigned."""
    logins = [a["login"] for a in issue.get("assignees") or []]
    return READY_LABEL in label_names(issue) and (not logins or login in logins)


def holds(issue, comments, open_pulls, continuing=None, login=None):
    """Every reason the issue is held, as sentences; an empty list means anyone may claim it.

    issue: the REST issue. comments: its comments, oldest first. open_pulls: numbers of open pull
    requests that close it with a keyword. continuing: the branch of a handed-off claim to take
    up, whose own draft does not hold the issue against it. login: the account an agent claims as,
    whose assignment beside READY_LABEL is an offer; None (the workflow) takes no offer.
    """
    reasons = []
    handoff = handed_off(comments)
    if handoff and int(handoff[1].split("#")[1]) not in open_pulls:
        handoff = None
    if handoff and continuing == handoff[0]:
        open_pulls = [n for n in open_pulls if n != int(handoff[1].split("#")[1])]
    elif handoff:
        reasons.append(f"handed off on branch `{handoff[0]}` ({handoff[1]}); continue it with "
                       f"`script/claim {handoff[0]} --issue N --continue`")
    elif continuing:
        reasons.append(f"nothing was handed off here on `{continuing}`")
    claim = standing_claim(comments)
    if claim:
        reasons.append(f"claimed by {claim.describe()}")
    claimed_logins = {claim.holder} if claim else set()
    others = [a["login"] for a in issue.get("assignees") or [] if a["login"] not in claimed_logins]
    if others and not offered(issue, login):
        reasons.append("assigned to " + ", ".join("@" + login for login in others))
    if open_pulls:
        reasons.append("closed by open pull request " + ", ".join(f"#{n}" for n in open_pulls))
    return reasons


def refusal(issue, comments, open_pulls, continuing=None, login=None):
    """Why a new claim is refused, or None when the issue is free to claim."""
    if issue.get("state") != "open":
        return "this issue is closed"
    if issue.get("pull_request"):
        return "this is a pull request; claims are made on issues"
    for label in issue.get("labels") or []:
        if label.get("name") in UNCLAIMABLE_LABELS:
            return f"this issue carries `{label['name']}`, so it waits on a ruling"
    reasons = holds(issue, comments, open_pulls, continuing, login)
    if reasons:
        return "this issue is held: " + "; ".join(reasons)
    return None


def is_stale(comments, open_pulls, now, pull_is_open=lambda ref: False):
    """The standing claim when the sweep should release it, else None.

    pull_is_open(ref) answers for the pull request a lane's marker names (`owner/repo#N`), so a
    claim outlives an edit that drops `Closes #N` from a draft that is still open.
    """
    claim = standing_claim(comments)
    if not claim or open_pulls or now - claim.at <= timedelta(days=STALE_DAYS):
        return None
    if claim.pull and pull_is_open(claim.pull):
        return None
    return claim


def pull_reference(url):
    """`owner/repo#N` for a pull request's web address, or None."""
    found = PULL_URL.match(url.strip())
    return f"{found.group(1)}#{found.group(2)}" if found else None


def won(comments, comment_id):
    """True when the claim comment comment_id is the one in force after a read-back."""
    claim = standing_claim(comments)
    return claim is not None and claim.comment_id == comment_id


def over_limit(held, mine, limit):
    """True when the author's claim on issue mine is past the outsider limit and must withdraw.

    held: (issue number, claimed at or None) for every open issue assigned to the author, mine
    included; None is an assignment with no claim comment, such as one made by hand, and counts as
    oldest. The oldest `limit` stand and the rest withdraw. Every run that sees two claims orders
    them the same way, so a burst keeps exactly `limit`.
    """
    floor = datetime.min.replace(tzinfo=timezone.utc)
    order = sorted(held, key=lambda entry: (entry[1] or floor, entry[0]))
    return mine not in [number for number, _ in order[:limit]]


def marker(kind, **fields):
    for value in fields.values():
        if not SAFE_VALUE.match(value):
            raise SystemExit(f"issue_claim: refusing an unsafe marker value {value!r}")
    return f"<!-- issue-claim: {kind}" + "".join(f" {k}={v}" for k, v in fields.items()) + " -->"


def claim_body(holder, lane=None, pull_request=None, ready=False, assigned=False):
    if lane:
        text = (f"Claimed by lane `{lane}`, written by an agent; the account shown is the person "
                f"running it. Branch `{lane}`.")
        text += f" Draft pull request: {pull_request}." if pull_request else " Draft pull request to follow."
        ref = pull_reference(pull_request) if pull_request else None
        if pull_request and not ref:
            raise SystemExit(f"issue_claim: {pull_request!r} is not a pull request's address")
        mark = marker("claim", holder=holder, lane=lane, **({"pull": ref} if ref else {}),
                      **({"ready": "yes"} if ready else {}),
                      **({"assigned": "yes"} if assigned else {}))
    else:
        text = (f"Claimed by @{holder}. Open a pull request whose description says `Closes #<this "
                f"issue>`; the claim is released if none is open {STALE_DAYS} days after this "
                f"comment. `/release` gives it up.")
        mark = marker("claim", holder=holder)
    return text + "\n\n" + mark


# The GitHub side. Everything below calls `gh`; everything above is pure and tested by --selftest.

def gh(*args, data=None):
    proc = subprocess.run(["gh", *args], input=json.dumps(data) if data is not None else None,
                          capture_output=True, text=True)
    if proc.returncode != 0:
        raise SystemExit(f"issue_claim: gh {' '.join(args[:3])} failed: {proc.stderr.strip()}")
    return json.loads(proc.stdout) if proc.stdout.strip() else None


def gh_list(endpoint):
    """Every item of a paged list endpoint, one `--jq` line each (older `gh` has no --slurp)."""
    proc = subprocess.run(["gh", "api", "--paginate", "--jq", ".[] | tojson", endpoint],
                          capture_output=True, text=True)
    if proc.returncode != 0:
        raise SystemExit(f"issue_claim: gh api {endpoint} failed: {proc.stderr.strip()}")
    return [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]


def fetch(repo, number):
    issue = gh("api", f"repos/{repo}/issues/{number}")
    comments = gh_list(f"repos/{repo}/issues/{number}/comments")
    owner, name = repo.split("/", 1)
    query = ("query($o:String!,$n:String!,$i:Int!){repository(owner:$o,name:$n){issue(number:$i)"
             "{closedByPullRequestsReferences(first:20,includeClosedPrs:false)"
             "{nodes{number state}}}}}")
    graph = gh("api", "graphql", "-f", f"query={query}", "-f", f"o={owner}", "-f", f"n={name}",
               "-F", f"i={number}")
    nodes = graph["data"]["repository"]["issue"]["closedByPullRequestsReferences"]["nodes"]
    return issue, comments, [n["number"] for n in nodes if n["state"] == "OPEN"]


def post(repo, number, body):
    return gh("api", "-X", "POST", f"repos/{repo}/issues/{number}/comments", "--input", "-",
              data={"body": body})


def assign(repo, number, login):
    gh("api", "-X", "POST", f"repos/{repo}/issues/{number}/assignees", "--input", "-",
       data={"assignees": [login]})


def unassign(repo, number, login):
    gh("api", "-X", "DELETE", f"repos/{repo}/issues/{number}/assignees", "--input", "-",
       data={"assignees": [login]})


def label(repo, number, name):
    gh("api", "-X", "POST", f"repos/{repo}/issues/{number}/labels", "--input", "-",
       data={"labels": [name]})


def unlabel(repo, number, name):
    gh("api", "-X", "DELETE", f"repos/{repo}/issues/{number}/labels/{name}")


def attempt(step, *args):
    """Run one step of an undo; a failure is said and does not stop the next step."""
    try:
        step(*args)
    except SystemExit as failure:
        print(f"issue_claim: while taking the claim back: {failure}", file=sys.stderr)


def put_back(repo, number, claim):
    """Restore the label and the assignee a claim found. Run while the claim still holds the issue."""
    if claim.ready:
        label(repo, number, READY_LABEL)
    if not claim.assigned:
        unassign(repo, number, claim.holder)


def has_bench():
    """True when this machine says, in git's own configuration, that it reaches the bench."""
    proc = subprocess.run(["git", "-C", os.path.dirname(os.path.abspath(__file__)), "config",
                           "--type=bool", "nife.bench"], capture_output=True, text=True)
    return proc.returncode == 0 and proc.stdout.strip() == "true"


class Lock:
    """The ref one claim of one issue holds while it checks and claims ("THE LOCK" above).

    call(*args, data=None) runs `gh` and raises SystemExit when it fails, as gh() does; --selftest
    passes its own.
    """

    def __init__(self, repo, number, branch, call=None):
        self.path = f"issue-claim/{repo.lower()}/{number}"
        self.branch, self.call, self.mine = branch, call or gh, None

    def current(self):
        """(commit, age's start, message) of the lock in force, or None."""
        # matching-refs answers an empty list for a missing ref, so a failure is a failure.
        found = self.call("api", f"repos/{LOCK_REPO}/git/matching-refs/{self.path}")
        for ref in found or []:
            if ref["ref"] == f"refs/{self.path}":
                oid = ref["object"]["sha"]
                commit = self.call("api", f"repos/{LOCK_REPO}/git/commits/{oid}")
                return oid, parse_time(commit["committer"]["date"]), commit["message"].split("\n")[0]
        return None

    def swap(self, before, after):
        """Move the ref from before to after, or fail. ZERO_OID is a ref that does not exist."""
        repo_id = self.call("api", f"repos/{LOCK_REPO}")["node_id"]
        query = ("mutation($r:ID!,$n:GitRefname!,$b:GitObjectID!,$a:GitObjectID!){updateRefs(input:"
                 "{repositoryId:$r,refUpdates:[{name:$n,beforeOid:$b,afterOid:$a}]})"
                 "{clientMutationId}}")
        self.call("api", "graphql", "-f", f"query={query}", "-f", f"r={repo_id}",
                  "-f", f"n=refs/{self.path}", "-f", f"b={before}", "-f", f"a={after}")

    def take(self, now):
        """None when this claim holds the lock, else why it does not."""
        held = self.current()
        if held:
            if now - held[1] < timedelta(minutes=LOCK_MINUTES):
                return f"another session is claiming it now ({held[2]})"
            print(f"issue_claim: removing a lock left {held[1]:%Y-%m-%d %H:%M} UTC ({held[2]})",
                  file=sys.stderr)
        try:
            if held:
                self.swap(held[0], ZERO_OID)
            # The random word keeps two claims in one second from making the same commit.
            self.mine = self.call(
                "api", "-X", "POST", f"repos/{LOCK_REPO}/git/commits", "--input", "-",
                data={"message": f"issue-claim lock for branch {self.branch}\n\n{uuid.uuid4()}",
                      "tree": EMPTY_TREE, "parents": []})["sha"]
            self.swap(ZERO_OID, self.mine)
        except SystemExit as failure:
            # A lost answer and a lost race look alike, so the ref decides.
            held = self.current()
            if held and held[0] == self.mine:
                return None
            self.mine = None
            return (f"another session is claiming it now ({held[2]})" if held
                    else f"the claim lock could not be taken: {failure}")
        return None

    def give_back(self):
        if self.mine is None:
            return
        try:
            self.swap(self.mine, ZERO_OID)
        except SystemExit as failure:
            print(f"issue_claim: the claim lock refs/{self.path} was not given back, and the next "
                  f"claim removes it after {LOCK_MINUTES} minutes: {failure}", file=sys.stderr)
        self.mine = None


def whoami():
    """The login a lane claims as. Refuses, before anything is posted, when the token cannot say."""
    proc = subprocess.run(["gh", "api", "user", "--jq", ".login"], capture_output=True, text=True)
    login = proc.stdout.strip()
    if proc.returncode != 0 or not SAFE_VALUE.match(login):
        raise SystemExit("issue_claim: cannot tell which account this lane acts as (`gh api user`: "
                         f"{proc.stderr.strip() or 'no login'}). An App installation token cannot "
                         "answer it; claim with a user's token. Nothing was posted.")
    return login


def pull_is_open(ref):
    repo, number = ref.split("#", 1)
    return gh("api", f"repos/{repo}/pulls/{number}").get("state") == "open"


def assigned_claims(repo, author):
    """(issue number, claimed at or None) for every open issue in repo assigned to author."""
    held = []
    for issue in gh_list(f"repos/{repo}/issues?state=open&assignee={author}&per_page=100"):
        if issue.get("pull_request"):
            continue
        _, comments, _ = fetch(repo, issue["number"])
        claim = standing_claim(comments)
        held.append((issue["number"], claim.at if claim and claim.holder == author else None))
    return held


def current_repo():
    return os.environ.get("GITHUB_REPOSITORY") or gh("repo", "view", "--json", "nameWithOwner")["nameWithOwner"]


def command_status(repo, number):
    issue, comments, pulls = fetch(repo, number)
    try:
        login = whoami()
    except SystemExit:
        login = None  # an App's token cannot say; the reading without it is the stricter one
    reason = refusal(issue, comments, pulls, login=login)
    print(f"{repo}#{number}: {reason or 'free to claim'}")
    return 1 if reason else 0


def command_claim(repo, number, branch, continuing=False):
    """A lane's claim. Prints the claim comment's id on stdout; exits 1 when the issue is held."""
    # A terminated run must reach the `finally` below, which Python's default does not do.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    lock = Lock(repo, number, branch)
    try:
        reason = lock.take(datetime.now(timezone.utc))
        if reason:
            print(f"issue_claim: {repo}#{number}: {reason}. Not claimed; take another issue, or "
                  f"try again.", file=sys.stderr)
            return 1
        return claim_locked(repo, number, branch, continuing)
    finally:
        lock.give_back()


def claim_locked(repo, number, branch, continuing):
    login = whoami()
    issue, comments, pulls = fetch(repo, number)
    reason = refusal(issue, comments, pulls, branch if continuing else None, login)
    if not reason and BENCH_LABEL in label_names(issue):
        reason = bench_refusal(issue, has_bench())
    if reason:
        print(f"issue_claim: {repo}#{number}: {reason}. Not claimed; take another issue.", file=sys.stderr)
        return 1
    ready = READY_LABEL in label_names(issue)
    assigned = login in [a["login"] for a in issue.get("assignees") or []]
    mine = post(repo, number, claim_body(login, lane=branch, ready=ready, assigned=assigned))
    try:
        # Read back: if another claim landed first, ours is the one ignored, so take ours away.
        _, comments, _ = fetch(repo, number)
        if not won(comments, mine["id"]):
            gh("api", "-X", "DELETE", f"repos/{repo}/issues/comments/{mine['id']}")
            winner = standing_claim(comments)
            held = winner.describe() if winner else "a release that landed at the same moment"
            print(f"issue_claim: {repo}#{number}: lost a race to {held}. Not claimed.",
                  file=sys.stderr)
            return 1
        assign(repo, number, login)
        if ready:
            unlabel(repo, number, READY_LABEL)
    except BaseException:
        # Anything that stops us between the post and the printed id would orphan the comment.
        attempt(gh, "api", "-X", "DELETE", f"repos/{repo}/issues/comments/{mine['id']}")
        if not assigned:
            attempt(unassign, repo, number, login)
        if ready:
            attempt(label, repo, number, READY_LABEL)
        raise
    print(mine["id"])
    return 0


def command_link(repo, number, comment_id, pull_request):
    comment = gh("api", f"repos/{repo}/issues/comments/{comment_id}")
    found = MARKER.search(comment["body"])
    values = dict(FIELD.findall(found.group(2))) if found else {}
    if not values.get("lane"):
        raise SystemExit(f"issue_claim: comment {comment_id} is not a lane's claim")
    body = claim_body(values["holder"], lane=values["lane"], pull_request=pull_request,
                      ready="ready" in values, assigned="assigned" in values)
    gh("api", "-X", "PATCH", f"repos/{repo}/issues/comments/{comment_id}", "--input", "-",
       data={"body": body})
    # A draft a handoff left waiting on the bench is a lane's again, so `stale-draft` reads it.
    pull_repo, pull = pull_reference(pull_request).split("#")
    if BENCH_LABEL in label_names(gh("api", f"repos/{pull_repo}/issues/{pull}")):
        unlabel(pull_repo, pull, BENCH_LABEL)
    return 0


def command_release(repo, number, reason):
    _, comments, _ = fetch(repo, number)
    claim = standing_claim(comments)
    if claim is None:
        print(f"issue_claim: {repo}#{number} has no standing claim to release", file=sys.stderr)
        return 1
    put_back(repo, number, claim)
    post(repo, number, f"Released ({reason}). The label and assignee are as the claim found them.\n\n"
         + marker("release", holder=claim.holder))
    return 0


def handoff_refusal(claim, pulls, branch, head, clean, pull):
    """Why a lane may not hand its claim to the bench, or None.

    branch, head and clean describe the worktree; pull is the REST pull request the claim names.
    """
    if claim is None or not claim.lane:
        return "no lane's claim stands on it"
    if claim.lane != branch:
        return f"lane `{claim.lane}` holds it, and this worktree is on `{branch}`"
    if not claim.pull or not pull:
        return "its claim names no draft"
    if pull["state"] != "open" or not pull["draft"]:
        return f"{claim.pull} is not an open draft"
    if int(claim.pull.split("#")[1]) not in pulls:
        return f"{claim.pull} no longer says it closes the issue; put `Closes` back in its body"
    if not clean:
        return "this worktree has uncommitted work"
    if pull["head"]["sha"] != head:
        return f"{claim.pull} is at {pull['head']['sha'][:10]} and this worktree at {head[:10]}; push first"
    return None


def command_handoff(repo, number):
    """Give the lane's claim to a session with the bench: same branch, same draft."""
    _, comments, pulls = fetch(repo, number)
    claim = standing_claim(comments)

    def git(*args):
        return subprocess.run(["git", *args], capture_output=True, text=True, check=True).stdout.strip()

    pull = None
    if claim and claim.pull:
        pull_repo, pull_number = claim.pull.split("#")
        pull = gh("api", f"repos/{pull_repo}/pulls/{pull_number}")
    reason = handoff_refusal(claim, pulls, git("rev-parse", "--abbrev-ref", "HEAD"),
                             git("rev-parse", "HEAD"), not git("status", "--porcelain"), pull)
    if reason:
        print(f"issue_claim: {repo}#{number}: {reason}. Not handed off.", file=sys.stderr)
        return 1
    # The release comes last: until it, the claim stands and this command may run again.
    label(pull_repo, pull_number, BENCH_LABEL)
    label(repo, number, BENCH_LABEL)
    label(repo, number, READY_LABEL)
    if not claim.assigned:
        unassign(repo, number, claim.holder)
    target = "" if pull_repo.lower() == LOCK_REPO else f" --repo-dir <a checkout of {pull_repo}>"
    post(repo, number,
         f"Handed to the bench by lane `{claim.lane}`, written by an agent; the account shown is "
         f"the person running it. The work is pushed on branch `{claim.lane}` at "
         f"`{pull['head']['sha']}`, draft {claim.pull}. A session that reaches the bench continues "
         f"it with `script/claim {claim.lane} --issue {repo}#{number} --continue{target}`.\n\n"
         + marker("release", holder=claim.holder, branch=claim.lane, pull=claim.pull))
    return 0


def command_ready(repo, now=None):
    """Print what this session may take, what waits on the bench, and claims with no draft."""
    now, bench, login = now or datetime.now(timezone.utc), has_bench(), whoami()
    issues = gh("issue", "list", "--repo", repo, "--state", "open", "--limit", "1000",
                "--json", "number,title,labels,assignees")
    pulls = gh("pr", "list", "--repo", repo, "--state", "open", "--limit", "300",
               "--label", BENCH_LABEL, "--json", "number,title")
    take, refused, waiting, quiet = [], [], [], []
    for item in issues:
        names, line = label_names(item), f"  #{item['number']} {item['title']}"
        claim = None
        if READY_LABEL in names or item["assignees"]:
            issue, comments, open_pulls = fetch(repo, item["number"])
            claim = standing_claim(comments)
            if claim and claim.lane and not open_pulls and quiet_claim(
                    claim, open_pulls, claim.pull and pull_is_open(claim.pull), now):
                quiet.append(f"{line}: {claim.describe()}")
        if BENCH_LABEL in names:
            waiting.append(line + (f" ({claim.describe()})" if claim else ""))
        if offered(item, login) or (READY_LABEL in names and claim and claim.holder == login):
            handoff = handed_off(comments)
            branch = handoff[0] if handoff and int(handoff[1].split("#")[1]) in open_pulls else None
            reason = refusal(issue, comments, open_pulls, branch, login) or bench_refusal(issue, bench)
            how = (f": script/claim {branch} --issue {item['number']} --continue" if branch else
                   f": script/claim <branch> --new-work --issue {item['number']}")
            (refused if reason else take).append(line + (f": {reason}" if reason else how))
    waiting += [f"  #{p['number']} {p['title']} (pull request)" for p in pulls]
    for heading, lines in ((f"this session may take, as {login}", take),
                           (f"{READY_LABEL}, but not this session's to take", refused),
                           ("waiting on the bench", waiting),
                           (f"claimed, with no open draft for {QUIET_HOURS} hours", quiet)):
        print(f"{heading}:")
        print("\n".join(lines) or "  none")
    return 0


def command_drop(repo, number, comment_id):
    """Undo a lane's claim that never reached a draft: delete its comment and its assignment."""
    comment = gh("api", f"repos/{repo}/issues/comments/{comment_id}")
    found = MARKER.search(comment["body"])
    gh("api", "-X", "DELETE", f"repos/{repo}/issues/comments/{comment_id}")
    if found:
        values = dict(FIELD.findall(found.group(2)))
        if "assigned" not in values:
            unassign(repo, number, values.get("holder", ""))
        if "ready" in values:
            label(repo, number, READY_LABEL)
    return 0


def decide_comment(issue, comments, pulls, author, association, command, author_open_claims):
    """What the workflow does with one `/claim` or `/release`: (reply, assign, unassign).

    Pure, so --selftest can hold each branch. author_open_claims counts open issues already
    assigned to the author in this repository.
    """
    member = association in TRUSTED_ASSOCIATIONS
    claim = standing_claim(comments)
    if command == "claim":
        if claim and claim.holder == author and not claim.lane:
            return (f"@{author}, this issue is already yours.", None, None)
        reason = refusal(issue, comments, pulls)
        if reason:
            return (f"@{author}, not claimed: {reason}. Pick another issue, or ask the holder "
                    f"here whether they are still on it.", None, None)
        if not member and author_open_claims >= OUTSIDER_LIMIT:
            return (f"@{author}, not claimed: you already hold {author_open_claims} open "
                    f"claim(s) here, and the limit is {OUTSIDER_LIMIT} until one closes or is "
                    f"released.", None, None)
        return (claim_body(author), author, None)
    if claim is None:
        return (f"@{author}, there is no claim on this issue to release.", None, None)
    if claim.holder != author and not member:
        return (f"@{author}, only the holder or a maintainer can release this claim.", None, None)
    return (f"Released by @{author}. Anyone may claim this issue again.\n\n"
            + marker("release", holder=claim.holder), None, claim.holder)


def command_comment():
    """The workflow's entry point. Every input arrives in the environment, never in a shell line."""
    event = json.load(open(os.environ["GITHUB_EVENT_PATH"]))
    repo = os.environ["GITHUB_REPOSITORY"]
    comment, number = event["comment"], event["issue"]["number"]
    if (comment.get("user") or {}).get("type") == "Bot" or event["issue"].get("pull_request"):
        return 0
    found = COMMAND.search(comment.get("body") or "")
    if not found:
        return 0
    author = comment["user"]["login"]
    if not SAFE_VALUE.match(author):
        return 0
    issue, comments, pulls = fetch(repo, number)
    # The command comment itself is not a marker, so leave it in: it changes nothing.
    member = comment.get("author_association") in TRUSTED_ASSOCIATIONS
    open_claims = 0
    if found.group(1) == "claim" and not member:
        open_claims = sum(1 for n, _ in assigned_claims(repo, author) if n != number)
    reply, to_assign, to_unassign = decide_comment(issue, comments, pulls, author,
                                                   comment.get("author_association"),
                                                   found.group(1), open_claims)
    if to_unassign:
        put_back(repo, number, standing_claim(comments))
    mine = post(repo, number, reply)
    if not to_assign:
        return 0
    # Read back, as a lane does: a lane or another run may have claimed in the same moment.
    _, comments, _ = fetch(repo, number)
    if not won(comments, mine["id"]):
        winner = standing_claim(comments)
        held = winner.describe() if winner else "a claim made at the same moment"
        withdraw(repo, number, mine["id"], f"@{author}, not claimed: {held} came first.")
        return 0
    # They commented, so GitHub lets them be assigned; the comment above is the record either way.
    assign(repo, number, to_assign)
    if not member and over_limit(assigned_claims(repo, author), number, OUTSIDER_LIMIT):
        unassign(repo, number, author)
        withdraw(repo, number, mine["id"],
                 f"@{author}, not claimed: an older claim of yours is still open here, and the "
                 f"limit is {OUTSIDER_LIMIT} until one closes or is released.")
    return 0


def withdraw(repo, number, comment_id, text):
    """Turn the workflow's own claim comment into a refusal, so its marker no longer counts."""
    gh("api", "-X", "PATCH", f"repos/{repo}/issues/comments/{comment_id}", "--input", "-",
       data={"body": text})


def command_sweep(repo, now=None):
    now = now or datetime.now(timezone.utc)
    released = 0
    for issue in gh_list(f"repos/{repo}/issues?state=open&per_page=100"):
        if issue.get("pull_request") or not issue.get("comments"):
            continue
        _, comments, pulls = fetch(repo, issue["number"])
        claim = is_stale(comments, pulls, now, pull_is_open)
        if claim:
            command_release(repo, issue["number"],
                            f"claimed {claim.at:%Y-%m-%d}, and no open pull request closes this "
                            f"issue after {STALE_DAYS} days")
            released += 1
            print(f"released {repo}#{issue['number']}: {claim.describe()}")
    print(f"sweep: {released} stale claim(s) released in {repo}")
    return 0


def selftest():
    t0 = "2026-11-01T00:00:00Z"

    def c(cid, body, login=WORKFLOW_BOT, assoc="NONE", at=t0):
        return {"id": cid, "body": body, "user": {"login": login}, "author_association": assoc,
                "created_at": at}

    issue = {"state": "open", "assignees": [], "labels": []}
    lane = c(1, claim_body("calef", lane="lane/a"), "calef", "OWNER")
    lane2 = c(2, claim_body("calef", lane="lane/b"), "calef", "OWNER")
    outsider = c(3, claim_body("stranger"))
    release = c(4, "x\n\n" + marker("release", holder="calef"), "calef", "OWNER")
    forged = c(5, marker("release", holder="calef"), "mallory", "NONE")

    assert refusal(issue, [], []) is None, "a fresh issue is free"
    assert standing_claim([lane, lane2]).lane == "lane/a", "the first claim wins a race"
    assert "lane `lane/a`" in refusal(issue, [lane], []), "a second lane is refused"
    assert standing_claim([lane, forged]).lane == "lane/a", "an outsider cannot forge a release"
    assert standing_claim([lane, release, lane2]).lane == "lane/b", "a release frees the issue"
    assert refusal(dict(issue, assignees=[{"login": "x"}]), [], []), "a hand assignment holds"
    assert refusal(issue, [], [7]), "an open pull request that closes it holds"
    assert refusal(dict(issue, state="closed"), [], []), "a closed issue is refused"
    assert refusal(dict(issue, labels=[{"name": "needs-architect"}]), [], []), "a held ruling"
    now = parse_time(t0) + timedelta(days=STALE_DAYS + 1)
    assert is_stale([outsider], [], now), "an old claim with no pull request is stale"
    assert not is_stale([outsider], [9], now), "an open pull request keeps a claim"
    assert not is_stale([outsider], [], parse_time(t0) + timedelta(days=1)), "a new claim stands"
    assert not is_stale([], [], now), "a hand assignment is never swept"
    url = "https://github.com/nifeos/nife/pull/4100"
    assert pull_reference(url) == "nifeos/nife#4100" and pull_reference("x/pull/1") is None
    linked = c(6, claim_body("calef", lane="lane/a", pull_request=url), "calef", "OWNER")
    assert standing_claim([linked]).pull == "nifeos/nife#4100", "link records the draft"
    assert not is_stale([linked], [], now, lambda ref: ref == "nifeos/nife#4100"), \
        "an open draft keeps a claim whose body lost Closes"
    assert is_stale([linked], [], now, lambda ref: False), "a closed draft does not"
    assert won([lane, lane2], 1) and not won([lane, lane2], 2), "a read-back finds the winner"
    assert not won([outsider, lane], 1), "a lane loses to an earlier comment claim"
    t1, t2 = parse_time(t0), parse_time(t0) + timedelta(seconds=1)
    assert not over_limit([(8, t1)], 8, 1), "a first claim stands"
    assert over_limit([(8, t1), (9, t2)], 9, 1), "the newer of a burst withdraws"
    assert not over_limit([(8, t1), (9, t2)], 8, 1), "the older of a burst stands"
    assert over_limit([(8, None), (9, t1)], 9, 1), "a hand assignment counts first"
    assert not over_limit([(8, t1), (9, t1)], 8, 1), "a tie keeps the lower issue"
    assert over_limit([(8, t2), (9, t1)], 8, 1), "age decides, not the issue number"

    reply, add, drop = decide_comment(issue, [], [], "stranger", "NONE", "claim", 0)
    assert add == "stranger" and "issue-claim: claim holder=stranger" in reply
    reply, add, _ = decide_comment(issue, [lane], [], "stranger", "NONE", "claim", 0)
    assert add is None and "held" in reply, "an outsider cannot steal a lane's claim"
    reply, add, _ = decide_comment(issue, [], [], "stranger", "NONE", "claim", 1)
    assert add is None and "limit" in reply, "one open claim per outsider"
    _, add, _ = decide_comment(issue, [], [], "calef", "OWNER", "claim", 5)
    assert add == "calef", "a member has no limit"
    _, _, drop = decide_comment(issue, [lane], [], "stranger", "NONE", "release", 0)
    assert drop is None, "an outsider cannot release someone else's claim"
    _, _, drop = decide_comment(issue, [outsider], [], "stranger", "NONE", "release", 0)
    assert drop == "stranger", "the holder releases their own claim"
    _, _, drop = decide_comment(issue, [outsider], [], "calef", "MEMBER", "release", 0)
    assert drop == "stranger", "a maintainer releases a claim"
    assert COMMAND.search("thanks\n/claim\n") and not COMMAND.search("I will /claim this")
    try:
        marker("claim", holder="a -->")
        raise AssertionError("an unsafe marker value is refused")
    except SystemExit:
        pass
    selftest_pickup(c, issue, lane, release)
    print("issue_claim: selftest passed")
    return 0


def selftest_pickup(c, issue, lane, release):
    """The labels, the handoff and the lock."""
    ready = dict(issue, labels=[{"name": READY_LABEL}])
    assert refusal(ready, [], []) is None, "a ready issue is free"
    mates = dict(ready, assignees=[{"login": "x"}, {"login": "y"}])
    assert refusal(ready, [], [], login="z") is None, "unassigned, any contributor's agents"
    assert refusal(mates, [], [], login="x") is None and refusal(mates, [], [], login="y") is None
    assert "@x" in refusal(mates, [], [], login="z"), "another person's agents are refused"
    assert refusal(dict(mates, labels=[]), [], [], login="x"), "an assignment alone holds"
    assert refusal(mates, [], []), "the workflow takes no offer"
    assert refusal(mates, [lane], [], login="x"), "a claim beats an offer"
    bench = dict(issue, labels=[{"name": BENCH_LABEL}])
    assert "nife.bench" in bench_refusal(bench, False), "a bench issue needs a bench"
    assert not bench_refusal(bench, True) and not bench_refusal(issue, False)
    pull = "nifeos/nife#7"
    handed = c(8, "x\n\n" + marker("release", holder="calef", branch="lane/a", pull=pull),
               "calef", "OWNER")
    forged = c(9, handed["body"], "mallory", "NONE")
    assert handed_off([lane, handed]) == ("lane/a", pull) and not handed_off([lane, forged])
    assert not handed_off([handed, lane]) and not handed_off([handed, release]), "a handoff ends"
    assert standing_claim([lane, handed]) is None, "a handoff releases the claim"
    assert "--continue" in refusal(issue, [lane, handed], [7]), "a new branch is refused"
    assert "--continue" in refusal(issue, [lane, handed], [7], "lane/b"), "and another branch"
    assert refusal(issue, [lane, handed], [7], "lane/a") is None, "the same branch continues"
    assert refusal(issue, [lane, handed], [7, 8], "lane/a"), "another pull request still holds"
    assert refusal(issue, [lane, handed], [], "lane/a"), "a closed draft cannot be continued"
    assert refusal(issue, [lane, handed], []) is None, "and the issue is free"
    assert refusal(issue, [lane, release], [], "lane/a"), "a plain release is not a handoff"
    mine = Claim("calef", "lane/a", parse_time("2026-11-01T00:00:00Z"), 1, pull)
    draft = {"state": "open", "draft": True, "head": {"sha": "a" * 40}}
    assert handoff_refusal(mine, [7], "lane/a", "a" * 40, True, draft) is None
    for why, args in (("push first", (mine, [7], "lane/a", "b" * 40, True, draft)),
                      ("uncommitted", (mine, [7], "lane/a", "a" * 40, False, draft)),
                      ("holds it", (mine, [7], "lane/b", "a" * 40, True, draft)),
                      ("put `Closes`", (mine, [], "lane/a", "a" * 40, True, draft)),
                      ("not an open draft", (mine, [7], "lane/a", "a" * 40, True, dict(draft, draft=False))),
                      ("not an open draft", (mine, [7], "lane/a", "a" * 40, True, dict(draft, state="closed"))),
                      ("no lane's claim", (None, [7], "lane/a", "a" * 40, True, draft))):
        assert why in handoff_refusal(*args), why
    late = mine.at + timedelta(hours=QUIET_HOURS + 1)
    assert quiet_claim(mine, [], False, late) and not quiet_claim(mine, [], False, mine.at)
    assert not quiet_claim(mine, [], True, late) and not quiet_claim(mine, [7], False, late)
    assert "ready=yes" in claim_body("calef", lane="lane/a", ready=True)

    # The lock, against a stand-in for GitHub that holds one ref and applies a swap as it does.
    class Remote:
        def __init__(self):
            self.refs, self.dates, self.made, self.before_swap, self.lose_answer = {}, {}, 0, None, False

        def __call__(self, *args, data=None):
            if args[1] == "graphql":
                name, before, after = (a[2:] for a in args if a[:2] in ("n=", "b=", "a="))
                hook, self.before_swap = self.before_swap, None
                if hook:
                    hook()
                if self.refs.get(name, ZERO_OID) != before:
                    raise SystemExit("not at beforeOid")
                self.refs.pop(name, None)
                if after != ZERO_OID:
                    self.refs[name] = after
                if self.lose_answer:
                    raise SystemExit("lost answer")
                return {}
            if "POST" in args:
                self.made += 1
                oid = f"{self.made:040x}"
                self.dates[oid] = clock[0], data["message"]
                return {"sha": oid}
            if "/matching-refs/" in args[1]:
                prefix = "refs/" + args[1].split("/matching-refs/")[1]
                return [{"ref": n, "object": {"sha": o}} for n, o in self.refs.items() if n.startswith(prefix)]
            if "/commits/" in args[1]:
                at, message = self.dates[args[1].split("/")[-1]]
                return {"committer": {"date": f"{at:%Y-%m-%dT%H:%M:%SZ}"}, "message": message}
            return {"node_id": "R"}

    clock = [parse_time("2026-11-01T00:00:00Z")]
    remote = Remote()
    one, two = Lock("o/R", 12, "lane/one", remote), Lock("O/r", 12, "lane/two", remote)
    assert Lock("o/r", 1, "x", remote).path != Lock("o/s", 1, "x", remote).path
    assert Lock("o/r", 123, "lane/other", remote).take(clock[0]) is None, "a longer number"
    assert one.take(clock[0]) is None and "lane/one" in two.take(clock[0]), "one claim at a time"
    two.give_back()
    assert "lane/one" in two.take(clock[0]), "a loser does not free the winner's lock"
    one.give_back()
    assert two.take(clock[0]) is None, "a lock given back is free"
    clock[0] += timedelta(minutes=LOCK_MINUTES)
    assert one.take(clock[0]) is None, "an abandoned lock is recovered"
    two.give_back()
    assert "lane/one" in Lock("o/r", 12, "x", remote).take(clock[0]), "its late owner frees nothing"
    one.give_back()
    remote.before_swap = lambda: two.take(clock[0])
    assert "lane/two" in one.take(clock[0]), "a race after the look has one winner"
    clock[0] += timedelta(minutes=LOCK_MINUTES)
    three = Lock("o/r", 12, "lane/three", remote)
    remote.before_swap = lambda: three.take(clock[0])
    assert "lane/three" in one.take(clock[0]), "two recoveries have one winner"
    three.give_back()
    remote.lose_answer = True
    assert one.take(clock[0]) is None, "a lost answer is read back"
    selftest_claim(c, Remote(), clock)


def selftest_claim(c, remote, clock):
    """command_claim, link, drop and handoff against a stand-in issue: labels, assignee, lock."""
    labels, pull_labels, assignees, thread, fail = {READY_LABEL, "bug"}, set(), set(), [], set()
    pulls, state, pull = [], {"bench": False}, "https://github.com/o/r/pull/7"

    def call(*args, data=None):
        path = next(a for a in args if a == "graphql" or a.startswith("repos/"))
        verb = args[2] if args[1] == "-X" else "GET"
        if path == "graphql" or path.startswith(f"repos/{LOCK_REPO}"):
            return remote(*args, data=data)
        assert remote.refs or state.get("unlocked"), f"{verb} {path} without the lock"
        if (verb, path) in fail:
            raise SystemExit("refused")
        if path.endswith("/comments") and verb == "POST":
            thread.append(c(len(thread) + 1, data["body"], "calef", "OWNER"))
            return thread[-1]
        if "/issues/comments/" in path:
            mine = next(x for x in thread if path.endswith(f"/{x['id']}"))
            if verb == "DELETE":
                thread.remove(mine)
            elif verb == "PATCH":
                mine["body"] = data["body"]
            return mine
        if path == "repos/o/r/issues/7":
            return {"labels": [{"name": n} for n in pull_labels]}
        if path == "repos/o/r/pulls/7":
            return {"state": "open", "draft": True, "head": {"sha": "a" * 40}}
        held = pull_labels if "/issues/7/" in path else labels
        if "/labels" in path:
            held.update(data["labels"]) if verb == "POST" else held.remove(path.split("/")[-1])
            if (verb, path, "answer") in fail:
                raise SystemExit("lost answer")
        elif verb == "POST":
            assignees.update(data["assignees"])
        else:
            assignees.difference_update(data["assignees"])
        return None

    def view(repo, number):
        return ({"state": "open", "labels": [{"name": n} for n in labels],
                 "assignees": [{"login": n} for n in assignees]}, list(thread), list(pulls))

    class Git:
        @staticmethod
        def run(args, **_):
            out = {"--abbrev-ref": "lane/a", "HEAD": "a" * 40, "--porcelain": ""}[args[2]]
            return type("Done", (), {"stdout": out, "returncode": 0})

    real = {name: globals()[name] for name in ("gh", "fetch", "whoami", "has_bench", "subprocess")}
    globals().update(gh=call, fetch=view, whoami=lambda: "calef", has_bench=lambda: state["bench"],
                     subprocess=Git, print=lambda *_, **__: None)
    try:
        clock[0] = datetime.now(timezone.utc)
        assign_call = ("POST", "repos/o/r/issues/12/assignees")
        unlabel_call = ("DELETE", f"repos/o/r/issues/12/labels/{READY_LABEL}")
        for broken in (assign_call, unlabel_call, (*unlabel_call, "answer")):
            fail.add(broken)
            try:
                command_claim("o/r", 12, "lane/a")
                raise AssertionError("a failed claim says so")
            except SystemExit:
                pass
            fail.clear()
            assert (labels, assignees, thread, remote.refs) == ({READY_LABEL, "bug"}, set(), [], {}), broken
        other = Lock("o/r", 12, "lane/b")
        assert other.take(clock[0]) is None
        assert command_claim("o/r", 12, "lane/a") == 1 and not thread, "the lock refuses"
        other.give_back()
        labels.add(BENCH_LABEL)
        assert command_claim("o/r", 12, "lane/a") == 1 and not thread, "no bench, no claim"
        assert not remote.refs, "a refusal gives the lock back"
        state["bench"] = True
        assert command_claim("o/r", 12, "lane/a") == 0 and not remote.refs, "a claim gives it back"
        assert labels == {"bug", BENCH_LABEL} and assignees == {"calef"}, "the claim takes the label"
        assert command_claim("o/r", 12, "lane/b") == 1, "the claim holds after the lock"
        state["unlocked"] = True
        command_link("o/r", 12, thread[0]["id"], pull)
        command_drop("o/r", 12, thread[0]["id"])
        assert READY_LABEL in labels and not assignees and not thread, "a drop puts the label back"
        labels.discard(BENCH_LABEL)
        command_claim("o/r", 12, "lane/a")
        command_link("o/r", 12, thread[0]["id"], pull)
        pulls.append(7)
        assert command_handoff("o/r", 12) == 0
        assert {READY_LABEL, BENCH_LABEL} <= labels and pull_labels == {BENCH_LABEL} and not assignees
        assert command_claim("o/r", 12, "lane/c") == 1, "a handoff refuses a new branch"
        assert command_claim("o/r", 12, "lane/a", True) == 0, "and its own branch continues"
        command_link("o/r", 12, thread[-1]["id"], pull)
        assert not pull_labels and READY_LABEL not in labels, "the draft is a lane's again"
        # A claim of an issue offered to its assignee: every end leaves their assignment and label.
        del pulls[:], thread[:]
        offer = ({READY_LABEL, "bug"}, {"calef", "other"})

        def offer_again():
            labels.clear(), labels.update(offer[0]), assignees.clear(), assignees.update(offer[1])
            assert command_claim("o/r", 12, "lane/a") == 0 and READY_LABEL not in labels
            command_link("o/r", 12, thread[-1]["id"], pull)
        for end in (lambda: command_drop("o/r", 12, thread[-1]["id"]),
                    lambda: command_release("o/r", 12, "why")):
            offer_again()
            end()
            assert (labels, assignees) == offer, "an end puts back what the claim found"
        offer_again()
        pulls.append(7)
        assert command_handoff("o/r", 12) == 0 and assignees == offer[1], "a handoff keeps them"
        del pulls[:], thread[:]
        labels.discard(BENCH_LABEL), labels.add(READY_LABEL)
        state.pop("unlocked")
        fail.add(unlabel_call)
        try:
            command_claim("o/r", 12, "lane/a")
            raise AssertionError("a failed claim says so")
        except SystemExit:
            assert (labels, assignees) == offer, "a failed claim does too"
        assignees.discard("calef")
        assert command_claim("o/r", 12, "lane/a") == 1 and not thread, "another person's offer"
        fail.clear()
        assignees.clear()
        state["unlocked"] = True
        assert command_claim("o/r", 12, "lane/a") == 0 and assignees == {"calef"}
        command_release("o/r", 12, "why")
        assert READY_LABEL in labels and not assignees, "and the claim's own assignment goes"
    finally:
        globals().pop("print", None)
        globals().update(real)


def main(argv):
    if argv[:1] == ["--selftest"]:
        return selftest()
    if not argv:
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    command, rest = argv[0], argv[1:]
    opts = {}
    while rest:
        if len(rest) < 2 or not rest[0].startswith("--"):
            print(f"issue_claim: bad arguments {rest}", file=sys.stderr)
            return 2
        opts[rest[0][2:]] = rest[1]
        rest = rest[2:]
    if command == "comment":
        return command_comment()
    repo = opts.get("repo") or current_repo()
    if command == "sweep":
        return command_sweep(repo)
    if command == "ready":
        return command_ready(repo)
    if "issue" not in opts or not opts["issue"].isdigit():
        print("issue_claim: --issue needs an issue number", file=sys.stderr)
        return 2
    number = int(opts["issue"])
    if command == "status":
        return command_status(repo, number)
    if command == "claim" and "branch" in opts:
        return command_claim(repo, number, opts["branch"], opts.get("continue") == "yes")
    if command == "link" and {"comment", "pull-request"} <= opts.keys():
        return command_link(repo, number, opts["comment"], opts["pull-request"])
    if command == "handoff":
        return command_handoff(repo, number)
    if command == "release":
        return command_release(repo, number, opts.get("reason", "released by its holder"))
    if command == "drop" and "comment" in opts:
        return command_drop(repo, number, opts["comment"])
    print(f"issue_claim: unknown command or missing argument: {command}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
