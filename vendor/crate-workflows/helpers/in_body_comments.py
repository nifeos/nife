#!/usr/bin/env python3
"""Count the plain whole-line comment lines inside `fn` bodies, in the input format of `ratchet.py`.

    python3 in_body_comments.py PREFIX FILE...
    python3 in_body_comments.py --selftest

For a caller that holds a large debt of comments inside function bodies with the opt-in ratchet
(`ratchet.py`). It prints one line, `in-body\\tPREFIX\\tN`, where PREFIX is the key the caller wants
the count held under (usually a directory such as `kernel/`) and N is the count summed over the
FILEs given. It exits 0 once it has counted and 2 on bad usage or a file it cannot read.

**The count.** A comment inside a function body states a constraint the code cannot show. What
counts is a plain whole-line comment line inside a `fn` body: `//` and `/* */` comments that begin
a line, not doc comments and not a comment after code on its line. Nested closures and items are
included, and a `// SAFETY:` comment is left out, from its marker to the end of its block. Bodies
are found by the lexer: a `fn` outside brackets starts a signature, and the next `{` outside
brackets and the signature's `<>` opens its body unless a `;` or `}` comes first, or a `,` outside
`<>` before any `where`, or a `>` closing generics the `fn` sits in (a trait method, a `fn` pointer
type). Comments and string, raw string, byte string and character literals are skipped whole.

**Where it came from.** The count is ported unchanged from nifeos/nife's milestone 929 (comments
across first-party Rust): its `lex_comment_spans`, `fn_body_ranges` and `in_body_lines`. This file
carries no nife path, no baseline and no git; the caller names the files and the key, and holds
the count in a `ratchet.py` baseline.

Name: provisional, from nifeos/record#609's lane (2026-12-13).
"""

import re
import sys
import tempfile
import os

# `comment_spans` is the walk: it handles line comments, nested block comments, doc versus plain,
# strings, raw strings, byte strings, and char literals versus lifetimes; "good enough to decide"
# is its bar, and a comment that begins after code on its line is trailing. `comment_blocks.py`
# reads comments through it too, so the two helpers cannot drift.

def comment_spans(src):
    """[(start, end, first_line, last_line, trailing)], in source order.

    `start` and `end` are character offsets, `end` one past the span's last character (for a line
    comment, the offset of its newline or the end of the text); lines are 1-based; `trailing` is
    True when the span begins after code on its line. The name is provisional."""
    i, n = 0, len(src)
    spans = []
    line = 1
    code = False  # whether this line has held anything but whitespace and comments so far
    while i < n:
        c = src[i]
        if c == '\n':
            line += 1
            code = False
            i += 1
            continue
        if c in ' \t\r':
            i += 1
            continue
        trailing = code
        code = True
        if src.startswith('//', i):
            j = src.find('\n', i)
            if j < 0:
                j = n
            spans.append((i, j, line, line, trailing))
            code = trailing
            i = j
            continue
        if src.startswith('/*', i):
            depth = 0
            j = i
            sl = line
            closed = False
            while j < n:
                if src.startswith('/*', j):
                    depth += 1
                    j += 2
                    continue
                if src.startswith('*/', j):
                    depth -= 1
                    j += 2
                    if depth == 0:
                        closed = True
                        break
                    continue
                if src[j] == '\n':
                    line += 1
                j += 1
            if not closed and src[i:j].endswith('\n'):
                line -= 1
            spans.append((i, j, sl, line, trailing))
            code = trailing and sl == line
            i = j
            continue
        # Raw strings r"..", r#".."#, br#".."#, c#".."#: skip whole, newlines counted.
        m = re.match(r'(b|c)?r(#*)"', src[i:i + 300])
        if m and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == '_')):
            end = '"' + m.group(2)
            j = src.find(end, i + m.end())
            if j < 0:
                j = n
            else:
                j = j + len(end)
            line += src[i:j].count('\n')
            i = j
            continue
        if c == '"' or (c in 'bc' and i + 1 < n and src[i + 1] == '"'
                        and not (i > 0 and (src[i - 1].isalnum() or src[i - 1] == '_'))):
            j = i + (1 if c == '"' else 2)
            while j < n and src[j] != '"':
                if src[j] == '\\':
                    j += 1
                j += 1
            j += 1
            line += src[i:j].count('\n')
            i = j
            continue
        if c == "'" or (c == 'b' and i + 1 < n and src[i + 1] == "'"):
            k = i + (1 if c == "'" else 2)
            m = re.match(r"(\\(x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^\\'\n])'", src[k:k + 16])
            if m:
                i = k + m.end()
                continue
            m = re.match(r"'[A-Za-z_][A-Za-z0-9_]*", src[i:])
            if m:
                i = i + m.end()
                continue
            i += 1
            continue
        m = re.match(r'[A-Za-z_][A-Za-z0-9_]*|[0-9][0-9A-Za-z_.]*', src[i:i + 200])
        if m:
            i = i + m.end()
            continue
        i += 1
    return spans


def lex_comment_spans(src):
    """[(kind, start_line, end_line)], 1-based, in source order. kind is 'doc' or 'plain', or
    'trailing' for a comment that begins after code on its line, whatever its markers."""
    out = []
    for start, end, first_line, last_line, trailing in comment_spans(src):
        text = src[start:end]
        doc = ((text.startswith('///') and not text.startswith('////'))
               or text.startswith('//!')
               or (text.startswith('/**') and not text.startswith('/***') and text != '/**/')
               or text.startswith('/*!'))
        out.append(('trailing' if trailing else 'doc' if doc else 'plain', first_line, last_line))
    return out


def fn_body_ranges(src):
    """[(open_line, close_line)] of every outermost `fn` body. A `fn` at bracket depth 0 starts a
    signature; the next `{` at depth 0 outside its generics opens its body, and a `;` or `}` first
    means it had none (a trait method, a `fn` pointer type). So does a `,` outside the signature's
    `<>` and before any `where`, or a `>` closing generics the `fn` sits inside (a `fn` pointer
    type as a struct field, `Option<fn(u8) -> u8>`). `->` is not a `>`, and a `{` inside `<>` is a
    const generic expression, whose `>=` or `>>` is at depth. Lexing is the ratchet's: comments and
    literals are skipped whole."""
    out = []
    i, n, line = 0, len(src), 1
    depth = 0        # () and [] nesting outside any body, and {} inside a signature's <>
    pending = False  # a `fn` seen, its body not yet opened
    angles = 0       # the pending signature's <> nesting at depth 0
    where = False    # the pending signature has reached its `where` clause
    body = None      # (open_line, brace depth) while inside a body
    braces = 0
    while i < n:
        c = src[i]
        if c == '\n':
            line += 1
            i += 1
            continue
        if src.startswith('//', i):
            j = src.find('\n', i)
            i = n if j < 0 else j
            continue
        if src.startswith('/*', i):
            d, j = 0, i
            while j < n:
                if src.startswith('/*', j):
                    d, j = d + 1, j + 2
                elif src.startswith('*/', j):
                    d, j = d - 1, j + 2
                    if d == 0:
                        break
                else:
                    line += src[j] == '\n'
                    j += 1
            i = j
            continue
        ident_before = i > 0 and (src[i - 1].isalnum() or src[i - 1] == '_')
        m = None if ident_before else re.match(r'(?:b|c)?r(#*)"', src[i:i + 300])
        if m:
            end = '"' + m.group(1)
            j = src.find(end, i + m.end())
            j = n if j < 0 else j + len(end)
            line += src[i:j].count('\n')
            i = j
            continue
        if c == '"' or (c in 'bc' and src[i + 1:i + 2] == '"' and not ident_before):
            j = i + (1 if c == '"' else 2)
            while j < n and src[j] != '"':
                j += 2 if src[j] == '\\' else 1
            line += src[i:j + 1].count('\n')
            i = j + 1
            continue
        if c == "'" or (c == 'b' and src[i + 1:i + 2] == "'" and not ident_before):
            k = i + (1 if c == "'" else 2)
            m = re.match(r"(\\(x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^\\'\n])'", src[k:k + 16])
            if m:
                i = k + m.end()
                continue
        m = re.match(r"'?[A-Za-z_][A-Za-z0-9_]*", src[i:i + 200])
        if m:
            if body is None and m.group(0) == 'fn' and depth == 0 and not pending:
                pending, angles, where = True, 0, False
            elif pending and m.group(0) == 'where' and depth == 0 and angles == 0:
                where = True
            i += m.end()
            continue
        if body is not None:
            if c == '{':
                braces += 1
            elif c == '}':
                braces -= 1
                if braces == 0:
                    out.append((body, line))
                    body = None
        elif c in '([' or (pending and c == '{' and (depth or angles)):
            depth += 1
        elif c in ')]' or (pending and c == '}' and depth):
            depth = max(0, depth - 1)
        elif pending and depth == 0 and src.startswith('->', i):
            i += 1
        elif pending and depth == 0 and c == '<':
            angles += 1
        elif pending and depth == 0 and c == '>':
            angles -= 1
            pending = angles >= 0
        elif pending and depth == 0 and c == '{':
            body, braces, pending = line, 1, False
        elif pending and depth == 0 and (c in ';}' or (c == ',' and not angles and not where)):
            pending = False
        i += 1
    return out


def in_body_lines(src):
    """The plain whole-line comment lines inside `fn` bodies, `// SAFETY:` comments left out."""
    ranges = fn_body_ranges(src)
    if not ranges:
        return 0
    lines = src.split('\n')
    inside = lambda a: any(o < a < c for o, c in ranges)
    count, cur = 0, None
    for kind, a, b in lex_comment_spans(src) + [('end', 0, 0)]:
        if kind == 'plain' and inside(a) and cur and a == cur[1] + 1:
            cur = [cur[0], b]
            continue
        if cur:
            span = [line.strip() for line in lines[cur[0] - 1:cur[1]]]
            safety = next((k for k, t in enumerate(span) if t.startswith('// SAFETY:')), len(span))
            count += safety
        cur = [a, b] if kind == 'plain' and inside(a) else None
    return count


def selftest():
    cases = []

    def expect(name, got, want):
        cases.append((name, got == want, got, want))

    # The lexer: kinds, strings that hold comment markers, trailing comments.
    src = '//! a\n//! b\nlet x = 1;\n// c\n/* d\ne */\nlet s = "// not a comment";\n'
    expect('adjacent spans keep their kind, strings are skipped', lex_comment_spans(src),
           [('doc', 1, 1), ('doc', 2, 2), ('plain', 4, 4), ('plain', 5, 6)])
    expect('raw strings do not start comments',
           lex_comment_spans('let s = r#"// not\na comment"#; // trailing\n// next\n'),
           [('trailing', 2, 2), ('plain', 3, 3)])
    expect('a comment after code trails, a comment after only comments does not',
           lex_comment_spans('/* a */ f(); /* b */ // c\n/* d */ // e\n'),
           [('plain', 1, 1), ('trailing', 1, 1), ('trailing', 1, 1), ('plain', 2, 2),
            ('plain', 2, 2)])
    expect('an unterminated block comment ends at its last text line',
           lex_comment_spans('/*\n' + 'a\n' * 40), [('plain', 1, 41)])
    # The in-body count: plain lines in fn bodies, nested closures in, SAFETY out, signatures and
    # fn-pointer types are not bodies, and a { inside a string is not a brace.
    body = ('/// doc\nfn a(x: fn(u8) -> u8) -> impl Fn() {\n    // one\n    // two\n'
            '    let s = "{ // no";\n    // SAFETY: fine\n    // still the argument\n'
            '    move || {\n        // three\n    }\n}\ntrait T { fn b(&self); }\n'
            'struct S { f: fn(u8), }\nimpl S {\n    fn c(&self) -> [u8; { 2 }] {\n'
            '        /* four\n           five */\n        [0; 2]\n    }\n}\n// outside\n')
    expect('the bodies are found', fn_body_ranges(body), [(2, 11), (15, 19)])
    expect('plain lines count, SAFETY to the end of its block does not', in_body_lines(body), 5)
    # A comma inside a signature's <> or where clause does not end the fn; a `fn` pointer type
    # inside generics does, at the `>` that closes them, and `->`, `>=`, `>>`, `<<` are not <>.
    bodied = {
        'a comma in a return type\'s generics': 'fn f() -> Result<A, B> {\n    // c\n}\n',
        'a comma in the fn\'s own generics': 'fn f<A, B>(a: A) -> B {\n    // c\n}\n',
        'a comma in a where clause': 'fn f<T>() where T: Clone, T: Copy {\n    // c\n}\n',
        'an arrow inside generics': 'fn f() -> Box<dyn Fn(u8, u8) -> u8> {\n    // c\n}\n',
        'a shift in a const generic expression':
            'fn f<const N: usize>() -> Foo<{ N >> 1 }, { N << 1 }> {\n    // c\n}\n',
        'a comparison in a where clause':
            'fn f<const N: usize>() where Foo<{ N >= 1 }>: Is, [(); N >> 1]: Sized {\n'
            '    // c\n}\n',
        'a fn pointer inside generics in a parameter':
            'fn f(g: Option<fn(u8) -> u8>, h: Vec<Vec<u8>>) -> Vec<Vec<u8>> {\n    // c\n}\n',
        'a fn pointer inside generics in a where clause':
            'fn f<F>() where F: Into<fn(u8) -> u8>, {\n    // c\n}\n',
    }
    for name, text in bodied.items():
        expect(f'{name} does not end the fn', (fn_body_ranges(text), in_body_lines(text)),
               ([(1, 3)], 1))
    fields = ('struct S { f: Option<fn(u8) -> u8>, g: HashMap<u8, fn()>, }\n'
              'type P = Vec<fn(u8, u8) -> Result<A, B>>;\nfn h() -> Result<A, B> {\n    // c\n}\n')
    expect('a fn pointer type inside generics has no body',
           (fn_body_ranges(fields), in_body_lines(fields)), ([(3, 5)], 1))
    # The command: the line, summed over files, and bad usage.
    with tempfile.TemporaryDirectory() as d:
        paths = []
        for name, text in (('a.rs', body), ('b.rs', 'fn f() {\n    // c\n}\n')):
            paths.append(os.path.join(d, name))
            with open(paths[-1], 'w', encoding='utf-8') as fh:
                fh.write(text)
        import io
        old = sys.stdout, sys.stderr
        sys.stdout = io.StringIO()
        sys.stderr = io.StringIO()
        try:
            code = main(['in_body_comments.py', 'kernel/'] + paths)
            printed = sys.stdout.getvalue()
            usage = main(['in_body_comments.py', 'kernel/'])
            unreadable = main(['in_body_comments.py', 'kernel/', os.path.join(d, 'absent.rs')])
        finally:
            sys.stdout, sys.stderr = old
        expect('the line is summed over the files', (code, printed), (0, 'in-body\tkernel/\t6\n'))
        expect('no file is bad usage', usage, 2)
        expect('an unreadable file exits 2', unreadable, 2)
    failed = [c for c in cases if not c[1]]
    for name, _ok, got, want in failed:
        print(f'FAIL {name}: got {got!r} want {want!r}', file=sys.stderr)
    print('in_body_comments selftest: %s' % ('FAILED' if failed else f'{len(cases)} cases ok'))
    return 1 if failed else 0


def main(argv):
    args = argv[1:]
    if args == ['--selftest']:
        return selftest()
    if len(args) < 2 or args[0].startswith('--'):
        print(__doc__, file=sys.stderr)
        return 2
    prefix, total = args[0], 0
    for path in args[1:]:
        try:
            with open(path, encoding='utf-8', errors='replace') as fh:
                total += in_body_lines(fh.read())
        except OSError as e:
            print(f'in_body_comments: {e}', file=sys.stderr)
            return 2
    print(f'in-body\t{prefix}\t{total}')
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
