#!/usr/bin/env python3
"""Run the vendored falsification engine with the patches nife's own records claim.

    helpers/falsify.py --check --exact-patches --manifest-path <package>/Cargo.toml
    helpers/falsify.py --plan <n> --manifest-path <package>/Cargo.toml
    helpers/falsify.py --selftest

The engine is vendored at vendor/crate-workflows (pinned), where the rule for Kani and loom
records lives; every crate repository runs the same copy. nife's other record kinds and the
`BUGS` section are in `script/falsifications`. The engine reads only `#[kani::proof]`
harnesses and loom models, while `script/falsifications` also claims patches on kernel
`#[test_case]`, host `#[test]` and swish-check records. A package holding both kinds would
therefore have nife's patches called unclaimed.

This file extends exactly one thing: the engine's claimed-patch set for the manifest's package,
by the paths `script/falsifications --engine-claims <manifest>` accepts for it, and only when the
engine would otherwise call a patch in that package's `falsifications/` unclaimed. Every other
engine check and replay is the engine's own: record form, `Architecture:` sets, list form, patch
existence, exact application, regions, `--plan`, `--shard`, `--record` and the selftest.

Name: provisional, minted 2026-12-23 (UTC) by lane/5170-crate-workflows-pin.
"""
import importlib.util
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.realpath(__file__)))
ENGINE = os.path.join(ROOT, "vendor", "crate-workflows", "helpers", "falsify.py")
SCRIPT = os.path.join(ROOT, "script", "falsifications")

spec = importlib.util.spec_from_file_location("falsify_engine", ENGINE)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

original = module.claimed_paths


def claimed_paths(root):
    """The engine's claimed patches, plus the ones nife's records accept for this package.

    `root` is the manifest's directory as the engine passes it, a `pathlib.Path`. Returns the
    engine's own set when the package has no `falsifications/` directory or holds no patch the
    engine calls unclaimed, so `script/falsifications` runs only when its answer can matter.
    """
    claimed = set(original(root))
    falsifications = root / "falsifications"
    if not falsifications.is_dir():
        return claimed
    pending = [p.relative_to(root).as_posix() for p in sorted(falsifications.glob("*.patch"))
               if p.is_file() and p.relative_to(root).as_posix() not in claimed]
    if not pending:
        return claimed
    result = subprocess.run([SCRIPT, "--engine-claims", str(root / "Cargo.toml")],
                            capture_output=True, text=True, cwd=ROOT)
    if result.returncode != 0:
        sys.stderr.write(result.stderr or result.stdout)
        raise SystemExit(1)
    return claimed | {line.strip() for line in result.stdout.splitlines() if line.strip()}


# The engine's selftest builds scratch crates that hold an unclaimed patch, and neither is a
# workspace package `script/falsifications` could answer for.
if sys.argv[1:] != ["--selftest"]:
    module.claimed_paths = claimed_paths

sys.exit(module.main([ENGINE] + sys.argv[1:]))
