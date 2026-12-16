#!/usr/bin/env python3
"""Run one clippy section through the vendored recorder, with this tree's lint ratchet.

    python3 helpers/clippy_record.py NAME cargo clippy ARGS -- RUSTC-FLAGS
    python3 helpers/clippy_record.py --selftest

The recorder is vendored at vendor/crate-workflows (pinned); every crate repository runs the same
copy. This file keeps the call sites' path, runs the recorder at this tree's root and passes
helpers/lint_ratchet.py, which is nife's, as the thing that prints the extra flags.
"""
import os
import runpy
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "clippy_record.py")
RATCHET = os.path.join(ROOT, "helpers", "lint_ratchet.py")

if sys.argv[1:] == ["--selftest"]:
    sys.argv = [ENGINE, "--selftest"]
else:
    sys.argv = [ENGINE, "--root", ROOT, "--ratchet", RATCHET] + sys.argv[1:]
runpy.run_path(ENGINE, run_name="__main__")
