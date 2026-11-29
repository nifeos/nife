#!/usr/bin/env python3
"""No workflow that runs for a fork's pull request with base privileges checks out the fork's code.

    helpers/base_token_head_check.py              # script/lint: the rule, over .github/workflows/
    helpers/base_token_head_check.py FILE...      # the same rule over the named workflow files
    helpers/base_token_head_check.py --selftest

Name provisional.

# WHY

A pull request from a fork runs the fork author's code. A workflow that runs for
`pull_request_target` or `workflow_run` holds the base repository's token and secrets, so it must
never name the pull request's head: that would hand a fork's code a base-repository token.

# THE RULE

No job in a workflow that runs for `pull_request_target` or `workflow_run` names the pull request's
head: `github.event.pull_request.head.sha` or `.ref`, `github.head_ref`,
`github.event.workflow_run.head_sha` or `.head_branch`, `refs/pull/`, or `gh pr checkout`. The rule
covers every runner. It refuses the name, not only a checkout of it, because the name in an `env:`
is one step away from a checkout.

The check reads text, not YAML, because a runner's Python and this Mac's both lack a YAML module.
It finds a job as a two-space key under `jobs:` and its fields as four-space keys, and a trigger as
a two-space key under `on:`.

# BUGS

- The rule reads names. A `pull_request_target` job that fetches the head by an expression it
  builds some other way passes.
"""

import os
import re
import sys

WORKFLOW_DIR = ".github/workflows"
HEAD_CODE_TRIGGERS = {"pull_request_target", "workflow_run"}
PULL_REQUEST_HEAD = re.compile(
    r"github\.event\.pull_request\.head\.(sha|ref)|github\.head_ref|"
    r"github\.event\.workflow_run\.head_(sha|branch)|refs/pull/|gh pr checkout")
TRIGGER_KEY = re.compile(r"^  (?:- )?([a-z_]+):?\s*(#.*)?$")
JOB_KEY = re.compile(r"^  ([A-Za-z0-9_-]+):\s*(#.*)?$")
FIELD_KEY = re.compile(r"^    ([A-Za-z0-9_-]+):(.*)$")


def code_lines(text):
    """The file's lines with whole-line comments blanked, so a comment never decides a verdict."""
    return ["" if l.lstrip().startswith("#") else l for l in text.split("\n")]


def trigger_text(lines):
    """The text of the top-level `on:` entry: the key's own line and its more-indented lines."""
    out = []
    on = False
    for l in lines:
        if re.match(r"^(on|\"on\"|'on'):", l):
            on = True
            out.append(l.split(":", 1)[1])
            continue
        if on:
            if l.strip() and not l.startswith((" ", "\t")):
                break
            out.append(l)
    return "\n".join(out)


def triggers(lines):
    """The event names the top-level `on:` lists, in the scalar, the list or the mapping form."""
    text = trigger_text(lines).split("\n")
    head = text[0].strip()
    if head.startswith("["):
        return {e.strip().strip("'\"") for e in head.strip("[]").split(",") if e.strip()}
    if head:
        return {head.strip("'\"")}
    return {m.group(1) for m in map(TRIGGER_KEY.match, text[1:]) if m}


def jobs(lines):
    """Each job as (name, {field: text}); a field's text is its line's value plus its more-indented
    continuation lines, so a block scalar or a list is read whole."""
    result = []
    in_jobs = False
    current = None
    field = None
    for l in lines:
        if l.startswith("jobs:"):
            in_jobs = True
            continue
        if not in_jobs:
            continue
        if l.strip() and not l.startswith(" "):
            break
        j = JOB_KEY.match(l)
        if j:
            current = (j.group(1), {})
            result.append(current)
            field = None
            continue
        if current is None:
            continue
        f = FIELD_KEY.match(l)
        if f:
            field = f.group(1)
            current[1][field] = f.group(2)
        elif field is not None and l.strip():
            current[1][field] += "\n" + l
    return result


def check(path, text):
    """The problems in one workflow file, as strings; empty when it passes."""
    lines = code_lines(text)
    problems = []
    events = triggers(lines)
    for name, fields in jobs(lines):
        if events & HEAD_CODE_TRIGGERS and PULL_REQUEST_HEAD.search("\n".join(fields.values())):
            problems.append(
                f"{path}: job {name} names the pull request's head in a workflow that runs for "
                f"{' and '.join(sorted(events & HEAD_CODE_TRIGGERS))}, which holds the base "
                "repository's token while the head is the fork's code")
    return problems


BAD_TARGET_CHECKOUT_HEAD = """\
on:
  pull_request_target:
jobs:
  label:
    runs-on: ubuntu-26.04
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7
        with:
          ref: ${{ github.event.pull_request.head.sha }}
      - run: script/lint
"""

BAD_TARGET_GH_PR_CHECKOUT = """\
on: pull_request_target
jobs:
  label:
    runs-on: ubuntu-26.04
    steps:
      - run: gh pr checkout ${{ github.event.number }} && make
"""

BAD_WORKFLOW_RUN_HEAD = """\
on:
  workflow_run:
    workflows: [ci]
    types: [completed]
jobs:
  report:
    runs-on: ubuntu-26.04
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7
        with:
          ref: ${{ github.event.workflow_run.head_sha }}
"""

GOOD_TARGET_BASE_ONLY = """\
on:
  pull_request_target:
    types: [labeled]
jobs:
  label:
    runs-on: ubuntu-26.04
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7
      - run: helpers/label.sh "${{ github.event.pull_request.number }}"
"""

GOOD_PULL_REQUEST_HEAD = """\
on:
  pull_request:
jobs:
  check:
    runs-on: ubuntu-26.04
    steps:
      - run: echo "${{ github.event.pull_request.head.sha }}"
"""


def selftest():
    cases = [
        ("pull_request_target checks out the head", BAD_TARGET_CHECKOUT_HEAD, 1),
        ("pull_request_target runs gh pr checkout", BAD_TARGET_GH_PR_CHECKOUT, 1),
        ("workflow_run checks out the head", BAD_WORKFLOW_RUN_HEAD, 1),
        ("pull_request_target on the base only", GOOD_TARGET_BASE_ONLY, 0),
        ("pull_request names its own head", GOOD_PULL_REQUEST_HEAD, 0),
    ]
    failed = 0
    for label, text, want in cases:
        got = len(check("fixture.yml", text))
        if got != want:
            print(f"base_token_head_check --selftest: {label}: expected {want} problem(s), got {got}",
                  file=sys.stderr)
            failed += 1
    return 1 if failed else 0


def main(argv):
    if argv == ["--selftest"]:
        return selftest()
    paths = argv or sorted(
        os.path.join(WORKFLOW_DIR, f) for f in os.listdir(WORKFLOW_DIR) if f.endswith(".yml"))
    problems = []
    for p in paths:
        with open(p, encoding="utf-8") as fh:
            problems += check(p, fh.read())
    for p in problems:
        print(p, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
