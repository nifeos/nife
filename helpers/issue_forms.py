#!/usr/bin/env python3
"""Run the vendored issue-form check over this tree.

    helpers/issue_forms.py              # script/lint
    helpers/issue_forms.py --selftest

The engine is vendored at vendor/crate-workflows (pinned), where the rules, the `BUGS` section and
the fixtures live; every crate repository runs the same copy. This file keeps the call site's path
and hands the engine this tree as its root.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "issue_forms.py")

engine = runpy.run_path(ENGINE)
if sys.argv[1:] == ["--selftest"]:
    sys.exit(engine["selftest"]())
if sys.argv[1:]:
    print("usage: helpers/issue_forms.py [--selftest]", file=sys.stderr)
    sys.exit(2)
sys.exit(engine["check_tree"](ROOT))
