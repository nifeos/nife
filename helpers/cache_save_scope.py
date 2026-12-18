#!/usr/bin/env python3
"""Run the vendored cache-scope check over this tree's workflows.

    helpers/cache_save_scope.py              # script/lint: both rules below
    helpers/cache_save_scope.py --selftest

The engine is vendored at vendor/crate-workflows (pinned), where the rules and their `BUGS` section
live; every crate repository runs the same copy. This file keeps the call site's path and names
nife's cache-warmer job, whose steps and keys stay in `ci.yml`.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "cache_save_scope.py")
WARMER = "main-caches"

if sys.argv[1:] == ["--selftest"]:
    sys.argv = [ENGINE, "--selftest"]
elif sys.argv[1:]:
    print("usage: helpers/cache_save_scope.py [--selftest]", file=sys.stderr)
    sys.exit(2)
else:
    sys.argv = [ENGINE, "--root", ROOT, "--warmer", WARMER, "--warmer-workflow", "ci.yml"]
runpy.run_path(ENGINE, run_name="__main__")
