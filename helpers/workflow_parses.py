#!/usr/bin/env python3
"""Run the vendored workflow parser over this tree.

    helpers/workflow_parses.py              # script/lint
    helpers/workflow_parses.py --selftest

The engine is vendored at vendor/crate-workflows (pinned), where the parser, its `BUGS` section and
the fixtures live; every crate repository runs the same copy. This file keeps the call site's path
and hands the engine this tree as its root.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "workflow_parses.py")

engine = runpy.run_path(ENGINE)
if sys.argv[1:] == ["--selftest"]:
    sys.exit(engine["selftest"]())
if sys.argv[1:]:
    print("usage: helpers/workflow_parses.py [--selftest]", file=sys.stderr)
    sys.exit(2)
sys.exit(engine["check_tree"](ROOT))
