#!/usr/bin/env python3
"""Count the spelling findings under a tree, per file, in the input format of `ratchet.py`.

    python3 typos_counts.py DIR
    python3 typos_counts.py --selftest

For a caller that holds a large spelling debt with the opt-in ratchet (`ratchet.py`) instead of
paying it to zero under `typos_gate.sh`. It refuses as `typos_gate.sh` refuses, and for the same
reasons: a DIR without a `_typos.toml` exits 1 (the run would otherwise use typos' default locale
and accept British spellings), a `_typos.toml` whose locale is not `en-us` exits 1, and a missing
`typos` binary exits 2. Bad usage exits 2.

It runs `typos --format json --config DIR/_typos.toml DIR` and prints one line for each file with
findings: `typos\\t<path relative to DIR>\\t<n>`, where `n` is the number of `typo` records for the
file. A record with no line number, a finding in the file's own name, counts too. A tree with no
findings prints nothing. The exit is 0 once it has counted, whatever the count; the ratchet
judges it.

Name: provisional, from nifeos/record#609's lane (2026-12-13).
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

# The selftest's fixtures are built here, so that this file passes the typos gate it sits beside.
MISSPELLED = 'rec' + 'ieve'
BRITISH = 'col' + 'our'
LOCALE = re.compile(r'^locale[ \t]*=[ \t]*"en-us"[ \t]*(#.*)?$', re.M)


def count(directory):
    """({relative path: n}, exit code). The exit is 0 when counted, 1 on a refused config, 2 on usage."""
    config = os.path.join(directory, '_typos.toml')
    if shutil.which('typos') is None:
        print('typos_counts: typos is not installed', file=sys.stderr)
        return {}, 2
    if not os.path.isfile(config):
        print(f'typos_counts: {config} is missing; copy _typos.toml from the template\'s scaffold/',
              file=sys.stderr)
        return {}, 1
    with open(config, encoding='utf-8') as fh:
        if not LOCALE.search(fh.read()):
            print(f'typos_counts: {config} must set locale = "en-us" under [default]', file=sys.stderr)
            return {}, 1
    run = subprocess.run(['typos', '--format', 'json', '--config', config, directory],
                         capture_output=True, text=True)
    counts = {}
    for line in run.stdout.splitlines():
        if not line.strip():
            continue
        record = json.loads(line)
        if record.get('type') == 'typo':
            path = os.path.relpath(record['path'], directory)
            counts[path] = counts.get(path, 0) + 1
    if run.returncode not in (0, 2) or (run.returncode == 2 and not counts and run.stderr.strip()):
        print(f'typos_counts: typos failed ({run.returncode}): {run.stderr.strip()}', file=sys.stderr)
        return {}, 2
    return counts, 0


def selftest():
    if shutil.which('typos') is None:
        print('typos_counts selftest: skipped, typos is not installed')
        return 0
    ok = True

    def expect(label, got, want):
        nonlocal ok
        if got != want:
            ok = False
            print(f'FAIL {label}: got {got!r} want {want!r}', file=sys.stderr)

    with tempfile.TemporaryDirectory() as d:
        tree = os.path.join(d, 'tree')
        os.makedirs(os.path.join(tree, 'sub'))

        def put(rel, text):
            with open(os.path.join(tree, rel), 'w', encoding='utf-8') as fh:
                fh.write(text)

        put('_typos.toml', '[default]\nlocale = "en-us"\n')
        put('clean.md', 'The receiver is idle.\n')
        put('two.md', f'We {MISSPELLED} it.\nThe {BRITISH} is grey.\n')
        put('sub/one.md', f'The buffer is {BRITISH}.\n')
        put(f'{MISSPELLED}.md', 'The receiver is idle.\n')
        expect('counts per file, in a subdirectory and in a file name',
               count(tree), ({'two.md': 2, 'sub/one.md': 1, f'{MISSPELLED}.md': 1}, 0))
        put('two.md', 'The receiver is idle.\n')
        expect('a fixed file leaves the counts', count(tree)[0].get('two.md'), None)
        expect('a subdirectory without its own config is refused',
               count(os.path.join(d, 'tree', 'sub'))[1], 1)  # no _typos.toml in sub/: refused
        put('_typos.toml', '[default]\nlocale = "en"\n')
        expect('another locale is refused', count(tree)[1], 1)
        os.remove(os.path.join(tree, '_typos.toml'))
        expect('a missing config is refused', count(tree)[1], 1)
        put('_typos.toml', '[default]\nlocale = "en-us"\n')
        os.remove(os.path.join(tree, f'{MISSPELLED}.md'))
        os.remove(os.path.join(tree, 'sub', 'one.md'))
        expect('no findings counts nothing', count(tree), ({}, 0))
    print('typos_counts selftest: %s' % ('ok' if ok else 'FAILED'))
    return 0 if ok else 1


def main(argv):
    args = argv[1:]
    if args == ['--selftest']:
        return selftest()
    if len(args) != 1 or args[0].startswith('--'):
        print(__doc__, file=sys.stderr)
        return 2
    counts, code = count(args[0])
    for path in sorted(counts):
        print(f'typos\t{path}\t{counts[path]}')
    return code


if __name__ == '__main__':
    sys.exit(main(sys.argv))
