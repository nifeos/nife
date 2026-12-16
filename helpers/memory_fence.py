#!/usr/bin/env python3
"""Run the vendored memory fence.

    python3 helpers/memory_fence.py [--reserve-mib N] [--interval S] -- <command>...
    python3 helpers/memory_fence.py --selftest

The engine is vendored at vendor/crate-workflows (pinned), with the measurement and the `BUGS`
section; every crate repository runs the same copy. This file keeps the call site's path.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "memory_fence.py")

os.chdir(ROOT)
sys.argv[0] = ENGINE
runpy.run_path(ENGINE, run_name="__main__")
