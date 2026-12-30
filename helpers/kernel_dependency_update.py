#!/usr/bin/env python3
"""Does a kernel-linked dependency update carry its kernel-class evidence?

    python3 helpers/kernel_dependency_update.py arm-gate --repository OWNER/REPO --pull-request N [--kernel-crates PATH] [--github-output PATH]
    python3 helpers/kernel_dependency_update.py evidence --base REV [--kernel-crates PATH] [--bench-result RESULT] [--boot-result RESULT]
    python3 helpers/kernel_dependency_update.py --selftest

# THE RULE

A change to the root `Cargo.lock` that changes a package the kernel links needs both kernel-class
checks green at the pull request's head: `bench (icount regression tripwire)` and `boot file size
(the release BOOTX64.EFI against its slot budget)`. The `evidence` command exits 1 while either
check is not green, and the `ci.yml` job turns this into a warning on a pull request that Dependabot
did not open. `arm-gate` is the arming decision: it prints `withhold: true` when either check is not
green and writes `withhold=true|false` to `--github-output` for the caller workflow
(`nifeos/nife#5539`). `evidence` judges the union of the merge-base crate list and the working-tree
crate list, so a pull request that makes the kernel link a new crate is judged too.

`--kernel-crates` names the generated list of every external crate the kernel links,
`notes/kernel-dependency-unsafe/crates.tsv`; its names come from
`helpers/kernel_dependency_unsafe.py`'s `linked_names`.

# BUGS

- `arm-gate` reads the kernel crate list from the base checkout, as the caller workflow checks it
  out; a pull request that changes the list is judged against the base branch's copy.
- `evidence` reads the new `Cargo.lock` from the working tree, which is the checked-out head in CI.
- `check_run` breaks a tie in `started_at` arbitrarily; GitHub's timestamps are second-resolution.

Name: provisional, minted 2026-12-30 UTC by lane/5520-arm-own-code-on-green, for nifeos/nife#5520.
"""

import argparse
import base64
import binascii
import contextlib
import io
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import tomllib
import urllib.error
import urllib.parse
import urllib.request

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import kernel_dependency_unsafe                                          # noqa: E402

API = 'https://api.github.com'
EVIDENCE_CHECKS = ('bench (icount regression tripwire)',
                   'boot file size (the release BOOTX64.EFI against its slot budget)')
LINK_NEXT = re.compile(r'<([^>]+)>\s*;\s*rel="next"')


class Failure(Exception):
    """A named failure that one command turns into one stderr line and exit 1."""


def _lock_packages(text):
    try:
        doc = tomllib.loads(text)
    except tomllib.TOMLDecodeError as e:
        raise Failure(f'Cargo.lock: cannot parse: {e}')
    packages = doc.get('package')
    if not isinstance(packages, list):
        raise Failure('Cargo.lock: no [[package]] entries')
    out = set()
    for package in packages:
        if not isinstance(package, dict):
            raise Failure('Cargo.lock: unreadable [[package]] entry')
        out.add((package.get('name'), package.get('version'), package.get('source')))
    return out


def changed_package_names(old_text, new_text):
    """Sorted names of packages in the `Cargo.lock` symmetric difference that have a source."""
    old = _lock_packages(old_text)
    new = _lock_packages(new_text)
    return sorted({name for name, _version, source in old ^ new if source is not None})


def kernel_linked(changed_names, linked):
    """Sorted intersection of the changed package names and the kernel-linked crate names."""
    return sorted(set(changed_names) & set(linked))


def evidence_present(bench_result, boot_result):
    """True only when both evidence results are exactly `success`."""
    return bench_result == 'success' and boot_result == 'success'


class Git:
    """Every git read and the working-tree read `evidence` makes."""

    def _run(self, args, path=None):
        run = subprocess.run(['git', *args], capture_output=True, text=True)
        if run.returncode != 0:
            where = f'{path}: ' if path else ''
            raise Failure(f'{where}git {" ".join(args)} failed: {run.stderr.strip()}')
        return run.stdout

    def merge_base(self, rev):
        return self._run(['merge-base', rev, 'HEAD']).strip()

    def lock_changed(self, base):
        out = self._run(['diff', '--name-only', base, 'HEAD', '--', 'Cargo.lock'], path='Cargo.lock')
        return 'Cargo.lock' in out.splitlines()

    def show(self, rev, path):
        return self._run(['show', f'{rev}:{path}'], path=path)

    def listed(self, base, path):
        out = self._run(['ls-tree', '--name-only', base, '--', path], path=path)
        return path in out.splitlines()

    def working_tree(self, path):
        file_path = pathlib.Path(path)
        if not file_path.exists():
            return None
        try:
            return file_path.read_text(encoding='utf-8')
        except OSError as e:
            raise Failure(f'{path}: cannot read: {e}')


class GitHub:
    """The GitHub REST reader `arm-gate` uses, with `GH_TOKEN` from the environment."""

    def __init__(self, token=None):
        self.token = os.environ.get('GH_TOKEN', '') if token is None else token
        self.user_agent = 'nife-kernel_dependency_update'

    def _open(self, request):
        return urllib.request.urlopen(request, timeout=30)

    def _get(self, path):
        url = path if path.startswith(('http://', 'https://')) else f'{API}/{path.lstrip("/")}'
        headers = {
            'Accept': 'application/vnd.github+json',
            'User-Agent': self.user_agent,
        }
        if self.token:
            headers['Authorization'] = f'Bearer {self.token}'
        request = urllib.request.Request(url, headers=headers)
        try:
            with self._open(request) as response:
                body = response.read()
                response_headers = response.headers
        except urllib.error.HTTPError as e:
            raise Failure(f'{url}: HTTP {e.code} {e.reason}')
        except (urllib.error.URLError, OSError) as e:
            raise Failure(f'{url}: {e}')
        try:
            data = json.loads(body.decode('utf-8'))
        except (ValueError, UnicodeDecodeError) as e:
            raise Failure(f'{url}: unreadable answer: {e}')
        return data, response_headers

    def pull_request(self, repository, number):
        path = f'repos/{repository}/pulls/{number}'
        data, _ = self._get(path)
        if not isinstance(data, dict):
            raise Failure(f'{path}: unreadable answer')
        return data

    def files(self, repository, number):
        path = f'repos/{repository}/pulls/{number}/files'
        out = []
        page = 1
        while True:
            data, _ = self._get(f'{path}?per_page=100&page={page}')
            if not isinstance(data, list):
                raise Failure(f'{path}: unreadable answer')
            out.extend(data)
            if len(out) > 1000:
                raise Failure(f'{path}: more than 1000 files')
            if len(data) < 100:
                return out
            page += 1

    def compare(self, repository, base, head):
        path = f'repos/{repository}/compare/{base}...{head}'
        data, _ = self._get(path)
        try:
            return data['merge_base_commit']['sha']
        except (KeyError, TypeError):
            raise Failure(f'{path}: answer has no merge_base_commit.sha')

    def file_text(self, repository, path, ref):
        api = (f'repos/{repository}/contents/{urllib.parse.quote(path)}'
               f'?ref={urllib.parse.quote(ref, safe="")}')
        data, _ = self._get(api)
        if not isinstance(data, dict) or not isinstance(data.get('content'), str):
            raise Failure(f'{path}: unreadable contents answer')
        if data.get('encoding', 'base64') == 'base64':
            try:
                return base64.b64decode(data['content']).decode('utf-8')
            except (ValueError, binascii.Error, UnicodeDecodeError) as e:
                raise Failure(f'{path}: cannot decode contents answer: {e}')
        return data['content']

    def check_run(self, repository, sha, name):
        url = (f'{API}/repos/{repository}/commits/{sha}/check-runs'
               f'?check_name={urllib.parse.quote(name, safe="")}&filter=all&per_page=100')
        runs = []
        while url:
            data, headers = self._get(url)
            if not isinstance(data, dict):
                raise Failure(f'{url}: unreadable answer')
            runs.extend(data.get('check_runs') or [])
            link = headers.get('Link', '') if headers else ''
            match = LINK_NEXT.search(link or '')
            url = match.group(1) if match else None
        if not runs:
            return None
        return max(runs, key=lambda run: run.get('started_at') or '')


def _linked_names_or_failure(text, path):
    names = kernel_dependency_unsafe.linked_names(text)
    if not names:
        raise Failure(f'{path}: kernel crate list holds no crate')
    return names


def _read_local_kernel_crates(path):
    try:
        text = pathlib.Path(path).read_text(encoding='utf-8')
    except OSError as e:
        raise Failure(f'{path}: cannot read kernel crate list: {e}')
    return _linked_names_or_failure(text, path)


def _write_withhold(path, word):
    if not path:
        return
    try:
        with open(path, 'a', encoding='utf-8') as out:
            out.write(f'withhold={word}\n')
    except OSError as e:
        raise Failure(f'{path}: cannot write github output: {e}')


def arm_gate(args, reader):
    repository = args.repository
    number = args.pull_request
    pr = reader.pull_request(repository, number)
    try:
        base_sha = pr['base']['sha']
        head_sha = pr['head']['sha']
    except (KeyError, TypeError):
        raise Failure(f'repos/{repository}/pulls/{number}: answer has no base.sha or head.sha')
    merge_base = reader.compare(repository, base_sha, head_sha)
    files = reader.files(repository, number)
    paths = [entry.get('filename') for entry in files if isinstance(entry, dict)]
    changed = []
    if 'Cargo.lock' in paths:
        base_text = reader.file_text(repository, 'Cargo.lock', merge_base)
        head_text = reader.file_text(repository, 'Cargo.lock', head_sha)
        changed = changed_package_names(base_text, head_text)
    linked = _read_local_kernel_crates(args.kernel_crates)
    linked_changed = kernel_linked(changed, linked)
    if not linked_changed:
        print('kernel dependency update: none')
        _write_withhold(args.github_output, 'false')
        return 0
    present = True
    for name in EVIDENCE_CHECKS:
        run = reader.check_run(repository, head_sha, name)
        if not run or run.get('conclusion') != 'success':
            present = False
    if present:
        print('kernel dependency evidence: present')
        _write_withhold(args.github_output, 'false')
        return 0
    print('kernel dependency update: ' + ', '.join(linked_changed)
          + ' needs ' + EVIDENCE_CHECKS[0] + ' and ' + EVIDENCE_CHECKS[1]
          + ' to have both succeeded')
    print('withhold: true')
    _write_withhold(args.github_output, 'true')
    return 0


def evidence(base, crates_path, bench_result, boot_result, git):
    merge_base = git.merge_base(base)
    changed = []
    if git.lock_changed(merge_base):
        old_text = git.show(merge_base, 'Cargo.lock')
        new_text = git.working_tree('Cargo.lock')
        if new_text is None:
            raise Failure('Cargo.lock: not found in the working tree')
        changed = changed_package_names(old_text, new_text)
    linked = set()
    present = False
    if git.listed(merge_base, crates_path):
        present = True
        linked |= _linked_names_or_failure(git.show(merge_base, crates_path), crates_path)
    working_text = git.working_tree(crates_path)
    if working_text is not None:
        present = True
        linked |= _linked_names_or_failure(working_text, crates_path)
    if not present:
        print('kernel dependency update: none (no kernel crate list)')
        return 0
    linked_changed = kernel_linked(changed, linked)
    if not linked_changed:
        print('kernel dependency update: none')
        return 0
    if not evidence_present(bench_result, boot_result):
        print(f'kernel dependency update: {", ".join(linked_changed)} changed; they need their '
              f'kernel-class evidence: {EVIDENCE_CHECKS[0]} and {EVIDENCE_CHECKS[1]} green on this '
              'pull request (add the `full-ci` label to run the bench on the pull request, or a lane '
              'supplies the evidence)', file=sys.stderr)
        return 1
    print('kernel dependency evidence: present')
    return 0


def _parser():
    parser = argparse.ArgumentParser(
        prog='kernel_dependency_update.py',
        description='Judge whether a kernel-linked dependency update carries its evidence.')
    sub = parser.add_subparsers(dest='command', required=True)
    gate = sub.add_parser('arm-gate', help='print whether the arm caller should withhold')
    gate.add_argument('--repository', required=True)
    gate.add_argument('--pull-request', required=True, type=int)
    gate.add_argument('--kernel-crates', default=str(kernel_dependency_unsafe.CRATES_TABLE))
    gate.add_argument('--github-output')
    check = sub.add_parser('evidence', help='the pull request evidence check')
    check.add_argument('--base', required=True)
    check.add_argument('--kernel-crates', default=str(kernel_dependency_unsafe.CRATES_TABLE))
    check.add_argument('--bench-result', default='')
    check.add_argument('--boot-result', default='')
    return parser


def run(argv, reader=None, git=None):
    if argv == ['--selftest']:
        return selftest()
    args = _parser().parse_args(argv)
    if args.command == 'arm-gate':
        return arm_gate(args, reader if reader is not None else GitHub())
    return evidence(args.base, args.kernel_crates, args.bench_result, args.boot_result,
                    git if git is not None else Git())


def execute(argv, reader=None, git=None):
    """Run one command and return its exit code, printing a Failure as one stderr line."""
    try:
        return run(argv, reader=reader, git=git)
    except Failure as e:
        print(f'kernel_dependency_update: {e}', file=sys.stderr)
        return 1


def main(argv=None):
    return execute(sys.argv[1:] if argv is None else argv)


class _Response:
    def __init__(self, body, headers=None):
        self._body = body
        self.headers = headers or {}

    def read(self):
        return self._body

    def __enter__(self):
        return self

    def __exit__(self, *args):
        return False


class _FakeTransport(GitHub):
    def __init__(self, body, headers=None):
        super().__init__(token='')
        self.body = body
        self.headers = headers or {}
        self.urls = []

    def _open(self, request):
        self.urls.append(request.full_url)
        return _Response(self.body, self.headers)


class _CheckRunReader(GitHub):
    def __init__(self, pages):
        super().__init__(token='')
        self.pages = list(pages)
        self.urls = []

    def _get(self, path):
        self.urls.append(path)
        return self.pages.pop(0)


class _FixtureReader:
    def __init__(self, base_sha, head_sha, merge_base_sha, paths, file_texts, check_runs):
        self.base_sha = base_sha
        self.head_sha = head_sha
        self.merge_base_sha = merge_base_sha
        self.paths = paths
        self.file_texts = file_texts
        self.check_runs = check_runs
        self.requests = []

    def pull_request(self, repository, number):
        return {'base': {'sha': self.base_sha}, 'head': {'sha': self.head_sha}}

    def files(self, repository, number):
        return [{'filename': path} for path in self.paths]

    def compare(self, repository, base, head):
        self.requests.append(('compare', base, head))
        return self.merge_base_sha

    def file_text(self, repository, path, ref):
        self.requests.append(('file_text', path, ref))
        return self.file_texts[(path, ref)]

    def check_run(self, repository, sha, name):
        self.requests.append(('check_run', sha, name))
        return self.check_runs.get(name)


class _FixtureGit:
    def __init__(self, merge_base='mb', lock_changed=False, show_texts=None,
                 listed_paths=(), working_texts=None, fail=()):
        self._merge_base = merge_base
        self._lock_changed = lock_changed
        self.show_texts = show_texts or {}
        self.listed_paths = set(listed_paths)
        self.working_texts = working_texts or {}
        self.fail = set(fail)

    def merge_base(self, rev):
        if 'merge_base' in self.fail:
            raise Failure('HEAD: git merge-base failed')
        return self._merge_base

    def lock_changed(self, base):
        if 'lock_changed' in self.fail:
            raise Failure('Cargo.lock: git diff failed')
        return self._lock_changed

    def show(self, rev, path):
        if 'show' in self.fail:
            raise Failure(f'{path}: git show failed')
        if (rev, path) in self.show_texts:
            return self.show_texts[(rev, path)]
        raise Failure(f'{path}: not in fixture at {rev}')

    def listed(self, base, path):
        if 'listed' in self.fail:
            raise Failure(f'{path}: git ls-tree failed')
        return path in self.listed_paths

    def working_tree(self, path):
        if 'working_tree' in self.fail:
            raise Failure(f'{path}: cannot read working tree file')
        return self.working_texts.get(path)


def _lock(*packages):
    lines = ['version = 3', '']
    for name, version, source in packages:
        lines += ['[[package]]', f'name = "{name}"', f'version = "{version}"']
        if source is not None:
            lines.append(f'source = "{source}"')
        lines.append('')
    return '\n'.join(lines) + '\n'


CRATES_HEADER_ONLY = '# Generated fixture\ncrate\n'
REGISTRY = 'registry+https://github.com/rust-lang/crates.io-index'
KERNEL_ENTROPY = 'jh7110_entropy'


def _crates(*names):
    return CRATES_HEADER_ONLY + ''.join(f'{name}\n' for name in names)


def _capture(argv, reader=None, git=None):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            code = execute(argv, reader=reader, git=git)
        except SystemExit as e:
            code = e.code if isinstance(e.code, int) else 1
    return code, out.getvalue(), err.getvalue()


def _raises_failure(call):
    try:
        call()
    except Failure:
        return True
    return False


def selftest():
    failures = []

    def expect(label, ok):
        if not ok:
            failures.append(label)

    expect('evidence_present needs both success',
           evidence_present('success', 'success')
           and not evidence_present('success', 'skipped')
           and not evidence_present('failure', 'success'))

    old_lock = _lock((KERNEL_ENTROPY, '0.1.0', REGISTRY), ('other_crate', '1.0.0', REGISTRY))
    new_lock = _lock((KERNEL_ENTROPY, '0.2.0', REGISTRY), ('other_crate', '1.0.0', REGISTRY))
    other_new = _lock((KERNEL_ENTROPY, '0.1.0', REGISTRY), ('other_crate', '2.0.0', REGISTRY))
    crates = _crates(KERNEL_ENTROPY, 'other_kernel_crate')
    both_success = {name: {'conclusion': 'success', 'started_at': '2026-12-30T02:00:00Z'}
                    for name in EVIDENCE_CHECKS}

    expect('a root lock diff names the changed package',
           changed_package_names(old_lock, new_lock) == [KERNEL_ENTROPY])
    expect('a removed lock entry names its package',
           changed_package_names(old_lock, _lock(('other_crate', '1.0.0', REGISTRY)))
           == [KERNEL_ENTROPY])
    path_old = _lock((KERNEL_ENTROPY, '0.1.0', REGISTRY), ('local_path', '0.1.0', None))
    path_new = _lock((KERNEL_ENTROPY, '0.1.0', REGISTRY), ('local_path', '0.2.0', None))
    expect('a path package change is ignored', changed_package_names(path_old, path_new) == [])
    expect('a malformed lock is a failure',
           _raises_failure(lambda: changed_package_names('not = [valid toml', old_lock)))
    git = 'git+https://github.com/partsfoundry/jh7110_entropy?rev='
    expect('a change of git revision alone names its package',
           changed_package_names(_lock((KERNEL_ENTROPY, '0.1.0', git + 'a#a')),
                                 _lock((KERNEL_ENTROPY, '0.1.0', git + 'b#b')))
           == [KERNEL_ENTROPY])

    for name in EVIDENCE_CHECKS:
        reader = _CheckRunReader([
            ({'check_runs': [
                {'conclusion': 'failure', 'started_at': '2026-12-30T01:00:00Z'},
                {'conclusion': 'success', 'started_at': '2026-12-30T02:00:00Z'},
            ]}, {})
        ])
        run = reader.check_run('o/r', 'abc', name)
        expect(f'check_run filters by name for {name}',
               len(reader.urls) == 1
               and f'check_name={urllib.parse.quote(name, safe="")}' in reader.urls[0]
               and 'filter=all' in reader.urls[0])
        expect(f'check_run takes the newest started_at for {name}',
               run is not None and run['conclusion'] == 'success'
               and run['started_at'] == '2026-12-30T02:00:00Z')
    reader = _CheckRunReader([
        ({'check_runs': [{'conclusion': 'failure', 'started_at': '2026-12-29T01:00:00Z'}]},
         {'Link': '<https://api.github.com/next>; rel="next"'}),
        ({'check_runs': [{'conclusion': 'success', 'started_at': '2026-12-30T01:00:00Z'}]}, {}),
    ])
    run = reader.check_run('o/r', 'abc', EVIDENCE_CHECKS[0])
    expect('check_run follows Link pagination',
           len(reader.urls) == 2 and run is not None and run['conclusion'] == 'success')
    many = _CheckRunReader([([{'filename': f'f{i}'} for i in range(100)], {}) for _ in range(11)])
    expect('files refuses more than 1000 files', _raises_failure(lambda: many.files('o/r', 1)))

    with tempfile.TemporaryDirectory() as tmp:
        crates_path = str(pathlib.Path(tmp, 'crates.tsv'))
        pathlib.Path(crates_path).write_text(crates, encoding='utf-8')
        missing_path = str(pathlib.Path(tmp, 'missing.tsv'))
        empty_path = str(pathlib.Path(tmp, 'empty.tsv'))
        pathlib.Path(empty_path).write_text(CRATES_HEADER_ONLY, encoding='utf-8')

        def arm_args(output_name, crates_file=crates_path):
            output = str(pathlib.Path(tmp, output_name))
            return output, ['arm-gate', '--repository', 'o/r', '--pull-request', '1',
                            '--kernel-crates', crates_file, '--github-output', output]

        output, argv = arm_args('withhold.out')
        reader = _FixtureReader('base', 'head', 'mb', ['Cargo.lock'],
                                {('Cargo.lock', 'mb'): old_lock, ('Cargo.lock', 'head'): new_lock},
                                {})
        code, out, err = _capture(argv, reader=reader)
        expect('arm-gate withholds a kernel-linked update without evidence',
               code == 0 and 'withhold: true' in out
               and pathlib.Path(output).read_text() == 'withhold=true\n')
        expect('arm-gate checks both evidence check names',
               {r[1:] for r in reader.requests if r[0] == 'check_run'}
               == {('head', name) for name in EVIDENCE_CHECKS})

        output, argv = arm_args('present.out')
        reader = _FixtureReader('base', 'head', 'mb', ['Cargo.lock'],
                                {('Cargo.lock', 'mb'): old_lock, ('Cargo.lock', 'head'): new_lock},
                                both_success)
        code, out, err = _capture(argv, reader=reader)
        expect('arm-gate passes a kernel-linked update with both checks',
               code == 0 and 'kernel dependency evidence: present' in out
               and pathlib.Path(output).read_text() == 'withhold=false\n')

        for index, skipped_name in enumerate(EVIDENCE_CHECKS):
            output, argv = arm_args(f'skipped-{index}.out')
            skipped = {name: {'conclusion': 'skipped' if name == skipped_name else 'success',
                              'started_at': '2026-12-30T01:00:00Z'}
                       for name in EVIDENCE_CHECKS}
            reader = _FixtureReader('base', 'head', 'mb', ['Cargo.lock'],
                                    {('Cargo.lock', 'mb'): old_lock,
                                     ('Cargo.lock', 'head'): new_lock}, skipped)
            code, out, err = _capture(argv, reader=reader)
            expect(f'a skipped {skipped_name} check run is not evidence',
                   code == 0 and 'withhold: true' in out
                   and pathlib.Path(output).read_text() == 'withhold=true\n')

        output, argv = arm_args('other.out')
        reader = _FixtureReader('base', 'head', 'mb', ['Cargo.lock'],
                                {('Cargo.lock', 'mb'): old_lock, ('Cargo.lock', 'head'): other_new},
                                {})
        code, out, err = _capture(argv, reader=reader)
        expect('a change to a package not in the kernel list passes',
               code == 0 and 'kernel dependency update: none' in out
               and pathlib.Path(output).read_text() == 'withhold=false\n'
               and not any(r[0] == 'check_run' for r in reader.requests))

        output, argv = arm_args('fuzz.out')
        reader = _FixtureReader('base', 'head', 'mb', ['fuzz/Cargo.lock'],
                                {('Cargo.lock', 'mb'): old_lock, ('Cargo.lock', 'head'): new_lock},
                                {})
        code, out, err = _capture(argv, reader=reader)
        expect('a kernel-linked name changed only in fuzz/Cargo.lock passes',
               code == 0 and 'kernel dependency update: none' in out
               and pathlib.Path(output).read_text() == 'withhold=false\n'
               and not any(r[0] == 'file_text' for r in reader.requests))

        output, argv = arm_args('merge-base.out')
        base_ahead = _lock((KERNEL_ENTROPY, '0.2.0', REGISTRY), ('other_crate', '1.0.0', REGISTRY))
        head_lock = _lock((KERNEL_ENTROPY, '0.1.0', REGISTRY), ('other_crate', '2.0.0', REGISTRY))
        reader = _FixtureReader('base-ahead', 'head', 'mb', ['Cargo.lock'],
                                {('Cargo.lock', 'mb'): old_lock,
                                 ('Cargo.lock', 'base-ahead'): base_ahead,
                                 ('Cargo.lock', 'head'): head_lock}, {})
        code, out, err = _capture(argv, reader=reader)
        expect('a kernel-linked change before the merge base does not count',
               code == 0 and 'kernel dependency update: none' in out
               and pathlib.Path(output).read_text() == 'withhold=false\n')
        expect('arm-gate compares against the merge-base commit',
               ('compare', 'base-ahead', 'head') in reader.requests
               and ('file_text', 'Cargo.lock', 'mb') in reader.requests
               and ('file_text', 'Cargo.lock', 'base-ahead') not in reader.requests)

        for label, crates_file in (('missing', missing_path), ('empty', empty_path)):
            _, argv = arm_args(f'{label}.out', crates_file)
            reader = _FixtureReader('base', 'head', 'mb', ['Cargo.lock'],
                                    {('Cargo.lock', 'mb'): old_lock,
                                     ('Cargo.lock', 'head'): new_lock}, {})
            code, out, err = _capture(argv, reader=reader)
            expect(f'arm-gate fails on a {label} crate list naming the path',
                   code == 1 and crates_file in err)

        _, argv = arm_args('malformed.out')
        reader = _FixtureReader('base', 'head', 'mb', ['Cargo.lock'],
                                {('Cargo.lock', 'mb'): 'not = [valid toml',
                                 ('Cargo.lock', 'head'): new_lock}, {})
        code, out, err = _capture(argv, reader=reader)
        expect('arm-gate fails on a malformed lock', code == 1 and 'Cargo.lock' in err)

        broken = _FakeTransport(b'not json')
        code, out, err = _capture(
            ['arm-gate', '--repository', 'o/r', '--pull-request', '1',
             '--kernel-crates', crates_path], reader=broken)
        expect('an unreadable answer exits 1', code == 1 and 'unreadable answer' in err)

        git = _FixtureGit(lock_changed=False,
                          show_texts={('mb', empty_path): CRATES_HEADER_ONLY},
                          listed_paths={empty_path})
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', empty_path], git=git)
        expect('evidence fails on a header-only crate list naming the path',
               code == 1 and empty_path in err)

        git = _FixtureGit(lock_changed=False, listed_paths=set(), working_texts={})
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path], git=git)
        expect('evidence passes when the crate list is absent everywhere',
               code == 0
               and 'kernel dependency update: none (no kernel crate list)' in out)

        git = _FixtureGit(lock_changed=True,
                          show_texts={('mb', 'Cargo.lock'): old_lock,
                                      ('mb', crates_path): crates},
                          listed_paths={crates_path},
                          working_texts={'Cargo.lock': new_lock})
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path,
             '--bench-result', 'success', '--boot-result', 'skipped'], git=git)
        expect('evidence refuses a kernel-linked update without both results',
               code == 1 and KERNEL_ENTROPY in err)
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path,
             '--bench-result', 'success', '--boot-result', 'success'], git=git)
        expect('evidence passes a kernel-linked update with both results',
               code == 0 and 'kernel dependency evidence: present' in out)

        git = _FixtureGit(lock_changed=True,
                          show_texts={('mb', 'Cargo.lock'): old_lock,
                                      ('mb', crates_path): crates},
                          listed_paths={crates_path},
                          working_texts={'Cargo.lock': other_new})
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path], git=git)
        expect('evidence passes a non-kernel update',
               code == 0 and 'kernel dependency update: none' in out)

        newcrate_lock = _lock((KERNEL_ENTROPY, '0.1.0', REGISTRY),
                              ('other_crate', '1.0.0', REGISTRY),
                              ('newcrate', '1.0.0', REGISTRY))
        git = _FixtureGit(lock_changed=True,
                          show_texts={('mb', 'Cargo.lock'): old_lock,
                                      ('mb', crates_path): _crates(KERNEL_ENTROPY)},
                          listed_paths={crates_path},
                          working_texts={'Cargo.lock': newcrate_lock,
                                         crates_path: _crates(KERNEL_ENTROPY, 'newcrate')})
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path], git=git)
        expect('evidence refuses a crate new to the working-tree list without results',
               code == 1 and 'newcrate' in err)
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path,
             '--bench-result', 'success', '--boot-result', 'success'], git=git)
        expect('evidence passes a crate new to the working-tree list with both results',
               code == 0 and 'kernel dependency evidence: present' in out)

        merge_only_lock = _lock((KERNEL_ENTROPY, '0.1.0', REGISTRY),
                                ('other_crate', '1.0.0', REGISTRY),
                                ('merge_only', '1.0.0', REGISTRY))
        git = _FixtureGit(lock_changed=True,
                          show_texts={('mb', 'Cargo.lock'): old_lock,
                                      ('mb', crates_path): _crates(KERNEL_ENTROPY, 'merge_only')},
                          listed_paths={crates_path},
                          working_texts={'Cargo.lock': merge_only_lock,
                                         crates_path: _crates(KERNEL_ENTROPY)})
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path], git=git)
        expect('evidence refuses a crate only in the merge-base list without results',
               code == 1 and 'merge_only' in err)

        git = _FixtureGit(lock_changed=True, fail={'show'},
                          show_texts={('mb', 'Cargo.lock'): old_lock},
                          working_texts={'Cargo.lock': new_lock})
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path], git=git)
        expect('evidence fails on a failed git read naming the path',
               code == 1 and 'Cargo.lock' in err)

        git = _FixtureGit(lock_changed=False, listed_paths=set(), fail={'working_tree'})
        code, out, err = _capture(
            ['evidence', '--base', 'origin/main', '--kernel-crates', crates_path], git=git)
        expect('evidence fails on an unreadable working-tree list naming the path',
               code == 1 and crates_path in err)

        code, out, err = _capture(['evidence'], git=_FixtureGit())
        expect('evidence without --base exits 2', code == 2)

    if failures:
        for failure in failures:
            print(f'kernel_dependency_update selftest FAILED: {failure}', file=sys.stderr)
        return 1
    print('kernel_dependency_update selftest: ok')
    return 0


if __name__ == '__main__':
    sys.exit(main())
