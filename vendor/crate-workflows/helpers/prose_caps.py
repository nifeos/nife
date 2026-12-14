#!/usr/bin/env python3
"""Prose caps for a crate's README and CHANGELOG, at nife's limits.

    python3 prose_caps.py [--words 3000] [--median 20] [--longest 40] [--bold 4] FILE...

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
mood. Name: provisional, from milestone 887's lane.
"""

import re
import statistics
import sys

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


def check(path, limits):
    text = open(path).read()
    counts = prose(text)
    words = sum(counts)
    found = []
    if words > limits['words']:
        found.append(f'{words} words over the {limits["words"]} cap')
    if counts:
        median = statistics.median(counts)
        longest = max(counts)
        if median > limits['median']:
            found.append(f'median sentence {median:g} words over the {limits["median"]} cap')
        if longest > limits['longest']:
            found.append(f'longest sentence {longest} words over the {limits["longest"]} cap')
    if words:
        bold_per_1000 = bold_spans(text) * 1000 / words
        if bold_per_1000 > limits['bold']:
            found.append(f'{bold_per_1000:.1f} bold spans per 1,000 words over the {limits["bold"]} cap')
    return words, found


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
        else:
            files.append(args[i]); i += 1
    if not files:
        print(__doc__, file=sys.stderr)
        return 2
    bad = False
    for f in files:
        words, found = check(f, limits)
        print(f'==> {f}: {words} words')
        for x in found:
            print(f'prose_caps: {f}: {x}', file=sys.stderr)
            bad = True
    return 1 if bad else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
