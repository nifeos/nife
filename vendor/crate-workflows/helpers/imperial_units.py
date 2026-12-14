#!/usr/bin/env python3
"""Imperial quantities in a file's text: a fixed check at 0, with no baseline.

    python3 imperial_units.py FILE...
    python3 imperial_units.py --selftest

Exit 0 when no file holds an imperial quantity. Exit 1 when any file does, printing one line per
hit to stderr: `imperial_units: <path>:<line>: "<matched words>" is an imperial quantity; write it
in metric units`. Exit 2 on a usage error or a file that cannot be read as UTF-8 text.

A quantity is a number (digits, or a word such as `a`, `half`, `three` or `twenty`) followed by a
unit word: inch, foot, mile, yard, pound, ounce or gallon, in singular or plural. It is also an
abbreviation after digits that open a word (`1.5 ft`, `3lb`, `8 oz`, `2 yd`, `5 mi`, `10 gal`), a
degree sign with `F`, the word `Fahrenheit`, and a double prime after a digit (`12″`). A quote
mark after digits is not read, because it closes a quoted string far more often than it measures.

Four things are not quantities:

- idiom: `foot gun`, `foot-gun`, `pound sign`, `pound key` and `pound symbol` are not lengths or
  weights, and `feet` or `foot` with no number before it is a body part;
- product designations: `3.5-inch drive`, `19-inch rack` and the other names in `DESIGNATIONS`
  (drive, disk, floppy, bay, rack, display, screen, monitor, laptop, tablet, panel, form factor)
  name a product, so a metric gloss is welcome and nothing more is asked;
- an address in a link: text inside an `http://` or `https://` URL;
- a quoted line: in a Markdown file (a name ending `.md`), a line whose first non-space character
  is `>` quotes someone else's words and is not read.

The check reads only the files it is given, so a caller chooses its scope: which paths are vendored
code, captures or lock files is the caller's decision. check.yml does not call this helper, so a
crate opts in by calling it from its own lint.

The rule is a port of the imperial half of nife's house-style ratchet, without the counting, the
ceilings or the British half. Name: provisional, from record#609 F6.5.
"""

import os
import re
import sys
import tempfile

URL = re.compile(r'https?://\S+')

_NUMBER = (r'(?:\d+(?:[.,]\d+)?|a|an|half|one|two|three|four|five|six|seven|eight|nine|ten|'
           r'eleven|twelve|fifteen|eighteen|twenty|thirty|forty|fifty|hundred)')
_UNIT = r'(?:inch|inches|foot|feet|mile|miles|yard|yards|pound|pounds|ounce|ounces|gallon|gallons)'
IMPERIAL = [
    # A unit word after a quantity. Not "foot gun", not "a pound sign": those are not lengths.
    re.compile(rf'(?i)\b{_NUMBER}[\s-]+{_UNIT}\b(?![\s-]*(?:guns?|sign|key|symbol)\b)'),
    re.compile(r'(?i)\bfahrenheit\b|°F\b'),
    # An abbreviation after digits that open a word, so `\x1b[?25lb` (an escape sequence) is not
    # twenty-five pounds.
    re.compile(r'(?<![^\s(])\d+(?:\.\d+)?\s?(?:ft|lbs?|oz|yd|mi|gal)\b'),
    # The double prime, the typographic inch mark. A `"` after digits is not read: it closes a
    # quoted string ("may run on core 3") far more often than it measures anything.
    re.compile(r'\d″'),
]

# Industry designations that are product names, not measurements. A metric gloss is welcome.
DESIGNATIONS = re.compile(
    r'(?i)\b\d+(?:\.\d+)?(?:[\s-]?inch(?:es)?|"|″)[\s-]+'
    r'(?:drive|disk|floppy|bay|bays|rack|racks|display|screen|monitor|laptop|tablet|panel|'
    r'form factor)\b')

# A cheap first pass: most files carry no unit word at all, and the patterns above are not cheap.
MAYBE_IMPERIAL = re.compile(
    rf'\b{_UNIT}\b|fahrenheit|°f|\d\s?(?:ft|lbs?|oz|yd|mi|gal)\b|\d″')


def _spans(pattern, text):
    return [m.span() for m in pattern.finditer(text)]


def _inside(pos, spans):
    return any(a <= pos < b for a, b in spans)


def imperial_hits(text):
    """[(offset, words)] for each imperial quantity in `text`."""
    if not MAYBE_IMPERIAL.search(text.lower()):
        return []
    exempt = _spans(DESIGNATIONS, text) + _spans(URL, text)
    return [(m.start(), m.group(0)) for pattern in IMPERIAL for m in pattern.finditer(text)
            if not _inside(m.start(), exempt)]


def file_hits(path, text):
    """[(line, words)] for every imperial quantity in one file, in line order."""
    lines = text.split('\n')
    markdown = path.endswith('.md')
    found = []
    for pos, words in imperial_hits(text):
        line = text.count('\n', 0, pos) + 1
        if markdown and re.match(r'\s*>', lines[line - 1]):
            continue
        found.append((line, words))
    return sorted(found)


def selftest():
    cases = [
        # (file name, text, expected count)
        ('a.md', 'It sat three feet from the switch, and 1.5 ft of cable.', 2),
        # `a` reads as a quantity, so this is the case the `guns?` lookahead exists for, hyphenated
        # or not.
        ('a.md', 'It is a foot gun, a foot-gun, under the caller\'s feet, on small feet.', 0),
        ('a.md', 'A 3.5-inch drive bay in a 19-inch rack and a 3.5" drive.', 0),
        ('a.md', 'A 12″ ruler, and a "core 3" quote.', 1),
        ('a.md', 'Two foot\nguns, and an escape \\x1b[?25lb.', 0),
        ('a.md', 'Delegating "may run on core 3" is a copy.', 0),
        ('a.md', '1 in 10 runs, at 70 °F.', 1),
        ('a.md', 'The milestone is a mile away.', 1),
        # One case per exclusion, each shown to hold beside a case that is read.
        ('a.md', 'A pound sign, a pound key and a pound symbol.', 0),
        ('a.md', 'Two pounds of flour.', 1),
        ('a.md', 'A 12-inch laptop and a 5.25-inch floppy.', 0),
        ('a.md', 'A 12-inch ruler.', 1),
        ('a.md', 'See https://example.org/5-miles-away for it.', 0),
        ('a.md', 'See example.org/5-miles-away for it.', 1),
        ('a.md', '> It is 5 miles away, quoted.', 0),
        ('a.md', 'Not quoted.\n  > It is 5 miles away, quoted.\nIt is 5 miles away.', 1),
        ('a.txt', '> It is 5 miles away.', 1),
        ('a.rs', '// 5 miles away, 12″ wide, 70 °F, 3lb.', 4),
        ('a.md', 'No unit here at all.', 0),
    ]
    failed = 0
    for text_case in cases:
        name, text, want = text_case
        got = len(file_hits(name, text))
        if got != want:
            failed += 1
            print(f'FAIL {text!r} in {name}: got {got} want {want}', file=sys.stderr)
    # The line number and the exit codes, through main.
    with tempfile.TemporaryDirectory() as tmp:
        clean = os.path.join(tmp, 'clean.md')
        dirty = os.path.join(tmp, 'dirty.md')
        binary = os.path.join(tmp, 'binary.bin')
        with open(clean, 'w') as f:
            f.write('Metric only.\n')
        with open(dirty, 'w') as f:
            f.write('Fine.\nIt is 5 miles away.\n')
        with open(binary, 'wb') as f:
            f.write(b'\xff\xfe\x00')
        for label, args, want in (('clean exits 0', [clean], 0), ('a hit exits 1', [clean, dirty], 1),
                                  ('a missing file exits 2', [os.path.join(tmp, 'none')], 2),
                                  ('an undecodable file exits 2', [binary], 2)):
            got = main(['imperial_units.py'] + args, quiet=True)
            if got != want:
                failed += 1
                print(f'FAIL {label}: got {got} want {want}', file=sys.stderr)
        if file_hits(dirty, 'Fine.\nIt is 5 miles away.\n') != [(2, '5 miles')]:
            failed += 1
            print('FAIL line number of a hit', file=sys.stderr)
    print('imperial_units selftest: %s' % ('FAILED' if failed else 'ok'))
    return 1 if failed else 0


def main(argv, quiet=False):
    args = argv[1:]
    if args == ['--selftest']:
        return selftest()
    if not args or any(a.startswith('--') for a in args):
        print(__doc__, file=sys.stderr)
        return 2
    status = 0
    for path in args:
        try:
            with open(path, encoding='utf-8') as f:
                text = f.read()
        except (OSError, UnicodeDecodeError) as e:
            if not quiet:
                print(f'imperial_units: {path}: cannot read: {e}', file=sys.stderr)
            return 2
        for line, words in file_hits(path, text):
            status = 1
            if not quiet:
                print(f'imperial_units: {path}:{line}: "{words}" is an imperial quantity; '
                      'write it in metric units', file=sys.stderr)
    return status


if __name__ == '__main__':
    sys.exit(main(sys.argv))
