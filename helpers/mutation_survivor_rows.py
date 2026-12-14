"""The check that a `gap` row's home exists in the design record.

Part 2 of the proposal design/roadmap/0954-a-survivor-accepted-once-is-not-accepted-forever.md
(milestone number provisional, minted by the integrator when the proposal is promoted). Part 1 is
helpers/mutation_real_holes.py. The inflow check (the vendored module's `check`) fails only on a
survivor it can blame to a pull request merged since the last census, and the diff gate (its `gate`)
reads only a pull request's own lines, so a survivor on an older line with no row failed nothing: 91
of the 2026-10-26 census's 712 sat that way. The census check closed it, and it is the vendored module
vendor/crate-workflows/helpers/mutation_ledger.py now, called with
notes/project-metrics/mutation-ledger.toml. What stays here is what reads nife's design record:

- a `gap` row's `home` names something that exists: `milestone N` (a block in design/roadmap/),
  `proposal SLUG` (a file in design/roadmap/proposals/) or `BUGS PATH` (a file with a BUGS section);

`lint` here calls the vendored module's `lint_problems` with that home check, so one command holds the
homes, the baselines and the carried list. The rest of the old file (the `census`, `bank` and
`rowless` subcommands and the shape rules) is the vendored module now; call it directly.

    python3 helpers/mutation_survivor_rows.py lint        # script/lint: the file's rules and baselines
    python3 helpers/mutation_survivor_rows.py --selftest

Names (`kind`, `verified`, `home`, `unclassified`, the two files): provisional, minted by the part 2
lane on 2026-10-27 (UTC). An architect names things.

BUGS

- A `BUGS PATH` home is checked for a BUGS heading in the file, not for an entry about the row.
"""

import argparse
import pathlib
import re
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "vendor/crate-workflows/helpers"))
import mutation_ledger  # noqa: E402
import record_root  # noqa: E402

SETTINGS = pathlib.Path(__file__).resolve().parents[1] / "notes/project-metrics/mutation-ledger.toml"
BUGS_HEADING = re.compile(r"(?m)^[#*\s]*BUGS\b")


def home_problem(home, root):
    """Why a `gap` row's home names nothing, or None."""
    root = pathlib.Path(root)
    kind, _, rest = home.partition(" ")
    if kind == "milestone":
        if not list(pathlib.Path(record_root.path("design/roadmap", top=root)).glob(f"{int(rest):04d}-*")):
            return f"home {home!r}: no design/roadmap/{int(rest):04d}-* block"
    elif kind == "proposal":
        if not pathlib.Path(record_root.path("design/roadmap/proposals", f"{rest}.md", top=root)).is_file():
            return f"home {home!r}: no design/roadmap/proposals/{rest}.md"
    elif kind == "BUGS":
        # A BUGS section may sit in a component's own file here or in a record document.
        p = root / rest
        if not p.is_file():
            p = pathlib.Path(record_root.path(rest, top=root))
        if not p.is_file() or not BUGS_HEADING.search(p.read_text(errors="replace")):
            return f"home {home!r}: {rest} is not a file with a BUGS section"
    return None


def lint():
    """Problems for the tree: the vendored module's, plus each home checked against the record."""
    settings = mutation_ledger.load_settings(SETTINGS)
    return mutation_ledger.lint_problems(settings, home_check=lambda h: home_problem(h, "."))


def main(argv):
    if argv[:1] == ["--selftest"]:
        return selftest()
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("lint")
    ap.parse_args(argv)
    try:
        problems = lint()
    except (ValueError, FileNotFoundError) as e:
        print(f"mutation_survivor_rows: {e}", file=sys.stderr)
        return 2
    for p in problems:
        print(f"mutation_survivor_rows: {p}", file=sys.stderr)
    return 1 if problems else 0


def selftest():
    MS = "mile" + "stone"  # keeps the citation lint from reading fixtures as citations
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        for d in ("design/roadmap/proposals", "notes", "notes/project-metrics"):
            (root / d).mkdir(parents=True, exist_ok=True)
        (root / record_root.MARKER).write_text("# the roadmap\n")
        (root / "design/roadmap/0007-a-thing.md").write_text("# a thing\n")
        (root / "design/roadmap/proposals/later.md").write_text("# later\n")
        (root / "notes/has.md").write_text("text\n\n## BUGS\n\n- a limit\n")
        (root / "notes/lacks.md").write_text("text\n")
        assert home_problem(f"{MS} 7", root) is None
        assert "no design/roadmap/0008-*" in home_problem(f"{MS} 8", root)
        assert home_problem("proposal later", root) is None
        assert home_problem("proposal never", root)
        assert home_problem("BUGS notes/has.md", root) is None
        assert home_problem("BUGS notes/lacks.md", root) and home_problem("BUGS notes/none.md", root)
    print("mutation_survivor_rows: selftest ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
