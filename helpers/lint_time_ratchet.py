"""The lint-time ratchet: a ceiling on the CPU seconds of `script/lint --no-cargo`.

`script/lint --no-cargo` is the full set of lint checks that do not run cargo. The run's last line
prints its total as `lint: <w> s wall, <s> s of sections added up, <c> s CPU, up to <n> at once`,
the sum of each section's user and system seconds (`lint-section-cpu`). This helper holds that CPU
total under `CEILING_CPU_SECONDS` on `CEILING_HOST`, warns when it reaches `WARN_FRACTION` of the
ceiling, refuses a branch that raises the ceiling over its merge base, and lowers the ceiling with
`--bank`.

    python3 helpers/lint_time_ratchet.py --check <seconds>  # what helpers/lint-sections.sh runs
    python3 helpers/lint_time_ratchet.py --bank <seconds>   # lower the ceiling to the padded total
    python3 helpers/lint_time_ratchet.py --selftest         # the cases, as fixtures

**The measure is CPU seconds, not wall seconds.** On 2026-12-25 (UTC) two `--no-cargo` runs of the
same tree on a loaded 80-core host took 130 s and 138 s wall while their CPU totals were 836 s and
873 s: wall moves with other lanes' load, and CPU seconds measure the work. The lane that set the
ceiling measured five `--no-cargo` runs on 2026-12-26 (UTC): cold 131 s wall and 823 s CPU, warm
127 s wall and 798 s CPU, warm with `NIFE_LINT_JOBS=16` 98 s wall and 810 s CPU, warm 133 s wall and
844 s CPU, and a loaded warm run 395 s wall and 1105 s CPU. The four runs without added load
spread from 798 s to 844 s CPU (5.8%), and the loaded run exceeded the fastest by 38.5%.

**CPU seconds also rise with host load.** The loaded run above shows it: it cost 1105 s CPU against
798 s for the fastest idle run, so `--bank` takes the slowest total of a set of runs that includes
a loaded run and never one idle total.

**The ceiling.** `CEILING_CPU_SECONDS = 1330` is `ceil(1105 * 1.20 / 10) * 10`, the slowest total
of all five runs, loaded included, with 20% headroom (`HEADROOM = 1.20`), rounded up to a multiple
of 10. `CEILING_HOST = "anvil"` is the host the ceiling was measured on. Every measured total sits
strictly below the ceiling.

**The host rule.** On every host `--check` prints
`lint-time: <now> s CPU against a ceiling of <ceiling> s (<pct>%)` to stdout. Only on `CEILING_HOST`
does it enforce the ceiling: a total above the ceiling prints
`lint-time: <now> s CPU is over the ceiling of <ceiling> s; CPU seconds rise with host load, so run
it again when the host is less loaded, and cut the cost if it is still over` to stderr and exits 1,
and a total at or above
`CEILING_CPU_SECONDS * WARN_FRACTION` prints `warning: the --no-cargo total is near its ceiling`
to stderr and passes. A host with another name, or a renamed host, prints only its line and exits 0
with nothing on stderr.

**The merge-base rule.** Also only on `CEILING_HOST`, `--check` reads `CEILING_CPU_SECONDS` from
`git show <base>:helpers/lint_time_ratchet.py`, where `<base>` is `git merge-base HEAD origin/main`
in the current directory. It skips when there is no merge base, when the base is HEAD, when the file
is missing at the base, or when the file has no `CEILING_CPU_SECONDS` line. When the base's value
is lower than this tree's, it prints
`lint-time: the ceiling only falls: helpers/lint_time_ratchet.py at origin/main has
CEILING_CPU_SECONDS = <base>, lower than this tree's <ceiling>; a branch cannot raise it` to stderr
and exits 1. A lane that lowers the ceiling leaves the base higher and passes. An over-ceiling
failure and a merge-base failure both print when both hold.

**`--bank`.** `python3 helpers/lint_time_ratchet.py --bank <seconds>` computes
`new = math.ceil(seconds * HEADROOM / 10) * 10`. When `new < CEILING_CPU_SECONDS`, it replaces the
`CEILING_CPU_SECONDS` line of this file with the new value and prints `lint-time: ceiling now <new>
s` to stdout; otherwise it leaves the file alone and prints `lint-time: ceiling stays
<CEILING_CPU_SECONDS> s`. It never raises the ceiling and exits 0.

**The selftest.** `--selftest` runs eight cases through temporary copies of this file, cleaning
them up, and prints `lint-time selftest: 8 cases` on success. Any other arguments print
`usage: lint_time_ratchet.py --check <seconds> | --bank <seconds> | --selftest` to stderr and
exit 2.

BUGS:
- The ceiling is enforced only on `CEILING_HOST`, so a host with another name, or a renamed host,
  only prints its line.
- CI's `lint` job runs `script/lint` in mode `all`, which does not check the ceiling, and a marker
  from an `all` run skips the check.
- The branch raising check compares only this helper file's `CEILING_CPU_SECONDS` at
  `git merge-base HEAD origin/main`.
- Growth hidden by the loaded margin on an idle host is not caught.
- A new check that does not fit under the ceiling must be paid for by cutting cost elsewhere.
- A branch that changes `CEILING_HOST` is not checked, so review holds that.

Name: provisional. Minted 2026-12-26 (UTC) by lane `milestone/980-lint-time-ceiling`, a helper
under `helpers/`, which `script/names` leaves out of its own scope.
"""

import math
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

CEILING_CPU_SECONDS = 1330
CEILING_HOST = "anvil"
HEADROOM = 1.20
WARN_FRACTION = 0.90

CEILING_LINE = re.compile(r'^CEILING_CPU_SECONDS = ([0-9]+)$', re.M)
CEILING_REPLACE = re.compile(r'(?m)^CEILING_CPU_SECONDS = [0-9]+$')
HOST_LINE = re.compile(r'(?m)^CEILING_HOST = .*$')
SELF = 'helpers/lint_time_ratchet.py'
USAGE = 'usage: lint_time_ratchet.py --check <seconds> | --bank <seconds> | --selftest'
OVER_LINE = ('lint-time: {now:g} s CPU is over the ceiling of {ceiling} s; CPU seconds rise with '
             'host load, so run it again when the host is less loaded, and cut the cost if it is '
             'still over')
RAISE_LINE = ('lint-time: the ceiling only falls: {self} at origin/main has CEILING_CPU_SECONDS = '
              '{base}, lower than this tree\'s {ceiling}; a branch cannot raise it')


def clean_env():
    """The current environment without inherited GIT_* variables."""
    return {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}


def git(*args):
    """Run git with the identities and hook settings of a throwaway repository."""
    return subprocess.run(
        ('git', '-c', 'user.name=selftest', '-c', 'user.email=selftest@invalid',
         '-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null') + args,
        capture_output=True, text=True, env=clean_env())


def check(seconds):
    """Judge one `--no-cargo` CPU total, and the merge base's ceiling. Returns the exit status."""
    now = float(seconds)
    host = socket.gethostname()
    pct = 100.0 * now / CEILING_CPU_SECONDS
    print(f'lint-time: {now:g} s CPU against a ceiling of {CEILING_CPU_SECONDS} s ({pct:.0f}%)')
    if host != CEILING_HOST:
        return 0
    failure = 0
    if now > CEILING_CPU_SECONDS:
        print(OVER_LINE.format(now=now, ceiling=CEILING_CPU_SECONDS), file=sys.stderr)
        failure = 1
    elif now >= CEILING_CPU_SECONDS * WARN_FRACTION:
        print('warning: the --no-cargo total is near its ceiling', file=sys.stderr)
    base_run = git('merge-base', 'HEAD', 'origin/main')
    base = base_run.stdout.strip() if base_run.returncode == 0 else ''
    if base:
        head = git('rev-parse', 'HEAD')
        if not (head.returncode == 0 and head.stdout.strip() == base):
            shown = git('show', f'{base}:{SELF}')
            match = CEILING_LINE.search(shown.stdout) if shown.returncode == 0 else None
            if match and int(match.group(1)) < CEILING_CPU_SECONDS:
                print(RAISE_LINE.format(self=SELF, base=match.group(1),
                                        ceiling=CEILING_CPU_SECONDS), file=sys.stderr)
                failure = 1
    return failure


def bank(seconds):
    """Lower CEILING_CPU_SECONDS to the padded value when that is lower, and never raise it."""
    new = math.ceil(float(seconds) * HEADROOM / 10) * 10
    if new < CEILING_CPU_SECONDS:
        path = os.path.abspath(__file__)
        with open(path, encoding='utf-8') as f:
            text = f.read()
        text = CEILING_REPLACE.sub(f'CEILING_CPU_SECONDS = {new}', text, count=1)
        with open(path, 'w', encoding='utf-8') as f:
            f.write(text)
        print(f'lint-time: ceiling now {new} s')
    else:
        print(f'lint-time: ceiling stays {CEILING_CPU_SECONDS} s')
    return 0


def with_constants(template, host, ceiling):
    """A copy of the helper text with CEILING_HOST and CEILING_CPU_SECONDS set."""
    text = HOST_LINE.sub(f'CEILING_HOST = {host!r}', template, count=1)
    return CEILING_REPLACE.sub(f'CEILING_CPU_SECONDS = {ceiling}', text, count=1)


def ceiling_of(path):
    """The CEILING_CPU_SECONDS integer in the helper file at path."""
    with open(path, encoding='utf-8') as f:
        match = CEILING_LINE.search(f.read())
    return int(match.group(1)) if match else None


def selftest():
    """The eight cases, through temporary copies of this file."""
    template_path = os.path.abspath(__file__)
    with open(template_path, encoding='utf-8') as f:
        template = f.read()
    host = socket.gethostname()
    other_host = host + '.invalid'
    work = tempfile.mkdtemp(prefix='lint-time-selftest.')
    failed = []
    try:
        def run_case(name, copy_text, args, want_rc, want_stdout, want_stderr, check_file=None):
            case_dir = tempfile.mkdtemp(dir=work)
            script = os.path.join(case_dir, 'lint_time_ratchet.py')
            with open(script, 'w', encoding='utf-8') as f:
                f.write(copy_text)
            result = subprocess.run([sys.executable, script] + args, cwd=case_dir,
                                    capture_output=True, text=True, env=clean_env())
            ok = result.returncode == want_rc
            if want_stdout is not None and result.stdout != want_stdout:
                ok = False
            if want_stderr is not None and result.stderr != want_stderr:
                ok = False
            if check_file is not None and not check_file(script, result):
                ok = False
            if not ok:
                failed.append(name)
            return result

        # 1. under ceiling passes quiet.
        run_case('under ceiling passes quiet', with_constants(template, host, 1000),
                 ['--check', '800'], 0,
                 'lint-time: 800 s CPU against a ceiling of 1000 s (80%)\n', '')

        # 2. at 90% warns and passes.
        def case2_check(script, result):
            return '(90%)' in result.stdout
        run_case('at 90% warns and passes', with_constants(template, host, 1000),
                 ['--check', '900'], 0, None,
                 'warning: the --no-cargo total is near its ceiling\n', case2_check)

        # 3. over ceiling fails, and the ceiling itself warns and passes.
        def case3_check(script, result):
            at_ceiling = subprocess.run([sys.executable, script, '--check', '1000'],
                                        cwd=os.path.dirname(script), capture_output=True, text=True,
                                        env=clean_env())
            return ('1001' in result.stderr and '1000' in result.stderr
                    and 'host load' in result.stderr
                    and at_ceiling.returncode == 0
                    and at_ceiling.stderr == 'warning: the --no-cargo total is near its ceiling\n')
        run_case('over ceiling fails', with_constants(template, host, 1000),
                 ['--check', '1001'], 1, None, None, case3_check)

        # 4. a branch raising CEILING_CPU_SECONDS over its merge base fails.
        def repo_case(base_ceiling, current_ceiling):
            repo = tempfile.mkdtemp(dir=work)
            git('init', '-q', repo)
            helpers_dir = os.path.join(repo, 'helpers')
            os.makedirs(helpers_dir)
            path = os.path.join(helpers_dir, 'lint_time_ratchet.py')
            with open(path, 'w', encoding='utf-8') as f:
                f.write(with_constants(template, host, base_ceiling))
            git('-C', repo, 'add', SELF)
            git('-C', repo, 'commit', '-q', '-m', 'base')
            base_sha = git('-C', repo, 'rev-parse', 'HEAD').stdout.strip()
            git('-C', repo, 'update-ref', 'refs/remotes/origin/main', base_sha)
            with open(path, 'w', encoding='utf-8') as f:
                f.write(with_constants(template, host, current_ceiling))
            git('-C', repo, 'add', SELF)
            git('-C', repo, 'commit', '-q', '-m', 'current')
            result = subprocess.run([sys.executable, path, '--check', '500'], cwd=repo,
                                    capture_output=True, text=True, env=clean_env())
            return result

        result4 = repo_case(1000, 1100)
        if not (result4.returncode == 1 and 'the ceiling only falls' in result4.stderr):
            failed.append('a branch raising CEILING_CPU_SECONDS over its merge base fails')

        # 5. a lowered ceiling passes.
        result5 = repo_case(1100, 1000)
        if not (result5.returncode == 0 and result5.stderr == ''):
            failed.append('a lowered ceiling passes')

        # 6. a host other than CEILING_HOST passes quiet.
        def case6_check(script, result):
            return 'lint-time: 2000 s CPU against a ceiling of 1000 s' in result.stdout
        run_case('a host other than CEILING_HOST passes quiet',
                 with_constants(template, other_host, 1000),
                 ['--check', '2000'], 0, None, '', case6_check)

        # 7. --bank lowers to the padded value.
        def case7_check(script, result):
            return ('lint-time: ceiling now 960 s\n' in result.stdout
                    and ceiling_of(script) == 960)
        run_case('--bank lowers to the padded value', with_constants(template, host, 1050),
                 ['--bank', '800'], 0, None, '', case7_check)

        # 8. --bank refuses to raise.
        def case8_check(script, result):
            return ('lint-time: ceiling stays 960 s\n' in result.stdout
                    and ceiling_of(script) == 960)
        run_case('--bank refuses to raise', with_constants(template, host, 960),
                 ['--bank', '900'], 0, None, '', case8_check)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    if failed:
        for name in failed:
            print(f'lint-time selftest: {name}', file=sys.stderr)
        return 1
    print('lint-time selftest: 8 cases')
    return 0


def main(argv):
    if argv == ['--selftest']:
        return selftest()
    if len(argv) == 2 and argv[0] in ('--check', '--bank'):
        try:
            float(argv[1])
        except ValueError:
            print(USAGE, file=sys.stderr)
            return 2
        if argv[0] == '--check':
            return check(argv[1])
        return bank(argv[1])
    print(USAGE, file=sys.stderr)
    return 2


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
