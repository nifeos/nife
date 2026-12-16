#!/usr/bin/env python3
"""A comment block stays under 40 lines (nife's §267 rule).

    python3 comment_blocks.py [--limit 40] [PATH...]
    python3 comment_blocks.py --selftest

A comment is a span of source text: a line comment (`//` to the end of its line) or a block comment
(`/*` to its matching `*/`, nested pairs counted, as Rust nests them). Each span is an outer doc
comment (`///`, not `////`; `/**`, not `/***` and not `/**/`), an inner doc comment (`//!`, `/*!`)
or plain (every other comment: `//`, `/*`, `////` and longer, `/***` and longer, and the empty
`/**/`). A block is a run of spans of one kind in which each span follows the one before it with
nothing but spaces, tabs, `\r` and at most one newline between them; a blank line, a line of code or
a change of kind ends a block.
A block's length is its last line minus its first line, plus one, and a block of 40 lines passes
while 41 is over. A comment that begins after code on its line is trailing and labels that line:
a trailing one-line comment belongs to no block, and a trailing block comment that runs onto a
later line is a block of its own. Text inside a string or character literal is not a comment, and
a block comment with no closing `*/` runs to the end of the file. Only `.rs` paths are read. A
block that needs 41 lines is a document, and documents get their own files.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from in_body_comments import comment_spans  # noqa: E402

DEFAULT_LIMIT = 40


def kind(text):
    """'outer', 'inner' or 'plain' for a comment span's text. The name is provisional."""
    if ((text.startswith('///') and not text.startswith('////'))
            or (text.startswith('/**') and not text.startswith('/***') and text != '/**/')):
        return 'outer'
    if text.startswith('//!') or text.startswith('/*!'):
        return 'inner'
    return 'plain'


def blocks(text):
    """[(first line, length)] for every comment block, one kind per block."""
    out = []
    first_line = last_line = last_end = block_kind = None
    for start, end, first, last, trailing in comment_spans(text):
        span_kind = kind(text[start:end])
        if trailing:
            if first == last:
                continue
            if first_line is not None:
                out.append((first_line, last_line - first_line + 1))
                first_line = None
            out.append((first, last - first + 1))
            continue
        gap = text[last_end:start] if first_line is not None else None
        if (first_line is not None and block_kind == span_kind
                and all(c in ' \t\r\n' for c in gap) and gap.count('\n') <= 1):
            last_line, last_end = last, end
            continue
        if first_line is not None:
            out.append((first_line, last_line - first_line + 1))
        first_line, last_line, last_end, block_kind = first, last, end, span_kind
    if first_line is not None:
        out.append((first_line, last_line - first_line + 1))
    return out


# The name is provisional.
CASES = [
    # 1. Over and at the limit.
    ('a block comment of 40 lines is at the limit',
     '/*\n' + 'text\n' * 38 + '*/', [(1, 40)]),
    ('a block comment of 41 lines is over',
     '/*\n' + 'text\n' * 39 + '*/', [(1, 41)]),
    # 2. One line.
    ('a one-line block comment is one line', '/* a */', [(1, 1)]),
    # 3. Outer and inner doc blocks.
    ('an outer doc block spans its lines',
     '/**\n' + 'text\n' * 39 + '*/', [(1, 41)]),
    ('an inner doc block spans its lines',
     '/*!\n' + 'text\n' * 39 + '*/', [(1, 41)]),
    # 4. The edge spellings are plain.
    ('the empty block comment is plain', '/**/\n// x', [(1, 2)]),
    ('a block that opens with three stars is plain', '/*** a */\n// x', [(1, 2)]),
    ('a line comment that opens with four slashes is plain', '//// a\n// b', [(1, 2)]),
    # 5. Kinds join and split.
    ('a plain block comment joins a line-comment run',
     '// x\n' * 30 + '/*\n' + 'text\n' * 9 + '*/', [(1, 41)]),
    ('an outer doc block joins a doc-comment run',
     '/// x\n' * 30 + '/**\n' + 'text\n' * 9 + '*/', [(1, 41)]),
    ('an inner doc block joins an inner doc run',
     '//! x\n' * 30 + '/*!\n' + 'text\n' * 9 + '*/', [(1, 41)]),
    ('a plain block comment splits from a doc run',
     '/// x\n' * 30 + '/*\n' + 'text\n' * 9 + '*/', [(1, 30), (31, 11)]),
    ('an inner doc comment splits from an outer one',
     '//! a\n/// b', [(1, 1), (2, 1)]),
    # 6. Nesting.
    ('a nested block comment counts to its outer close',
     '/* outer\n/* inner */\n' + 'text\n' * 38 + '*/', [(1, 41)]),
    # 7. A marker inside a literal opens nothing.
    ('a marker inside an ordinary string opens nothing',
     '\n'.join(['let s = "/*";'] + ['let x = 1;'] * 50 + ['let t = "*/";']), []),
    ('a marker inside a raw string opens nothing',
     '\n'.join(['let s = r#"a"/*"#;'] + ['let x = 1;'] * 50), []),
    ('a marker inside a byte string opens nothing',
     '\n'.join(['let s = b"/*";'] + ['let x = 1;'] * 50), []),
    # 8. A marker inside a line comment opens nothing.
    ('a marker inside a line comment opens nothing',
     '\n'.join(['// see /*'] + ['let x = 1;'] * 50 + ['// */']), [(1, 1), (52, 1)]),
    # 9. Character literals, lifetimes and raw identifiers.
    ('a quote character literal does not derail the lexer',
     'let q = \'"\';\n' + '/*\n' + 'text\n' * 39 + '*/', [(2, 41)]),
    ('a lifetime does not start a character literal',
     "fn f(x: &'static str) {}\n" + '/*\n' + 'text\n' * 39 + '*/' + "\nlet c = 'x';",
     [(2, 41)]),
    ('a raw identifier is not a raw string',
     'let r#type = 1;\n' + '/*\n' + 'text\n' * 39 + '*/', [(2, 41)]),
    # 10. A string continued across a line.
    ('a continued string counts its newline',
     'let s = "a\\\nb";\n' + '/*\n' + 'text\n' * 39 + '*/', [(3, 41)]),
    # 11. Trailing comments.
    ('a one-line trailing block comment labels its code line',
     'let x = 1; /* note */\n' + '// x\n' * 40, [(2, 40)]),
    ('a trailing line comment labels its code line',
     'let x = 1; // note\n' + '// x\n' * 40, [(2, 40)]),
    ('a trailing block comment over lines is its own block',
     'f(); /* a\n' + 'text\n' * 39 + '*/', [(1, 41)]),
    ('a trailing block closes the run before it and nothing after it',
     '// x\n' * 5 + 'g(); /* a\nb */\n' + '// x\n' * 5, [(1, 5), (6, 2), (8, 5)]),
    # 12. What ends a block.
    ('a blank line ends a block',
     '// x\n' * 40 + '\n' + '// x\n' * 40, [(1, 40), (42, 40)]),
    ('a code line ends a block',
     '/*\n' + 'text\n' * 18 + '*/ let x = 1;\n' + '// x\n' * 21, [(1, 20), (21, 21)]),
    # 13. Two comments on one line.
    ('two block comments on a line join, and the next line joins them',
     '/* a */ /* b */\n// c', [(1, 2)]),
    # 14. An unterminated block comment.
    ('an unterminated block comment runs to the last text line',
     '/*\n' + 'text\n' * 39 + 'text', [(1, 41)]),
    ('a final newline does not add a line to an unterminated comment',
     '/*\n' + 'text\n' * 40, [(1, 41)]),
    # 15. Carriage-return line ends.
    ('carriage-return line ends count as one line each',
     '/*\r\n' + 'text\r\n' * 39 + '*/', [(1, 41)]),
    # 16. What holds today still holds.
    ('an outer doc run of 41 lines is over', '/// x\n' * 41, [(1, 41)]),
    ('an inner doc run splits from an outer one',
     '/// x\n' * 20 + '//! x\n' * 20, [(1, 20), (21, 20)]),
]


def selftest():
    import contextlib
    import io
    import tempfile
    failed = []

    def expect(label, got, want):
        if got != want:
            failed.append(label)
            print(f'FAIL {label}: got {got!r} want {want!r}', file=sys.stderr)

    for label, text, want in CASES:
        expect(label, blocks(text), want)

    with tempfile.TemporaryDirectory() as d:
        def run(name, text, limit):
            path = Path(d) / name
            path.write_text(text)
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                return main(['comment_blocks.py', '--limit', str(limit), str(path)])

        expect('a 40-line block exits 0 at the limit',
               run('forty.rs', '/*\n' + 'text\n' * 38 + '*/', 40), 0)
        expect('a 41-line block exits 1 over the limit',
               run('fortyone.rs', '/*\n' + 'text\n' * 39 + '*/', 40), 1)
        expect('a 20-line block exits 0 at a 20-line limit',
               run('twenty.rs', '/*\n' + 'text\n' * 18 + '*/', 20), 0)
        expect('a 21-line block exits 1 over a 20-line limit',
               run('twentyone.rs', '/*\n' + 'text\n' * 19 + '*/', 20), 1)
        expect('a Markdown file is not read',
               run('long.md', '/*\n' + 'text\n' * 48 + '*/', DEFAULT_LIMIT), 0)

    print('comment_blocks selftest: %s' % ('FAILED' if failed else 'ok'))
    return 1 if failed else 0


def main(argv):
    limit = DEFAULT_LIMIT
    paths = []
    args = argv[1:]
    i = 0
    while i < len(args):
        if args[i] == '--selftest':
            return selftest()
        if args[i] == '--limit':
            limit = int(args[i + 1]); i += 2
        else:
            paths.append(args[i]); i += 1
    if not paths:
        print(__doc__, file=sys.stderr)
        return 2
    bad = False
    for p in paths:
        try:
            text = Path(p).read_text()
        except UnicodeDecodeError:
            continue
        if not p.endswith('.rs'):
            continue
        for start, length in blocks(text):
            if length > limit:
                print(f'comment_blocks: {p}:{start} a comment block of {length} lines, over the '
                      f'{limit}-line cap', file=sys.stderr)
                bad = True
    if not bad:
        print(f'==> comment blocks: every block is within {limit} lines')
    return 1 if bad else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
