#!/usr/bin/env python3
"""Run the vendored import check over this tree's tooling Python.

    helpers/stdlib_imports.py              # script/lint: the tracked tooling, from the tree root
    helpers/stdlib_imports.py --selftest   # fixtures under a temporary directory

The engine is vendored at vendor/crate-workflows (pinned), where the rule and its `BUGS` section
live; every crate repository runs the same copy. This file keeps the call site's path and names
nife's directories: what is judged, and where an import may resolve.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "stdlib_imports.py")

SCAN = ("helpers", "script", ".githooks", "vendor/crate-workflows/helpers",
        "vendor/crate-workflows-names/helpers")
LOCAL = ("helpers", "vendor/crate-workflows/helpers", "vendor/crate-workflows-names/helpers")

if sys.argv[1:] == ["--selftest"]:
    sys.argv = [ENGINE, "--selftest"]
elif sys.argv[1:]:
    print("usage: helpers/stdlib_imports.py [--selftest]", file=sys.stderr)
    sys.exit(2)
else:
    sys.argv = [ENGINE, "--root", ROOT, "--scan", *SCAN, "--local", *LOCAL]
runpy.run_path(ENGINE, run_name="__main__")
