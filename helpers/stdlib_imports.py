#!/usr/bin/env python3
"""Does the tree's tooling Python import only the standard library and the tree's own modules?

    helpers/stdlib_imports.py              # script/lint: the tracked tooling, from the tree root
    helpers/stdlib_imports.py --selftest   # fixtures under a temporary directory

Name: provisional, minted by lane fix/lint-python-modules on 2026-11-28 UTC. A helper under
`helpers/`, outside `script/names`' scope, so its provenance is this paragraph.

# THE RULE

Every Python source under helpers/, script/, .githooks/ and vendor/crate-workflows/helpers/ imports
only modules in the running python3's `sys.stdlib_module_names`, or a module that is a file or
package beside it, in helpers/ or in vendor/crate-workflows/helpers/. A source is a tracked `.py`
file, a file whose shebang names python, or the body of a `python3 - <<'TAG'` heredoc in a shell
script. Python is parsed, not grepped, so an import named in a docstring is not one.

The reason is that no package is installed by anything here. CI's runner image happens to carry
PyYAML and a Mac's python3 often does not, so a third-party import passes CI and fails on a lane's
machine, as a traceback inside whichever section reached it first. script/lint's preflight already
requires Python 3.11 for `tomllib`; with this rule that is the whole of what its Python needs. YAML
is read with `ruby -ryaml`, as helpers/workflow_parses.py does.

# BUGS

- The standard library is the running python3's. A module a later Python removed shows up only
  under that Python, which is when it would fail anyway.
- A heredoc whose delimiter is unquoted is shell-expanded before Python sees it. One that does not
  parse as written fails here, naming itself, rather than being skipped.
- An import resolved through a computed `sys.path` entry other than the directories above, or
  through `importlib`, is not seen.
"""

import ast
import os
import re
import subprocess
import sys
import tempfile

SCAN = ("helpers", "script", ".githooks", "vendor/crate-workflows/helpers",
        "vendor/crate-workflows-names/helpers")
LOCAL = ("helpers", "vendor/crate-workflows/helpers", "vendor/crate-workflows-names/helpers")
HEREDOC = re.compile(
    r"python3?\b[^\n]*?\s-(?:\s[^\n]*)?<<-?\s*(['\"]?)(\w+)\1[^\n]*\n(.*?)\n[ \t]*\2[ \t]*$",
    re.S | re.M)


def sources(path, text):
    """(label, first line, python source) for each Python source in one file."""
    first = text.split("\n", 1)[0]
    if path.endswith(".py") or (first.startswith("#!") and "python" in first):
        return [(path, 1, text)]
    if not first.startswith("#!"):
        return []
    found = []
    for m in HEREDOC.finditer(text):
        line = text.count("\n", 0, m.start(3)) + 1
        found.append(("%s (heredoc %s)" % (path, m.group(2)), line, m.group(3)))
    return found


def imported(tree):
    """(module's top-level name, line) for each absolute import."""
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                yield alias.name.split(".")[0], node.lineno
        elif isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
            yield node.module.split(".")[0], node.lineno


def problems(root, paths):
    out = []
    for path in paths:
        full = os.path.join(root, path)
        if os.path.islink(full) or not os.path.isfile(full):
            continue
        with open(full, encoding="utf-8", errors="replace") as f:
            text = f.read()
        dirs = [os.path.dirname(full)] + [os.path.join(root, d) for d in LOCAL]
        for label, base, src in sources(path, text):
            try:
                tree = ast.parse(src)
            except SyntaxError as e:
                out.append("%s:%s: does not parse as Python (%s)" % (path, base + (e.lineno or 1) - 1, e.msg))
                continue
            for name, line in imported(tree):
                if name in sys.stdlib_module_names:
                    continue
                if any(os.path.exists(os.path.join(d, name + ".py")) or os.path.isdir(os.path.join(d, name))
                       for d in dirs):
                    continue
                out.append("%s, line %d: imports %s, which is neither in the standard library nor in the tree"
                           % (label, base + line - 1, name))
    return out


def report(found, python):
    for p in found:
        print("stdlib_imports: %s" % p, file=sys.stderr)
    if found:
        print("stdlib_imports: script/lint's Python uses the standard library alone, so it runs on any "
              "python3 3.11+ (this one is %s). Read YAML with `ruby -ryaml` (helpers/workflow_parses.py)."
              % python, file=sys.stderr)
    return 1 if found else 0


def selftest():
    with tempfile.TemporaryDirectory() as root:
        os.makedirs(os.path.join(root, "helpers"))

        def put(name, text):
            with open(os.path.join(root, "helpers", name), "w") as f:
                f.write(text)
            return "helpers/" + name

        good = [put("sibling.py", "import json\n"),
                put("ok.py", '"""import yaml in prose is not an import."""\nimport os, sibling\n'),
                put("ok.sh", "#!/bin/sh\npython3 - a <<'PY'\nimport sys\nPY\n")]
        assert problems(root, good) == [], problems(root, good)
        bad_py = put("bad.py", "import os\nfrom yaml import safe_load\n")
        bad_sh = put("bad.sh", "#!/bin/sh\necho\nexec python3 - \"$x\" <<'PY'\nimport json\nimport yaml\nPY\n")
        got = problems(root, [bad_py, bad_sh])
        want = ["helpers/bad.py, line 2: imports yaml",
                "helpers/bad.sh (heredoc PY), line 5: imports yaml"]
        assert len(got) == 2 and all(g.startswith(w) for g, w in zip(got, want)), got
    print("stdlib_imports: selftest ok")
    return 0


def main():
    if sys.argv[1:] == ["--selftest"]:
        return selftest()
    root = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True,
                          check=True).stdout.strip()
    paths = subprocess.run(["git", "-C", root, "ls-files", "--"] + list(SCAN), capture_output=True,
                           text=True, check=True).stdout.split()
    return report(problems(root, paths), "%s, Python %s" % (sys.executable, sys.version.split()[0]))


if __name__ == "__main__":
    sys.exit(main())
