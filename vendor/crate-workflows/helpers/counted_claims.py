#!/usr/bin/env python3
"""Reading a counted claim: the number a `<!--count...:NAME-->` marker vouches for.

    python3 counted_claims.py --selftest

A repository marks a claim in its Markdown or other text with one of three HTML comments, and its
lint checks each marker against the tree and its charts read a ceiling back through `ceiling`.
Both use this module, so a chart cannot draw a ceiling the gate is not holding. The marker and the
number it binds to are the convention; the names and counts are the caller's data.

Name: provisional, minted 2026-10-19 (UTC) in nife as metrics/unsafe-chart-matches-lint and shared
from 2026-12-18 (UTC) for nifeos/record#619 step 4. A shared python module, which a repository's
names check puts out of its own scope. calef has not named it.
"""

import re
import sys

# THREE relations, and neither of the other two is equality, because equality is the wrong one for
# any quantity that moves on its own.
#
#   <!--count:NAME-->           the number must EQUAL the tree. A census.
#   <!--count-at-least:NAME-->  the number must be a FLOOR. Fires only when the count goes DOWN.
#   <!--count-at-most:NAME-->   the number must be a CEILING. Fires only when the count goes UP.
#
# Why the floor: a quantity marked at several sites that grows on its own makes every change edit
# every site, a merge hotspot manufactured by the convention rather than by the tree. Reading what
# each site actually claimed split them cleanly: a site asserting the exact count wants a census,
# while one conveying scale wants a floor, the true claim for a monotonically growing quantity,
# without the maintenance tax an equality pays for nothing.
#
# The ratchet is intact, which is the only test that matters here: a floor that goes false still
# fails the build. Deleting below a stated floor is exactly the event worth catching, and it is the
# one an equality check would have drowned in noise.
#
# **Why the ceiling, and it is the floor's mirror rather than a third idea.** A floor suits a
# quantity where MORE IS BETTER and the bad event is a deletion. Some quantities are the other way
# up, and unsafe code is the clearest one: nobody wants more of it, every addition should be a
# deliberate act with a written reason, and the bad event is a drift upward that no single commit
# looks responsible for. Equality says "this is the number"; a floor says "at least"; only a
# ceiling says "and it should not grow".
#
# **What a ceiling is NOT.** It is not zero-slack, and this was measured before it was chosen.
# Over 14 days, 38 non-merge commits changed the number of `unsafe {` outside an arch directory. A
# ceiling written at exactly the tree's value would have fired on all 38 and sent every one of them
# to edit the same line of the same note, which is precisely the merge hotspot the paragraph above
# records the convention manufacturing once already. A ceiling is written ABOVE the tree, with the
# headroom stated, so it fires on drift rather than on a lane.
#
# The exception is a population small and consequential enough that every addition deserves the
# stop: a claim written at the tree's exact value for that reason moves twice in three weeks rather
# than 38 times in two.
MARKER = re.compile(r'<!--count(-at-least|-at-most)?:([a-z0-9-]+)-->')

# Prose explaining this convention has to be able to spell it, the same exemption a vocabulary
# check carries for the documents that argue about a word. A marker inside a backtick span is being
# QUOTED, not asserted, so blank the spans before looking. Blanked rather than deleted so that
# column positions still line up with the number-before-marker search.
CODE_SPAN = re.compile(r'`[^`]*`')

# The number a marker vouches for is the LAST number on the line before the marker, commas allowed
# so that `1,303 commits` works. Last rather than first, because a sentence usually reaches its
# number at the end ("across 21 crates") and because a line with two counts wants each marker to
# bind to the number just before it, even where the order of the two counts changes.
#
# **A count spelled in words counts too**, added by a documentation sweep, which needed it: the
# claim that went to a gate was "the surface is three calls", and small counts in prose about a
# design are written as words far more often than as digits. This closes the "digits or nothing"
# limitation rather than adding a second mechanism: one regex and the same opt-in marker.
#
# Only small cardinals, and deliberately no composition ("twenty-one" is not read). A count large
# enough to want composing is one a person writes in digits anyway, and a parser that accepts
# "one hundred and twenty" would be guessing at prose. If a marked word is not in this table the
# gate says so rather than skipping the claim, which is the loud direction.
#
# This changes nothing about the ratchet: only a MARKED number is ever read, so admitting words
# cannot produce a false positive on the ordinary prose that says "the three of them".
WORD_VALUES = {
    'one': 1, 'two': 2, 'three': 3, 'four': 4, 'five': 5, 'six': 6, 'seven': 7, 'eight': 8,
    'nine': 9, 'ten': 10, 'eleven': 11, 'twelve': 12, 'thirteen': 13, 'fourteen': 14,
    'fifteen': 15, 'sixteen': 16, 'seventeen': 17, 'eighteen': 18, 'nineteen': 19, 'twenty': 20,
    'thirty': 30, 'forty': 40, 'fifty': 50, 'sixty': 60, 'seventy': 70, 'eighty': 80,
    'ninety': 90, 'hundred': 100,
}
# Longest first, so `fourteen` is never read as `four`. The word boundaries make that safe already;
# the ordering means it stays safe if a boundary is ever relaxed.
NUMBER = re.compile(
    r'\d[\d,]*|\b(?:' + '|'.join(sorted(WORD_VALUES, key=len, reverse=True)) + r')\b',
    re.I,
)


def claimed_value(text):
    """The last number-like token in `text` as an int, or None if there is none.

    Returns None for a word this table does not carry as well as for no number at all; the caller
    reports both, because a marker whose number cannot be read is a claim nobody is checking and
    that is the thing this gate exists to refuse.
    """
    token = None
    for hit in NUMBER.finditer(text):
        token = hit.group(0)
    if token is None:
        return None
    if token[0].isdigit():
        return int(token.replace(',', ''))
    return WORD_VALUES.get(token.lower())


# Markdown fences: a marker inside ``` is an EXAMPLE of the convention, not a claim about the tree,
# and would otherwise be checked against a number it was never asserting. Fenced blocks only; an
# indented code block is not recognized, which is a limitation this records rather than hides.
# Markdown only, because a fence means nothing in any other file.
def claims(path, text):
    """(line number, relation, name, number) for each marker `text` asserts, in order.

    `relation` is `None` for a census, `-at-least` or `-at-most`. `number` is None when no number
    the table can read comes before the marker, which a caller must report, never skip.
    """
    inside = False
    for lineno, line in enumerate(text.split('\n'), 1):
        if path.endswith('.md') and line.lstrip().startswith('```'):
            inside = not inside
            continue
        if inside or '<!--count' not in line:
            continue
        line = CODE_SPAN.sub(lambda m: ' ' * len(m.group(0)), line)
        # A marker's own name must not donate a numeral to the marker after it:
        # `count:one-shot-reply` would read as the number 1 for the next claim on the line. Blanked
        # rather than deleted, so column positions still line up with the number-before-marker
        # search, the same trick CODE_SPAN uses. Searched from `line`, and blanked into a parallel
        # string, so the markers are still found.
        numbers_only = MARKER.sub(lambda m: ' ' * len(m.group(0)), line)
        for match in MARKER.finditer(line):
            yield (lineno, match.group(1), match.group(2),
                   claimed_value(numbers_only[:match.start()]))


def ceiling(name, files):
    """The ceiling the tree holds `name` to: the lowest `-at-most` marker for it across `files`,
    (path, text) pairs, or None where no marker does. Lowest, because each marker is checked on its
    own and the lowest is the one that fires first."""
    held = [number for path, text in files
            for _line, relation, marker, number in claims(path, text)
            if marker == name and relation == '-at-most' and number is not None]
    return min(held) if held else None


def selftest():
    cases = []

    def check(name, got, want):
        cases.append((name, got == want, got, want))

    check('a census binds the last number before the marker',
          list(claims('a.md', 'the tree holds 21 crates <!--count:crates-->')),
          [(1, None, 'crates', 21)])
    check('a floor and a ceiling keep their relation',
          list(claims('a.md', 'at least 3 <!--count-at-least:x--> and at most 7 <!--count-at-most:y-->')),
          [(1, '-at-least', 'x', 3), (1, '-at-most', 'y', 7)])
    check('a count in words is read and a comma is allowed',
          list(claims('a.md', 'the surface is three calls <!--count:calls-->; 1,303 commits <!--count:commits-->')),
          [(1, None, 'calls', 3), (1, None, 'commits', 1303)])
    check('a marked word outside the table is unread, not skipped',
          list(claims('a.md', 'many <!--count:x-->')), [(1, None, 'x', None)])
    check('a marker in an inline code span is quoted, not asserted',
          list(claims('a.md', '`<!--count:x-->` and 4 <!--count:y-->')),
          [(1, None, 'y', 4)])
    check('a marker inside a fenced block is an example',
          list(claims('a.md', '```\n3 <!--count:x-->\n```\n5 <!--count:y-->\n')),
          [(4, None, 'y', 5)])
    check('a fence is only Markdown',
          list(claims('a.txt', '```\n3 <!--count:x-->\n```\n')),
          [(2, None, 'x', 3)])
    check('a marker name donates no number to the marker after it',
          list(claims('a.md', '7 <!--count:one--> <!--count:two-->')),
          [(1, None, 'one', 7), (1, None, 'two', 7)])
    check('a line without a marker yields no claim', list(claims('a.md', 'no marker here')), [])
    check('ceiling takes the lowest at-most across files',
          ceiling('held', [('a.md', 'at most 9 <!--count-at-most:held-->'),
                           ('b.md', 'at most 4 <!--count-at-most:held-->'),
                           ('c.md', 'at least 1 <!--count-at-least:held-->')]),
          4)
    check('ceiling is None without an at-most marker',
          ceiling('held', [('a.md', '12 <!--count:held-->')]), None)

    failed = [(name, got, want) for name, ok, got, want in cases if not ok]
    for name, got, want in failed:
        print(f'counted_claims selftest: {name}: got {got!r}, want {want!r}', file=sys.stderr)
    if not failed:
        print(f'counted_claims selftest: {len(cases)} cases pass')
    return 1 if failed else 0


if __name__ == '__main__':
    if sys.argv[1:] == ['--selftest']:
        sys.exit(selftest())
    print(__doc__, file=sys.stderr)
    sys.exit(2)
