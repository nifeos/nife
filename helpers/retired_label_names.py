#!/usr/bin/env python3
"""Retired label names (name provisional): refuse the old merge-drain label name.

The merge drain's label was renamed from `needs-maintainer` to `needs-orchestrator` (#5188), and
this rule refuses the old literal in tracked text. The ordinary word `maintainer` is left alone.

  --check     scan the tree's tracked files with `git ls-files -z`
  --selftest  exercise the same function on synthetic paths and texts, without git or the tree
"""
import os
import re
import stat
import subprocess
import sys

RETIRED = "needs-maintainer"
CURRENT = "needs-orchestrator"
SELF_PATH = "helpers/retired_label_names.py"
EXCLUDED_PREFIXES = (
    "vendor/",
    "patches/",
    "target/",
    "notes/coes/",
    "notes/corrections/",
    "design/audit-reports/",
)
DATED = re.compile(r"\d{4}-\d\d-\d\d")


def skipped(path):
    """True when the path is out of scope: the helper itself, an excluded prefix, or dated history."""
    if path == SELF_PATH:
        return True
    if path.startswith(EXCLUDED_PREFIXES):
        return True
    if DATED.search(path):
        return True
    return False


def search(path, text):
    """Return [(path, lineno), ...] for each line of text that holds the retired literal."""
    if skipped(path):
        return []
    return [(path, lineno) for lineno, line in enumerate(text.splitlines(), 1) if RETIRED in line]


def check():
    root = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True,
                          text=True, check=True).stdout.strip()
    raw = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True).stdout
    paths = [p.decode("utf-8", "surrogateescape") for p in raw.split(b"\0") if p]
    hits = []
    for path in paths:
        if skipped(path):
            continue
        full = os.path.join(root, path)
        try:
            mode = os.lstat(full).st_mode
        except OSError:
            continue
        if not stat.S_ISREG(mode):
            continue
        try:
            data = open(full, "rb").read()
        except OSError:
            continue
        if b"\0" in data:
            continue
        hits.extend(search(path, data.decode("utf-8", errors="replace")))
    for path, lineno in hits:
        print(f"{path}:{lineno}: {RETIRED} (use {CURRENT})", file=sys.stderr)
    return 1 if hits else 0


def selftest():
    cases = [
        ("the retired name is refused",
         "helpers/example.sh", f"label={RETIRED}\n", True),
        ("the ordinary word maintainer is allowed",
         "helpers/example.sh", "The maintainer session checks the queue.\n", False),
        ("the helper itself is skipped",
         SELF_PATH, f"{RETIRED}\n", False),
    ]
    for prefix in EXCLUDED_PREFIXES:
        cases.append((f"the excluded prefix {prefix} is skipped",
                      prefix + "example.txt", f"{RETIRED}\n", False))
    cases.append(("dated history is skipped",
                  "notes/2026-10-03-old-name.md", f"{RETIRED}\n", False))
    for name, path, text, expect_hit in cases:
        got = search(path, text)
        if bool(got) != expect_hit:
            print(f"retired_label_names selftest: case failed: {name}", file=sys.stderr)
            return 1
    print(f"retired_label_names selftest: {len(cases)} cases pass")
    return 0


def main(argv):
    if len(argv) != 2 or argv[1] not in ("--check", "--selftest"):
        print("usage: helpers/retired_label_names.py --check | --selftest", file=sys.stderr)
        return 2
    if argv[1] == "--selftest":
        return selftest()
    return check()


if __name__ == "__main__":
    sys.exit(main(sys.argv))
