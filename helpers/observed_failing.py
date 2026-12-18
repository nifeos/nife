#!/usr/bin/env python3
"""Run the vendored observed-failing check over this tree.

    helpers/observed_failing.py                 # script/lint: every workflow carries a record
    helpers/observed_failing.py --list          # each workflow and what its record says
    helpers/observed_failing.py --verify-runs   # by hand, needs `gh`: each cited run exists and
                                                # belongs to the workflow that cites it
    helpers/observed_failing.py --selftest

The engine is vendored at vendor/crate-workflows (pinned), where the rule and its `BUGS` section
live; every crate repository runs the same copy. This file keeps the call site's path and supplies
nife's cutoff commit and date and the note its failure names.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "observed_failing.py")

# nife's cutoff: milestone 640 (a gate is not evidence until somebody has watched it fail) landed
# the rule, and main stood as that lane found it on 2026-10-04, about 19:30 UTC, the day the rule
# was asked for. A commit rather than a date, so a workflow added on a branch cut earlier and merged
# later is still new: its first commit is not an ancestor of this one, whatever its timestamp says.
CUTOFF_COMMIT = "4c9cae0a99e90e88163f74db6417981de0820b05"
CUTOFF_DATE = "2026-10-04"
NOTE = "nifeos/record:notes/observed-failing.md"
REPO = os.environ.get("GITHUB_REPOSITORY") or "nifeos/nife"

args = sys.argv[1:]
if args == ["--selftest"]:
    sys.argv = [ENGINE, "--selftest"]
elif args == ["--list"]:
    sys.argv = [ENGINE, "--root", ROOT, "--list"]
elif args == ["--verify-runs"]:
    sys.argv = [ENGINE, "--root", ROOT, "--repo", REPO, "--verify-runs"]
elif not args:
    sys.argv = [ENGINE, "--root", ROOT, "--cutoff-commit", CUTOFF_COMMIT,
                "--cutoff-date", CUTOFF_DATE, "--note", NOTE]
else:
    print("usage: helpers/observed_failing.py [--list | --verify-runs | --selftest]",
          file=sys.stderr)
    sys.exit(2)
runpy.run_path(ENGINE, run_name="__main__")
