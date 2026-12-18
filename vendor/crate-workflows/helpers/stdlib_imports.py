#!/usr/bin/env python3
"""Does the tree's tooling Python import only the standard library and the tree's own modules?

    python3 stdlib_imports.py [--root DIR] [--scan DIR ...] [--local DIR ...]
    python3 stdlib_imports.py --selftest

The caller names what is judged and what counts as the tree's own: `--scan` lists the directories
whose tracked files are read (default `helpers script .githooks`), and `--local` lists the
directories beside which an import may resolve to a file or package (default `helpers`). Both are
relative to `--root`, which defaults to the current directory.

Name: provisional, minted 2026-11-28 (UTC) in nife by lane fix/lint-python-modules and shared from
2026-12-18 (UTC) for nifeos/record#619 step 4. A shared python module. calef has not named it.

# THE RULE

Every Python source under the scanned directories imports only modules in the running python3's
`sys.stdlib_module_names`, or a module that is a file or package beside it, in one of the local
directories. A source is a tracked `.py` file, a file whose shebang names python, or the body of a
`python3 - <<'TAG'` heredoc in a shell script. Python is parsed, not grepped, so an import named in
a docstring is not one.

The reason is that no package is installed by anything here. CI's runner image happens to carry
PyYAML and a Mac's python3 often does not, so a third-party import passes CI and fails on a
contributor's machine, as a traceback inside whichever section reached it first. A preflight can
require Python 3.11 for `tomllib`; with this rule that is the whole of what the tooling's Python
needs. YAML is read with `ruby -ryaml`, as the template's workflow parser does.

# BUGS

- The standard library is the running python3's. A module a later Python removed shows up only
  under that Python, which is when it would fail anyway.
- A heredoc whose delimiter is unquoted is shell-expanded before Python sees it. One that does not
  parse as written fails here, naming itself, rather than being skipped.
- An import resolved through a computed `sys.path` entry other than the directories named by
  `--local`, or through `importlib`, is not seen.
"""

import ast
import os
import re
import subprocess
import sys
import tempfile

DEFAULT_SCAN = ("helpers", "script", ".githooks")
DEFAULT_LOCAL = ("helpers",)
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


def problems(root, paths, local):
    out = []
    for path in paths:
        full = os.path.join(root, path)
        if os.path.islink(full) or not os.path.isfile(full):
            continue
        with open(full, encoding="utf-8", errors="replace") as f:
            text = f.read()
        dirs = [os.path.dirname(full)] + [os.path.join(root, d) for d in local]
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
        print("stdlib_imports: the tooling's Python uses the standard library alone, so it runs on any "
              "python3 3.11+ (this one is %s). Read YAML with `ruby -ryaml` (helpers/workflow_parses.py)."
              % python, file=sys.stderr)
    return 1 if found else 0


def selftest():
    with tempfile.TemporaryDirectory() as root:
        os.makedirs(os.path.join(root, "helpers"))
        local = ("helpers",)

        def put(name, text):
            with open(os.path.join(root, "helpers", name), "w") as f:
                f.write(text)
            return "helpers/" + name

        good = [put("sibling.py", "import json\n"),
                put("ok.py", '"""import yaml in prose is not an import."""\nimport os, sibling\n'),
                put("ok.sh", "#!/bin/sh\npython3 - a <<'PY'\nimport sys\nPY\n")]
        assert problems(root, good, local) == [], problems(root, good, local)
        bad_py = put("bad.py", "import os\nfrom yaml import safe_load\n")
        bad_sh = put("bad.sh", "#!/bin/sh\necho\nexec python3 - \"$x\" <<'PY'\nimport json\nimport yaml\nPY\n")
        got = problems(root, [bad_py, bad_sh], local)
        want = ["helpers/bad.py, line 2: imports yaml",
                "helpers/bad.sh (heredoc PY), line 5: imports yaml"]
        assert len(got) == 2 and all(g.startswith(w) for g, w in zip(got, want)), got
        # A tree's own module resolves only from a directory the caller names as local, or from
        # the importing file's own directory.
        assert problems(root, [put("sub.py", "import sibling\n")], local) == [], "a named local resolved"
        nested = os.path.join(root, "tools")
        os.makedirs(nested)
        put("onlyhelpers.py", "import json\n")
        with open(os.path.join(nested, "x.py"), "w") as f:
            f.write("import onlyhelpers\n")
        assert problems(root, ["tools/x.py"], local) == [], "a named local resolved"
        assert problems(root, ["tools/x.py"], ()), "an unnamed local directory resolved an import"
    print("stdlib_imports: selftest ok")
    return 0


def main(argv):
    args = argv[1:]
    if args == ["--selftest"]:
        return selftest()
    root, scan, local = ".", [], []
    i = 0
    while i < len(args):
        if args[i] in ("--root", "--scan", "--local") and i + 1 < len(args):
            if args[i] == "--root":
                root = args[i + 1]
                i += 2
                continue
            target = scan if args[i] == "--scan" else local
            # A --scan or --local takes every directory until the next option.
            i += 1
            while i < len(args) and not args[i].startswith("--"):
                target.append(args[i])
                i += 1
            continue
        print(__doc__, file=sys.stderr)
        return 2
    root = os.path.abspath(root)
    scan = scan or list(DEFAULT_SCAN)
    local = local or list(DEFAULT_LOCAL)
    paths = subprocess.run(["git", "-C", root, "ls-files", "--"] + scan, capture_output=True,
                           text=True, check=True).stdout.split()
    return report(problems(root, paths, local), "%s, Python %s" % (sys.executable, sys.version.split()[0]))


if __name__ == "__main__":
    sys.exit(main(sys.argv))
