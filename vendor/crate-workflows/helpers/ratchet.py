#!/usr/bin/env python3
"""An opt-in ratchet for a caller's large debt: rows that only fall, held in a baseline file.

    <counter> | python3 ratchet.py check --baseline FILE [--base REF] [--base-counts FILE]
    <counter> | python3 ratchet.py bank --baseline FILE
    <counter> | python3 ratchet.py init --baseline FILE
    python3 ratchet.py --selftest

Most debts here are paid to zero and held by a fixed limit with no baseline (`passive_voice.py`,
`typos_gate.sh`, `file_length.py` and the rest). A caller whose debt is too large to pay in one
change may hold it with this engine instead: no count may rise above its row, and a row only
falls. A crate under the fixed limits never needs it, and no workflow in this repository calls
it; a caller wires it into its own checks.

**Input.** The counts arrive on standard input, one per line: `<measure>\\t<key>\\t<count>`. The
measure names what is counted (`passive`, `typos`, `in-body`), the key is any text without a tab
(usually a path or a directory prefix), and the count is a non-negative integer. A line that does
not parse, or that repeats a measure and key, exits 2 and names the line. The counters
`passive_voice.py --counts`, `typos_counts.py` and `in_body_comments.py` print this format.

**The baseline** is a TSV file the caller owns. Leading `#` lines are a header, kept as written.
Every other line is a row, `<measure>\\t<key>\\t<count>`, with a count of at least 1. Rows are sorted
by measure and then key (plain string order) and no two rows share a measure and key. A baseline
that breaks any of these rules exits 2.

**check** exits 0 when every rule holds and 1 when one fails; each failure is one line on standard
error naming the measure, the key, both numbers and the remedy. A measured count that is absent
counts as 0. The rules:

1. A measured count above 0 with no row fails: new debt, bring it to 0.
2. A measured count above its row fails: it grew, bring it back to the row.
3. A row whose measured count is 0 fails: the debt is paid, run `ratchet.py bank` to drop the
   row, so dead rows cannot accumulate. A count below its row passes: each row is a ceiling, and
   `bank` lowers it, in the same change or a later one. Two changes that each lower one row then
   both pass when a merge queue tests them together; an exact match would fail that group, since
   each change writes its own number and the merged tree is lower than either. The exception is a
   group that pays a row to 0 together: it fails until `bank` drops the row.
4. With `--base REF`, the baseline is read at `REF` (`git show REF:FILE`, run in the baseline's
   directory). A row that is not at `REF` fails (a row may not be added), and so does a row above
   its count at `REF` (a row may not rise). If the file does not exist at `REF`, this rule is
   skipped, which is how a caller first adopts the engine. A `REF` that git cannot resolve exits 2.
5. With `--base-counts FILE`, `FILE` holds the counts the caller measured on the base tree. A
   measured count above its count in `FILE` fails: it grew against the base, bring it back to that
   count. An absent count in `FILE` is 0, and a count equal to or below its base count passes.
   This rule runs beside rules 1 to 4 and never replaces one, so a count that breaks rule 2 and
   rule 5 prints both lines. `bank` and `init` do not accept the option.

**Base counts.** With `--base-counts FILE`, an unbanked fall cannot be undone: a count that rises
back above its count at the base fails. The counts at the base need the counter, which belongs to
the caller, so the caller runs the head tree's own counter on the base tree and passes what it
measures:

    git worktree add "$tmp/base" "$BASE_REF"
    (cd "$tmp/base" && "$head_tree/<counter>") > "$tmp/base-counts.tsv"
    <counter> | python3 helpers/ratchet.py check --baseline FILE --base "$BASE_REF" --base-counts "$tmp/base-counts.tsv"

Without `--base-counts`, bank a fall with `bank` in the change that makes it: a fall left unbanked
can be undone by a later change.

**bank** rewrites the file with each row lowered to its measured count and drops a row whose count
is now 0. It never adds a row and never raises one. It prints what it changed and exits 0.

**init** writes every measured count above 0 as a row, under a header line that names this engine.
It refuses (exit 1) when the file exists.

A usage error exits 2. `--selftest` runs the fixtures: each check rule once passing and once
failing, bank lowering, a count below its row passing, two shrinking changes in one merge group
passing, bank dropping a row, bank refusing to raise, init refusing an existing file, and a
malformed input line exiting 2. The rule 4 fixtures build a throwaway git repository inside the
selftest's own temporary directory. The rule 5 fixtures cover a count that grew against the base,
a count equal to its base count, a count below it, an absent base count, rule 2 and rule 5 failing
together, `--base` and `--base-counts` together, a base counts file that cannot be read, a
malformed base counts line, and the option refused by `bank`, by `init` and without a value.

Name: provisional, from nifeos/record#609's lane (2026-12-13); the option `--base-counts` is provisional, from partsfoundry/crate-workflows#225's lane (2026-12-14).
"""

import os
import re
import subprocess
import sys
import tempfile

HEADER_LINE = ('# Rows that only fall: held by crate-workflows helpers/ratchet.py. '
               'Run `ratchet.py bank` to lower a row; nothing raises one.')
COUNT = re.compile(r'[0-9]+')


class Bad(Exception):
    """Input or a baseline that breaks a format rule; the exit is 2."""


def parse_line(line, where):
    parts = line.split('\t')
    if len(parts) != 3 or not parts[0] or not parts[1] or not COUNT.fullmatch(parts[2]):
        raise Bad(f'{where}: not <measure><TAB><key><TAB><count>: {line!r}')
    return (parts[0], parts[1]), int(parts[2])


def parse_counts(text, where='input'):
    """{(measure, key): count} from `text`, naming `where` in a failure."""
    out = {}
    for n, line in enumerate(text.splitlines(), 1):
        pair, count = parse_line(line, f'{where} line {n}')
        if pair in out:
            raise Bad(f'{where} line {n}: repeats {pair[0]} {pair[1]!r}')
        out[pair] = count
    return out


def parse_baseline(text, where):
    """(header lines, {(measure, key): count}) from a baseline's text."""
    header, rows, last = [], {}, None
    for n, line in enumerate(text.splitlines(), 1):
        if line.startswith('#'):
            if rows:
                raise Bad(f'{where} line {n}: a header line after the first row')
            header.append(line)
            continue
        pair, count = parse_line(line, f'{where} line {n}')
        if count < 1:
            raise Bad(f'{where} line {n}: a row holds a count of at least 1: {line!r}')
        if pair in rows:
            raise Bad(f'{where} line {n}: repeats {pair[0]} {pair[1]!r}')
        if last is not None and pair < last:
            raise Bad(f'{where} line {n}: rows are sorted by measure and then key: {line!r}')
        rows[pair] = count
        last = pair
    return header, rows


def render(header, rows):
    lines = list(header) + [f'{m}\t{k}\t{c}' for (m, k), c in sorted(rows.items())]
    return '\n'.join(lines) + '\n' if lines else ''


def check(counts, rows, base_rows=None, base_counts=None):
    """The failure lines for the five rules, sorted by measure and key. A count below its row passes."""
    bad = []
    for pair in sorted(set(counts) | set(rows)):
        measure, key = pair
        now, row = counts.get(pair, 0), rows.get(pair)
        if row is None:
            if now > 0:
                bad.append(f'ratchet: {measure} {key}: {now} counted and no row: new debt: '
                           f'bring it to 0')
        elif now > row:
            bad.append(f'ratchet: {measure} {key}: {now} counted against a row of {row}: grew: '
                       f'bring it back to {row}')
        elif now == 0:
            bad.append(f'ratchet: {measure} {key}: a row of {row} against 0 counted: paid: '
                       f'run `ratchet.py bank` to drop the row')
    if base_rows is not None:
        for pair, row in sorted(rows.items()):
            measure, key = pair
            if pair not in base_rows:
                bad.append(f'ratchet: {measure} {key}: a row of {row} is not at the base: a row '
                           f'may not be added')
            elif row > base_rows[pair]:
                bad.append(f'ratchet: {measure} {key}: a row of {row} against {base_rows[pair]} '
                           f'at the base: a row may not rise')
    if base_counts is not None:
        for pair in sorted(counts):
            measure, key = pair
            then = base_counts.get(pair, 0)
            if counts[pair] > then:
                bad.append(f'ratchet: {measure} {key}: {counts[pair]} counted against {then} at '
                           f'the base: grew against the base: bring it back to {then}')
    return bad


def bank(counts, rows):
    """(new rows, change lines): each row lowered to its count, a row at 0 dropped."""
    new, changes = {}, []
    for pair, row in sorted(rows.items()):
        now = min(counts.get(pair, 0), row)
        if now == 0:
            changes.append(f'dropped {pair[0]} {pair[1]} (was {row})')
        else:
            new[pair] = now
            if now < row:
                changes.append(f'lowered {pair[0]} {pair[1]}: {row} to {now}')
    return new, changes


def base_text(baseline, ref):
    """The baseline's text at `ref`, or None when the file is not there. A bad ref raises Bad."""
    directory, name = os.path.split(os.path.abspath(baseline))
    resolved = subprocess.run(['git', 'rev-parse', '--verify', '--quiet', f'{ref}^{{commit}}'],
                              cwd=directory, capture_output=True, text=True)
    if resolved.returncode != 0:
        raise Bad(f'--base {ref}: git cannot resolve it from {directory}')
    shown = subprocess.run(['git', 'show', f'{ref}:./{name}'], cwd=directory,
                           capture_output=True, text=True)
    return shown.stdout if shown.returncode == 0 else None


def usage():
    print(__doc__, file=sys.stderr)
    return 2


def main(argv, stdin=None):
    args = argv[1:]
    if args == ['--selftest']:
        return selftest()
    if not args or args[0] not in ('check', 'bank', 'init'):
        return usage()
    command, rest = args[0], args[1:]
    baseline = base = base_counts_file = None
    i = 0
    while i < len(rest):
        if rest[i] == '--baseline' and i + 1 < len(rest):
            baseline = rest[i + 1]
        elif rest[i] == '--base' and command == 'check' and i + 1 < len(rest):
            base = rest[i + 1]
        elif rest[i] == '--base-counts' and command == 'check' and i + 1 < len(rest):
            base_counts_file = rest[i + 1]
        else:
            return usage()
        i += 2
    if baseline is None:
        return usage()
    try:
        counts = parse_counts(sys.stdin.read() if stdin is None else stdin)
        if command == 'init':
            if os.path.exists(baseline):
                print(f'ratchet: {baseline} exists; init writes a new baseline only', file=sys.stderr)
                return 1
            rows = {pair: c for pair, c in counts.items() if c > 0}
            with open(baseline, 'w', encoding='utf-8') as fh:
                fh.write(render([HEADER_LINE], rows))
            print(f'ratchet: wrote {len(rows)} rows to {baseline}')
            return 0
        if not os.path.exists(baseline):
            print(f'ratchet: {baseline} does not exist; `ratchet.py init` writes it', file=sys.stderr)
            return 2
        with open(baseline, encoding='utf-8') as fh:
            header, rows = parse_baseline(fh.read(), baseline)
        if command == 'bank':
            new, changes = bank(counts, rows)
            with open(baseline, 'w', encoding='utf-8') as fh:
                fh.write(render(header, new))
            print('\n'.join(changes) if changes else 'ratchet: nothing to bank')
            return 0
        base_rows = None
        if base is not None:
            text = base_text(baseline, base)
            if text is not None:
                base_rows = parse_baseline(text, f'{baseline} at {base}')[1]
        base_counts = None
        if base_counts_file is not None:
            try:
                with open(base_counts_file, encoding='utf-8') as fh:
                    text = fh.read()
            except OSError as e:
                raise Bad(f'--base-counts {base_counts_file}: cannot read it: {e.strerror}')
            base_counts = parse_counts(text, base_counts_file)
        bad = check(counts, rows, base_rows, base_counts)
    except Bad as e:
        print(f'ratchet: {e}', file=sys.stderr)
        return 2
    for line in bad:
        print(line, file=sys.stderr)
    return 1 if bad else 0


# --- the selftest -----------------------------------------------------------------------------------

def selftest():
    ok = True

    def expect(label, got, want):
        nonlocal ok
        if got != want:
            ok = False
            print(f'FAIL {label}: got {got!r} want {want!r}', file=sys.stderr)

    def tsv(*rows):
        return ''.join(f'{m}\t{k}\t{c}\n' for m, k, c in rows)

    def run(argv, stdin):
        """(exit, stderr text) of main with captured standard error and output."""
        import io
        old = sys.stderr, sys.stdout
        sys.stderr = sys.stdout = io.StringIO()
        try:
            code = main(['ratchet.py'] + argv, stdin)
            return code, sys.stderr.getvalue()
        finally:
            sys.stderr, sys.stdout = old

    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, 'baseline.tsv')

        def write(text):
            with open(path, 'w', encoding='utf-8') as fh:
                fh.write(text)

        def read():
            with open(path, encoding='utf-8') as fh:
                return fh.read()

        base_file = tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3), ('typos', 'a.md', 2))
        write('# header kept\n' + base_file)
        held = tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3), ('typos', 'a.md', 2))

        # Rule 1: new debt.
        code, err = run(['check', '--baseline', path], held)
        expect('rule 1 passes: every count has its row', (code, err), (0, ''))
        code, err = run(['check', '--baseline', path], held + tsv(('passive', 'c.md', 1)))
        expect('rule 1 fails: a count with no row', code, 1)
        expect('rule 1 names measure, key, count and remedy',
               ('passive c.md' in err, 'new debt: bring it to 0' in err), (True, True))
        code, _ = run(['check', '--baseline', path], held + tsv(('passive', 'c.md', 0)))
        expect('rule 1 passes: a count of 0 needs no row', code, 0)
        # Rule 2: grew.
        code, err = run(['check', '--baseline', path],
                        tsv(('passive', 'a.md', 6), ('passive', 'b.md', 3), ('typos', 'a.md', 2)))
        expect('rule 2 fails: a count above its row', code, 1)
        expect('rule 2 names both numbers and the remedy',
               ('6 counted against a row of 5' in err, 'bring it back to 5' in err), (True, True))
        # Rule 3: a row is a ceiling; a row whose count is 0 is paid and fails.
        code, err = run(['check', '--baseline', path],
                        tsv(('passive', 'a.md', 4), ('passive', 'b.md', 3), ('typos', 'a.md', 2)))
        expect('rule 3 passes: a count below its row', (code, err), (0, ''))
        code, err = run(['check', '--baseline', path],
                        tsv(('passive', 'a.md', 1), ('passive', 'b.md', 1), ('typos', 'a.md', 1)))
        expect('rule 3 passes: every count below its row', (code, err), (0, ''))
        code, err = run(['check', '--baseline', path], tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3)))
        expect('rule 3 fails: an absent count is 0', (code, 'a row of 2 against 0 counted' in err),
               (1, True))
        expect('rule 3 names the remedy', 'run `ratchet.py bank` to drop the row' in err, True)
        code, err = run(['check', '--baseline', path],
                        tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3), ('typos', 'a.md', 0)))
        expect('rule 3 fails: a count of 0 against a row', code, 1)

        # Rule 4 needs a git repository: a throwaway one in this temporary directory.
        repo = os.path.join(d, 'repo')
        os.mkdir(repo)

        def git(*a):
            subprocess.run(['git', '-c', 'user.name=selftest', '-c', 'user.email=selftest@example.com',
                            '-c', 'commit.gpgsign=false', *a], cwd=repo, check=True,
                           capture_output=True)

        git('init', '-q')
        marker = os.path.join(repo, 'marker')
        with open(marker, 'w') as fh:
            fh.write('x\n')
        git('add', 'marker')
        git('commit', '-q', '-m', 'before the baseline')
        git('tag', 'before')
        tracked = os.path.join(repo, 'baseline.tsv')

        def write_tracked(text, tag=None):
            with open(tracked, 'w', encoding='utf-8') as fh:
                fh.write(text)
            git('add', 'baseline.tsv')
            git('commit', '-q', '-m', 'baseline')
            if tag:
                git('tag', tag)

        write_tracked(tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3)), 'v1')

        def run4(text, ref):
            with open(tracked, 'w', encoding='utf-8') as fh:
                fh.write(text)
            return run(['check', '--baseline', tracked, '--base', ref], stdin_for(text))

        def stdin_for(text):
            """The counts that equal a baseline's rows, so only rule 4 can fail."""
            return parse_back(text)

        def parse_back(text):
            return ''.join(line + '\n' for line in text.splitlines() if not line.startswith('#'))

        code, err = run4(tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3)), 'v1')
        expect('rule 4 passes: rows equal the base', (code, err), (0, ''))
        code, err = run4(tsv(('passive', 'a.md', 4), ('passive', 'b.md', 3)), 'v1')
        expect('rule 4 passes: a row that fell', (code, err), (0, ''))
        code, err = run4(tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3), ('passive', 'c.md', 1)),
                         'v1')
        expect('rule 4 fails: a row added', (code, 'a row may not be added' in err), (1, True))
        code, err = run4(tsv(('passive', 'a.md', 6), ('passive', 'b.md', 3)), 'v1')
        expect('rule 4 fails: a row raised', (code, 'a row may not rise' in err), (1, True))
        # A merge group: at v1 the row is 5. Two changes each remove one passive line under
        # a.md and each bank 4; the rows merge cleanly as text to 4, and the tree counts 3.
        with open(tracked, 'w', encoding='utf-8') as fh:
            fh.write(tsv(('passive', 'a.md', 4), ('passive', 'b.md', 3)))
        code, err = run(['check', '--baseline', tracked, '--base', 'v1'],
                        tsv(('passive', 'a.md', 3), ('passive', 'b.md', 3)))
        expect('two shrinking changes in one group both pass', (code, err), (0, ''))
        code, err = run(['check', '--baseline', tracked, '--base', 'v1'],
                        tsv(('passive', 'a.md', 3), ('passive', 'b.md', 2)))
        expect('a row lowered in the change passes with a count below it', (code, err), (0, ''))
        # The exception: two changes each bank 1 against a row of 2; merged, the count is 0.
        with open(tracked, 'w', encoding='utf-8') as fh:
            fh.write(tsv(('passive', 'a.md', 5), ('passive', 'b.md', 1)))
        code, err = run(['check', '--baseline', tracked, '--base', 'v1'],
                        tsv(('passive', 'a.md', 5)))
        expect('a group that pays a row to 0 fails until bank drops it',
               (code, 'a row of 1 against 0 counted: paid' in err), (1, True))
        code, err = run4(tsv(('passive', 'a.md', 5)), 'before')
        expect('rule 4 is skipped when the file is not at REF', (code, err), (0, ''))
        code, err = run4(tsv(('passive', 'a.md', 5)), 'no-such-ref')
        expect('a REF git cannot resolve exits 2', code, 2)

        # Rule 5: a count may not grow against the base.
        write(base_file)

        def bc(text):
            name = os.path.join(d, 'base-counts.tsv')
            with open(name, 'w', encoding='utf-8') as fh:
                fh.write(text)
            return name

        grew = tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3), ('typos', 'a.md', 2))
        fell = tsv(('passive', 'a.md', 4), ('passive', 'b.md', 3), ('typos', 'a.md', 2))
        code, err = run(['check', '--baseline', path], grew)
        expect('rule 5 is off without the option: the fall is undone', (code, err), (0, ''))
        code, err = run(['check', '--baseline', path, '--base-counts', bc(fell)], grew)
        expect('rule 5 fails: a count that grew against the base', code, 1)
        expect('rule 5 names both numbers and the remedy',
               ('5 counted against 4 at the base' in err, 'grew against the base' in err),
               (True, True))
        code, err = run(['check', '--baseline', path, '--base-counts', bc(grew)], grew)
        expect('rule 5 passes: a count equal to its base count', (code, err), (0, ''))
        code, err = run(['check', '--baseline', path, '--base-counts', bc(base_file)],
                        tsv(('passive', 'a.md', 4), ('passive', 'b.md', 3), ('typos', 'a.md', 2)))
        expect('rule 5 passes: a count below its base count', (code, err), (0, ''))
        code, err = run(['check', '--baseline', path,
                         '--base-counts', bc(tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3)))],
                        tsv(('passive', 'a.md', 5), ('passive', 'b.md', 3), ('typos', 'a.md', 1)))
        expect('rule 5 fails: an absent base count is 0',
               (code, '1 counted against 0 at the base' in err), (1, True))
        code, err = run(['check', '--baseline', path, '--base-counts', bc(fell)],
                        tsv(('passive', 'a.md', 6), ('passive', 'b.md', 3), ('typos', 'a.md', 2)))
        expect('rule 2 and rule 5 print both lines',
               (code, 'grew: bring it back to 5' in err, 'grew against the base' in err),
               (1, True, True))
        # With --base REF as well: v1's row for a.md is 5, so rule 4 passes and rule 5 alone fails.
        with open(tracked, 'w', encoding='utf-8') as fh:
            fh.write(tsv(('passive', 'a.md', 5)))
        code, err = run(['check', '--baseline', tracked, '--base', 'v1',
                         '--base-counts', bc(tsv(('passive', 'a.md', 4)))],
                        tsv(('passive', 'a.md', 5)))
        expect('rule 4 passes and rule 5 fails beside it',
               (code, 'grew against the base' in err, 'may not' in err), (1, True, False))
        code, err = run(['check', '--baseline', tracked, '--base', 'v1',
                         '--base-counts', bc(tsv(('passive', 'a.md', 5)))],
                        tsv(('passive', 'a.md', 5)))
        expect('rule 4 and rule 5 pass together', (code, err), (0, ''))
        code, err = run(['check', '--baseline', path,
                         '--base-counts', os.path.join(d, 'no-base-counts.tsv')], grew)
        expect('rule 5 exits 2 on a file it cannot read',
               (code, '--base-counts' in err), (2, True))
        code, err = run(['check', '--baseline', path, '--base-counts', bc('passive\ta.md\tx\n')], grew)
        expect('rule 5 exits 2 on a malformed base line',
               (code, 'base-counts.tsv line 1' in err), (2, True))
        expect('a --base-counts with no value exits 2',
               run(['check', '--baseline', path, '--base-counts'], grew)[0], 2)
        expect('bank does not accept --base-counts',
               run(['bank', '--baseline', path, '--base-counts', bc(base_file)], grew)[0], 2)
        expect('init does not accept --base-counts',
               run(['init', '--baseline', os.path.join(d, 'fresh-base-counts.tsv'),
                    '--base-counts', bc(base_file)], grew)[0], 2)

        # bank.
        write('# header kept\n' + base_file)
        code, out = run(['bank', '--baseline', path],
                        tsv(('passive', 'a.md', 4), ('passive', 'b.md', 3), ('typos', 'a.md', 2)))
        expect('bank lowers a row', (code, read()),
               (0, '# header kept\n' + tsv(('passive', 'a.md', 4), ('passive', 'b.md', 3),
                                           ('typos', 'a.md', 2))))
        expect('bank prints what it changed', 'lowered passive a.md: 5 to 4' in out, True)
        code, _ = run(['bank', '--baseline', path], tsv(('passive', 'a.md', 4), ('typos', 'a.md', 2)))
        expect('bank drops a row whose count is 0',
               (code, read()), (0, '# header kept\n' + tsv(('passive', 'a.md', 4), ('typos', 'a.md', 2))))
        before = read()
        code, _ = run(['bank', '--baseline', path],
                      tsv(('passive', 'a.md', 9), ('passive', 'z.md', 7), ('typos', 'a.md', 2)))
        expect('bank never raises a row and never adds one', (code, read()), (0, before))

        # init.
        fresh = os.path.join(d, 'fresh.tsv')
        code, _ = run(['init', '--baseline', fresh], tsv(('b', 'k', 2), ('a', 'k', 0), ('a', 'j', 1)))
        text = open(fresh, encoding='utf-8').read()
        expect('init writes counts above 0, sorted, under a header',
               (code, text.splitlines()[0].startswith('#'), text.splitlines()[1:]),
               (0, True, ['a\tj\t1', 'b\tk\t2']))
        expect('init writes a baseline that check accepts',
               run(['check', '--baseline', fresh], tsv(('b', 'k', 2), ('a', 'j', 1)))[0], 0)
        code, _ = run(['init', '--baseline', fresh], tsv(('b', 'k', 9)))
        expect('init refuses an existing file', (code, open(fresh).read()), (1, text))

        # Malformed input and baselines exit 2.
        for label, bad in (('too few fields', 'passive\ta.md\n'), ('a text count', 'passive\ta.md\tx\n'),
                           ('a negative count', 'passive\ta.md\t-1\n'),
                           ('a fourth field', 'passive\ta.md\t1\t2\n'), ('a blank line', '\n'),
                           ('a repeated key', 'passive\ta.md\t1\npassive\ta.md\t2\n')):
            code, err = run(['check', '--baseline', path], bad)
            expect(f'malformed input exits 2: {label}', code, 2)
        code, err = run(['check', '--baseline', path], 'passive\ta.md\tx\n')
        expect('a malformed line is named', 'input line 1' in err, True)
        for label, bad in (('a row of 0', 'passive\ta.md\t0\n'),
                           ('unsorted rows', 'typos\ta.md\t1\npassive\ta.md\t1\n'),
                           ('a repeated row', 'passive\ta.md\t1\npassive\ta.md\t1\n'),
                           ('a header after a row', 'passive\ta.md\t1\n# late\n'),
                           ('a short row', 'passive\ta.md\n')):
            write(bad)
            expect(f'a broken baseline exits 2: {label}', run(['check', '--baseline', path], '')[0], 2)
        expect('a missing baseline exits 2',
               run(['check', '--baseline', os.path.join(d, 'absent.tsv')], '')[0], 2)
        expect('no command exits 2', run([], '')[0], 2)
    print('ratchet selftest: %s' % ('ok' if ok else 'FAILED'))
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main(sys.argv))
