#!/usr/bin/env python3
"""Run the vendored checkout-retry check over this tree.

    helpers/workflow_checkout_retry.py              # script/lint
    helpers/workflow_checkout_retry.py --selftest

The engine is vendored at vendor/crate-workflows (pinned), where the rule and its `BUGS` section
live; every crate repository runs the same copy. This file keeps the call site's path and runs the
engine from this tree's root, which is the directory it reads.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "workflow_checkout_retry.py")

os.chdir(ROOT)
sys.argv[0] = ENGINE
runpy.run_path(ENGINE, run_name="__main__")
