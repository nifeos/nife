#!/usr/bin/env python3
"""Run the vendored base-token head check over this tree.

    helpers/base_token_head_check.py              # script/lint
    helpers/base_token_head_check.py FILE...
    helpers/base_token_head_check.py --selftest

The engine is vendored at vendor/crate-workflows (pinned), where the rule and its `BUGS` section
live; every crate repository runs the same copy. This file keeps the call site's path and runs the
engine from this tree's root, which is the directory it reads.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "base_token_head_check.py")

os.chdir(ROOT)
sys.argv[0] = ENGINE
runpy.run_path(ENGINE, run_name="__main__")
