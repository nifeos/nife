#!/usr/bin/env python3
"""A pull request that moves a magic or a number moves its version constant too.

    python3 helpers/format_values_check.py            # judge the tree against the merge base
    python3 helpers/format_values_check.py --selftest # the rules, as fixtures plus a scratch repo

The enforcement of the shape calef ruled on 2026-10-29 (UTC, PR #2852, question 5), built by
milestone 956 (the linked interfaces carry checkable versions) step 4. The pinned-values test in
`crates/moho_abi` catches a renumber that skips the test; this catches the other half, a value that
moves with its test edited and its version constant left alone. It reads the pull request's
changed lines (the merge base against the tree) and fails in two cases:

1. A `MAGIC` constant's value changed in a crate, and no `VERSION` or `REVISION` constant's value
   changed in that crate. A magic is a format's identity, and a format never changes in place, so
   a new magic is a new version.
2. A public number in `crates/moho_abi` changed or was removed (a `pub const` of any module, or an
   `Error` discriminant), and `VERSION_BREAKING` did not change. The system call surface is one
   version pair, and a moved number is a break; adding a number is an addition and owes nothing,
   so the pair's own constants (`VERSION`, `VERSION_BREAKING`, `VERSION_ADDITIONS`) are not
   numbers this rule counts.

A rename is not a move (the maintainer's ruling of 2026-11-08 UTC): the number a reader of the
version ledger cares about did not change, so a bump would tell them something false. A removed
name and an added one in the same file are read as one rename when they carry the same value, the
same type and the same doc comment, and when no other removed or added name in that file carries
the same three. The doc comment is compared without its `Name:` paragraph, which records
provenance, and with the item's own name read as `Self`, so a doc comment that names its own item
still pairs. A changed doc comment says the number now means something else, so the value reused
under it still owes the bump; a pairing that is not one to one is not a rename either, and both
names count as moved.

It is the diff-grep the ruling names, not the rustdoc diff, which waits for a consumer outside the
tree. It sees what a line says: a constant whose value moves through another constant it names is
read by its text, and a semantic change behind an unchanged number is a break this cannot see (the
blind spot milestone 610 (the interface's stability is measured weekly) records for the weekly series, too). The interface ids are not a rule here:
`helpers/interface_declarations_check.py` holds every `INTERFACE_ID` to milestone 956's table.

A crate that keeps neither a magic nor a version constant owes no bump: there is nothing in it
left to version, as when its formats moved to another crate that carries their versions, and a
constant added only to satisfy this check would version nothing. The rule reads the names of public
constants. So a crate that removes its last magic and has no version constant, or removes that in
the same change, passes. In a crate with no version constant, a last magic that is renamed to a name
without `MAGIC` in it, or that stops being `pub`, passes too, even when its value changes in the
same commit.

A test module's constants are not a
format and are skipped, as is any file under a `tests` path.

Name: provisional, minted 2026-10-31 (UTC) by lane milestone/956-checkable-interface-versions. A
shared module under `helpers/`, which `script/names` puts out of its own scope, so its provenance
is this paragraph.
"""
import os
import re
import subprocess
import sys
import tempfile

# A public constant, joined across continuation lines up to its semicolon.
CONST = re.compile(r'^\s*pub\s+const\s+([A-Z][A-Z0-9_]*)\s*:([^=]+)=\s*([^;]+);', re.M)
# An enum discriminant line: `    NoSuchSlot = -1,`.
DISCRIMINANT = re.compile(r'^\s+([A-Z][A-Za-z0-9]*)\s*=\s*(-?\d+)\s*,', re.M)
MAGIC = re.compile(r'(^|_)MAGIC($|_)')
VERSION = re.compile(r'(^|_)(VERSION|REVISION)($|_)')
ABI_CRATE = 'crates/moho_abi/'
# The version pair's own constants in `ABI_CRATE`: the word and its two parts.
ABI_VERSION_PARTS = ('VERSION', 'VERSION_BREAKING', 'VERSION_ADDITIONS')


def squeeze(text):
    return ' '.join(text.split())


def doc_above(text, start, name=None):
    """The `///` doc comment directly above offset `start`, attributes skipped, squeezed.

    Its `Name:` paragraph is left out, since it records the name's provenance and not what the
    number means, and the item's own `name` reads as `Self`, so a doc comment that names its item
    still matches across a rename."""
    lines = text[:start].split('\n')[:-1]
    doc = []
    for line in reversed(lines):
        line = line.strip()
        if line.startswith('///'):
            doc.append(line[3:])
        elif line.startswith('#['):
            continue
        else:
            break
    kept = []
    in_name_block = False
    for line in reversed(doc):
        if line.strip().startswith('Name:'):
            in_name_block = True
        elif not line.strip():
            in_name_block = False
        if not in_name_block:
            kept.append(line)
    joined = squeeze(' '.join(kept))
    if name:
        joined = re.sub(r'\b' + re.escape(name) + r'\b', 'Self', joined)
    return joined


def values(text, path):
    """{key: (normalized value, meaning)} of the public constants (and, in moho_abi, the
    discriminants). The meaning is what a rename must keep: the type and the doc comment."""
    found = {}
    # Drop the test module: everything from `#[cfg(test)]` on is not a public format.
    text = text.split('#[cfg(test)]', 1)[0]
    for match in CONST.finditer(text):
        name, kind, value = match.groups()
        found[('const', name)] = (squeeze(value), (squeeze(kind), doc_above(text, match.start(), name)))
    if path.startswith(ABI_CRATE):
        for match in DISCRIMINANT.finditer(text):
            name, value = match.groups()
            found[('discriminant', name)] = (value, ('', doc_above(text, match.start(), name)))
    return found


def one_spelling(doc):
    """The system call spelling is one word read two ways: `syscall` and `system call` (or
    `system_call`) mean the same in a doc comment, so respelling it is not a new meaning."""
    return re.sub(r'(?i)system[ _]call|syscall', 'syscall', doc)


def renames(before, after, renamed_names=None):
    """{removed key: added key} for the one-to-one renames: same kind, value and meaning.

    `renamed_names` maps other old names to their new ones, renames already found in the same
    change; a removed item's doc comment is read with them applied, so a doc that names a sibling
    renamed beside it still matches."""
    def respell(doc):
        for old, new in (renamed_names or {}).items():
            doc = re.sub(r'\b' + re.escape(old) + r'\b', new, doc)
        return doc

    def by_signature(keys, side, spell):
        groups = {}
        for key in keys:
            value, (kind, doc) = side[key]
            groups.setdefault((key[0], (value, (kind, one_spelling(spell(doc))))), []).append(key)
        return groups
    removed = by_signature(set(before) - set(after), before, respell)
    added = by_signature(set(after) - set(before), after, lambda doc: doc)
    return {old[0]: added[signature][0] for signature, old in removed.items()
            if len(old) == 1 and len(added.get(signature, [])) == 1}


def all_renames(sides):
    """{path: {removed key: added key}} over every judged file, to a fixed point.

    A rename found in one pass lets the next read a sibling's doc comment that names it, so the
    system calls renamed together, whose docs name each other, pair; a doc that names a constant no
    rename in the change accounts for still does not."""
    names = {}
    while True:
        found = {path: renames(before, after, names) for path, (before, after) in sides.items()}
        now = {old[1]: new[1] for pairs in found.values() for old, new in pairs.items()}
        if now == names:
            return found
        names = now


def judged(path):
    return (path.startswith('crates/') and path.endswith('.rs')
            and '/tests' not in path and not path.endswith('/tests.rs'))


def crate_of(path):
    return '/'.join(path.split('/')[:2])


def problems(files):
    """`files` is {path: (base text or None, head text or None)}; returns the failure messages."""
    moved = {}  # crate -> {'magic': [...], 'version': [...], 'abi': [...]}
    sides = {path: (values(old or '', path), values(new or '', path))
             for path, (old, new) in files.items() if judged(path)}
    found = all_renames(sides)
    for path in sorted(sides):
        before, after = sides[path]
        renamed = found[path]
        crate = moved.setdefault(crate_of(path), {'magic': [], 'version': [], 'abi': []})
        for key in sorted(set(before) | set(after)):
            kind, name = key
            if key in renamed:
                continue
            was = before[key][0] if key in before else None
            now = after[key][0] if key in after else None
            if was == now:
                continue
            changed = was is not None  # a changed or removed value; a new one is an addition
            if not changed:
                continue
            label = f'{path}: {name} {was} -> {now if now is not None else "(removed)"}'
            if kind == 'const' and MAGIC.search(name):
                crate_bucket = 'magic'
            elif kind == 'const' and VERSION.search(name) and now is not None:
                crate_bucket = 'version'
            else:
                crate_bucket = None
            if crate_bucket:
                crate and moved[crate_of(path)][crate_bucket].append(label)
            if path.startswith(ABI_CRATE):
                if name in ABI_VERSION_PARTS:
                    moved[crate_of(path)]['version'].append(label)
                else:
                    moved[crate_of(path)]['abi'].append(label)
    out = []
    for crate, buckets in sorted(moved.items()):
        if buckets['magic'] and not buckets['version']:
            out.append(f'{crate}: a magic moved and no version constant moved with it:\n    '
                       + '\n    '.join(buckets['magic']))
        if buckets['abi'] and not any(': VERSION_BREAKING ' in v for v in buckets['version']):
            out.append(f'{crate}: a public number moved or went away and VERSION_BREAKING did not '
                       'change:\n    ' + '\n    '.join(buckets['abi']))
    return out


def git(*args, cwd=None):
    run = subprocess.run(['git', *args], capture_output=True, text=True, cwd=cwd)
    return run.stdout if run.returncode == 0 else None


def keeps_a_format(crate, cwd=None):
    """Whether any judged file of `crate` in the tree has a public magic or version constant."""
    root = cwd or '.'
    for directory, _, names in os.walk(os.path.join(root, crate)):
        for name in names:
            path = os.path.relpath(os.path.join(directory, name), root)
            if not judged(path):
                continue
            found = values(open(os.path.join(root, path), errors='replace').read(), path)
            if any(MAGIC.search(key[1]) or VERSION.search(key[1]) for key in found if key[0] == 'const'):
                return True
    return False


def changed_files(base, cwd=None):
    """Each changed path with its base and head text. A file git reads as moved is judged against
    the text it had at its old path, so moving a crate's directory is not a removal of its magic.
    A crate whose manifest is gone left the tree for a repository of its own: its values did not
    move here, and its own identity test guards them there, so none of its files is judged. A crate
    that stays and keeps no format is the same case for the format it had."""
    rows = (git('diff', '--name-status', '-M', base, '--', 'crates', cwd=cwd) or '').splitlines()
    files = {}
    for row in rows:
        fields = row.split('\t')
        old_path, path = fields[1], fields[-1]
        if not judged(path) and not judged(old_path):
            continue
        if not os.path.exists(os.path.join(cwd or '.', crate_of(path), 'Cargo.toml')):
            continue
        if not keeps_a_format(crate_of(path), cwd=cwd):
            continue
        old = git('show', f'{base}:{old_path}', cwd=cwd)
        head = os.path.join(cwd or '.', path)
        new = open(head, errors='replace').read() if os.path.exists(head) else None
        files[path] = (old, new)
    return files


def merge_base():
    override = os.environ.get('FORMAT_VALUES_BASE')
    if override:
        return (git('rev-parse', override) or '').strip() or None
    base = (git('merge-base', 'HEAD', 'origin/main') or '').strip()
    head = (git('rev-parse', 'HEAD') or '').strip()
    return base if base and base != head else None


def selftest():
    def fails(what, files, expect):
        got = problems(files)
        assert bool(got) == expect, f'{what}: {got}'

    magic_old = 'pub const MAGIC: u64 = 1;\npub const VERSION: u32 = 1;\n'
    fails('a magic moved alone fails',
          {'crates/x/src/lib.rs': (magic_old, 'pub const MAGIC: u64 = 2;\npub const VERSION: u32 = 1;\n')}, True)
    fails('a magic moved with its version passes',
          {'crates/x/src/lib.rs': (magic_old, 'pub const MAGIC: u64 = 2;\npub const VERSION: u32 = 2;\n')}, False)
    fails('a version moved with the magic in another file of the crate passes',
          {'crates/x/src/lib.rs': (magic_old, 'pub const MAGIC: u64 = 2;\npub const VERSION: u32 = 1;\n'),
           'crates/x/src/v.rs': ('pub const SCHEMA_VERSION: u32 = 1;\n', 'pub const SCHEMA_VERSION: u32 = 2;\n')},
          False)
    fails('a new magic is an addition',
          {'crates/x/src/lib.rs': ('', 'pub const MAGIC: u64 = 2;\n')}, False)
    fails('a removed magic fails',
          {'crates/x/src/lib.rs': (magic_old, 'pub const VERSION: u32 = 1;\n')}, True)
    fails('a magic in a test file is not a format',
          {'crates/x/src/tests.rs': ('pub const MAGIC: u64 = 1;\n', 'pub const MAGIC: u64 = 2;\n')}, False)
    fails('a magic in a test module is not a format',
          {'crates/x/src/lib.rs': ('#[cfg(test)]\nmod t { pub const MAGIC: u64 = 1; }\n',
                                    '#[cfg(test)]\nmod t { pub const MAGIC: u64 = 2; }\n')}, False)
    fails('a multi-line value is read whole',
          {'crates/x/src/lib.rs': ('pub const MAGIC: u64 =\n    1;\n', 'pub const MAGIC: u64 =\n    2;\n')}, True)

    abi = 'pub const VERSION_BREAKING: u16 = 1;\npub const SYSTEM_CALL_EXIT: u64 = 0;\n'
    fails('a renumbered system call without the version fails',
          {'crates/moho_abi/src/lib.rs': (abi, 'pub const VERSION_BREAKING: u16 = 1;\npub const SYSTEM_CALL_EXIT: u64 = 9;\n')}, True)
    fails('a renumbered system call with the version passes',
          {'crates/moho_abi/src/lib.rs': (abi, 'pub const VERSION_BREAKING: u16 = 2;\npub const SYSTEM_CALL_EXIT: u64 = 9;\n')}, False)
    fails('a number in a module of moho_abi without the version fails',
          {'crates/moho_abi/src/timer.rs': ('pub const ARM: u64 = 0;\n', 'pub const ARM: u64 = 1;\n'),
           'crates/moho_abi/src/lib.rs': (abi, abi)}, True)
    fails('an additions bump alone passes',
          {'crates/moho_abi/src/lib.rs': (abi + 'pub const VERSION_ADDITIONS: u16 = 0;\n',
                                     abi + 'pub const VERSION_ADDITIONS: u16 = 1;\n')}, False)
    fails('a renumbered system call with only an additions bump fails',
          {'crates/moho_abi/src/lib.rs': (abi + 'pub const VERSION_ADDITIONS: u16 = 0;\n',
                                     abi.replace('= 0;', '= 9;') + 'pub const VERSION_ADDITIONS: u16 = 1;\n')},
          True)
    fails('an added system call is an addition',
          {'crates/moho_abi/src/lib.rs': (abi, abi + 'pub const SYSTEM_CALL_NEW: u64 = 5;\n')}, False)
    fails('a removed number fails',
          {'crates/moho_abi/src/lib.rs': (abi, 'pub const VERSION_BREAKING: u16 = 1;\n')}, True)
    fails('a renumbered error without the version fails',
          {'crates/moho_abi/src/lib.rs': ('    NoSuchSlot = -1,\n', '    NoSuchSlot = -2,\n')}, True)
    fails('a constant outside moho_abi is not an abi number',
          {'crates/x/src/lib.rs': ('pub const SIZE: u64 = 1;\n', 'pub const SIZE: u64 = 2;\n')}, False)

    # A rename is not a move; a changed value, a deleted name or a reused value still is.
    word = ('pub const VERSION_BREAKING: u16 = 1;\n/// The word\'s offset.\n///\n/// Name: provisional.\n'
            '#[doc(alias = "w")]\npub const {}: u64 = 4096 - 8;\n')
    fails('a renamed constant with its value, type and doc passes',
          {'crates/moho_abi/src/virtual_io.rs': (word.format('OLD'), word.format('NEW'))}, False)
    named = ('pub const VERSION_BREAKING: u16 = 1;\n/// `invoke(c, {0}, _)` makes one object.\n{1}'
             'pub const {0}: u64 = 2;\n')
    fails('a renamed constant whose doc names it, gaining a Name: block, passes',
          {'crates/moho_abi/src/memory_region.rs': (named.format('OLD', ''),
                                               named.format('NEW', '///\n/// Name: provisional. Refused `OLD`.\n'))},
          False)
    fails('a renamed constant whose doc names another constant still fails',
          {'crates/moho_abi/src/memory_region.rs': (named.format('OLD', ''),
                                               named.format('NEW', '').replace('makes one', 'OTHER makes one'))},
          True)
    spelled = ('pub const VERSION_BREAKING: u16 = 1;\n/// The {} number is not one of the five.\n'
               'pub const {}: u64 = 6;\n')
    fails('a renamed constant whose doc respells the system call passes',
          {'crates/moho_abi/src/lib.rs': (spelled.format('syscall', 'BAD_SYSCALL'),
                                     spelled.format('system call', 'BAD_SYSTEM_CALL'))}, False)
    fails('a renamed constant whose doc changes more than the spelling still fails',
          {'crates/moho_abi/src/lib.rs': (spelled.format('syscall', 'BAD_SYSCALL'),
                                     spelled.format('system call', 'BAD_SYSTEM_CALL').replace('five', 'six'))}, True)
    siblings = ('pub const VERSION_BREAKING: u16 = 1;\n/// End the process.\npub const {0}EXIT: u64 = 0;\n'
                '/// End the thread; the last one ends the process, as [`{0}EXIT`] would.\n'
                'pub const {0}EXIT_THREAD: u64 = 4;\n')
    fails('renamed siblings whose docs name each other pass',
          {'crates/moho_abi/src/lib.rs': (siblings.format('OLD_'), siblings.format('NEW_'))}, False)
    fails('a renamed sibling whose doc names a constant no rename accounts for still fails',
          {'crates/moho_abi/src/lib.rs': (siblings.format('OLD_'),
                                     siblings.format('NEW_').replace('[`NEW_EXIT`]', '[`OTHER`]'))},
          True)
    fails('a renamed constant whose value changed fails',
          {'crates/moho_abi/src/virtual_io.rs': (word.format('OLD'), word.format('NEW').replace('- 8', '- 16'))}, True)
    fails('a renamed constant whose type changed fails',
          {'crates/moho_abi/src/virtual_io.rs': (word.format('OLD'), word.format('NEW').replace('u64', 'usize'))}, True)
    fails('a deleted constant fails',
          {'crates/moho_abi/src/virtual_io.rs': (word.format('OLD'), 'pub const VERSION_BREAKING: u16 = 1;\n')}, True)
    fails('a value reused under a new name for a different meaning fails',
          {'crates/moho_abi/src/virtual_io.rs': (word.format('OLD'),
                                        word.format('NEW').replace("word's offset", 'ring length'))}, True)
    fails('a value moved onto a name that already held another fails',
          {'crates/moho_abi/src/lib.rs': ('pub const A: u64 = 5;\npub const B: u64 = 6;\n',
                                     'pub const B: u64 = 5;\n')}, True)
    fails('two removed names of one value are not one rename',
          {'crates/moho_abi/src/lib.rs': ('pub const A: u64 = 5;\npub const B: u64 = 5;\n',
                                     'pub const C: u64 = 5;\n')}, True)
    fails('one removed name added twice is not one rename',
          {'crates/moho_abi/src/lib.rs': ('pub const A: u64 = 5;\n',
                                     'pub const C: u64 = 5;\npub const D: u64 = 5;\n')}, True)
    fails('a name moved to another file of moho_abi is not a rename',
          {'crates/moho_abi/src/a.rs': ('pub const A: u64 = 5;\n', ''),
           'crates/moho_abi/src/b.rs': ('', 'pub const A: u64 = 5;\n')}, True)
    fails('a renamed error discriminant passes',
          {'crates/moho_abi/src/lib.rs': ('    /// No slot.\n    NoSuchSlot = -1,\n',
                                     '    /// No slot.\n    SlotAbsent = -1,\n')}, False)
    fails('a renamed magic with its value passes',
          {'crates/x/src/lib.rs': (magic_old, magic_old.replace('MAGIC', 'FORMAT_MAGIC'))}, False)
    fails('a rename with a version bump still passes',
          {'crates/moho_abi/src/virtual_io.rs': (word.format('OLD'),
                                        word.format('NEW').replace('VERSION: u32 = 1', 'VERSION: u32 = 2'))},
          False)


    # The same rules over a scratch repository: a synthetic pull request that moves a value.
    with tempfile.TemporaryDirectory() as scratch:
        def sh(*args):
            subprocess.run(['git', '-c', 'user.name=t', '-c', 'user.email=t@t', *args], cwd=scratch,
                           check=True, capture_output=True)
        sh('init', '-q')
        os.makedirs(os.path.join(scratch, 'crates/x/src'))
        open(os.path.join(scratch, 'crates/x/Cargo.toml'), 'w').write('[package]\nname = "x"\n')
        lib = os.path.join(scratch, 'crates/x/src/lib.rs')
        open(lib, 'w').write(magic_old)
        sh('add', '.')
        sh('commit', '-q', '-m', 'base')
        base = git('rev-parse', 'HEAD', cwd=scratch).strip()
        open(lib, 'w').write('pub const MAGIC: u64 = 2;\npub const VERSION: u32 = 1;\n')
        sh('commit', '-qam', 'moves a magic alone')
        assert problems(changed_files(base, cwd=scratch)), 'the scratch pull request must fail'
        open(lib, 'w').write('pub const MAGIC: u64 = 2;\npub const VERSION: u32 = 2;\n')
        sh('commit', '-qam', 'and its version')
        assert not problems(changed_files(base, cwd=scratch)), 'with its version it passes'
        os.makedirs(os.path.join(scratch, 'crates/y/src'))
        open(os.path.join(scratch, 'crates/y/Cargo.toml'), 'w').write('[package]\nname = "y"\n')
        open(os.path.join(scratch, 'crates/y/src/lib.rs'), 'w').write(magic_old)
        sh('add', '.')
        sh('commit', '-q', '-m', 'a second crate')
        base = git('rev-parse', 'HEAD', cwd=scratch).strip()
        open(os.path.join(scratch, 'crates/y/src/lib.rs'), 'w').write('pub const VERSION: u32 = 1;\n')
        sh('commit', '-qam', 'removes its magic')
        assert problems(changed_files(base, cwd=scratch)), 'a removed magic in a kept crate fails'
        other = os.path.join(scratch, 'crates/y/src/v.rs')
        open(os.path.join(scratch, 'crates/y/src/lib.rs'), 'w').write('pub const WIDTH: u32 = 1;\n')
        sh('commit', '-qam', 'keeps no format')
        assert not problems(changed_files(base, cwd=scratch)), 'a crate that keeps no format owes no bump'
        open(other, 'w').write('pub const VERSION: u32 = 1;\n')
        sh('add', '.')
        sh('commit', '-qm', 'a version constant in another file')
        assert problems(changed_files(base, cwd=scratch)), 'a version constant that did not change still owes the bump'
        open(other, 'w').write('pub const WIDTH: u32 = 1;\n')
        open(os.path.join(scratch, 'crates/y/src/lib.rs'), 'w').write('pub const MAGIC: u64 = 2;\n')
        sh('commit', '-qam', 'a magic and no version constant')
        assert problems(changed_files(base, cwd=scratch)), 'a changed magic in a crate with no version constant fails'
        sh('rm', '-rq', 'crates/y')
        sh('commit', '-qm', 'the crate leaves the tree')
        assert not problems(changed_files(base, cwd=scratch)), 'a crate that left moves no magic'
    print('format_values_check selftest: ok')


def main():
    if '--selftest' in sys.argv:
        selftest()
        return 0
    base = merge_base()
    bad = problems(changed_files(base)) if base else []
    for message in bad:
        print(f'format values: {message}', file=sys.stderr)
    if bad:
        print('format values: a magic or a public ABI number moved without its version constant. '
              'Bump it in the same change, with the dated ledger entry (nifeos/record:design/roadmap/0979).',
              file=sys.stderr)
        return 1
    print('format values: every moved magic or ABI number moved with its version constant')
    return 0


if __name__ == '__main__':
    sys.exit(main())
