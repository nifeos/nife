#!/usr/bin/env python3
"""Prose caps for a crate's README, CHANGELOG and documents, at nife's limits.

    python3 prose_caps.py [--words 3000] [--median 20] [--longest 40] [--bold 4]
                          [--baseline FILE] FILE...

The limits are nife's writing standards (its §213 numbers): at most 3,000 words in a document, a
median sentence of 20 words, a longest sentence of 40, and 4 bold spans per 1,000 words. Fenced
code blocks are prose neither a reader nor a linter reads as sentences, so they come out first;
table rows are data rather than sentences and are skipped too, because a wide mapping table is a
grid a reader scans, not a paragraph a reader parses. A line of nothing but badges (the row under
the title) ends in no sentence mark and is no sentence, so it counts toward none. Code spans keep their dots (a `cfg(kani)`
never ends a sentence); everything else counts. A blank line ends a sentence, and so does a stop
followed by closing markup (`*`, `_`, `)`, `]`, a quote mark) and whitespace; the closing
characters stay with the sentence they close. Bold is counted as spans (a pair of `**`) outside
fenced blocks, code spans and table rows, because a bold cell label is how a table is laid out and
not emphasis; the cap stays bold spans per 1,000 of the document's sentence words.

A document over a cap fails, with its numbers, so the fix is a sentence-level decision and not a
mood. A document within 10 per cent of its word cap fails too, and the fix it names is structural:
whole sections move into standalone documents under `docs/`, which the document links to. Cutting a
sentence at a time to stay under a cap is a trade against prose someone else wrote, and no way to
live; the split leaves a document that room fits into. `--words 0` leaves the word cap off for a
document that has none, and its words then go unjudged.

A finding the tree cannot pay yet is held in a baseline file, one row per finding:

    <path> <cap> <measured> <reason>

`<cap>` is one of `words`, `near-cap`, `median`, `longest` and `bold`; `<measured>` is the number
the finding prints; everything after it is why the finding stays, so a row without a reason is
malformed. A finding whose path and cap have a row recording exactly its number passes. A finding
with no row fails, and so does one whose row records another number: a file cannot grow past its
row, and a row moves only in a reviewed diff. A row that matches no finding among the files this
run reads fails, since the debt is paid and the row is removed. A row for a file this run does not
read is left alone, because the run that reads the file judges its rows. A missing file holds
nothing, and a row that does not parse exits 2.

Name: provisional, from milestone 887's lane. The near-cap rule: ruled 2026-12-15 (UTC) by calef,
issue 266.
"""

import os
import re
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import exemptions_file  # noqa: E402

# A line of nothing but badges (`[![alt](image)](link)`), the row `readme_badges.py` writes under the
# title. It ends in no sentence mark, so left in it would join the first sentence below it.
BADGE_LINE = re.compile(r'^\s*(?:\[!\[[^\]]*\]\([^)\s]+\)\]\([^)\s]+\)\s*)+$')
# A stop, then up to three closing characters, then whitespace; only the whitespace is consumed.
# Python wants fixed-width lookbehinds, so one alternative per width.
_CLOSERS = '[*_)\\]"\'\u201d\u2019]'
SENTENCE_END = re.compile(
    r'(?:(?<=[.!?])|(?<=[.!?]' + _CLOSERS + r')|(?<=[.!?]' + _CLOSERS * 2 + r')|(?<=[.!?]'
    + _CLOSERS * 3 + r'))\s+')
DEFAULTS = {'words': 3000, 'median': 20, 'longest': 40, 'bold': 4}


def prose(text):
    """The document reduced to sentences' word counts.

    Fenced code blocks and table rows come out first. A heading or a list marker ends a segment,
    because "## Examples" is not the tail of the previous section's last sentence and a bullet is
    not the tail of its neighbor; wrapped paragraph lines continue a sentence and stay joined.
    """
    text = re.sub(r'```.*?```', '', text, flags=re.S)
    text = re.sub(r'~~~.*?~~~', '', text, flags=re.S)
    text = '\n'.join(line for line in text.splitlines()
                     if not line.lstrip().startswith('|') and not BADGE_LINE.match(line))
    text = re.sub(r'^#{1,6}.*$', '.', text, flags=re.M)
    text = re.sub(r'^(\s*)(?:[-*]|\d+[.)])\s+', r'\1. ', text, flags=re.M)
    text = re.sub(r'`[^`]*`', lambda m: m.group(0).replace('.', '').replace('!', '').replace('?', ''), text)
    counts = []
    for paragraph in re.split(r'\n[ \t]*\n', text):
        for sentence in SENTENCE_END.split(paragraph):
            words = sentence.split()
            # A heading or list marker became a bare "."; a segment with no word characters in it
            # is that punctuation, not prose.
            if words and any(re.search(r'\w', w) for w in words):
                counts.append(len(words))
    return counts


def bold_spans(text):
    """Bold spans in `text`: pairs of `**` outside fenced blocks, table rows and code spans."""
    text = re.sub(r'```.*?```', '', text, flags=re.S)
    text = re.sub(r'~~~.*?~~~', '', text, flags=re.S)
    text = '\n'.join(line for line in text.splitlines() if not line.lstrip().startswith('|'))
    text = re.sub(r'(`+)(.+?)\1', '', text, flags=re.S)
    return len(re.findall(r'\*\*', text)) // 2


# Every cap a baseline row may name, and the order the findings come in.
CAPS = ('words', 'near-cap', 'median', 'longest', 'bold')
# The number a row records: a whole count, or a median or bold figure with a fraction.
MEASURED = re.compile(r'[0-9]+(?:\.[0-9]+)?')


def shown(cap, number):
    """The number as a baseline row writes it: bold to one decimal, the rest as the finding prints."""
    return f'{number:.1f}' if cap == 'bold' else f'{number:g}'


def findings(path, limits):
    """`(words, [(cap, number, text)])`: the findings for one document, each with its cap and number."""
    text = open(path).read()
    counts = prose(text)
    words = sum(counts)
    found = []
    cap = limits['words']
    # A cap of 0 is no cap: a document the repository does not hold to a word limit is not judged.
    if cap and words > cap:
        found.append(('words', words, f'{words} words over the {cap} cap'))
    elif cap and words * 10 >= cap * 9:
        found.append(('near-cap', words,
                      f'{words} of {cap} words, within 10 per cent of the cap: '
                      'move whole sections into standalone documents under docs/ and link them '
                      'from this one'))
    if counts:
        median = statistics.median(counts)
        longest = max(counts)
        if median > limits['median']:
            found.append(('median', median,
                          f'median sentence {median:g} words over the {limits["median"]} cap'))
        if longest > limits['longest']:
            found.append(('longest', longest,
                          f'longest sentence {longest} words over the {limits["longest"]} cap'))
    if words:
        bold_per_1000 = bold_spans(text) * 1000 / words
        if bold_per_1000 > limits['bold']:
            found.append(('bold', round(bold_per_1000, 1),
                          f'{bold_per_1000:.1f} bold spans per 1,000 words over the '
                          f'{limits["bold"]} cap'))
    return words, found


def check(path, limits):
    """`(words, [text])`: the findings for one document, without a baseline."""
    words, found = findings(path, limits)
    return words, [text for _, _, text in found]


def load_baseline(path):
    """`({(path, cap): entry}, [error])` from a baseline file; a missing file holds nothing."""
    rows, errors = {}, []
    if not path:
        return rows, errors
    try:
        text = open(path, encoding='utf-8').read()
    except FileNotFoundError:
        return rows, errors
    name = os.path.basename(path)
    for number, line in enumerate(text.splitlines(), 1):
        stripped = line.strip()
        if not stripped or stripped.startswith('#'):
            continue
        where = f'{name}:{number}'
        parts = stripped.split(None, 3)
        if len(parts) < 4:
            errors.append(f'{where}: wants <path> <cap> <measured> <reason>')
            continue
        found_path, cap, measured, reason = parts
        if cap not in CAPS:
            errors.append(f'{where}: {cap!r} is not one of {", ".join(CAPS)}')
            continue
        if not MEASURED.fullmatch(measured):
            errors.append(f'{where}: {measured!r} is not a number the gate prints')
            continue
        if found_path.startswith('/') or '..' in found_path.split('/'):
            errors.append(f'{where}: {found_path} is not a path inside the repository')
            continue
        key = (exemptions_file.normal_path(found_path), cap)
        if key in rows:
            errors.append(f'{where}: repeats {found_path} {cap}')
            continue
        rows[key] = {'measured': measured, 'reason': reason, 'where': where}
    return rows, errors


def judge(paths, limits, rows):
    """`([(path, words)], [failure])` for the paths, with the baseline applied."""
    counted, bad = [], []
    read = set()
    used = set()
    for path in paths:
        words, found = findings(path, limits)
        counted.append((path, words))
        key_path = exemptions_file.normal_path(path)
        read.add(key_path)
        for cap, number, text in found:
            key = (key_path, cap)
            row = rows.get(key)
            if row is None:
                bad.append(f'{path}: {text}')
            elif row['measured'] != shown(cap, number):
                used.add(key)
                bad.append(f'{path}: {text}; its baseline row ({row["where"]}) records '
                           f'{row["measured"]}, so the row changes in a reviewed diff')
            else:
                used.add(key)
    for key in sorted(rows):
        if key[0] in read and key not in used:
            row = rows[key]
            bad.append(f'{row["where"]}: {key[0]} {key[1]}: a row of {row["measured"]} and no '
                       'such finding: the debt is paid: drop the row')
    return counted, bad


def selftest():
    import tempfile
    from pathlib import Path
    ok = True

    def expect(label, got, want):
        nonlocal ok
        if got != want:
            ok = False
            print(f'FAIL {label}: got {got!r} want {want!r}', file=sys.stderr)

    with tempfile.TemporaryDirectory() as tmp:
        p = Path(tmp) / 'README.md'
        p.write_text('# A crate.\n\nShort sentences. Each one lands.\n\n```rust\nlet long = sentence; // not prose. Not counted.\n```\n')
        words, found = check(p, DEFAULTS)
        expect('clean', found, [])
        # The heading is a segment boundary, not prose, so it adds no words.
        expect('code fence and heading not counted', words, 5)
        p.write_text('One. ' * 3200 + '\n')
        _, found = check(p, DEFAULTS)
        expect('word cap', any('word' in f for f in found), True)
        # The near-cap edge sits at 90 per cent: 89 per cent is no finding, exactly 90 per cent is
        # the near-cap finding whose fix is the split, and over the cap keeps the error it had.
        p.write_text('word. ' * 2670)
        _, found = check(p, DEFAULTS)
        expect('89 per cent of the cap', found, [])
        p.write_text('word. ' * 2700)
        _, found = check(p, DEFAULTS)
        expect('90 per cent is one finding', len(found), 1)
        expect('90 per cent names the numbers',
               (found[0] if found else '').startswith('2700 of 3000 words, within 10 per cent of the cap'), True)
        expect('90 per cent names the split',
               'standalone documents under docs/' in (found[0] if found else ''), True)
        p.write_text('word. ' * 3200)
        _, found = check(p, DEFAULTS)
        expect('over the cap keeps its message', found, ['3200 words over the 3000 cap'])
        # A document the repository holds to no word cap is judged on nothing it has no cap for.
        p.write_text('word. ' * 4000)
        _, found = check(p, dict(DEFAULTS, words=0))
        expect('no cap configured', found, [])
        p.write_text(' '.join(['word'] * 45) + '.\n')
        _, found = check(p, DEFAULTS)
        expect('longest cap', any('longest' in f for f in found), True)
        # The badge row under the title is no part of the sentence below it: a first sentence of
        # exactly 40 words stays at the cap with the row present, as with it absent.
        row = ('[![check](https://github.com/o/c/actions/workflows/check.yml/badge.svg?branch=main)]'
               '(https://github.com/o/c/actions/workflows/check.yml) '
               '[![crates.io](https://img.shields.io/crates/v/c.svg)](https://crates.io/crates/c) '
               '[![docs.rs](https://docs.rs/c/badge.svg)](https://docs.rs/c)')
        sentence = ' '.join(['word'] * 40) + '.'
        p.write_text(f'# c\n\n{row}\n\n{sentence} Two. Three. Four.\n')
        words, found = check(p, DEFAULTS)
        expect('badge row at the cap', found, [])
        expect('badge row adds no words', words, 43)
        # A badge row on several lines, and one wrapped above prose with no blank line.
        p.write_text(f'# c\n\n{row.replace(") [", ")\n[")}\n{sentence} Two. Three. Four.\n')
        _, found = check(p, DEFAULTS)
        expect('badge lines above a sentence', found, [])
        # A link that is not a badge image still counts as prose.
        p.write_text('[' + ' '.join(['word'] * 41) + '](https://example.org).\n')
        _, found = check(p, DEFAULTS)
        expect('plain link still counts', any('longest' in f for f in found), True)
        p.write_text(' '.join(['**bold**'] * 30) + ' and ' + ' '.join(['word'] * 1000) + '.\n')
        _, found = check(p, DEFAULTS)
        expect('bold cap', any('bold' in f for f in found), True)

    # The baseline: a row holds exactly the finding it was written for, and only the run that
    # reads the file judges the row.
    import contextlib
    import io
    with tempfile.TemporaryDirectory() as tmp:
        # Baseline rows name a path inside the repository, so the fixture runs from its own root.
        here = os.getcwd()
        os.chdir(tmp)
        try:
            sentence = ' '.join(['word'] * 45) + '.\nShort. Words.\n'
            Path('docs.md').write_text(sentence)
            Path('other.md').write_text('Short. Words.\n')
            Path('baseline').write_text('# held rows\n\ndocs.md longest 45 a split is a later change\n')
            rows, errors = load_baseline('baseline')
            expect('baseline rows load', errors, [])
            expect('a row holds its finding', judge(['docs.md'], DEFAULTS, rows)[1], [])
            expect('a count is printed as the finding prints it',
                   rows[('docs.md', 'longest')]['measured'], '45')
            Path('docs.md').write_text(' '.join(['word'] * 46) + '.\nShort. Words.\n')
            _, bad = judge(['docs.md'], DEFAULTS, rows)
            expect('a finding past its row fails', len(bad), 1)
            expect('the failure names the row', 'records 45' in (bad[0] if bad else ''), True)
            expect('a row for a file this run does not read is left alone',
                   judge(['other.md'], DEFAULTS, rows)[1], [])
            Path('docs.md').write_text('Short. Words.\n')
            _, bad = judge(['docs.md'], DEFAULTS, rows)
            expect('a paid row fails', len(bad), 1)
            expect('a paid row says to drop it', 'drop the row' in (bad[0] if bad else ''), True)
            expect('a missing baseline holds nothing', load_baseline('absent'), ({}, []))
            for label, text in (('a row with no reason', 'docs.md longest 45\n'),
                                ('an unknown cap', 'docs.md longestest 45 why\n'),
                                ('a measured that is not a number', 'docs.md longest x why\n'),
                                ('an absolute path', '/docs.md longest 45 why\n'),
                                ('a repeated row',
                                 'docs.md longest 45 why\ndocs.md longest 45 again\n')):
                Path('baseline').write_text(text)
                expect(f'a broken baseline is an error: {label}', len(load_baseline('baseline')[1]), 1)
            # End to end: main passes the held finding, and fails the one that grew past its row.
            Path('docs.md').write_text(sentence)
            Path('baseline').write_text('docs.md longest 45 a split is a later change\n')
            with contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(io.StringIO()):
                held = main(['prose_caps.py', '--baseline', 'baseline', 'docs.md'])
                Path('docs.md').write_text(' '.join(['word'] * 46) + '.\nShort. Words.\n')
                grew = main(['prose_caps.py', '--baseline', 'baseline', 'docs.md'])
                broke = main(['prose_caps.py', '--baseline', 'absent', 'docs.md'])
            expect('main passes a held finding', held, 0)
            expect('main fails a finding past its row', grew, 1)
            expect('main reads a missing baseline as holding nothing', broke, 1)
        finally:
            os.chdir(here)
    expect('blank line ends a sentence', prose('one two three\n\nfour five.\n'), [3, 2])
    expect('stop then closing bold', prose('**First sentence here.** Second one.\n'), [3, 2])
    expect('stop then closing marks', prose('(A b.) C d. "E f." G h.\n'), [2, 2, 2, 2])
    expect('bold pairs', bold_spans('**a** and **b**\n'), 2)
    expect('bold in a code span', bold_spans('`**not bold**` and **bold**\n'), 1)
    expect('bold in a fence', bold_spans('```\n**x**\n```\n'), 0)
    expect('bold in a table row', bold_spans('| **a** | b |\n'), 0)
    expect('bold in a table row and a sentence', bold_spans('| **a** | b |\n\nA **b** c.\n'), 1)
    print('prose_caps selftest: %s' % ('ok' if ok else 'FAILED'))
    return 0 if ok else 1


def main(argv):
    args = [a for a in argv[1:]]
    limits = dict(DEFAULTS)
    files = []
    baseline = None
    i = 0
    while i < len(args):
        if args[i] == '--selftest':
            return selftest()
        if args[i] == '--words':
            limits['words'] = int(args[i + 1]); i += 2
        elif args[i] == '--median':
            limits['median'] = int(args[i + 1]); i += 2
        elif args[i] == '--longest':
            limits['longest'] = int(args[i + 1]); i += 2
        elif args[i] == '--bold':
            limits['bold'] = int(args[i + 1]); i += 2
        elif args[i] == '--baseline' and i + 1 < len(args):
            baseline = args[i + 1]; i += 2
        else:
            files.append(args[i]); i += 1
    if not files:
        print(__doc__, file=sys.stderr)
        return 2
    rows, errors = load_baseline(baseline)
    for error in errors:
        print(f'prose_caps: {error}', file=sys.stderr)
    if errors:
        return 2
    counted, bad = judge(files, limits, rows)
    for path, words in counted:
        print(f'==> {path}: {words} words')
    for failure in bad:
        print(f'prose_caps: {failure}', file=sys.stderr)
    return 1 if bad else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
