#!/usr/bin/env python3
"""No module-wide dead-code suppression, anywhere: the sweep script/lint runs, in one interpreter.

    helpers/dead_code_suppression.py PATH...      # judge these files
    helpers/dead_code_suppression.py --selftest

The caller chooses the files: nife passes every tracked `.rs` file outside `vendor/` and `patches/`.

nifeos/record milestone 41 (dead code: triage the suppressions, and un-blindfold the gate) and nifeos/record §38 (a suppression
is scoped to an item and carries a reason, or it does not ship) are the rule and nife's `script/lint` section "module-wide dead-code
suppression" is where it is explained. An inner attribute (`#![...]`) applies to the whole enclosing
module or crate, so one that names `dead_code` or any `unused` lint is a blanket and never a
decision about an item. The attribute is read bracket-matched, because `rustfmt` splits a long
`cfg_attr` across lines: from the line that opens `#![` until its parentheses balance.

One exemption, and it is not dead code: an attribute whose whole list is
`allow(unused_crate_dependencies)`. That lint is about the manifest and fires per target, and a bin
target can only silence it crate-wide (nifeos/record milestone 609 (the system tests leave the kernel crate)).

Exit 0 when nothing is found, 1 with one `path:line: attribute` per hit on stdout, 3 when no .rs
file was read at all (a wrong filter must not read as a pass; nifeos/record milestone 401 (a gate that selects the set it judges can pass by
checking nothing)).

nifeos/record milestone 980 (script/lint stops paying per-item costs), part 4. This replaces one `awk` process per
file (1,631 of them) and keeps its verdict: the same start rule, the same parenthesis count (every
`(` and `)` on each line, strings included), the same two patterns, and a restart when a second `#![`
opens before the first balances. A hit now carries its path on every line, where the awk printed it
on the first.

Name: provisional, minted 2026-10-31 (UTC) by lane/980-dead-code-one-interpreter.
"""

import os
import re
import sys
import tempfile

# POSIX [[:space:]], which is what the awk it replaces matched: not Python's wider \s.
SPACE = " \t\n\r\f\v"
START = re.compile(rf"^[{SPACE}]*#!\[")
BLANKET = re.compile(r"dead_code|unused")
EXEMPT = re.compile(rf"^[{SPACE}]*#!\[allow\(unused_crate_dependencies\)\][{SPACE}]*$")


def hits(text):
    """`[(line, attribute)]` for each module-wide suppression in one file's text."""
    found, collecting, buf, start, opens, closes = [], False, "", 0, 0, 0
    for number, line in enumerate(text.split("\n"), 1):
        if START.match(line):
            collecting, buf, start, opens, closes = True, "", number, 0, 0
        if collecting:
            buf += " " + line
            opens += line.count("(")
            closes += line.count(")")
            if opens <= closes:
                if BLANKET.search(buf) and not EXEMPT.match(buf):
                    found.append((start, buf.lstrip(SPACE)))
                collecting = False
    return found


def sweep(paths, read=None):
    """`(files read, ["path:line: attribute", ...])` over the paths."""
    read = read or (lambda p: open(p, encoding="utf-8", errors="surrogateescape").read())
    seen, lines = 0, []
    for path in paths:
        seen += 1
        lines += [f"{path}:{n}: {attr}" for n, attr in hits(read(path))]
    return seen, lines


def selftest():
    cases = [
        ("blanket dead_code", "#![allow(dead_code)]\nfn f() {}\n", [(1, "#![allow(dead_code)]")]),
        ("any unused lint", "  #![allow(unused_variables)]\n", [(1, "#![allow(unused_variables)]")]),
        ("split cfg_attr",
         "fn a() {}\n#![cfg_attr(\n    target_arch = \"riscv64\",\n    allow(dead_code)\n)]\n",
         [(2, '#![cfg_attr(     target_arch = "riscv64",     allow(dead_code) )]')]),
        ("the one exemption", "#![allow(unused_crate_dependencies)]\n", []),
        ("exemption with company",
         "#![allow(unused_crate_dependencies, dead_code)]\n",
         [(1, "#![allow(unused_crate_dependencies, dead_code)]")]),
        ("per-item allow", "#[allow(dead_code)]\nfn f() {}\n", []),
        ("an inner attribute about something else", "#![no_std]\n#![deny(missing_docs)]\n", []),
        ("restart on a second opening",
         "#![cfg_attr(\n#![allow(dead_code)]\n", [(2, "#![allow(dead_code)]")]),
        ("never closed", "#![allow(dead_code\nfn f() {}\n", []),
        ("two hits", "#![allow(dead_code)]\n\n#![allow(unused)]\n",
         [(1, "#![allow(dead_code)]"), (3, "#![allow(unused)]")]),
    ]
    wrong = [name for name, text, want in cases if hits(text) != want]
    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "x.rs")
        with open(path, "w", encoding="utf-8") as handle:
            handle.write("#![allow(dead_code)]\n")
        if sweep([path]) != (1, [f"{path}:1: #![allow(dead_code)]"]):
            wrong.append("sweep over a path")
        if main(["x"]) != 3 or main(["x", ""]) != 3:
            wrong.append("main with no readable path")
    if wrong:
        print(f"dead-code-suppression selftest: wrong verdict on {wrong}", file=sys.stderr)
        return 1
    print(f"dead-code-suppression selftest: {len(cases) + 2} fixtures, each judged as expected")
    return 0


def main(argv):
    if argv[1:] == ["--selftest"]:
        return selftest()
    if any(a.startswith("-") for a in argv[1:]):
        print("usage: dead_code_suppression.py [--selftest | PATH...]", file=sys.stderr)
        return 2
    paths = [p for p in argv[1:] if p]
    seen, lines = sweep(paths)
    if seen == 0:
        return 3
    if lines:
        sys.stdout.buffer.write(("\n".join(lines) + "\n").encode("utf-8", "surrogateescape"))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
