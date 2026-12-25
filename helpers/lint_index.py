"""A shared index of derived facts for the text gates: what each deriver computed for a text.

Four gates read many of the same files, and several read the same text twice in one run. This
module keeps each deriver's answers on disk, keyed by the text handed to it, so a later run computes
nothing again. The cache stores facts, never a verdict, and nothing in it can change a gate's
answer.

    python3 helpers/lint_index.py --selftest      # the traps, as fixtures

Usage:

    index = lint_index.deriver('my-gate', os.path.abspath(__file__))
    value = index.lookup(text, lambda: derive(text))
    index.commit()
    index.report()

`deriver(name, *sources)` names the deriving module file and every vendored or shared file its
functions call. Its `id` is the SHA-256 of `sys.version` and those files' bytes, each preceded by
its length, read when `deriver()` is called and kept on the object. `lookup` keys a record on the
SHA-256 of the text it was given, not on a git blob hash: the text is the input the deriver has, so
an edit during a run cannot store new facts under an old key. `variant` names any other input of the
computation. `commit` writes exactly the records this process looked up, pruning the rest, and
`report` prints `lint-index: <name>: <hits> hit, <computed> computed`.

Storage is `${NIFE_LINT_INDEX:-<root>/target/lint-index}/<name>.json`, where `<root>` is the parent
of the `helpers/` directory holding this file. A missing, unreadable, unparseable, wrongly shaped
or other-deriver file is an empty store, and a write that fails prints one warning to stderr. Every
failure to read, parse or write the file is a miss or a warning, never a changed exit or verdict;
`BUGS` names the damage this does not cover.

Name: provisional, minted 2026-12-25 (UTC) by milestone/980-lint-per-item-costs. The names are
provisional from the design note.

BUGS:
- There is no eviction across derivers: a deriver's file is pruned only when that deriver runs, so
  a deriver the tree stops calling leaves its last file in the index.
- `vendored_name_gates.py`'s `cap` and `unit` checks can both compute a cold store: when the two
  sections run side by side both see an empty store and write it, and the last `os.replace` wins.
- A deriver file saved between Python loading it and the hash taken by `deriver()` stores the old
  code's facts under the new `id`, because Python loads the file before `deriver()` reads it.
- A record's own shape is not checked. A damaged or hand-edited store that carries the right `id`
  can make a gate raise (`TypeError` on a wrong value, `RecursionError` on deeply nested JSON).
  Deleting the index directory (`target/lint-index`, or `NIFE_LINT_INDEX`) clears it.
"""

import hashlib
import json
import os
import re
import sys
import tempfile

sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
_NAME = re.compile(r'^[a-z0-9-]+$')


def _length_prefixed_hash(parts):
    h = hashlib.sha256()
    for data in parts:
        h.update(str(len(data)).encode('ascii'))
        h.update(b':')
        h.update(data)
    return h.hexdigest()


def deriver(name, *sources):
    """A `Deriver` named `name` over the bytes of every source path (a missing one raises)."""
    if not _NAME.match(name):
        raise ValueError('lint_index: deriver name %r must match ^[a-z0-9-]+$' % (name,))
    parts = [sys.version.encode('utf-8')]
    for source in sources:
        with open(source, 'rb') as f:
            parts.append(f.read())
    return Deriver(name, _length_prefixed_hash(parts))


class Deriver:
    """One deriver's records: looked up by the text, written when committed, reported at the end."""

    def __init__(self, name, index_id):
        self.name = name
        self.id = index_id
        self._loaded = False
        self._records = {}
        self._looked_up = {}
        self._hits = set()
        self._computed = set()

    def _store_path(self):
        base = os.environ.get('NIFE_LINT_INDEX')
        if not base:
            base = os.path.join(ROOT, 'target', 'lint-index')
        return os.path.join(base, self.name + '.json')

    def _load(self):
        if self._loaded:
            return
        self._loaded = True
        try:
            with open(self._store_path(), encoding='utf-8') as f:
                data = json.load(f)
        except (OSError, ValueError):
            return
        if not isinstance(data, dict) or data.get('deriver') != self.id:
            return
        records = data.get('records')
        if not isinstance(records, dict):
            return
        self._records = records

    def lookup(self, text, compute, variant=''):
        """The stored value for `text` and `variant`, or `compute()` stored for later lookups."""
        self._load()
        key = variant + ':' + hashlib.sha256(text.encode('utf-8', 'surrogatepass')).hexdigest()
        if key in self._looked_up:
            return self._looked_up[key]
        if key in self._records:
            value = self._records[key]
            self._hits.add(key)
            self._looked_up[key] = value
            return value
        value = compute()
        self._computed.add(key)
        self._looked_up[key] = value
        return value

    def commit(self):
        """Write exactly the records this process looked up, when that differs from what was loaded."""
        self._load()
        if self._looked_up.keys() == self._records.keys():
            return
        path = self._store_path()
        directory = os.path.dirname(path)
        tmp_path = None
        try:
            os.makedirs(directory, exist_ok=True)
            fd, tmp_path = tempfile.mkstemp(prefix=self.name + '.', suffix='.tmp', dir=directory)
            with os.fdopen(fd, 'w', encoding='utf-8') as f:
                json.dump({'deriver': self.id, 'records': self._looked_up}, f, sort_keys=True)
            os.replace(tmp_path, path)
            tmp_path = None
            self._records = dict(self._looked_up)
        except OSError as error:
            lines = ' '.join(str(error).splitlines())
            print('lint-index: %s: warning: %s' % (self.name, lines), file=sys.stderr)
            if tmp_path is not None:
                try:
                    os.remove(tmp_path)
                except OSError:
                    pass

    def report(self):
        """Print the exact counts of distinct keys: served from the store, and computed here."""
        print('lint-index: %s: %d hit, %d computed'
              % (self.name, len(self._hits), len(self._computed)))


def _selftest():
    import contextlib
    import io

    failures = []
    saved_env = os.environ.get('NIFE_LINT_INDEX')
    try:
        with tempfile.TemporaryDirectory(prefix='lint-index-selftest-') as tmp:
            source = os.path.join(tmp, 'derive.py')
            with open(source, 'w') as f:
                f.write('def compute():\n    return 1\n')
            store = os.path.join(tmp, 'store')
            os.environ['NIFE_LINT_INDEX'] = store

            def expect(ok, message):
                if not ok:
                    failures.append(message)

            def key(text, variant=''):
                return variant + ':' + hashlib.sha256(text.encode('utf-8')).hexdigest()

            # 1: a computed value is stored and served to a freshly made deriver.
            d = deriver('stored', source)
            value = d.lookup('alpha', lambda: [(1, 'x')])
            expect(value == [(1, 'x')], 'computed value %r' % (value,))
            d.commit()
            path = os.path.join(store, 'stored.json')
            with open(path, encoding='utf-8') as f:
                data = json.load(f)
            expect(data.get('deriver') == d.id and list(data.get('records', {})) == [key('alpha')]
                   and data['records'][key('alpha')] == [[1, 'x']],
                   'store shape %r' % (data,))
            d2 = deriver('stored', source)
            calls = []
            got = d2.lookup('alpha', lambda: calls.append(1) or 'recomputed')
            expect(got == [[1, 'x']] and not calls, 'fresh deriver served %r, calls %r' % (got, calls))

            # 2: changed text is a miss.
            d = deriver('changed', source)
            calls = []
            expect(d.lookup('old', lambda: calls.append('old') or 'a') == 'a', 'old text')
            d.commit()
            d2 = deriver('changed', source)
            got = d2.lookup('new', lambda: calls.append('new') or 'b')
            expect(got == 'b' and calls == ['old', 'new'],
                   'changed text counted %r, calls %r' % (got, calls))
            expect(d2.lookup('old', lambda: 'recomputed') == 'a' and calls == ['old', 'new'],
                   'old text was not a hit on a fresh deriver')

            # 3: the same text under two variants gives two records.
            d = deriver('variants', source)
            md = d.lookup('same', lambda: 'md-value', variant='md')
            other = d.lookup('same', lambda: 'other-value', variant='other')
            expect(md == 'md-value' and other == 'other-value',
                   'variants %r, %r' % (md, other))
            d.commit()
            with open(os.path.join(store, 'variants.json'), encoding='utf-8') as f:
                records = json.load(f)['records']
            expect(set(records) == {key('same', 'md'), key('same', 'other')},
                   'variant keys %r' % (sorted(records),))
            d2 = deriver('variants', source)
            expect(d2.lookup('same', lambda: 'bad', variant='md') == 'md-value'
                   and d2.lookup('same', lambda: 'bad', variant='other') == 'other-value',
                   'variants did not round-trip')

            # 4: a record not looked up is pruned by commit.
            d = deriver('prune', source)
            d.lookup('a', lambda: 'A')
            d.lookup('b', lambda: 'B')
            d.commit()
            d2 = deriver('prune', source)
            expect(d2.lookup('a', lambda: 'recomputed') == 'A', 'prune hit')
            d2.commit()
            with open(os.path.join(store, 'prune.json'), encoding='utf-8') as f:
                records = json.load(f)['records']
            expect(set(records) == {key('a')}, 'pruned records %r' % (sorted(records),))
            d3 = deriver('prune', source)
            calls = []
            expect(d3.lookup('b', lambda: calls.append(1) or 'B2') == 'B2' and calls == [1],
                   'pruned record was not a miss')

            # 5: a truncated store is a miss and is rewritten valid.
            d = deriver('truncated', source)
            d.lookup('a', lambda: 'v')
            d.commit()
            path = os.path.join(store, 'truncated.json')
            with open(path, 'w', encoding='utf-8') as f:
                f.write('{"deriver": "')
            d2 = deriver('truncated', source)
            calls = []
            expect(d2.lookup('a', lambda: calls.append(1) or 'v') == 'v' and calls == [1],
                   'truncated store was not a miss')
            d2.commit()
            with open(path, encoding='utf-8') as f:
                data = json.load(f)
            expect(data.get('deriver') == d2.id and data.get('records') == {key('a'): 'v'},
                   'truncated store was not rewritten: %r' % (data,))
            d3 = deriver('truncated', source)
            calls = []
            expect(d3.lookup('a', lambda: calls.append(1) or 'bad') == 'v' and not calls,
                   'rewritten store was not served')

            # 6: an edited source changes id in a freshly made deriver and is a miss.
            mutable = os.path.join(tmp, 'mut.py')
            with open(mutable, 'w') as f:
                f.write('v1\n')
            d1 = deriver('edited', mutable)
            old_id = d1.id
            expect(bool(re.match(r'^[0-9a-f]{64}$', old_id)), 'id %r' % (old_id,))
            d1.lookup('text', lambda: 'first')
            d1.commit()
            with open(mutable, 'w') as f:
                f.write('v2\n')
            expect(d1.id == old_id, 'id was recomputed on access')
            d2 = deriver('edited', mutable)
            expect(bool(re.match(r'^[0-9a-f]{64}$', d2.id)) and d2.id != old_id,
                   'edited source id %r' % (d2.id,))
            calls = []
            expect(d2.lookup('text', lambda: calls.append(1) or 'second') == 'second'
                   and calls == [1], 'edited source was not a miss')

            # 7: a failed write (the index path is a regular file) raises nothing.
            blocked = os.path.join(tmp, 'blocked')
            with open(blocked, 'w') as f:
                f.write('not a directory\n')
            os.environ['NIFE_LINT_INDEX'] = blocked
            d = deriver('failed', source)
            d.lookup('a', lambda: 'v')
            err = io.StringIO()
            raised = False
            try:
                with contextlib.redirect_stderr(err):
                    d.commit()
            except OSError:
                raised = True
            finally:
                os.environ['NIFE_LINT_INDEX'] = store
            lines = [line for line in err.getvalue().splitlines() if line.strip()]
            expect(not raised, 'a failed write raised')
            expect(len(lines) == 1 and 'warning' in lines[0],
                   'failed write warning %r' % (lines,))

            # 8: report prints the exact line, counts distinct keys, and never counts a computed key
            # as a hit.
            seed = deriver('report', source)
            seed.lookup('cached', lambda: 'old')
            seed.commit()
            d = deriver('report', source)
            expect(d.lookup('cached', lambda: 'bad') == 'old', 'report hit')
            d.lookup('cached', lambda: 'bad')
            expect(d.lookup('new', lambda: 'fresh') == 'fresh', 'report computed')
            d.lookup('new', lambda: 'bad')
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                d.report()
            expected = 'lint-index: report: 1 hit, 1 computed\n'
            expect(out.getvalue() == expected,
                   'report printed %r, wanted %r' % (out.getvalue(), expected))
    finally:
        if saved_env is None:
            os.environ.pop('NIFE_LINT_INDEX', None)
        else:
            os.environ['NIFE_LINT_INDEX'] = saved_env

    if failures:
        for message in failures:
            print('lint-index selftest: %s' % message, file=sys.stderr)
        return 1
    print('lint-index selftest: 8 fixtures')
    return 0


if __name__ == '__main__':
    if sys.argv[1:] == ['--selftest']:
        sys.exit(_selftest())
    sys.exit('usage: lint_index.py --selftest')
