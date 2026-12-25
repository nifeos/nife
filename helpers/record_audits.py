"""The security-audit counts nife accepts.

`security-audits` has two sources: the record at basalt's pin (`record_root.root`) and
`nifeos/record` at its `main` head (`record_root.tree_at`). The second source breaks the deadlock
between nife's lint and basalt's `nife's main reads the pinned record`: an audit's count can land in
nife before basalt's record pin moves, and a record count can move before nife follows it.

Name: provisional, minted by the lane for nifeos/nife#5216 on 2026-12-25 (UTC). A python module
under helpers/, which script/names puts out of its own scope, so this paragraph is the record.

BUGS

- The published source reads the record's moving `main` branch, so the accepted set can change when
  a record merge lands.
- While the two counts differ the accepted set is the range between them, so a second audit before
  the pin moves does not turn nife's main red.
- A `count:` claim is resolved against the pinned record first and the published record is read
  only on a mismatch, which needs the network.
- A change of the record's audit count reaches a nife pull request only through the record's `main`
  head or a later pin.
"""

import os
import re
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import qualified_paths                                                      # noqa: E402
import record_root                                                          # noqa: E402

AUDIT_ROW = re.compile(r'^\| \d{4}-\d\d-\d\d \| security \|.*\]\(', re.M)
RECORD_URL = f"https://github.com/{qualified_paths.ORGANIZATION}/{qualified_paths.RECORD}"


def count_text(text):
    """How many security-audit findings rows with a report link `text` holds."""
    return len(AUDIT_ROW.findall(text))


def count_tree(tree):
    """How many security-audit findings rows with a report link the record tree `tree` holds."""
    path = os.path.join(tree, "design", "audit-reports", "README.md")
    with open(path, encoding="utf-8", errors="replace") as source:
        return count_text(source.read())


def pinned_count():
    """The security-audit count at the record commit basalt's `main` pins."""
    return count_tree(record_root.root(top="."))


def published_commit():
    """The 40-hex commit at `nifeos/record`'s `main` head."""
    try:
        out = qualified_paths._remote("ls-remote", RECORD_URL, "refs/heads/main")
    except RuntimeError as e:
        print(f"record_audits: cannot read nifeos/record's main: {e}", file=sys.stderr)
        raise SystemExit(1)
    fields = out.split()
    commit = fields[0] if fields else ""
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        print(f"record_audits: nifeos/record's main gives no 40-hex commit: {out.strip()!r}",
              file=sys.stderr)
        raise SystemExit(1)
    return commit


def published_count():
    """(commit, count) for `nifeos/record` at its `main` head."""
    commit = published_commit()
    return commit, count_tree(record_root.tree_at(commit))


def accepts(claimed, pinned, published):
    """Whether `claimed` lies between the pinned and published counts, both included."""
    return min(pinned, published) <= claimed <= max(pinned, published)


def selftest():
    rows = ("| 2026-07-15 | security | Cold read | fixed 1 | [A report](report.md) |\n"
            "| 2026-07-16 | security | No link yet | fixed 1 | the report |\n"
            "| 2026-07-17 | documentation | Docs | fixed 1 | [Docs](docs.md) |\n")
    assert count_text(rows) == 1, count_text(rows)
    with tempfile.TemporaryDirectory() as tmp:
        os.makedirs(os.path.join(tmp, "design", "audit-reports"))
        with open(os.path.join(tmp, "design", "audit-reports", "README.md"), "w") as sink:
            sink.write(rows + rows.replace("2026-07-15", "2026-08-15"))
        assert count_tree(tmp) == 2, count_tree(tmp)
    for claimed, pinned, published, want in (
        (18, 17, 18, True),
        (16, 17, 16, True),
        (18, 17, 19, True),
        (17, 17, 17, True),
        (18, 17, 17, False),
        (17, 18, 19, False),
        (20, 17, 19, False),
        (17, 16, 16, False),
    ):
        got = accepts(claimed, pinned, published)
        assert got == want, (claimed, pinned, published, got, want)


def main(argv):
    if argv == ["--selftest"]:
        selftest()
        print("record_audits: selftest passed")
        return 0
    print("usage: record_audits.py --selftest", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
