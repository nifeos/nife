#!/usr/bin/env python3
"""The falsification gate: every proof harness carries a patch or a reason, and each patch turns
its harness red at its own assertion.

    python3 falsify.py [--manifest-path Cargo.toml] [--check] [--loom] [--limit 900]
    python3 falsify.py --plan PER_SHARD     # the Kani shard count for proofs.yml's matrix
    python3 falsify.py --shard K/N          # replay Kani shard K of N only
    python3 falsify.py --architecture riscv64 --cargo-kani /path/to/cargo-kani   # a foreign run
    python3 falsify.py --record <harness>   # write a patch's Region: headers from the source

This is nife's falsification sweep reduced to what a standalone crate carries. Kani harnesses
only: a crate has no kernel tests or swish checks, and a host-test harness cites its patch the way
its nife original does when one exists.

It is written for a Linux host. The process listing, the session kill and the `patch` check read
Linux `ps`, Linux signals and GNU patch, and a non-Linux host runs it in the container that the
`Dockerfile` at the repository root builds, which `helpers/requires_linux.sh` names when it refuses
one.

A record is in the `///` run above `#[kani::proof]`, and may follow doc prose: the reader steps
up over attribute lines (`#[...]`), then over the run, and the record is the first line of the run
that starts `Falsification:` and every line after it, joined with one space. A run with no such
line has no record. The record's first line is

    /// Falsification: replayable `falsifications/<module.path>.<harness>.patch`

or, for a harness with more than one scenario, a comma-separated list of patches on that one
record:

    /// Falsification: replayable `falsifications/<module.path>.<harness>.patch`, `falsifications/<module.path>.<harness>.<scenario>.patch`

or

    /// Falsification: unfalsifiable, followed by at least a 200-character reason.

One record per harness holds: the list goes on the one `Falsification:` line, never on a second
`Falsification:` line, and may wrap onto the next `///` line only after a comma. Only the
comma-separated list right after the state word names patches; prose after it and a second
`Falsification:` line name none. Each patch in a list is applied and replayed alone, and each must
turn the one harness red; the replay's red or failure line names the patch, so it still says which
defect it caught. `--check` is form only: every harness carries a record, a record names no
patch more than once, every `falsifications/*.patch` file is named by a replayable record (a file
no record names fails, naming the file; there is no baseline), each named patch exists, contains
a unified diff, applies with `git apply --check -p1`, and an `unfalsifiable` reason is long enough
to be a reason. This is the half nife runs in its lint, and the half that never needs Kani.

A patch is anchored on the text it replaces, not its line number. Each hunk of a recorded patch
carries one line in its prose head, the text before its first `diff --git `, `--- ` or `@@ ` line,
beside `Architecture:`:

    Region: <hunk> <path> <item> sha256:<64 lowercase hex digits>

`<hunk>` is the hunk's number in the patch, 1-based in file order. `<path>` is crate-relative as
the hunk's `+++ b/<path>` line names it. `<item>` is the innermost item whose body holds the hunk's
first removed line (`sd_power_up`, `Host::new`, `read::block`), or `-` when it sits outside every
item. The digest is SHA-256 (Secure Hash Algorithm 256) over the hunk's pre-image: its context and
removed lines, in file order, each terminated by one LF. The recorder and the finder share
`region_digest`, so they cannot disagree about the bytes.

The check finds that region inside the named item. A hunk whose region is at its recorded line is
accepted silently. One that has moved, whole and unchanged, is accepted and prints one notice naming
the line and the distance. One whose text changed is refused, even when it would still apply, and
the refusal names the region. A patch with no `Region:` line is held to its line numbers exactly as
before, and warns. `--record` is the only writer of a header: it derives the patch from the source,
repairs the hunk numbers, and stores nothing until the candidate has no region finding, applies with
`git apply --check`, and, unless `--no-replay`, turns its harness or loom model red. A replay that
does not is refused with the reason in parentheses after the refusal message: the loom detail from
`loom_verdict`, or for Kani the timeout, the missing verdict line, the surviving harness or the
count of harnesses that ran. With `--loom` it replays the loom model with `RUSTFLAGS="--cfg loom -D
warnings" cargo test --release --lib <module path>::<model> -- --exact` and reads the `loom_verdict`
verdict, as the `--loom` replay does; without it the Kani replay and its `VERDICT` judge the run. A
move-only weakening, whose removed and added lines are equal but whose post-image differs from its
pre-image, is recorded like any other hunk: its `Region:` line digests the moved span's pre-image. A
hunk whose post-image equals its pre-image weakens nothing and is refused. proofs.yml's
`require-falsification-regions` input makes a missing or changed region fail. `--record` writes the
record's single patch; a record naming a list needs `--write PATH`.


Without `--check` the patches replay: each patch a record names is applied alone, its harness runs
alone, and the run must FAIL. Every patch in a list must turn the one harness red, so a list where
one patch turns it red and another survives, errors or fails to apply fails the record. The verdict
comes from Kani's own summary line, `N successfully verified harnesses, M failures, T total`: the
patch did its work only when exactly one harness ran and it failed. A harness that still passes
with its patch applied is a survivor, and survivors fail this gate; a run whose summary cannot be
parsed is an error, which is neither red nor a survivor and also fails. A patch that no longer
applies is a failure, never a skip: a stale patch is a record that lies.

Each harness replays in its own Cargo target. `cargo metadata` gives the package's library and
binary targets (`crate_targets`); a harness's module path is computed from its target's root, so a
binary's `src/console.rs` contributes no segment and `src/a.rs` under a library contributes `a`. A
package of more than one library or binary target replays each harness with `--lib` or `--bin
<name>` before `--harness`, so two binaries that hold a harness of one name are not ambiguous; a
package of one target runs `cargo kani --harness <qualified> --exact` as before. The proving step
(`kani_shards.py`) does not yet choose a target, so it does not take such a package.

A replay runs under `run_bounded`, which starts it in its own session and, past `--limit`, sends
SIGTERM to every process in that session, then SIGKILL 10 s later, so `cbmc` does not outlive the
replay, nor does a descendant that moved to another process group. A descendant that started its
own session is not killed; if it holds the output, the read stops DRAIN_SECONDS (5 s) after the
kill. A timeout still fails the record.

A harness only some hosts compile is declared in its patch's prose head, the text before the first
`diff --git `, `--- ` or `@@ ` line, by one line `Architecture: aarch64` or
`Architecture: aarch64, x86_64` naming architectures from `ARCHITECTURES` (aarch64, riscv64,
x86_64). `--check` fails on a line that is malformed, repeated or names another architecture. When
a replay gets no verdict line, Kani says
`Failed to match the following harness`, the patch declares architectures and this host is not one
of them, the verdict is `hostless` and is not a failure; every other case keeps its verdict. Every
patch in one record declares the same `Architecture:` set; `--check` fails when two differ.

A foreign run replays for an architecture other than the host's, `--architecture ARCH` (one of
`ARCHITECTURES`, default the host's). Stock Kani compiles for the host it runs on, and cargo finds
a stock `cargo-kani` in `$CARGO_HOME/bin` before `PATH`, so a caller with its own Kani build (one
that takes `--target`) passes two options: `--architecture`, which adds `--target <triple> -Z
unstable-options` after `--lib`/`--bin` and before `--harness` (the triple is in `TARGET_TRIPLES`),
and `--cargo-kani PATH`, the launcher run in place of `cargo kani` and called as `PATH <args>` with
no `kani` word. `PATH --version` must exit 0 before any replay, or the run exits 1 rather than fall
back to stock Kani. A foreign run replays only the replayable records whose patch declares that
architecture and counts the rest in one line, for a host run to replay; `--plan` and `--shard`
count and split the selected records only, and the form check reads every record. A foreign
replay that reports a verdict must also have written Kani output for the triple: after the run
`<target_directory>/kani/<triple>/` must hold a `*.symtab.out` newer than the replay's start, or the
record fails, since a Kani that ignored `--target` would have compiled for the host. A host run's
argv and verdicts are unchanged. crate-workflows' own workflows never pass `--architecture`.

Kani flags such as `-Z stubbing` or `--ignore-global-asm` are not passed here. A crate that needs
one sets it in its own manifest, `[package.metadata.kani]` `flags` and `unstable`, and both this
replay (which runs `cargo kani` in the crate's directory) and `cargo kani` itself read it there. A
harness's own `#[kani::stub]` attributes are the per-proof part; the table enables them.

`--loom` reads loom models instead, for the loom job. A loom model is a `#[test]` whose body names
`loom::model`. Its record is opt-in: a model with no `Falsification:` line above it (attributes
such as `#[should_panic]` may sit between) is not counted, and a crate whose models carry none has
nothing to falsify. A record has the same form and the same `--check`, list form included. The
replay applies each patch a record names alone, runs that one model with `RUSTFLAGS="--cfg loom -D
warnings" cargo test --release --lib <module path>::<model> -- --exact`, and reads cargo's summary:
the patch did its work only when exactly one test ran and it failed (`running 1 test`,
`test result: FAILED. 0 passed; 1 failed`). Every patch must fail that one model. A model that
still passes is a survivor, and a run that selects no test or several is an error.

`--plan PER_SHARD` prints how many shards the Kani replays take: the replayable records divided
by PER_SHARD, rounded up, and 0 when there is none. `--shard K/N` replays only shard K (counted
from 0) of N and skips the form check, which proofs.yml runs once in its plan job. A record's shard
is its position among the replayable records, in file order, modulo N: round-robin, so harnesses
that sit together in one file, and are often slow together, land on different shards. N above the
replayable records is an error before any replay, since some shard would hold none and the count
and the records disagree. Neither takes
`--loom`: the loom job replays its few models in one run.

Exit 0 only when every record holds. Name: provisional, from milestone 887's lane; `--loom` is
provisional too.
"""

import argparse
import hashlib
import json
import os
import platform
import re
import signal
import subprocess
import sys
import time
from pathlib import Path

STATES = ('replayable', 'unfalsifiable')
REASON_MIN = 200
VERDICT = re.compile(r'(\d+) successfully verified harnesses, (\d+) failures, (\d+) total')
ATTR = '#[kani::proof]'
CONVENTIONAL = re.compile(r'^falsifications/[\w.]+\.patch$')
ARCHITECTURES = ('aarch64', 'riscv64', 'x86_64')
TARGET_TRIPLES = {'aarch64': 'aarch64-unknown-linux-gnu', 'riscv64': 'riscv64gc-unknown-linux-gnu',
                  'x86_64': 'x86_64-unknown-linux-gnu'}
HOST_LAUNCHER = ('cargo', 'kani')
ARCH_DECL = re.compile(r'^Architecture:[ \t]*(\w+(?:[ \t]*,[ \t]*\w+)*)[ \t]*$')
NOT_COMPILED = 'Failed to match the following harness'
DRAIN_SECONDS = 5


def patch_architectures(text):
    """The architectures a patch declares in its prose head (the text before its first
    `diff --git `, `--- ` or `@@ ` line), as a tuple; None when the head has no line starting
    `Architecture:`.

    The line is `Architecture: aarch64` or `Architecture: aarch64, x86_64`, one line only, every
    name in ARCHITECTURES. Anything else raises ValueError naming the line.
    """
    head = patch_head(text)
    declared = [l for l in head if l.startswith('Architecture:')]
    if not declared:
        return None
    if len(declared) > 1:
        raise ValueError(f'the patch head has {len(declared)} Architecture: lines ({declared[1]!r} '
                         f'is the second); want exactly one')
    hit = ARCH_DECL.match(declared[0])
    if hit is None:
        raise ValueError(f'the Architecture: line {declared[0]!r} is not a comma-separated list of '
                         f'names from {", ".join(ARCHITECTURES)}')
    names = tuple(n.strip() for n in hit.group(1).split(','))
    unknown = [n for n in names if n not in ARCHITECTURES]
    if unknown:
        raise ValueError(f'the Architecture: line {declared[0]!r} names {", ".join(unknown)}, '
                         f'which is not one of {", ".join(ARCHITECTURES)}')
    return names


def host_architecture():
    """This host's architecture in the names ARCHITECTURES uses."""
    machine = platform.machine().lower()
    return {'arm64': 'aarch64', 'amd64': 'x86_64'}.get(machine, machine)


def git_apply(root, patch_rel, mode):
    """git apply a crate-relative patch.

    `git apply` run inside a subdirectory SILENTLY IGNORES patches whose paths resolve outside
    that subdirectory (exit 0, "0 files changed"), so a patch for `src/lib.rs` applied from a
    crate that is not the repository root would do nothing and call it success. The apply goes
    through the repository root with `--directory=<crate prefix>` instead, which is also why the
    form check's `--check` cannot lie the same way.
    """
    prefix = subprocess.run(['git', 'rev-parse', '--show-prefix'], cwd=root,
                            capture_output=True, text=True).stdout.strip()
    args = ['git']
    if prefix:
        args += ['-C', subprocess.run(['git', 'rev-parse', '--show-toplevel'], cwd=root,
                                      capture_output=True, text=True).stdout.strip()]
        args += ['apply', f'--directory={prefix.rstrip("/")}']
    else:
        args += ['apply']
    args += ([mode] if mode else []) + ['-p1', str(patch_rel) if not prefix else str(Path(root) / patch_rel)]
    return subprocess.run(args, capture_output=True, text=True, cwd=str(root))


HUNK_SHIFT_ANY = re.compile(r'^Hunk #(\d+) succeeded at (\d+) \(([^)]*)\)')


def exact_findings(root, patch_rel):
    """Why the patch does not apply exactly, as a list of sentences; empty when it does.

    `patch --dry-run --fuzz=0` prints `Hunk #N succeeded at L (offset M lines)` for a hunk found
    away from its recorded line, and fails a hunk whose context differs at all. A missing `patch`
    is one finding, never a pass. This is GNU patch, as a Linux host has it, and `--verbose` is
    passed so the offset line is printed whatever a version prints by default.
    """
    try:
        r = subprocess.run(['patch', '-p1', '--dry-run', '--fuzz=0', '--verbose',
                            '--no-backup-if-mismatch',
                            '-d', str(root), '-i', str((Path(root) / patch_rel).resolve())],
                           capture_output=True, text=True)
    except FileNotFoundError:
        return ['`patch` is not installed, so the patch cannot be checked for exactness']
    out = r.stdout + r.stderr
    shifted = [m for m in map(HUNK_SHIFT_ANY.match, out.splitlines()) if m]
    found = [f'hunk #{m.group(1)} applies only at line {m.group(2)} ({m.group(3)})' for m in shifted]
    if r.returncode != 0:
        failed = [l for l in out.splitlines() if 'FAILED' in l or 'malformed' in l or "can't find" in l]
        found.append('does not apply with no fuzz' + (': ' + '; '.join(failed[:3]) if failed else ''))
    return found


REGION_DECL = re.compile(r'^Region:[ \t]+(\d+)[ \t]+(\S+)[ \t]+(\S+)[ \t]+sha256:([0-9a-f]{64})[ \t]*$')
HUNK_HEAD = re.compile(r'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@')


def region_digest(lines):
    """The lowercase SHA-256 (Secure Hash Algorithm 256) digest of a region: its lines in file
    order, each terminated by one LF. The recorder and the finder both call this, so a trailing
    newline or a final line without one cannot make them disagree."""
    return hashlib.sha256(('\n'.join(lines) + '\n').encode('utf-8')).hexdigest()


def patch_head(text):
    """The patch's prose head: its lines before the first `diff --git `, `--- ` or `@@ ` line."""
    out = []
    for line in text.splitlines():
        if line.startswith(('diff --git ', '--- ', '@@ ')):
            break
        out.append(line)
    return out


def patch_sections(text):
    """[(target_path, [(header, body_lines)])] for each `diff --git ` section. The path is from
    the section's `+++ b/<path>` line, or None when it names none; each hunk is its `@@` line and
    the lines after it."""
    lines = text.splitlines()
    sections = []
    i = 0
    while i < len(lines):
        if not lines[i].startswith('diff --git '):
            i += 1
            continue
        path, hunks = None, []
        j = i + 1
        while j < len(lines) and not lines[j].startswith('diff --git '):
            line = lines[j]
            if line.startswith('+++ '):
                target = line[4:].strip()
                path = target[2:] if target.startswith('b/') else target
            elif line.startswith('@@ '):
                k = j + 1
                body = []
                while k < len(lines) and not lines[k].startswith(('@@ ', 'diff --git ')):
                    body.append(lines[k])
                    k += 1
                hunks.append((line, body))
                j = k
                continue
            j += 1
        sections.append((path, hunks))
        i = j
    return sections


def hunk_pre_image(body):
    """(pre_image, removed_offsets, added) for a hunk body. The pre-image is its context and
    removed lines with the first character removed; removed_offsets indexes the removed lines
    inside it."""
    pre, removed, added = [], [], []
    for raw in body:
        if raw == '\\ No newline at end of file' or raw.startswith(('--- ', '+++ ')):
            continue
        if raw.startswith(' '):
            pre.append(raw[1:])
        elif raw.startswith('-'):
            removed.append(len(pre))
            pre.append(raw[1:])
        elif raw.startswith('+'):
            added.append(raw[1:])
    return pre, removed, added


def region_declarations(text):
    """({hunk: (path, item, digest)}, findings) from the patch's prose head.

    One finding for each head line beginning `Region:` that does not match the grammar, one for a
    repeated hunk number, and one for a hunk number no hunk carries.
    """
    declared, findings, seen = {}, [], set()
    total = sum(1 for line in text.splitlines() if line.startswith('@@ '))
    for line in patch_head(text):
        if not line.startswith('Region:'):
            continue
        hit = REGION_DECL.match(line)
        if hit is None:
            findings.append(f'the Region: line {line!r} is not `Region: <hunk> <path> <item> '
                            f'sha256:<64 lowercase hex digits>`')
            continue
        n, path, item, digest = int(hit.group(1)), hit.group(2), hit.group(3), hit.group(4)
        if n in seen:
            findings.append(f'the Region: line {line!r} repeats hunk {n}')
            continue
        seen.add(n)
        if n < 1 or n > total:
            findings.append(f'the Region: line {line!r} names hunk {n}, and the patch has '
                            f'{total} hunk(s)')
            continue
        declared[n] = (path, item, digest)
    return declared, findings


ITEM_LINE = re.compile(
    r'^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?(?:default[ \t]+)?(?:unsafe[ \t]+)?(?:async[ \t]+)?'
    r'(const[ \t]+fn|fn|struct|enum|trait|union|type|const|static|mod|impl)\b')


def _line_offsets(lines):
    offsets = [0]
    for line in lines:
        offsets.append(offsets[-1] + len(line) + 1)
    return offsets


def _line_of(offsets, pos):
    lo, hi = 0, len(offsets) - 1
    while lo < hi:
        mid = (lo + hi + 1) // 2
        if offsets[mid] <= pos:
            lo = mid
        else:
            hi = mid - 1
    return lo


def _matching_brace(code, start):
    """(open_index, close_index) of the first brace-block at or after start, or None."""
    i = code.find('{', start)
    if i < 0:
        return None
    depth = 0
    for j in range(i, len(code)):
        if code[j] == '{':
            depth += 1
        elif code[j] == '}':
            depth -= 1
            if depth == 0:
                return i, j
    return None


def _item_name(line):
    """(keyword, base_name) for an item declaration line, or None. An impl's name is its type."""
    hit = ITEM_LINE.match(line)
    if hit is None:
        return None
    keyword = 'fn' if hit.group(1) == 'const fn' else hit.group(1)
    rest = line[hit.end():]
    if keyword == 'impl':
        rest = re.sub(r'^\s*<[^>]*>', '', rest)
        rest = re.split(r'\bwhere\b', rest)[0]
        if ' for ' in rest:
            rest = rest.split(' for ', 1)[1]
        m = re.match(r'\s*([A-Za-z_]\w*(?:::\w+)*)', rest)
        return keyword, (m.group(1) if m else None)
    m = re.match(r'\s+([A-Za-z_]\w*)', rest)
    return keyword, (m.group(1) if m else None)


def enclosing_items(text):
    """[(qualified_name, first_line, last_line)] for every item in the file, 1-based inclusive.

    An item is a line starting, after spaces or tabs, with `fn`, `struct`, `enum`, `trait`,
    `union`, `type`, `const`, `static`, `mod` or `impl`. Its span runs from that line to the
    closing brace of the block it opens. A line outside those keywords that opens a brace pushes
    nothing, so a macro body or an `if` is never an item.
    """
    code = blank_non_code(text)
    lines = text.splitlines()
    offsets = _line_offsets(lines)
    raw = []
    for n, line in enumerate(lines):
        got = _item_name(code[offsets[n]:offsets[n] + len(line)])
        if got is None:
            continue
        keyword, base = got
        if not base:
            continue
        block = _matching_brace(code, offsets[n])
        if block is None:
            raw.append([keyword, base, n + 1, n + 1])
            continue
        open_at, close_at = block
        if keyword not in ('impl',):
            semi = code.find(';', offsets[n], open_at)
            if semi >= 0:
                raw.append([keyword, base, n + 1, n + 1])
                continue
        raw.append([keyword, base, n + 1, _line_of(offsets, close_at) + 1])
    out = []
    for n, (keyword, base, first, last) in enumerate(raw):
        outer = [r for r in raw if r[2] < first <= r[3] and r is not raw[n]]
        outer.sort(key=lambda r: r[2])
        name = '::'.join([r[1] for r in outer] + [base])
        out.append((name, first, last))
    return out


def item_span(lines, name):
    """(first_line, last_line) of the item named name, 1-based inclusive, or None."""
    for item, first, last in enclosing_items('\n'.join(lines)):
        if item == name:
            return first, last
    return None


def item_at(text, line):
    """The qualified name of the innermost item whose span holds line (1-based), or None."""
    hits = [(first, last, name) for name, first, last in enclosing_items(text)
            if first <= line <= last]
    if not hits:
        return None
    hits.sort(key=lambda h: h[1] - h[0])
    return hits[0][2]


def _occurrences(haystack, needle):
    """Every index where needle occurs as a contiguous window of haystack."""
    if not needle or len(needle) > len(haystack):
        return []
    return [i for i in range(len(haystack) - len(needle) + 1)
            if haystack[i:i + len(needle)] == needle]


def _lines_phrase(numbers):
    numbers = [str(n) for n in numbers]
    if len(numbers) <= 1:
        return ', '.join(numbers)
    return ', '.join(numbers[:-1]) + ' and ' + numbers[-1]


def _count(n, noun):
    return f'{n} {noun}' if n == 1 else f'{n} {noun}s'


def region_findings(root, patch_rel, require_regions=False):
    """(findings, notices) for a patch that carries a `Region:` line, both lists of complete
    sentences. The findings are warnings or failures according to the crate's setting, which the
    caller applies; this function only decides what is true of the tree."""
    text = open(Path(root) / patch_rel, encoding='utf-8', newline='').read()
    declared, findings = region_declarations(text)
    notices = []
    n = 0
    for path, hunks in patch_sections(text):
        if path is None:
            findings.append(f'hunk {n + 1}: its header names no target file')
        for header, body in hunks:
            n += 1
            pre, removed, _added = hunk_pre_image(body)
            head = HUNK_HEAD.match(header)
            old_start = int(head.group(1)) if head else 1
            if n not in declared:
                if removed:
                    findings.append(f'hunk {n} of {path}: removes a line and has no Region: '
                                    f'line; the header was recorded for some hunks and not others')
                continue
            dpath, ditem, ddigest = declared[n]
            if path is not None and dpath != path:
                findings.append(f'hunk {n} of {path}: its Region: line names {dpath}, but the hunk '
                                f'edits {path}')
                continue
            if not removed:
                findings.append(f'hunk {n} of {path}: it adds lines and removes none, so it has no '
                                f'region to name; a Region: line for it was not recorded from a '
                                f'weakening')
                continue
            got = region_digest(pre)
            if got != ddigest:
                findings.append(f'hunk {n} of {path}: its Region: line records '
                                f'sha256:{ddigest[:12]}..., but the hunk\'s own text hashes to '
                                f'sha256:{got[:12]}...; the header was not recorded from this hunk')
                continue
            target = Path(root) / path
            if not target.is_file():
                findings.append(f'hunk {n} of {path}: it edits {path}, which is not in this crate')
                continue
            with open(target, encoding='utf-8', newline='') as f:
                file_text = f.read()
            file_lines = file_text.splitlines()
            first_removed = removed[0]
            all_hits = _occurrences(file_lines, pre)

            def inside(span, hit):
                line_no = hit + first_removed + 1
                return span[0] <= line_no <= span[1]

            if ditem == '-':
                at_record = [h for h in all_hits if h + 1 == old_start]
                if at_record:
                    continue
                if len(all_hits) == 1:
                    hit = all_hits[0]
                    notices.append(f'hunk {n} of {path} applies at line {hit + 1}, '
                                   f'{_count(abs(hit + 1 - old_start), "line")} from its recorded '
                                   f'{old_start}; its region is unchanged')
                elif all_hits:
                    findings.append(f'hunk {n} of {path}: the region occurs at lines '
                                    f'{_lines_phrase([h + 1 for h in all_hits])}, neither at its '
                                    f'recorded {old_start}; widen the hunk until its text occurs '
                                    f'once, then record it again')
                else:
                    findings.append(f'hunk {n} of {path}: the text has changed; no region of '
                                    f'{len(pre)} lines in the file hashes to '
                                    f'sha256:{ddigest[:12]}..., the record\'s digest. Re-cut the '
                                    f'weakening and record it again with falsify.py --record')
                continue
            span = item_span(file_lines, ditem)
            if span is None:
                if len(all_hits) == 1:
                    hit = all_hits[0]
                    other = item_at(file_text, hit + first_removed + 1) or '-'
                    notices.append(f'hunk {n} of {path}: the item {ditem} is no longer in the '
                                   f'file; its region is unchanged and sits at line {hit + 1} '
                                   f'inside {other}, which the header does not name. Record it '
                                   f'again to refresh the header')
                elif len(all_hits) > 1:
                    findings.append(f'hunk {n} of {path}: the item {ditem} is no longer in the '
                                    f'file, and its recorded text now occurs at lines '
                                    f'{_lines_phrase([h + 1 for h in all_hits])}; widen the hunk '
                                    f'until its text occurs once, then record it again')
                else:
                    findings.append(f'hunk {n} of {path}: the item {ditem} is no longer in the '
                                    f'file and no region of {len(pre)} lines hashes to '
                                    f'sha256:{ddigest[:12]}...; the code this patch weakens is '
                                    f'gone')
                continue
            hits = [h for h in all_hits if inside(span, h)]
            at_record = [h for h in all_hits if h + 1 == old_start]
            if at_record:
                continue
            if len(hits) == 1:
                hit = hits[0]
                notices.append(f'hunk {n} of {path} applies at line {hit + 1}, '
                               f'{_count(abs(hit + 1 - old_start), "line")} from its recorded '
                               f'{old_start}; its region inside {ditem} is unchanged')
                continue
            if len(hits) > 1:
                findings.append(f'hunk {n} of {path}: the region inside {ditem} occurs at lines '
                                f'{_lines_phrase([h + 1 for h in hits])}, neither at its recorded '
                                f'{old_start}; widen the hunk until its text occurs once inside '
                                f'that item, then record it again')
                continue
            # The text is gone from the item; the file may hold a copy elsewhere.
            if len(all_hits) == 1:
                hit = all_hits[0]
                other = item_at(file_text, hit + first_removed + 1) or '-'
                findings.append(f'hunk {n} of {path}: the text inside {ditem} has changed; the '
                                f'lines it replaces now occur only inside {other} at line '
                                f'{hit + 1}, which this patch was not cut against. Re-cut the '
                                f'weakening and record it again with falsify.py --record')
            elif not all_hits:
                findings.append(f'hunk {n} of {path}: the text inside {ditem} has changed; no '
                                f'region of {len(pre)} lines in the file hashes to '
                                f'sha256:{ddigest[:12]}..., the record\'s digest. Re-cut the '
                                f'weakening and record it again with falsify.py --record')
            else:
                findings.append(f'hunk {n} of {path}: the text inside {ditem} has changed; the '
                                f'lines it replaces now occur at lines '
                                f'{_lines_phrase([h + 1 for h in all_hits])}, none inside '
                                f'{ditem}. Re-cut the weakening and record it again with '
                                f'falsify.py --record')
    return findings, notices


def weakening_hunks(text):
    """(target_path, [(old_start_or_None, body)]) from a weakening as a unified diff.

    `diff --git` and `---`/`+++` lines are optional, and `@@` lines are optional but honored as a
    line hint. A `+++ ` line's path is cut at its first tab, where GNU `diff -u` writes a
    timestamp.
    """
    lines = text.splitlines()
    path = None
    for line in lines:
        if line.startswith('+++ '):
            target = line[4:].split('\t', 1)[0].strip()
            path = target[2:] if target.startswith('b/') else target
            break
    starts = [i for i, line in enumerate(lines) if line.startswith('@@ ')]
    hunks = []
    if starts:
        for idx, st in enumerate(starts):
            head = HUNK_HEAD.match(lines[st])
            old_start = int(head.group(1)) if head else None
            end = starts[idx + 1] if idx + 1 < len(starts) else len(lines)
            body = []
            for line in lines[st + 1:end]:
                if line.startswith('diff --git '):
                    break
                if line.startswith(('--- ', '+++ ')):
                    continue
                body.append(line)
            hunks.append((old_start, body))
    else:
        body = [line for line in lines
                if not line.startswith(('diff --git ', 'index ', '--- ', '+++ '))]
        while body and body[0] == '':
            body.pop(0)
        while body and body[-1] == '':
            body.pop()
        hunks.append((None, body))
    return path, hunks


def _range(start, count):
    return str(start) if count == 1 else f'{start},{count}'


def record(root, harness, patch_rel, weakening=None, dry_run=False, no_replay=False,
           out=None, err=None, loom=False):
    """Record a patch's Region: headers from the source. Returns an exit code.

    The only writer of a Region: line and a hunk header. It derives each hunk from the tree, refuses
    when the weakening is stale or ambiguous, and stores nothing until the candidate has no region
    finding, applies with `git apply --check`, and, unless `no_replay`, turns its harness or loom
    model red. A replay that does not turn it red is refused naming the reason. `loom` chooses the
    loom model reader and the loom replay, as `--loom` does; false replays the Kani harness. A text
    with no prose head of its own, such as a bare diff, keeps the head of the patch already stored
    at that path.
    """
    out = out or sys.stdout
    err = err or sys.stderr
    root = Path(root)
    patch_path = root / patch_rel
    stored = ''
    if patch_path.is_file():
        with open(patch_path, encoding='utf-8', newline='') as f:
            stored = f.read()
    text = weakening if weakening is not None else stored
    wpath, hunks = weakening_hunks(text)
    target_path = wpath
    if target_path is None:
        for path, _ in patch_sections(stored):
            if path is not None:
                target_path = path
                break
    if target_path is None:
        print('record: the weakening names no target file; pass a diff with a +++ b/<path> line',
              file=err)
        return 1
    if not (root / target_path).is_file():
        print(f'record: {target_path} is not in this crate', file=err)
        return 1
    with open(root / target_path, encoding='utf-8', newline='') as f:
        file_text = f.read()
    file_lines = file_text.splitlines()

    infos = []
    delta = 0
    for n, (hint, body) in enumerate(hunks, 1):
        pre, removed, added = hunk_pre_image(body)
        if removed and [pre[i] for i in removed] == added:
            post = [raw[1:] for raw in body if raw.startswith((' ', '+'))]
            if post == pre:
                print(f'hunk {n} weakens nothing: its post-image equals its pre-image', file=err)
                return 1
        if not removed:
            print(f'hunk {n} only adds lines; a weakening replaces at least one line, so there is '
                  f'no region to name', file=err)
            return 1
        occ = _occurrences(file_lines, pre)
        if not occ:
            print(f'hunk {n}: the text it replaces is not in {target_path}; the weakening is stale '
                  f'against this tree (run git diff again, or point it at the file the text is now '
                  f'in)', file=err)
            return 1
        if len(occ) > 1:
            phrase = _lines_phrase([o + 1 for o in occ])
            if hint is None:
                print(f'hunk {n}: the text it replaces occurs at lines {phrase} of {target_path}; '
                      f'keep the @@ -{occ[0] + 1} line, or widen the hunk until its text occurs '
                      f'once', file=err)
                return 1
            chosen = [o for o in occ if o + 1 == hint]
            if not chosen:
                print(f'hunk {n} says {hint}, but its text is at {phrase}, so the line hint names '
                      f'no copy of it', file=err)
                return 1
            start = chosen[0]
        else:
            start = occ[0]
        for prev in infos:
            prev_start = prev['found'] - 1
            if start < prev_start + prev['old_count'] and prev_start < start + len(pre):
                print(f'hunk {n}: the text it replaces overlaps hunk {prev["n"]} at line '
                      f'{prev["found"]} of {target_path}; a weakening replaces each line once',
                      file=err)
                return 1
        item = item_at(file_text, start + removed[0] + 1) or '-'
        digest = region_digest(pre)
        old_count = len(pre)
        new_count = len(pre) - len(removed) + len(added)
        found = start + 1
        new_start = found + delta
        delta += new_count - old_count
        old_line = hint if hint is not None else found
        infos.append(dict(n=n, path=target_path, item=item, digest=digest, old=old_line,
                          found=found, new_start=new_start, old_count=old_count,
                          new_count=new_count, body=body))

    region_lines = [f'Region: {i["n"]} {i["path"]} {i["item"]} sha256:{i["digest"]}'
                    for i in infos]
    head_text = text if patch_head(text) else stored
    keep = [line for line in patch_head(head_text) if not line.startswith('Region:')]
    while keep and keep[-1] == '':
        keep.pop()
    head = keep + ([''] if keep else []) + region_lines + ['']

    diff_lines = []
    if 'diff --git ' in text:
        remaining = list(infos)
        started = False
        for line in text.splitlines():
            if not started:
                if line.startswith('diff --git '):
                    started = True
                else:
                    continue
            if line.startswith('@@ '):
                info = remaining.pop(0)
                old_range = _range(info['found'], info['old_count'])
                new_range = _range(info['new_start'], info['new_count'])
                diff_lines.append(f'@@ -{old_range} +{new_range} @@')
            else:
                diff_lines.append(line)
    else:
        diff_lines = [f'diff --git a/{target_path} b/{target_path}',
                      f'--- a/{target_path}', f'+++ b/{target_path}']
        for info in infos:
            diff_lines.append(f'@@ -{_range(info["old"], info["old_count"])} '
                              f'+{_range(info["new_start"], info["new_count"])} @@')
            diff_lines.extend(info['body'])

    candidate = '\n'.join(head + diff_lines) + '\n'
    tmp_rel = patch_rel + '.tmp'
    tmp_path = root / tmp_rel
    with open(tmp_path, 'w', encoding='utf-8', newline='') as f:
        f.write(candidate)
    try:
        findings, notices = region_findings(root, tmp_rel)
        if findings or notices:
            print(f'record: the candidate is not what the finder wants: '
                  f'{"; ".join(findings + notices)}', file=err)
            return 1
        for i in infos:
            where = i['item'] if i['item'] != '-' else 'no item'
            print(f'region: hunk {i["n"]} {i["path"]} line {i["new_start"]} inside {where} '
                  f'sha256:{i["digest"][:12]}... (was {i["old"]})', file=err if dry_run else out)
        applied = git_apply(root, Path(tmp_rel), '--check')
        if applied.returncode != 0:
            print(f'record: the candidate does not apply: {applied.stderr.strip()}', file=err)
            return 1
        if not no_replay:
            got = git_apply(root, Path(tmp_rel), '')
            if got.returncode != 0:
                print(f'record: the candidate does not apply: {got.stderr.strip()}', file=err)
                return 1
            timed_out = False
            try:
                targets, _ = crate_layout(root)
                source = loom_records(root) if loom else records(root)
                match = next((r for r in source
                              if module_prefix(r[0], root, targets) + r[2] == harness), None)
                if match is None:
                    if loom:
                        print(f'record: {harness} names no loom model in this crate', file=err)
                    else:
                        print(f'record: {harness} names no harness in this crate', file=err)
                    return 1
                f, line, name, state, _path, _rest = match
                qualified = module_prefix(f, root, targets) + name
                if loom:
                    _code, verdict_out, _elapsed, timed_out = run_bounded(
                        ['cargo', 'test', '--release', '--lib', qualified, '--', '--exact'], 900,
                        root, {'RUSTFLAGS': '--cfg loom -D warnings'})
                else:
                    _code, verdict, _elapsed, timed_out = run_bounded(
                        kani_argv(f, root, targets, qualified), 900, root)
            finally:
                git_apply(root, Path(tmp_rel), '-R')
            if loom:
                loom_state, detail = loom_verdict(verdict_out)
                red = not timed_out and loom_state == 'red'
                if not red:
                    reason = 'the replay exceeded 900s' if timed_out else detail
                    print(f'record: {harness} did not turn red under the candidate; nothing '
                          f'written ({reason})', file=err)
                    return 1
            else:
                m = VERDICT.search(verdict)
                if timed_out:
                    reason = 'the replay exceeded 900s'
                elif m is None:
                    reason = 'no Kani verdict line; the run errored'
                elif int(m.group(3)) == 1 and int(m.group(2)) == 0:
                    reason = 'the harness passed with the patch applied'
                elif int(m.group(3)) == 1 and int(m.group(2)) == 1:
                    reason = ''
                else:
                    reason = (f'ran {m.group(3)} harnesses ({m.group(2)} failures); the patch '
                              f'must turn exactly one red')
                if reason:
                    print(f'record: {harness} did not turn red under the candidate; nothing '
                          f'written ({reason})', file=err)
                    return 1
        if dry_run:
            out.write(candidate)
        else:
            os.replace(tmp_path, patch_path)
        drift = sum(abs(i['found'] - i['old']) for i in infos)
        noun = 'hunk' if len(infos) == 1 else 'hunks'
        print(f'record: {len(infos)} of {len(infos)} {noun} recorded in {patch_rel}; '
              f'{_count(drift, "line")} of drift corrected', file=err if dry_run else out)
        return 0
    finally:
        if tmp_path.exists():
            tmp_path.unlink()


def blank_non_code(text):
    """text with comments, string literals and char literals blanked to spaces, newlines kept, so
    offsets and line numbers still match and a brace or `mod` inside them is never read."""
    out = list(text)
    i, n = 0, len(text)

    def blank(a, b):
        for k in range(a, min(b, n)):
            if out[k] != '\n':
                out[k] = ' '

    while i < n:
        c = text[i]
        if text.startswith('//', i):
            j = text.find('\n', i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
        elif text.startswith('/*', i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith('/*', j):
                    depth, j = depth + 1, j + 2
                elif text.startswith('*/', j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            i = j
        elif c == 'r' and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == '_')) \
                and re.match(r'r#*"', text[i:i + 40]):
            hashes = len(re.match(r'r(#*)"', text[i:i + 40]).group(1))
            end = text.find('"' + '#' * hashes, i + 2 + hashes)
            j = n if end < 0 else end + 1 + hashes
            blank(i, j)
            i = j
        elif c == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == '\\' else 1
            blank(i, j + 1)
            i = j + 1
        elif c == "'":
            m = re.match(r"'(?:\\[^']*|[^\\'])'", text[i:i + 12])
            if m:
                blank(i, i + m.end())
                i += m.end()
            else:
                i += 1  # a lifetime
        else:
            i += 1
    return ''.join(out)


MOD_OPEN = re.compile(r'(?:^|[^\w])mod\s+(\w+)\s*$')


def inline_modules(text):
    """[(line index, [enclosing inline module names])] for every line of text, outermost first.

    A `mod name {` pushes its name; any other `{` pushes nothing but is still matched by its `}`;
    `mod name;` never opens a block and so is never pushed. The names in force at the start of
    each line are what the harness on it sits inside.
    """
    code = blank_non_code(text)
    stack, per_line, line = [], [], 0
    per_line.append(list(n for n in stack if n))
    for i, c in enumerate(code):
        if c == '{':
            m = MOD_OPEN.search(code[max(0, i - 200):i])
            stack.append(m.group(1) if m else None)
        elif c == '}':
            if stack:
                stack.pop()
        elif c == '\n':
            per_line.append([n for n in stack if n])
    return per_line


def record_paths(rest):
    """The patch paths in the leading comma-separated list at the start of a record's rest, in
    order; () when it names none. Only the list right after the state word names patches, so a
    later backticked path in the prose names none. (Provisional name, minted by this lane.)"""
    m = re.match(r'^((?:`[^`]+\.patch`)(?:\s*,\s*`[^`]+\.patch`)*)', rest)
    if not m:
        return ()
    return tuple(re.findall(r'`([^`]+\.patch)`', m.group(1)))


def records(root):
    """[(file, line, fn, state, paths, reason)] for every Kani harness under root.

    fn is the harness name inside its file: the enclosing inline modules, then the function
    (`verification::h`). The file's own module path is added in front when Kani is asked for it.
    For a replayable record, paths is a tuple of the patch paths the record names, in order; it is
    () for an unfalsifiable record or when it names none.
    """
    out = []
    for f in sorted((root / 'src').rglob('*.rs')):
        source = f.read_text()
        lines = source.splitlines()
        nested = inline_modules(source)
        for n, raw in enumerate(lines):
            if ATTR not in raw:
                continue
            name = None
            for later in lines[n + 1:n + 12]:
                m = re.match(r'\s*(?:pub\s+)?(?:unsafe\s+)?(?:async\s+)?fn\s+(\w+)', later)
                if m:
                    name = m.group(1)
                    break
            if name is not None and n < len(nested) and nested[n]:
                name = '::'.join(nested[n] + [name])
            if name is None:
                out.append((f, n + 1, None, '', (), 'no fn follows the harness attribute'))
                continue
            start = n
            while start > 0 and lines[start - 1].lstrip().startswith('#['):
                start -= 1
            comment = []
            while start > 0 and lines[start - 1].lstrip().startswith('///'):
                comment.insert(0, lines[start - 1].lstrip()[3:].strip())
                start -= 1
            record = next((i for i, c in enumerate(comment) if c.startswith('Falsification:')), None)
            m = None
            if record is not None:
                m = re.match(r'Falsification:\s*(\w+)[,: ]*(.*)', ' '.join(comment[record:]))
            if not m:
                out.append((f, n + 1, name, '', (),
                            'the comment above the harness carries no "Falsification:" record'))
                continue
            state, rest = m.group(1), m.group(2)
            if state not in STATES:
                out.append((f, n + 1, name, state, (),
                            f'unknown state {state!r}; want replayable or unfalsifiable'))
                continue
            out.append((f, n + 1, name, state, record_paths(rest) if state == 'replayable' else (), rest))
    return out


TEST_ATTR = re.compile(r'^\s*#\[test\]\s*$')
LOOM_MODEL = re.compile(r'(?:^|[^\w])loom::model(?:[^\w]|$)')


def body_of(code, start):
    """The text of the first `{ ... }` block at or after offset start in blanked code, braces
    matched, or '' when none opens."""
    i = code.find('{', start)
    if i < 0:
        return ''
    depth = 0
    for j in range(i, len(code)):
        if code[j] == '{':
            depth += 1
        elif code[j] == '}':
            depth -= 1
            if depth == 0:
                return code[i:j + 1]
    return code[i:]


def loom_records(root):
    """[(file, line, fn, state, paths, reason)] for every loom model under root that carries a
    `Falsification:` record. A loom model is a `#[test]` whose body names `loom::model`; a model
    without a record is skipped, since loom records are opt-in. For a replayable record, paths is a
    tuple of the patch paths the record names, in order; it is () for an unfalsifiable record or
    when it names none."""
    out = []
    for f in sorted((root / 'src').rglob('*.rs')):
        source = f.read_text()
        lines = source.splitlines()
        code = blank_non_code(source)
        offsets = [0]
        for line in lines:
            offsets.append(offsets[-1] + len(line) + 1)
        nested = inline_modules(source)
        for n, raw in enumerate(lines):
            if not TEST_ATTR.match(raw):
                continue
            name, at = None, None
            for k, later in enumerate(lines[n + 1:n + 12], n + 1):
                m = re.match(r'\s*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)', later)
                if m:
                    name, at = m.group(1), k
                    break
            if name is None or not LOOM_MODEL.search(body_of(code, offsets[at])):
                continue
            if n < len(nested) and nested[n]:
                name = '::'.join(nested[n] + [name])
            start = n
            while start > 0 and lines[start - 1].lstrip().startswith('#['):
                start -= 1
            comment = []
            while start > 0 and lines[start - 1].lstrip().startswith('///'):
                comment.insert(0, lines[start - 1].lstrip()[3:].strip())
                start -= 1
            record = next((i for i, c in enumerate(comment) if c.startswith('Falsification:')), None)
            if record is None:
                continue
            m = re.match(r'Falsification:\s*(\w+)[,: ]*(.*)', ' '.join(comment[record:]))
            if not m:
                out.append((f, n + 1, name, '', (),
                            'the comment above the model carries no "Falsification:" state'))
                continue
            state, rest = m.group(1), m.group(2)
            if state not in STATES:
                out.append((f, n + 1, name, state, (),
                            f'unknown state {state!r}; want replayable or unfalsifiable'))
                continue
            out.append((f, n + 1, name, state, record_paths(rest) if state == 'replayable' else (), rest))
    return out


def loom_verdict(out):
    """('red' | 'survivor' | 'error', detail) from one model's `cargo test` output."""
    ran = [int(k) for k in re.findall(r'^running (\d+) tests?$', out, re.M)]
    if not ran:
        return 'error', 'the test binary never ran; the patch may not compile'
    if sum(ran) != 1:
        return 'error', f'the filter selected {sum(ran)} tests, not 1'
    if re.search(r'test result: ok\. 1 passed', out):
        return 'survivor', 'the model passed with the patch applied'
    if re.search(r'test result: FAILED\. 0 passed; 1 failed', out):
        return 'red', 'the model failed'
    return 'error', 'no test result line could be read'


def run_bounded(argv, limit, cwd, env=None):
    """Run `argv` in `cwd` for at most `limit` seconds, stdout and stderr merged. Returns
    (returncode, output, elapsed, timed_out); the return code is None when it timed out.

    The whole session is killed, not the child. `subprocess.run(timeout=...)` kills only the
    process it started, which is `cargo`; `cbmc` is a grandchild and would go on holding a core and
    several gigabytes after the replay had moved on. The child therefore starts its own session,
    and on expiry every live process in that session (`signal_session`) gets SIGTERM, then SIGKILL
    after 10 s for whatever ignored it, repeated until none is left or 10 s more pass. A
    descendant that moved to a new process group is still in the session and dies with it.
    The group is signaled first, so a host whose `ps` fails still kills the group, and the
    output's last line says the session could not be listed.

    A descendant that started a session of its own (`setsid`) cannot be found from this one and
    is not killed. If it holds the output pipe, the read after the kill stops after
    DRAIN_SECONDS, keeps what was read, and the output's last line says so.
    """
    start = time.monotonic()
    p = subprocess.Popen(argv, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                         text=True, errors='replace', start_new_session=True,
                         env=dict(os.environ, **env) if env else None)
    try:
        out, _ = p.communicate(timeout=limit)
        return p.returncode, out, time.monotonic() - start, False
    except subprocess.TimeoutExpired:
        note = ''

        def kill(sig):
            """Signal the child's process group, which needs no listing, then its session.
            Returns how many session members were signaled; 0 once the session cannot be listed."""
            nonlocal note
            try:
                os.killpg(p.pid, sig)
            except (ProcessLookupError, PermissionError):
                pass
            if note:
                return 0
            try:
                return signal_session(p.pid, sig)
            except (OSError, RuntimeError) as e:
                note = ('\nrun_bounded: the session could not be listed (%s); only the process group '
                        'was killed\n' % e)
                return 0

        kill(signal.SIGTERM)
        try:
            p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            pass
        deadline = time.monotonic() + 10
        while kill(signal.SIGKILL) and time.monotonic() < deadline:
            time.sleep(0.05)
        try:
            out, _ = p.communicate(timeout=DRAIN_SECONDS)
        except subprocess.TimeoutExpired as held:
            raw = held.output or b''
            out = raw.decode('utf-8', 'replace') if isinstance(raw, bytes) else raw
            p.stdout.close()
            p.wait()
            out += ('\nrun_bounded: a process outside the session still held the output after the '
                    'kill; stopped reading after %d s\n' % DRAIN_SECONDS)
        return None, (out or '') + note, time.monotonic() - start, True


def live_group_processes(process_group_id):
    """The pids of the processes in process group `process_group_id` that have not exited, sorted.

    A zombie has exited and holds no core or memory, and its parent, which may be a subreaper this
    program does not own, reaps it in its own time, so it is not counted. `run_bounded` kills the
    child's process group, so this is the set it must leave empty.
    """
    r = subprocess.run(['ps', '-e', '-o', 'pid=,pgid=,stat='], capture_output=True, text=True)
    if r.returncode != 0:
        raise RuntimeError('ps -e -o pid=,pgid=,stat= exited %d: %s' % (r.returncode, r.stderr.strip()))
    pids = []
    for line in r.stdout.splitlines():
        fields = line.split()
        if len(fields) != 3:
            continue
        pid, pgid, stat = fields
        if pgid == str(process_group_id) and not stat.startswith('Z'):
            pids.append(int(pid))
    return sorted(pids)


def live_session_processes(session_id):
    """The pids of the processes in session `session_id` that have not exited, sorted.

    `ps` lists every process and `os.getsid` reads each one's session, which is how a Linux host
    answers the question. A process that exits between the two is skipped, and a zombie is not
    counted, as in `live_group_processes`.
    """
    r = subprocess.run(['ps', '-e', '-o', 'pid=,stat='], capture_output=True, text=True)
    if r.returncode != 0:
        raise RuntimeError('ps -e -o pid=,stat= exited %d: %s' % (r.returncode, r.stderr.strip()))
    pids = []
    for line in r.stdout.splitlines():
        fields = line.split()
        if len(fields) != 2 or fields[1].startswith('Z'):
            continue
        pid = int(fields[0])
        try:
            if os.getsid(pid) == session_id:
                pids.append(pid)
        except (ProcessLookupError, PermissionError):
            continue
    return sorted(pids)


def signal_session(session_id, sig):
    """Send `sig` to every live process in session `session_id`; returns how many were sent.

    Each pid's session is read again just before its signal, so a pid that exited and was reused
    by a process outside the session after the listing is not signaled.
    """
    sent = 0
    for pid in live_session_processes(session_id):
        try:
            if os.getsid(pid) != session_id:
                continue
            os.kill(pid, sig)
            sent += 1
        except (ProcessLookupError, PermissionError):
            continue
    return sent


def replay_loom(root, recs, limit, targets):
    bad = False
    env = dict(os.environ, RUSTFLAGS='--cfg loom -D warnings')
    for f, line, name, state, path, _rest in ((*r[:4], p, r[5]) for r in recs for p in (r[4] or ('',))):
        if state != 'replayable':
            continue
        if not path:
            continue
        qualified = module_prefix(f, root, targets) + name
        apply_in = git_apply(root, Path(path), '')
        if apply_in.returncode != 0:
            print(f'falsify: {f.relative_to(root)}:{line}: patch {path} would not apply: '
                  f'{apply_in.stderr.strip()}', file=sys.stderr)
            bad = True
            continue
        try:
            code, out, _elapsed, timed_out = run_bounded(
                ['cargo', 'test', '--release', '--lib', qualified, '--', '--exact'], limit, root, env)
            if timed_out:
                print(f'falsify: {qualified}: exceeded {limit}s; raise --limit only with a reason',
                      file=sys.stderr)
                for note_line in out.splitlines():
                    if note_line.startswith('run_bounded: '):
                        print(f'falsify: {qualified}: {note_line}', file=sys.stderr)
                bad = True
            else:
                verdict, detail = loom_verdict(out)
                if verdict == 'red':
                    print(f'==> falsify: {qualified}: red under loom (patch {path})')
                elif verdict == 'survivor':
                    print(f'falsify: {qualified}: SURVIVOR: {detail} ({path})', file=sys.stderr)
                    bad = True
                else:
                    print(f'falsify: {qualified}: {detail} (exit {code})', file=sys.stderr)
                    bad = True
        finally:
            git_apply(root, Path(path), '-R')
    return bad


LIB_KINDS = ('lib', 'rlib', 'dylib', 'cdylib', 'staticlib', 'proc-macro')


def crate_targets(root):
    """[(name, kind, rel_src_path)] for the package at root/Cargo.toml, from one `cargo metadata`.

    `crate_layout` returns the same list with the workspace's target directory.
    """
    return crate_layout(root)[0]


def crate_layout(root):
    """(targets, target_directory) for the package at root/Cargo.toml, from one `cargo metadata`.

    `kind` is `lib` for any library flavor, `bin` for a binary, and the Cargo kind itself for a
    test, bench, example or build script; `target_of` never chooses those last. The path is
    relative to root. A manifest with no package of its own gives no targets.
    """
    manifest = (Path(root) / 'Cargo.toml').resolve()
    r = subprocess.run(['cargo', 'metadata', '--no-deps', '--format-version', '1',
                        '--manifest-path', str(manifest)], capture_output=True, text=True)
    if r.returncode != 0:
        raise RuntimeError(f'cargo metadata failed for {manifest}: {r.stderr.strip()}')
    meta = json.loads(r.stdout)
    if 'target_directory' not in meta:
        raise RuntimeError(f'cargo metadata for {manifest} has no target_directory')
    target_directory = meta['target_directory']
    for package in meta['packages']:
        if Path(package['manifest_path']).resolve() != manifest:
            continue
        out = []
        for t in package['targets']:
            kinds = t['kind']
            kind = 'lib' if any(k in LIB_KINDS for k in kinds) else 'bin' if 'bin' in kinds else kinds[0]
            out.append((t['name'], kind, os.path.relpath(t['src_path'], Path(root).resolve()).replace(os.sep, '/')))
        return out, target_directory
    return [], target_directory


def target_of(rel, targets):
    """(target, is_root) for the file `rel` (relative to the crate): the lib or bin target whose
    source directory is the longest prefix of it, and whether the file is that target's root."""
    chosen = [t for t in targets if t[1] in ('lib', 'bin')]
    if rel.endswith('.rs'):
        for t in chosen:
            if t[2] == rel:
                return t, True
    best = None
    for t in chosen:
        d = os.path.dirname(t[2]) + '/'
        if rel.startswith(d) and (best is None or len(d) > len(os.path.dirname(best[2]) + '/')):
            best = t
    return best, False


def file_mods(rel, targets):
    """The module segments a file contributes, from its target's root down: `src/a/b.rs` under a
    `src/lib.rs` root is `['a', 'b']`; a target's own root, such as `src/console.rs` for a binary,
    is `[]`, and a trailing `lib`, `mod` or `main` adds none."""
    target, is_root = target_of(rel, targets)
    if target is None or is_root:
        return []
    tail = rel[len(os.path.dirname(target[2]) + '/'):].split('/')
    tail[-1] = tail[-1][:-len('.rs')] if tail[-1].endswith('.rs') else tail[-1]
    if tail[-1] in ('lib', 'mod', 'main'):
        tail = tail[:-1]
    return tail


def claimed_paths(root):
    """The patch paths every replayable Kani harness and loom model record claims.

    The union of both record kinds is intentional: a crate may carry Kani harness records and loom
    model records in one `falsifications/` directory, so `--check` and `--loom --check` must not
    call the other kind's patch unclaimed. (Provisional name, minted by this lane.)
    """
    return {path for r in records(root) + loom_records(root) if r[3] == 'replayable' for path in r[4]}


def check(root, recs, exact=False, require_regions=False):
    bad = False
    claimed = claimed_paths(root)
    for f, line, name, state, paths, _rest in recs:
        if state != 'replayable' or len(paths) < 2:
            continue
        where = f'{f.relative_to(root)}:{line}'
        for path in dict.fromkeys(paths):
            if paths.count(path) > 1:
                print(f'falsify: {where}: the record names {path} more than once', file=sys.stderr)
                bad = True
        declared_sets = []
        for path in paths:
            try:
                text = (root / path).read_text()
            except OSError:
                continue
            try:
                declared = patch_architectures(text)
            except ValueError:
                continue  # the per-path loop reports the malformed line
            declared_sets.append((path, set(declared or ())))
        differing = next(((declared_sets[i], declared_sets[j])
                          for i in range(len(declared_sets))
                          for j in range(i + 1, len(declared_sets))
                          if declared_sets[i][1] != declared_sets[j][1]), None)
        if differing is not None:
            (path1, a), (path2, b) = differing
            print(f'falsify: {where}: the patches of one record must declare the same '
                  f'Architecture: set; {path1} declares {", ".join(sorted(a)) or "none"}, '
                  f'{path2} declares {", ".join(sorted(b)) or "none"}', file=sys.stderr)
            bad = True
    for f, line, name, state, path, rest in ((*r[:4], p, r[5]) for r in recs for p in (r[4] or ('',))):
        where = f'{f.relative_to(root)}:{line}'
        if name is None:
            print(f'falsify: {where}: {rest}', file=sys.stderr)
            bad = True
            continue
        if state not in STATES:
            print(f'falsify: {where}: {rest}', file=sys.stderr)
            bad = True
            continue
        if state == 'unfalsifiable':
            if len(rest) < REASON_MIN:
                print(f'falsify: {where}: an unfalsifiable reason is {len(rest)} characters; '
                      f'want at least {REASON_MIN}, so it argues rather than asserts', file=sys.stderr)
                bad = True
            continue
        if not path:
            print(f'falsify: {where}: replayable with no patch path', file=sys.stderr)
            bad = True
            continue
        if not CONVENTIONAL.match(path):
            print(f'falsify: {where}: {path} is not falsifications/<module.path>.<harness>.patch',
                  file=sys.stderr)
            bad = True
        p = root / path
        if not p.is_file():
            print(f'falsify: {where}: patch {path} does not exist', file=sys.stderr)
            bad = True
            continue
        with open(p, encoding='utf-8', newline='') as fh:
            text = fh.read()
        if 'diff --git' not in text:
            print(f'falsify: {where}: {path} carries no unified diff', file=sys.stderr)
            bad = True
            continue
        try:
            patch_architectures(text)
        except ValueError as e:
            print(f'falsify: {where}: patch {path}: {e}', file=sys.stderr)
            bad = True
        r = git_apply(root, Path(path), '--check')
        if r.returncode != 0:
            print(f'falsify: {where}: patch {path} no longer applies: {r.stderr.strip()}',
                  file=sys.stderr)
            bad = True
            continue
        has_region = any(line.startswith('Region:') for line in patch_head(text))
        if has_region:
            findings, notices = region_findings(root, path)
            for note in notices:
                print(f'falsify: {note}')
            for sentence in findings:
                msg = f'{where}: patch {path}: {sentence}'
                if require_regions:
                    print(f'falsify: {msg}', file=sys.stderr)
                    bad = True
                else:
                    print(f'::warning title=falsification patch region::{msg}')
            continue
        write = f' --write {path}' if len(record_paths(rest)) > 1 else ''
        sentence = (f'{where}: patch {path} carries no Region: line, so its hunks are held to '
                    f'their line numbers; record it with python3 helpers/falsify.py --record {name}{write}')
        if require_regions:
            print(f'falsify: {sentence}', file=sys.stderr)
            bad = True
        else:
            print(f'::warning title=falsification patch has no region::{sentence}')
        problems = exact_findings(root, path)
        if problems:
            why = '; '.join(problems)
            msg = (f'{where}: patch {path} does not apply exactly ({why}). Regenerate it against '
                   f'the current source: apply the weakening by hand, then `git diff -U3 > {path}`.')
            if exact:
                print(f'falsify: {msg}', file=sys.stderr)
                bad = True
            else:
                print(f'::warning title=falsification patch drifted::{msg} This becomes an error '
                      f'when the crate sets `exact-falsification-patches`.')
    falsifications = root / 'falsifications'
    if falsifications.is_dir():
        for p in sorted(falsifications.glob('*.patch')):
            if not p.is_file():
                continue
            rel = p.relative_to(root).as_posix()
            if rel not in claimed:
                print(f'falsify: {rel}: no Falsification: record names this patch; add it to a '
                      f'replayable record\'s list or remove it', file=sys.stderr)
                bad = True
    return bad


def module_prefix(f, root, targets):
    parts = file_mods(f.relative_to(root).as_posix(), targets)
    return '::'.join(parts) + '::' if parts else ''


def kani_argv(f, root, targets, qualified, launcher=HOST_LAUNCHER, triple=None):
    """The Kani command for one harness. A package of several lib or bin targets names the
    one the harness sits in, before `--harness`, so two targets that hold a harness of the same
    name are not both compiled and the filter is not ambiguous. A foreign run (a triple) adds
    `--target <triple> -Z unstable-options` after that; `launcher` replaces `cargo kani`."""
    argv = list(launcher)
    if len([t for t in targets if t[1] in ('lib', 'bin')]) > 1:
        target, _ = target_of(f.relative_to(root).as_posix(), targets)
        if target is not None:
            argv += ['--lib'] if target[1] == 'lib' else ['--bin', target[0]]
    if triple is not None:
        argv += ['--target', triple, '-Z', 'unstable-options']
    return argv + ['--harness', qualified, '--exact']


def declares(root, path, arch):
    """True when the patch at root/path declares `arch`; a missing, undeclaring or malformed
    head does not (`--check` reports the malformed line)."""
    try:
        declared = patch_architectures((Path(root) / path).read_text())
    except (ValueError, OSError):
        return False
    return declared is not None and arch in declared


def select_records(root, recs, arch, host):
    """(selected records, how many replayable records were left out). A host run selects every
    record; a foreign run, only the replayable records whose patch declares `arch`."""
    if arch == host:
        return recs, 0
    chosen = [r for r in recs if r[3] == 'replayable' and any(declares(root, p, arch) for p in r[4])]
    return chosen, len(replayable(recs)) - len(chosen)


def left_out_line(n, arch, host):
    return f'==> falsify: {n} record(s) declare no {arch}; a {host} run replays them'


def is_hostless(out, declared, arch):
    """True when Kani did not compile the harness and the patch declares architectures without
    this run's."""
    return NOT_COMPILED in out and declared is not None and arch not in declared


def wrote_target_output(target_directory, triple, started):
    """True when `<target_directory>/kani/<triple>/` holds a `*.symtab.out` modified after
    `started` (seconds since the epoch)."""
    d = Path(target_directory) / 'kani' / triple
    if not d.is_dir():
        return False
    return any(p.stat().st_mtime > started for p in d.rglob('*.symtab.out'))


def replay(root, recs, limit, targets, arch=None, launcher=HOST_LAUNCHER, target_directory=None):
    host = host_architecture()
    arch = arch or host
    foreign = arch != host
    triple = TARGET_TRIPLES[arch] if foreign else None
    bad = False
    for f, line, name, state, path, _rest in ((*r[:4], p, r[5]) for r in recs for p in (r[4] or ('',))):
        if state != 'replayable':
            continue
        if not path:
            continue
        apply_in = git_apply(root, Path(path), '')
        if apply_in.returncode != 0:
            print(f'falsify: {f.relative_to(root)}:{line}: patch {path} would not apply: '
                  f'{apply_in.stderr.strip()}', file=sys.stderr)
            bad = True
            continue
        qualified = module_prefix(f, root, targets) + name
        started = time.time()
        try:
            _code, out, _elapsed, timed_out = run_bounded(
                kani_argv(f, root, targets, qualified, launcher, triple), limit, root)
            m = VERDICT.search(out)
            if timed_out:
                print(f'falsify: {qualified}: exceeded {limit}s; raise --limit only with a reason',
                      file=sys.stderr)
                for note_line in out.splitlines():
                    if note_line.startswith('run_bounded: '):
                        print(f'falsify: {qualified}: {note_line}', file=sys.stderr)
                bad = True
            elif m is None:
                declared = None
                if NOT_COMPILED in out:
                    try:
                        declared = patch_architectures((root / path).read_text())
                    except ValueError:
                        pass  # `--check` reports the malformed line; the run stays an error
                if is_hostless(out, declared, arch):
                    print(f'==> falsify: {qualified}: hostless: this {"run" if foreign else "host"} ({arch}) does '
                          f'not compile the harness; its patch names {", ".join(declared)}')
                else:
                    print(f'falsify: {qualified}: no Kani verdict line; the run errored',
                          file=sys.stderr)
                    bad = True
            elif foreign and not wrote_target_output(target_directory, triple, started):
                print(f'falsify: {qualified}: no {triple} goto output from this replay; the verdict '
                      f'above was not {arch}\'s', file=sys.stderr)
                bad = True
            else:
                verified, failures, total = (int(g) for g in m.groups())
                if total == 1 and failures == 1:
                    print(f'==> falsify: {qualified}: red at its own assertion (patch {path})')
                elif total == 1 and failures == 0:
                    print(f'falsify: {qualified}: SURVIVOR: the harness passed with {path} applied',
                          file=sys.stderr)
                    bad = True
                else:
                    print(f'falsify: {qualified}: ran {total} harnesses ({failures} failures); '
                          f'the patch must turn exactly one red', file=sys.stderr)
                    bad = True
        finally:
            git_apply(root, Path(path), '-R')
    return bad


def replayable(recs):
    return [r for r in recs if r[3] == 'replayable' and r[4]]


def shard_count(recs, per_shard):
    return -(-len(replayable(recs)) // per_shard)


def parse_shard(text):
    """(k, n) from `K/N` with 0 <= K < N, or None."""
    m = re.fullmatch(r'(\d+)/(\d+)', text or '')
    if not m:
        return None
    k, n = int(m.group(1)), int(m.group(2))
    return (k, n) if 0 <= k < n else None


def shard_of(recs, k, n):
    """The replayable records shard k of n replays: every nth, starting at the kth."""
    return replayable(recs)[k::n]


def launcher_runs(launcher):
    """True when `<launcher> --version` exits 0."""
    try:
        return subprocess.run([*launcher, '--version'], capture_output=True).returncode == 0
    except OSError:
        return False


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument('--manifest-path', default='Cargo.toml')
    ap.add_argument('--check', action='store_true', help='form only: no Kani or loom run')
    ap.add_argument('--loom', action='store_true',
                    help='the loom models\' records, replayed under --cfg loom, not the Kani harnesses')
    ap.add_argument('--exact-patches', action='store_true',
                    help='a patch with no Region: line that applies only at an offset or with fuzz fails, not warns')
    ap.add_argument('--require-regions', action='store_true',
                    help='a patch whose recorded region is not where its header says fails, not warns')
    ap.add_argument('--record', metavar='HARNESS',
                    help='write the patch named by this harness or loom model from the source, Region: lines and hunk numbers included')
    ap.add_argument('--write', metavar='PATH', help='with --record, write this patch path instead of the record\'s')
    ap.add_argument('--weakening', metavar='FILE', help='with --record, the new weakening as a unified diff')
    ap.add_argument('--dry-run', action='store_true', help='with --record, print the candidate patch and write nothing')
    ap.add_argument('--no-replay', action='store_true',
                    help='with --record, skip the harness replay; the falsification gate replays it')
    ap.add_argument('--limit', type=int, default=900)
    ap.add_argument('--plan', type=int, metavar='PER_SHARD',
                    help='print the Kani shard count for PER_SHARD replays a shard')
    ap.add_argument('--shard', metavar='K/N', help='replay Kani shard K of N only, no form check')
    ap.add_argument('--architecture', choices=ARCHITECTURES, default=host_architecture(),
                    help='replay for this architecture (default: the host\'s)')
    ap.add_argument('--cargo-kani', metavar='PATH', default=None,
                    help='the launcher run in place of `cargo kani`, called as PATH <args> (provisional name)')
    ap.add_argument('--selftest', action='store_true')
    args = ap.parse_args(argv[1:])
    if args.selftest:
        return selftest()
    root = Path(args.manifest_path).resolve().parent
    if args.record:
        try:
            targets = crate_targets(root)
            recs = loom_records(root) if args.loom else records(root)
        except RuntimeError as e:
            print(f'falsify: {e}', file=sys.stderr)
            return 1
        chosen = None
        for r in recs:
            if r[2] and r[3] == 'replayable':
                if module_prefix(r[0], root, targets) + r[2] == args.record:
                    chosen = r
        if chosen is None:
            print(f'falsify: no replayable harness {args.record!r} under {root}', file=sys.stderr)
            return 1
        if args.write:
            patch_rel = args.write
        elif len(chosen[4]) == 1:
            patch_rel = chosen[4][0]
        elif not chosen[4]:
            print(f'falsify: {args.record} names no patch; pass --write PATH', file=sys.stderr)
            return 1
        else:
            print(f'falsify: {args.record} names {len(chosen[4])} patches; pass --write PATH',
                  file=sys.stderr)
            return 1
        weakening = None
        if args.weakening:
            with open(args.weakening, encoding='utf-8', newline='') as fh:
                weakening = fh.read()
        return record(root, args.record, patch_rel, weakening, args.dry_run, args.no_replay,
                      loom=args.loom)
    if args.loom and (args.plan is not None or args.shard is not None):
        print('falsify: --plan and --shard shard the Kani replays; the loom models run in one job',
              file=sys.stderr)
        return 1
    launcher = HOST_LAUNCHER
    if args.cargo_kani is not None:
        launcher = (args.cargo_kani,)
        if not args.check and args.plan is None and not launcher_runs(launcher):
            print(f'falsify: --cargo-kani {args.cargo_kani} does not run; refusing to fall back to stock Kani',
                  file=sys.stderr)
            return 1
    host = host_architecture()
    arch = args.architecture
    recs = loom_records(root) if args.loom else records(root)
    selected, left_out = recs, 0
    if not args.loom:
        selected, left_out = select_records(root, recs, arch, host)
    if args.plan is not None:
        if args.plan < 1:
            print(f'falsify: --plan wants a whole number above zero, got {args.plan}', file=sys.stderr)
            return 1
        print(shard_count(selected, args.plan))
        if left_out:
            print(left_out_line(left_out, arch, host), file=sys.stderr)
        return 0
    if args.shard is not None:
        parsed = parse_shard(args.shard)
        if parsed is None:
            print(f'falsify: --shard wants K/N with 0 <= K < N, got {args.shard!r}', file=sys.stderr)
            return 1
        k, n = parsed
        if n > len(replayable(selected)):
            print(f'falsify: {n} shards for {len(replayable(selected))} replayable record(s); '
                  f'a shard would hold none, so the shard count and the records disagree',
                  file=sys.stderr)
            return 1
        mine = shard_of(selected, k, n)
        try:
            targets, target_directory = crate_layout(root)
        except RuntimeError as e:
            print(f'falsify: {e}', file=sys.stderr)
            return 1
        if left_out:
            print(left_out_line(left_out, arch, host))
        if replay(root, mine, args.limit, targets, arch, launcher, target_directory):
            print(f'falsify: shard {k} of {n}: a record does not hold; see the findings above',
                  file=sys.stderr)
            return 1
        print(f'==> falsify: shard {k} of {n}: '
              f'{sum(len(r[4]) for r in mine)} patch(es) turn their harness red')
        return 0
    bad = check(root, recs, args.exact_patches, args.require_regions)
    if not recs:
        if bad:
            print('falsify: a record does not hold; see the findings above', file=sys.stderr)
            return 1
        if args.loom:
            print('falsify: no loom model under src/ carries a Falsification: record; nothing to falsify')
        else:
            print('falsify: no #[kani::proof] harness under src/; nothing to falsify')
        return 0
    if not args.check:
        try:
            targets, target_directory = crate_layout(root)
        except RuntimeError as e:
            print(f'falsify: {e}', file=sys.stderr)
            return 1
        if args.loom:
            bad = replay_loom(root, recs, args.limit, targets) or bad
        else:
            if left_out:
                print(left_out_line(left_out, arch, host))
            bad = replay(root, selected, args.limit, targets, arch, launcher, target_directory) or bad
    if bad:
        print('falsify: a record does not hold; see the findings above', file=sys.stderr)
        return 1
    print(f'==> falsify: {len(recs)} harness record(s) hold')
    return 0


def selftest():
    import tempfile
    ok = True

    def expect(label, got, want):
        nonlocal ok
        if got != want:
            ok = False
            print(f'FAIL {label}: got {got!r} want {want!r}', file=sys.stderr)

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'src').mkdir()
        harness = """//! Module docs.

/// Falsification: replayable `falsifications/src.lib.check_add.patch`
#[kani::proof]
fn check_add() {
    let x: u8 = kani::any();
    assert!(x.wrapping_add(1) >= x);
}
"""
        (root / 'src' / 'lib.rs').write_text(harness)
        recs = records(root)
        expect('one record', len(recs), 1)
        expect('state', recs[0][3], 'replayable')
        expect('path', recs[0][4], ('falsifications/src.lib.check_add.patch',))
        expect('module path', file_mods('src/lib.rs', [('c', 'lib', 'src/lib.rs')]), [])
        expect('conventional matches', bool(CONVENTIONAL.match(recs[0][4][0])), True)

        (root / 'src' / 'lib.rs').write_text(
            '/// A comment with no record.\n#[kani::proof]\nfn h() {}\n')
        recs = records(root)
        expect('missing record found', 'no "Falsification:" record' in recs[0][5], True)

        (root / 'src' / 'lib.rs').write_text(
            '/// Falsification: unfalsifiable, because ' + 'x' * 250 + '\n#[kani::proof]\nfn h() {}\n')
        recs = records(root)
        expect('unfalsifiable parsed', recs[0][3], 'unfalsifiable')
        expect('reason long enough', check(root, recs), False)

        (root / 'src' / 'lib.rs').write_text(
            '/// Falsification: unfalsifiable, too short\n#[kani::proof]\nfn h() {}\n')
        recs = records(root)
        expect('short reason refused', check(root, recs), True)

        def qualified(rel, text):
            path = root / 'src' / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            rec = [r for r in records(root) if r[0] == path]
            return [module_prefix(r[0], root, [('c', 'lib', 'src/lib.rs')]) + r[2] for r in rec]

        for stale in (root / 'src').rglob('*.rs'):
            stale.unlink()
        proof = '#[kani::proof]\nfn h() {}\n'
        expect('root harness unchanged', qualified('lib.rs', proof), ['h'])
        expect('inline module',
               qualified('lib.rs', '#[cfg(kani)]\nmod verification {\n' + proof + '}\n'),
               ['verification::h'])
        expect('nested inline modules',
               qualified('lib.rs', 'mod a {\n    pub mod b {\n' + proof + '    }\n}\n'),
               ['a::b::h'])
        expect('file module plus inline',
               qualified('a/b.rs', 'mod verification {\n' + proof + '}\n'),
               ['a::b::verification::h'])
        expect('mod.rs file plus inline',
               qualified('a/mod.rs', 'mod verification {\n' + proof + '}\n'),
               ['a::verification::h'])
        expect('closed module and declaration not read',
               qualified('lib.rs', 'mod x;\nmod done {\n    fn f() { if true { } }\n}\n' + proof),
               ['h'])
        expect('mod in comment and string not read',
               qualified('lib.rs', '// mod fake {\nconst S: &str = "mod fake2 { {";\n'
                         "const C: char = '{';\n/* mod fake3 { */\n" + proof),
               ['h'])
        expect('sibling after inline module',
               qualified('lib.rs', 'mod v {\n' + proof + '}\n' + proof.replace('h', 'g')),
               ['v::h', 'g'])

        # Targets: a binary root contributes no segment, a lib's files do, the longest directory wins,
        # and kinds other than lib and bin are never chosen.
        many = [('c', 'lib', 'src/lib.rs'), ('one', 'bin', 'src/one.rs'),
                ('two', 'bin', 'src/bin/two/main.rs'), ('t', 'test', 'tests/t.rs')]
        expect('lib root', file_mods('src/lib.rs', many), [])
        expect('bin root', file_mods('src/one.rs', many), [])
        expect('bin root named main in its own directory', file_mods('src/bin/two/main.rs', many), [])
        expect('file below a bin root directory', file_mods('src/bin/two/util.rs', many), ['util'])
        expect('file below the lib directory', file_mods('src/a/b.rs', many), ['a', 'b'])
        expect('mod.rs', file_mods('src/a/mod.rs', many), ['a'])
        expect('a test target is never chosen', target_of('tests/t.rs', many), (None, False))
        expect('no target', file_mods('src/x.rs', []), [])
        expect('the lib is chosen', target_of('src/a.rs', many)[0][0], 'c')
        expect('the nearer directory wins', target_of('src/bin/two/util.rs', many)[0][0], 'two')
        k = lambda rel, targets: kani_argv(root / rel, root, targets, 'q')
        expect('one target: today\'s argv', k('src/lib.rs', many[:1]),
               ['cargo', 'kani', '--harness', 'q', '--exact'])
        expect('a lib and a test target are one target', k('src/lib.rs', [many[0], many[3]]),
               ['cargo', 'kani', '--harness', 'q', '--exact'])
        expect('several targets, a lib harness', k('src/a.rs', many),
               ['cargo', 'kani', '--lib', '--harness', 'q', '--exact'])
        expect('several targets, a bin harness', k('src/one.rs', many),
               ['cargo', 'kani', '--bin', 'one', '--harness', 'q', '--exact'])
        l = ('/k/cargo-kani',)
        rv = 'riscv64gc-unknown-linux-gnu'
        expect('foreign run, one target', kani_argv(root / 'src/lib.rs', root, many[:1], 'q', l, rv),
               ['/k/cargo-kani', '--target', rv, '-Z', 'unstable-options', '--harness', 'q', '--exact'])
        expect('foreign run, several targets', kani_argv(root / 'src/a.rs', root, many, 'q', l, rv),
               ['/k/cargo-kani', '--lib', '--target', rv, '-Z', 'unstable-options', '--harness', 'q',
                '--exact'])
        expect('host run with a launcher has no target', kani_argv(root / 'src/lib.rs', root, many[:1], 'q', l),
               ['/k/cargo-kani', '--harness', 'q', '--exact'])
        (root / 'pkg' / 'src' / 'bin').mkdir(parents=True)
        (root / 'pkg' / 'Cargo.toml').write_text(
            '[package]\nname = "pkg"\nversion = "0.1.0"\nedition = "2021"\n'
            '[[bin]]\nname = "one"\npath = "src/one.rs"\n')
        (root / 'pkg' / 'src' / 'lib.rs').write_text('')
        (root / 'pkg' / 'src' / 'one.rs').write_text('fn main() {}\n')
        expect('crate_targets reads the manifest', sorted(crate_targets(root / 'pkg')),
               [('one', 'bin', 'src/one.rs'), ('pkg', 'lib', 'src/lib.rs')])
        layout = crate_layout(root / 'pkg')
        expect('crate_layout keeps the targets', sorted(layout[0]), sorted(crate_targets(root / 'pkg')))
        expect('crate_layout gives the target directory', Path(layout[1]).is_absolute(), True)
        for stale in (root / 'pkg').rglob('*.rs'):
            stale.unlink()

        # The process group: a timed-out child and its grandchild both die.
        started = time.monotonic()
        code, out, elapsed, expired = run_bounded(
            ['sh', '-c', 'echo $$; sleep 300 & exec sleep 300'], 1, root)
        expect('a timeout is reported', (code, expired), (None, True))
        expect('the timeout ends the run promptly', time.monotonic() - started < 30, True)
        leader = out.split()[0]
        deadline = time.monotonic() + 5
        while True:
            remaining = live_group_processes(int(leader))
            if not remaining or time.monotonic() > deadline:
                break
            time.sleep(0.05)
        expect('no live process in that process group remains', remaining, [])
        # A child that has exited but is not reaped (a zombie) is not a live process.
        zombie = subprocess.Popen(['sh', '-c', 'exit 0'], start_new_session=True)
        deadline = time.monotonic() + 10
        stat = ''
        while True:
            stat = subprocess.run(['ps', '-o', 'stat=', '-p', str(zombie.pid)],
                                  capture_output=True, text=True).stdout.strip()
            if stat.startswith('Z') or time.monotonic() > deadline:
                break
            time.sleep(0.05)
        expect('the unreaped child is a zombie', stat.startswith('Z'), True)
        expect('a zombie is not a live process of its group', live_group_processes(zombie.pid), [])
        running = subprocess.Popen(['sleep', '300'], start_new_session=True)
        expect('a running child is a live process of its group',
               live_group_processes(running.pid), [running.pid])
        running.kill()
        running.wait()
        zombie.wait()
        # A descendant that moves to a new process group is still in the session, and dies with it.
        escape = ('import os, time; os.setpgid(0, 0); print(os.getpid(), os.getpgrp(), flush=True); '
                  'time.sleep(45)')
        started = time.monotonic()
        code, out, elapsed, expired = run_bounded(
            ['sh', '-c', 'echo $$; "$0" -c "$1" & exec sleep 45', sys.executable, escape], 3, root)
        expect('a group escape times out', (code, expired), (None, True))
        expect('a group escape does not hang the run', time.monotonic() - started < 30, True)
        lines = out.split()
        expect('the group escape printed the leader, its pid and its group', len(lines) >= 3, True)
        if len(lines) >= 3:
            expect('the escapee leads its own process group', lines[1], lines[2])
            deadline = time.monotonic() + 5
            while True:
                remaining = live_session_processes(int(lines[0]))
                if not remaining or time.monotonic() > deadline:
                    break
                time.sleep(0.05)
            expect('no live process in that session remains', remaining, [])
            try:
                os.kill(int(lines[1]), signal.SIGKILL)
            except ProcessLookupError:
                pass
        # A descendant that starts its own session holding the output does not hang the run.
        escape = 'import os, time; os.setsid(); print(os.getpid(), flush=True); time.sleep(45)'
        started = time.monotonic()
        code, out, elapsed, expired = run_bounded(
            ['sh', '-c', 'echo $$; "$0" -c "$1" & exec sleep 45', sys.executable, escape], 3, root)
        expect('a session escape times out', (code, expired), (None, True))
        expect('a session escape does not hang the run', time.monotonic() - started < 30, True)
        expect('the output says a process outside the session held it',
               'run_bounded: a process outside the session' in out, True)
        lines = out.split()
        if len(lines) >= 2 and lines[1].isdigit():
            try:
                os.kill(int(lines[1]), signal.SIGKILL)
            except ProcessLookupError:
                pass
        # When the session cannot be listed, the process group is still killed, and the output says so.
        def unlisted(session_id):
            raise RuntimeError('ps is not available')
        listed = globals()['live_session_processes']
        globals()['live_session_processes'] = unlisted
        try:
            started = time.monotonic()
            code, out, elapsed, expired = run_bounded(
                ['sh', '-c', 'echo $$; sleep 45 & exec sleep 45'], 3, root)
        finally:
            globals()['live_session_processes'] = listed
        expect('an unlisted session times out', (code, expired), (None, True))
        expect('an unlisted session does not hang the run', time.monotonic() - started < 30, True)
        expect('the output says, on its own line, that the session could not be listed',
               '\nrun_bounded: the session could not be listed' in out, True)
        lines = out.split()
        if lines and lines[0].isdigit():
            deadline = time.monotonic() + 5
            while True:
                remaining = live_group_processes(int(lines[0]))
                if not remaining or time.monotonic() > deadline:
                    break
                time.sleep(0.05)
            expect('the process group is still killed', remaining, [])
        code, out, elapsed, expired = run_bounded(['sh', '-c', 'echo out; echo err >&2; exit 3'], 5, root)
        expect('output is merged, the exit code kept', (code, sorted(out.split()), expired),
               (3, ['err', 'out'], False))

        # The hostless verdict's declaration.
        body = 'diff --git a/src/lib.rs b/src/lib.rs\n'
        expect('no declaration', patch_architectures('Prose.\n' + body), None)
        expect('one name', patch_architectures('Architecture: aarch64\n' + body), ('aarch64',))
        expect('several names', patch_architectures('Why.\nArchitecture: aarch64 , x86_64\n\n' + body),
               ('aarch64', 'x86_64'))
        expect('a line after the diff is not read', patch_architectures(body + 'Architecture: sparc\n'), None)
        for label, bad_text in (('an unknown name', 'Architecture: aarch64, sparc\n'),
                                ('two lines', 'Architecture: aarch64\nArchitecture: x86_64\n'),
                                ('no names', 'Architecture:\n'),
                                ('a trailing comma', 'Architecture: aarch64,\n'),
                                ('another separator', 'Architecture: aarch64; x86_64\n'),
                                ('another case', 'Architecture: AArch64\n')):
            try:
                patch_architectures(bad_text + body)
                got = 'accepted'
            except ValueError as e:
                got = 'refused' if 'Architecture:' in str(e) else str(e)
            expect(f'refused: {label}', got, 'refused')
        expect('host name is one of ours or the platform\'s own', bool(host_architecture()), True)
        expect('every architecture has a triple', sorted(TARGET_TRIPLES), sorted(ARCHITECTURES))

        # A foreign run selects the records whose patch declares its architecture.
        (root / 'falsifications').mkdir(exist_ok=True)
        for name, head in (('r', 'Architecture: riscv64\n'), ('x', 'Architecture: x86_64\n'), ('n', '')):
            (root / 'falsifications' / f'{name}.patch').write_text(head + body)
        sel = [(root / 'src' / 'lib.rs', i, n, 'replayable', (f'falsifications/{n}.patch',), '')
               for i, n in enumerate('rxn')]
        sel.append((root / 'src' / 'lib.rs', 3, 'nr', 'replayable',
                    ('falsifications/n.patch', 'falsifications/r.patch'), ''))
        expect('a foreign run selects the declaring record',
               [r[2] for r in select_records(root, sel, 'riscv64', 'x86_64')[0]], ['r', 'nr'])
        expect('a foreign run counts the rest', select_records(root, sel, 'riscv64', 'x86_64')[1], 2)
        expect('a host run selects every record',
               [r[2] for r in select_records(root, sel, 'x86_64', 'x86_64')[0]], ['r', 'x', 'n', 'nr'])
        expect('a list record counts once', shard_count([sel[3]], 1), 1)
        expect('the left-out line', left_out_line(2, 'riscv64', 'x86_64'),
               '==> falsify: 2 record(s) declare no riscv64; a x86_64 run replays them')

        # The hostless verdict compares the run's architecture.
        expect('hostless for the run, whatever the host',
               is_hostless(NOT_COMPILED, ('aarch64',), 'riscv64'), True)
        expect('not hostless when declared', is_hostless(NOT_COMPILED, ('riscv64',), 'riscv64'), False)
        expect('not hostless when Kani compiled it', is_hostless('', ('aarch64',), 'riscv64'), False)
        expect('not hostless with no declaration', is_hostless(NOT_COMPILED, None, 'riscv64'), False)

        # The target check reads one directory.
        tdir = root / 'tgt'
        expect('no kani/<triple>/ fails', wrote_target_output(tdir, rv, 0), False)
        (tdir / 'kani' / rv).mkdir(parents=True)
        out_file = tdir / 'kani' / rv / 'x.symtab.out'
        out_file.write_text('')
        os.utime(out_file, (1000, 1000))
        expect('an older symtab fails', wrote_target_output(tdir, rv, 2000), False)
        expect('a newer symtab passes', wrote_target_output(tdir, rv, 500), True)

        # A launcher that does not run stops the run.
        dud = root / 'dud'
        dud.write_text('#!/bin/sh\nexit 1\n')
        dud.chmod(0o755)
        import contextlib, io
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code = main(['falsify.py', '--manifest-path', str(root / 'Cargo.toml'), '--cargo-kani', str(dud)])
        expect('a launcher that fails --version', (code, err.getvalue().strip()),
               (1, f'falsify: --cargo-kani {dud} does not run; refusing to fall back to stock Kani'))

        # Sharding: every replayable record lands on exactly one shard, round-robin in file order,
        # and an unfalsifiable record or a record with no patch is on none.
        f = root / 'src' / 'lib.rs'
        fake = [(f, i, f'h{i}', 'replayable', (f'falsifications/h{i}.patch',), '') for i in range(7)]
        fake.insert(3, (f, 99, 'u', 'unfalsifiable', (), 'reason'))
        fake.insert(5, (f, 98, 'p', 'replayable', (), ''))
        expect('shard count, rounded up', shard_count(fake, 3), 3)
        expect('shard count, exact', shard_count(fake, 7), 1)
        expect('shard count, none replayable', shard_count(fake[3:4], 3), 0)
        names = [[r[2] for r in shard_of(fake, k, 3)] for k in range(3)]
        expect('round-robin', names, [['h0', 'h3', 'h6'], ['h1', 'h4'], ['h2', 'h5']])
        expect('each once', sorted(sum(names, [])), sorted(f'h{i}' for i in range(7)))
        expect('a shard past the records is empty', shard_of(fake, 7, 8), [])
        expect('parse K/N', parse_shard('2/5'), (2, 5))
        for bad in ('5/5', '1/0', '-1/3', '1', '', 'a/b', '1/2/3'):
            expect(f'refuse shard {bad!r}', parse_shard(bad), None)
        for stale in (root / 'src').rglob('*.rs'):
            stale.unlink()
        (root / 'src' / 'lib.rs').write_text(
            '#[cfg(test)]\n#[cfg(loom)]\nmod interleavings {\n'
            '    /// **A property.**\n'
            '    ///\n'
            '    /// Falsification: replayable `falsifications/interleavings.m.patch`\n'
            '    #[test]\n    fn m() {\n        loom::model(|| {});\n    }\n\n'
            '    /// Falsification: replayable `falsifications/interleavings.p.patch`\n'
            '    #[test]\n    #[should_panic]\n    fn p() {\n        loom::model::Builder::new().check(|| {});\n    }\n\n'
            '    /// No record: not counted.\n'
            '    #[test]\n    fn q() {\n        loom::model(|| {});\n    }\n\n'
            '    /// Falsification: replayable `falsifications/interleavings.h.patch`\n'
            '    #[test]\n    fn h() {\n        let s = "loom::model";\n    }\n}\n')
        loom = loom_records(root)
        expect('loom records', [r[2] for r in loom], ['interleavings::m', 'interleavings::p'])
        expect('loom patch path', loom[0][4], ('falsifications/interleavings.m.patch',))
        expect('loom ignores Kani', records(root), [])
        # A Kani record may follow doc prose and attributes, as a loom record may.
        for stale in (root / 'src').rglob('*.rs'):
            stale.unlink()
        (root / 'src' / 'lib.rs').write_text(
            '/// **A property.**\n///\n/// Falsification: replayable `falsifications/a.patch`\n'
            '/// and more words\n#[cfg(kani)]\n#[kani::proof]\nfn a() {}\n\n'
            '/// Prose only.\n#[kani::proof]\nfn b() {}\n\n'
            '/// Falsification: unfalsifiable, a reason\n/// continued\n#[kani::proof]\nfn c() {}\n\n'
            '/// Falsification: replayable `falsifications/d.patch`\n'
            '/// Falsification: replayable `falsifications/e.patch`\n#[kani::proof]\nfn d() {}\n')
        kani = records(root)
        expect('prose and attribute: state', [r[3] for r in kani], ['replayable', '', 'unfalsifiable', 'replayable'])
        expect('prose and attribute: path', kani[0][4], ('falsifications/a.patch',))
        expect('prose and attribute: later line joined', 'and more words' in kani[0][5], True)
        expect('prose only has no record', 'no "Falsification:" record' in kani[1][5], True)
        expect('record line and after, joined with a space', kani[2][5], 'a reason continued')
        expect('the first record line wins', kani[3][4], ('falsifications/d.patch',))
        expect('loom red', loom_verdict('running 1 test\ntest result: FAILED. 0 passed; 1 failed;')[0], 'red')
        expect('loom survivor', loom_verdict('running 1 test\ntest result: ok. 1 passed;')[0], 'survivor')
        expect('loom none selected', loom_verdict('running 0 tests\ntest result: ok. 0 passed;')[0], 'error')
        expect('loom never ran', loom_verdict('error[E0308]: mismatched types')[0], 'error')

        # A record's paths are the leading comma-separated list, and one record holds even when it
        # names several. Prose after the list and a second Falsification: line name none.
        expect('one path', record_paths('`falsifications/a.patch`'),
               ('falsifications/a.patch',))
        expect('a comma-separated list',
               record_paths('`falsifications/a.patch`, `falsifications/b.patch`'),
               ('falsifications/a.patch', 'falsifications/b.patch'))
        expect('no backticked patch', record_paths('a reason with no patch'), ())
        expect('prose after the list names nothing',
               record_paths('`falsifications/a.patch`, and also `falsifications/b.patch`'),
               ('falsifications/a.patch',))
        for stale in (root / 'src').rglob('*.rs'):
            stale.unlink()
        (root / 'src' / 'lib.rs').write_text(
            '/// Falsification: replayable `falsifications/a.patch`,\n'
            '/// `falsifications/b.patch`\n'
            '#[kani::proof]\nfn a() {}\n\n'
            '/// Falsification: replayable `falsifications/c.patch`, `falsifications/d.patch`\n'
            '#[test]\nfn m() {\n    loom::model(|| {});\n}\n')
        list_record = records(root)
        expect('a list is one Kani record', len(list_record), 1)
        expect('a Kani list wraps after a comma', list_record[0][4],
               ('falsifications/a.patch', 'falsifications/b.patch'))
        list_loom = loom_records(root)
        expect('a list is one loom record', len(list_loom), 1)
        expect('the loom list', list_loom[0][4],
               ('falsifications/c.patch', 'falsifications/d.patch'))
    with tempfile.TemporaryDirectory() as tmp:
        # Exactness: the same patch applies cleanly, then at an offset once a line is added above.
        root = Path(tmp)
        (root / 'src').mkdir()
        (root / 'falsifications').mkdir()
        body = ''.join(f'// line {i}\n' for i in range(30))
        (root / 'src' / 'lib.rs').write_text(body)
        patch = (root / 'falsifications' / 'src.lib.h.patch')
        patch.write_text(
            'diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
            '@@ -14,3 +14,3 @@\n // line 13\n-// line 14\n+// weakened\n // line 15\n')
        rel = 'falsifications/src.lib.h.patch'
        expect('exact patch has no finding', exact_findings(root, rel), [])
        (root / 'src' / 'lib.rs').write_text('// added above\n' + body)
        found = exact_findings(root, rel)
        expect('a shifted hunk is one finding', len(found), 1)
        expect('the finding names the line shift', 'offset 1 line' in found[0], True)
        (root / 'src' / 'lib.rs').write_text(body.replace('// line 14', '// changed'))
        expect('a changed context fails', any('does not apply' in f for f in exact_findings(root, rel)), True)

    # The region rule: a header anchors a hunk on its text, inside the item it names.
    import contextlib, io
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'src').mkdir()
        (root / 'falsifications').mkdir()
        subprocess.run(['git', 'init', '-q'], cwd=root)

        pair = ('//! A fixture file.\n//!\n\n\nfn first() {\n'
                + ''.join(f'    let v{i} = {i};\n' for i in range(9))
                + '    let target = 0;\n}\n\nfn second() {\n'
                + ''.join(f'    let v{i} = {i};\n' for i in range(9))
                + '    let target = 0;\n}\n')
        one = ('//! one\n//!\n\nfn first() {\n    let unique = 1;\n    let keep = 0;\n'
               '    let tail = 9;\n}\n')
        pair_path = root / 'src' / 'lib.rs'
        one_path = root / 'src' / 'one.rs'

        def reset():
            for stale in (root / 'falsifications').glob('*'):
                stale.unlink()
            pair_path.write_text(pair)
            one_path.write_text(one)

        def rec(path, text, patch_rel='falsifications/a.patch'):
            return record(root, 'h', patch_rel, text, no_replay=True,
                          out=io.StringIO(), err=io.StringIO())

        def region_rel(name='a.patch'):
            return f'falsifications/{name}'

        # 2. A region at its recorded line is accepted silently.
        reset()
        w = ('diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
             '@@ -14,3 +14,3 @@\n     let v8 = 8;\n-    let target = 0;\n+    let target = 1;\n }\n')
        expect('record the pair patch', rec('h', w), 0)
        expect('a region at its recorded line is silent', region_findings(root, region_rel()), ([], []))

        # 3. A moved region inside its item is accepted, with one notice.
        reset()
        expect('record for the move', rec('h', w), 0)
        pair_path.write_text('// moved\n' + pair)
        found, notices = region_findings(root, region_rel())
        expect('a move has no finding', found, [])
        expect('a move has one notice', len(notices), 1)
        expect('the notice names the landed line', 'applies at line 15' in notices[0], True)
        expect('the notice names the distance', '1 line from its recorded 14' in notices[0], True)
        expect('the notice names the item', 'inside first' in notices[0], True)

        # 4. Two identical copies in two items are each accepted in their own item.
        reset()
        second = ('diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
                  '@@ -27,3 +27,3 @@\n     let v8 = 8;\n-    let target = 0;\n+    let target = 1;\n }\n')
        expect('record the first item', rec('h', w, 'falsifications/first.patch'), 0)
        expect('record the second item', rec('h', second, 'falsifications/second.patch'), 0)
        pair_path.write_text('// moved\n' + pair)
        a_found, a_notices = region_findings(root, 'falsifications/first.patch')
        b_found, b_notices = region_findings(root, 'falsifications/second.patch')
        expect('the first copy has no finding', a_found, [])
        expect('the second copy has no finding', b_found, [])
        expect('the first copy has one notice', len(a_notices), 1)
        expect('the second copy has one notice', len(b_notices), 1)
        expect('both drift one line', ('1 line from' in a_notices[0], '1 line from' in b_notices[0]),
               (True, True))

        # 5. A changed region is refused, even when the patch applies.
        reset()
        expect('record before the rewrite', rec('h', w), 0)
        pair_path.write_text(pair.replace('    let target = 0;', '    let target = 9;', 1))
        applied = git_apply(root, Path(region_rel()), '--check')
        found, notices = region_findings(root, region_rel())
        expect('the changed patch still applies', applied.returncode, 0)
        expect('a changed region is one finding', len(found), 1)
        expect('the finding names the changed item', 'inside first has changed' in found[0], True)
        expect('the finding names the surviving item', 'inside second' in found[0], True)
        expect('the finding names the surviving line', 'line 27' in found[0], True)

        # The single-item fixture for the rename, the loss and the hand-widened header.
        reset()
        single = ('diff --git a/src/one.rs b/src/one.rs\n--- a/src/one.rs\n+++ b/src/one.rs\n'
                  '@@ -5,3 +5,3 @@\n     let unique = 1;\n-    let keep = 0;\n+    let keep = 1;\n     let tail = 9;\n')
        expect('record the single item', rec('h', single, 'falsifications/one.patch'), 0)

        # 6. A renamed item with intact text is accepted, with a notice.
        one_path.write_text(one.replace('fn first()', 'fn first_v2()'))
        found, notices = region_findings(root, 'falsifications/one.patch')
        expect('a rename has no finding', found, [])
        expect('a rename has one notice', len(notices), 1)
        expect('the notice names the stale item', 'first is no longer in the file' in notices[0], True)
        expect('the notice names the new item', 'first_v2' in notices[0], True)

        # 7. A changed region with no surviving copy is refused.
        reset()
        rec('h', single, 'falsifications/one.patch')
        one_path.write_text(one.replace('let keep = 0', 'let keep = 5'))
        found, _ = region_findings(root, 'falsifications/one.patch')
        expect('a lost region is one finding', len(found), 1)
        expect('the finding names the digest',
               region_digest(['    let unique = 1;', '    let keep = 0;', '    let tail = 9;'])[:12]
               in found[0], True)
        expect('the finding says no region survives', 'no region of' in found[0], True)

        # 8. A header that does not match its own hunk is refused.
        reset()
        rec('h', single, 'falsifications/one.patch')
        stored = (root / 'falsifications' / 'one.patch').read_text()
        old_digest = region_digest(['    let unique = 1;', '    let keep = 0;', '    let tail = 9;'])
        widened = (f'Region: 1 src/one.rs first sha256:{old_digest}\n\n'
                   'diff --git a/src/one.rs b/src/one.rs\n--- a/src/one.rs\n+++ b/src/one.rs\n'
                   '@@ -4,5 +4,5 @@\n fn first() {\n     let unique = 1;\n-    let keep = 0;\n'
                   '+    let keep = 1;\n     let tail = 9;\n }\n')
        (root / 'falsifications' / 'one.patch').write_text(widened)
        found, _ = region_findings(root, 'falsifications/one.patch')
        expect('a stale header is one finding', len(found), 1)
        expect('the finding names the hunk digest', 'the hunk\'s own text hashes to' in found[0], True)
        expect('the finding says it was not recorded', 'was not recorded from this hunk' in found[0], True)
        (root / 'falsifications' / 'one.patch').write_text(stored)

        # 9. The grammar is refused field by field.
        reset()
        digest = region_digest(['    let unique = 1;', '    let keep = 0;', '    let tail = 9;'])
        good = f'Region: 1 src/one.rs first sha256:{digest}\n'
        body = ('diff --git a/src/one.rs b/src/one.rs\n--- a/src/one.rs\n+++ b/src/one.rs\n'
                '@@ -5,3 +5,3 @@\n     let unique = 1;\n-    let keep = 0;\n+    let keep = 1;\n'
                '     let tail = 9;\n')
        expect('a well-formed line parses', region_declarations(good + body),
               ({1: ('src/one.rs', 'first', digest)}, []))
        expect('a malformed line is a finding',
               len(region_declarations('Region: 1 src/one.rs first sha256:abc\n' + body)[1]), 1)
        expect('a repeated hunk is a finding',
               len(region_declarations(good + good + body)[1]), 1)
        expect('a hunk number with no hunk is a finding',
               len(region_declarations(good.replace('Region: 1', 'Region: 2') + body)[1]), 1)
        (root / 'falsifications' / 'one.patch').write_text(
            good.replace('src/one.rs', 'src/other.rs') + body)
        expect('a disagreeing path is a finding',
               len(region_findings(root, 'falsifications/one.patch')[0]), 1)
        (root / 'falsifications' / 'one.patch').write_text(
            f'Region: 1 src/one.rs first sha256:{region_digest([])}\n\n'
            'diff --git a/src/one.rs b/src/one.rs\n--- a/src/one.rs\n+++ b/src/one.rs\n'
            '@@ -6,0 +7 @@\n+    let extra = 1;\n')
        expect('a Region: line on an addition-only hunk is a finding',
               len(region_findings(root, 'falsifications/one.patch')[0]), 1)

        # 11. The recorder is idempotent and refreshes the numbers.
        reset()
        rec('h', single, 'falsifications/one.patch')
        stored = (root / 'falsifications' / 'one.patch').read_text()
        out = io.StringIO()
        err = io.StringIO()
        expect('a dry run of the stored patch exits 0',
               record(root, 'h', 'falsifications/one.patch', dry_run=True, no_replay=True,
                      out=out, err=err), 0)
        expect('a dry run prints the stored bytes', out.getvalue(), stored)
        one_path.write_text('// moved\n' + one)
        out = io.StringIO()
        err = io.StringIO()
        expect('a moved dry run exits 0',
               record(root, 'h', 'falsifications/one.patch', dry_run=True, no_replay=True,
                      out=out, err=err), 0)
        expect('a moved dry run says the old line', '(was 5)' in err.getvalue(), True)
        expect('a moved dry run writes the new line', 'line 6' in err.getvalue(), True)
        (root / 'falsifications' / 'one.patch').write_text(out.getvalue())
        expect('the refreshed patch has no finding',
               region_findings(root, 'falsifications/one.patch')[0], [])
        expect('the refreshed patch has no notice',
               region_findings(root, 'falsifications/one.patch')[1], [])

        # 12. The recorder refuses rather than guesses.
        reset()
        rec('h', w)
        stored = (root / 'falsifications' / 'a.patch').read_text()
        refusals = [
            ('weakens nothing',
             '@@ -14 +14 @@\n-    let target = 0;\n+    let target = 0;\n', 'weakens nothing'),
            ('only adds',
             '@@ -14,0 +15 @@\n+    let extra = 1;\n',
             'only adds lines'),
            ('stale',
             '@@ -14 +14 @@\n-    let missing = 1;\n+    let missing = 2;\n',
             'is not in src/lib.rs'),
            ('occurs twice',
             '-    let target = 0;\n+    let target = 1;\n',
             'occurs at lines 15 and 28'),
            ('a hint that names no copy',
             '@@ -99 +99 @@\n-    let target = 0;\n+    let target = 1;\n',
             'says 99'),
        ]
        for label, text, phrase in refusals:
            err = io.StringIO()
            code = record(root, 'h', region_rel(), text, no_replay=True, out=io.StringIO(), err=err)
            expect(f'refused: {label}', code, 1)
            expect(f'the refusal names it: {label}', phrase in err.getvalue(), True)
            expect(f'nothing was written: {label}', (root / 'falsifications' / 'a.patch').read_text(),
                   stored)

        # 13. --record writes no unproven header.
        duplicate = ('@@ -14,3 +14,3 @@\n     let v8 = 8;\n-    let target = 0;\n+    let target = 1;\n }\n'
                     '@@ -14,3 +14,3 @@\n     let v8 = 8;\n-    let target = 0;\n+    let target = 2;\n }\n')
        err = io.StringIO()
        expect('an unappliable candidate is refused',
               record(root, 'h', region_rel(), duplicate, no_replay=True, out=io.StringIO(), err=err), 1)
        expect('nothing was written for the unappliable candidate',
               (root / 'falsifications' / 'a.patch').read_text(), stored)
        expect('the .tmp file is gone', (root / 'falsifications' / 'a.patch.tmp').exists(), False)

        # 14. A stored patch's head survives a recording from a bare diff.
        reset()
        stored_head = ['Falsifies `h`: the total is wrong.', '',
                       'The defect: the total adds its two inputs.', '',
                       'Expected to fail: the assertion.']
        expect('record the patch that carries a head',
               rec('h', '\n'.join(stored_head) + '\n\n' + w), 0)
        expect('the recorded patch carries the head',
               (root / region_rel()).read_text().splitlines()[:5], stored_head)
        expect('a bare diff has no head of its own', patch_head(w), [])
        expect('record again from the bare diff', rec('h', w), 0)
        again = (root / region_rel()).read_text()
        expect('a bare diff keeps the stored head', again.splitlines()[:5], stored_head)
        expect('the kept head stands before the Region: lines',
               again.startswith('\n'.join(stored_head) + '\n\nRegion: '), True)
        expect('the kept head leaves no finding', region_findings(root, region_rel())[0], [])

        # 15. A full patch text still supplies its own head.
        reset()
        expect('record a patch to overwrite its head',
               rec('h', '\n'.join(stored_head) + '\n\n' + w), 0)
        new_head = ['Falsifies `h`: the total is wrong now.', '',
                    'The defect: the total subtracts its inputs.', '',
                    'Expected to fail: the new assertion.']
        expect('record from a full patch text',
               rec('h', '\n'.join(new_head) + '\n\n' + w), 0)
        after = (root / region_rel()).read_text()
        expect('a full patch text uses its own head', after.splitlines()[:5], new_head)
        expect('the stored head is replaced', stored_head[2] in after, False)

        # 16. A move-only patch, whose removed and added lines are equal, records its Region: line.
        reset()
        move_only = ('diff --git a/src/one.rs b/src/one.rs\n--- a/src/one.rs\n+++ b/src/one.rs\n'
                     '@@ -5,4 +5,4 @@\n fn first() {\n-    let unique = 1;\n     let keep = 0;\n'
                     '+    let unique = 1;\n     let tail = 9;\n')
        expect('record a move-only patch',
               rec('h', move_only, 'falsifications/move.patch'), 0)
        move_path = root / 'falsifications' / 'move.patch'
        moved = move_path.read_text() if move_path.is_file() else ''
        expect('the move-only patch carries a Region: line',
               'Region: 1 src/one.rs first sha256:' in moved, True)
        expect('the move-only patch has no finding',
               region_findings(root, 'falsifications/move.patch'), ([], []))

        # 17. A weakening given as a plain unified diff, with no `diff --git` line, records.
        reset()
        plain = ('--- a/src/lib.rs\n+++ b/src/lib.rs\n'
                 '@@ -14,3 +14,3 @@\n     let v8 = 8;\n-    let target = 0;\n+    let target = 1;\n }\n')
        expect('a plain diff has no head of its own', patch_head(plain), [])
        expect('record a plain diff weakening', rec('h', plain), 0)
        recorded = (root / region_rel()).read_text()
        expect('the plain diff records its Region: line first',
               recorded.splitlines()[0].startswith('Region: 1 src/lib.rs first sha256:'), True)
        expect('the plain diff records a synthetic diff --git section',
               '\ndiff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
               in recorded, True)
        expect('the recorded plain diff has no finding',
               region_findings(root, region_rel()), ([], []))
        expect('the recorded plain diff applies',
               git_apply(root, Path(region_rel()), '--check').returncode, 0)
        prose = 'Falsifies `h`: the total is wrong.\n\n'
        expect('record a prose-headed plain diff', rec('h', prose + plain), 0)
        headed = (root / region_rel()).read_text()
        expect('a plain diff keeps its own prose head', headed.startswith(prose + 'Region: '), True)
        expect('the prose head carries no diff line',
               '--- a/src/lib.rs' in headed.split('Region: ', 1)[0], False)
        expect('record again from the headless plain diff', rec('h', plain), 0)
        expect('a headless plain diff keeps the stored prose head',
               (root / region_rel()).read_text().startswith(prose + 'Region: '), True)

        # A real GNU `diff -u` puts a tab and timestamp after each path.
        timed = ('--- src/lib.rs.orig\t2026-01-01 00:00:00.000000000 +0000\n'
                 '+++ src/lib.rs\t2026-01-01 00:00:00.000000000 +0000\n'
                 '@@ -14,3 +14,3 @@\n     let v8 = 8;\n-    let target = 0;\n+    let target = 1;\n }\n')
        expect('a timestamped plain diff has no head of its own', patch_head(timed), [])
        reset()
        expect('record a timestamped plain diff weakening', rec('h', timed), 0)
        expect('the timestamped plain diff records its Region: line',
               (root / region_rel()).read_text().splitlines()[0].startswith(
                   'Region: 1 src/lib.rs first sha256:'), True)

    # 1 and 10: a headerless patch takes today's path, and the crate's switch changes the polarity.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'src').mkdir()
        (root / 'falsifications').mkdir()
        thirty = ''.join(f'// line {i}\n' for i in range(30))
        (root / 'src' / 'lib.rs').write_text(
            thirty + '\n/// Falsification: replayable `falsifications/src.lib.h.patch`\n'
            '#[kani::proof]\nfn h() {}\n')
        (root / 'falsifications' / 'src.lib.h.patch').write_text(
            'diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
            '@@ -14,3 +14,3 @@\n // line 13\n-// line 14\n+// weakened\n // line 15\n')
        (root / 'src' / 'lib.rs').write_text('// added above\n' + (root / 'src' / 'lib.rs').read_text())

        def headerless(*extra):
            out, err = io.StringIO(), io.StringIO()
            cwd = os.getcwd()
            os.chdir(root)
            try:
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                    code = main(['falsify.py', '--manifest-path', str(root / 'Cargo.toml'),
                                 '--check', *extra])
            finally:
                os.chdir(cwd)
            return code, out.getvalue(), err.getvalue()

        code, out, err = headerless()
        expect('a headerless patch passes without the switch', code, 0)
        expect('it prints the no-region warning',
               '::warning title=falsification patch has no region::' in out, True)
        code, out, err = headerless('--exact-patches')
        expect('a headerless offset fails under --exact-patches', code, 1)
        expect('stderr names the offset', 'offset 1 line' in err, True)
        code, out, err = headerless('--require-regions')
        expect('a headerless patch fails under --require-regions', code, 1)
        expect('stderr names the recorder command', '--record' in err, True)

    # The claim: every falsifications/*.patch is named by a replayable record, and a list record
    # is checked path by path.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'src').mkdir()
        (root / 'falsifications').mkdir()
        subprocess.run(['git', 'init', '-q'], cwd=root)
        lines = ''.join(f'// line {i}\n' for i in range(30))
        source = (lines + '\n/// Falsification: replayable `falsifications/src.lib.h.patch`, '
                  '`falsifications/src.lib.h.second.patch`\n#[kani::proof]\nfn h() {}\n')
        (root / 'src' / 'lib.rs').write_text(source)

        def weakening(at):
            return ('diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
                    f'@@ -{at},3 +{at},3 @@\n // line {at - 1}\n-// line {at}\n'
                    f'+// weakened {at}\n // line {at + 1}\n')

        def record_at(name, at):
            return record(root, 'h', f'falsifications/{name}.patch', weakening(at), no_replay=True,
                          out=io.StringIO(), err=io.StringIO())

        expect('record the first patch of the list', record_at('src.lib.h', 14), 0)
        expect('record the second patch of the list', record_at('src.lib.h.second', 20), 0)

        def form():
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = main(['falsify.py', '--manifest-path', str(root / 'Cargo.toml'), '--check'])
            return code, out.getvalue(), err.getvalue()

        code, out, err = form()
        expect('a two-patch record passes the form check', code, 0)
        expect('no patch is called unclaimed',
               'no Falsification: record names this patch' in err, False)
        third = root / 'falsifications' / 'src.lib.h.unclaimed.patch'
        third.write_text((root / 'falsifications' / 'src.lib.h.second.patch').read_text())
        code, out, err = form()
        expect('an unclaimed patch is refused', code, 1)
        expect('the finding names the unclaimed patch',
               'falsifications/src.lib.h.unclaimed.patch' in err, True)
        expect('the finding says no record names it',
               'no Falsification: record names this patch' in err, True)
        third.unlink()
        second = root / 'falsifications' / 'src.lib.h.second.patch'
        kept_second = second.read_text()
        second.write_text(''.join(line for line in kept_second.splitlines(True)
                                  if not line.startswith('Region:')))
        code, out, err = form()
        expect('a list patch with no Region: line warns, not fails', code, 0)
        expect('the warning names the write command for the list',
               '--record h --write' in out, True)
        expect('the warning names the second patch',
               'falsifications/src.lib.h.second.patch' in out, True)
        second.write_text(kept_second)
        first = root / 'falsifications' / 'src.lib.h.patch'
        kept_first = first.read_text()
        first.write_text('Architecture: aarch64\n' + kept_first)
        code, out, err = form()
        expect('a list whose patches differ in Architecture: set is refused', code, 1)
        expect('the finding says the sets must match',
               'the patches of one record must declare the same Architecture: set' in err, True)
        second.write_text('Architecture: aarch64\n' + kept_second)
        code, out, err = form()
        expect('a list whose patches declare one set passes', code, 0)
        first.write_text(kept_first)
        second.unlink()
        (root / 'src' / 'lib.rs').write_text(
            source.replace('`falsifications/src.lib.h.second.patch`',
                           '`falsifications/src.lib.h.patch`'))
        code, out, err = form()
        expect('a record naming one patch twice is refused', code, 1)
        expect('the finding names the repeated patch',
               'the record names falsifications/src.lib.h.patch more than once' in err, True)
        expect('the repeated-path case calls no patch unclaimed',
               'no Falsification: record names this patch' in err, False)
        second.write_text(kept_second)
        (root / 'src' / 'lib.rs').write_text(source)

    # An unfalsifiable record carries no path tuple, even when its reason opens with backticked
    # paths, so its reason-length finding prints once.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'src').mkdir()
        (root / 'src' / 'lib.rs').write_text(
            '/// Falsification: unfalsifiable `falsifications/x.patch`, `falsifications/y.patch` short\n'
            '#[kani::proof]\nfn h() {}\n')
        kani = records(root)
        expect('an unfalsifiable record carries no path tuple', kani[0][4], ())
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = main(['falsify.py', '--manifest-path', str(root / 'Cargo.toml'), '--check'])
        expect('a short unfalsifiable reason exits 1', code, 1)
        expect('the short-reason finding prints once',
               err.getvalue().count('an unfalsifiable reason is'), 1)

    # A crate with no harness and an unclaimed patch is refused, not exited 0 (the fixed early
    # return).
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'src').mkdir()
        (root / 'falsifications').mkdir()
        subprocess.run(['git', 'init', '-q'], cwd=root)
        (root / 'src' / 'lib.rs').write_text(''.join(f'// line {i}\n' for i in range(30)))
        (root / 'falsifications' / 'src.lib.h.patch').write_text(
            'diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
            '@@ -14,3 +14,3 @@\n // line 13\n-// line 14\n+// weakened\n // line 15\n')
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = main(['falsify.py', '--manifest-path', str(root / 'Cargo.toml'), '--check'])
        expect('a crate with no harness and an unclaimed patch is refused', code, 1)
        expect('the finding names the patch file',
               'falsifications/src.lib.h.patch' in err.getvalue(), True)

    # The claims are the union of the Kani and the loom records; an unfalsifiable record claims
    # nothing.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'src').mkdir()
        (root / 'src' / 'lib.rs').write_text(
            '/// Falsification: replayable `falsifications/a.patch`\n#[kani::proof]\nfn h() {}\n\n'
            '/// Falsification: replayable `falsifications/b.patch`\n#[test]\n'
            'fn m() {\n    loom::model(|| {});\n}\n')
        expect('the claims of both record kinds', claimed_paths(root),
               {'falsifications/a.patch', 'falsifications/b.patch'})
        (root / 'src' / 'lib.rs').write_text(
            '/// Falsification: unfalsifiable, ' + 'x' * 250 + ' `falsifications/a.patch`\n'
            '#[kani::proof]\nfn h() {}\n')
        expect('an unfalsifiable record claims nothing', claimed_paths(root), set())

    # A loom model above a bare Falsification: line is one record with no state and no path.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'src').mkdir()
        (root / 'falsifications').mkdir()
        subprocess.run(['git', 'init', '-q'], cwd=root)
        (root / 'src' / 'lib.rs').write_text(
            '/// Falsification:\n#[test]\nfn m() {\n    loom::model(|| {});\n}\n')
        loom = loom_records(root)
        expect('a bare Falsification: line is one record', len(loom), 1)
        expect('it carries no path', loom[0][4], ())
        expect('it names the missing state', loom[0][5],
               'the comment above the model carries no "Falsification:" state')
        expect('it claims no patch', claimed_paths(root), set())
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = main(['falsify.py', '--loom', '--check', '--manifest-path',
                         str(root / 'Cargo.toml')])
        expect('--loom --check refuses the bare record', code, 1)
        expect('it says the state is missing', 'no "Falsification:" state' in err.getvalue(), True)
        expect('no traceback with --loom', 'Traceback' in err.getvalue(), False)
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = main(['falsify.py', '--check', '--manifest-path', str(root / 'Cargo.toml')])
        expect('the Kani run finds no harness and no unclaimed patch', code, 0)
        expect('no traceback without --loom', 'Traceback' in err.getvalue(), False)

    # 17. --loom --record replays the loom model through main() and writes the patch only when the
    # model turns red. The fixture carries no Kani harness, so a replay that still reads
    # records(root) fails instead of passing silently.
    import contextlib, io
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / 'crate'
        (root / 'src').mkdir(parents=True)
        (root / 'falsifications').mkdir()
        subprocess.run(['git', 'init', '-q'], cwd=root)
        model = (
            '#[cfg(all(test, loom))]\n'
            'mod interleavings {\n'
            '    /// Falsification: replayable `falsifications/interleavings.m.patch`\n'
            '    #[test]\n'
            '    fn m() {\n'
            '        loom::model(|| {\n'
            '            let weakened = 0;\n'
            '        });\n'
            '    }\n'
            '}\n')
        (root / 'src' / 'lib.rs').write_text(model)
        weakening = (
            'diff --git a/src/lib.rs b/src/lib.rs\n'
            '--- a/src/lib.rs\n'
            '+++ b/src/lib.rs\n'
            '@@ -6,3 +6,3 @@\n'
            '         loom::model(|| {\n'
            '-            let weakened = 0;\n'
            '+            let weakened = 1;\n'
            '         });\n')
        weakening_path = Path(tmp) / 'weakening.diff'
        weakening_path.write_text(weakening)
        patch = root / 'falsifications' / 'interleavings.m.patch'
        calls = []
        answer = [(0, '', 0.0, False)]

        def fake_layout(path):
            return ([('loom_mailbox', 'lib', 'src/lib.rs')], str(root / 'target'))

        def fake_run(argv, limit, cwd, env=None):
            calls.append((argv, limit, cwd, env))
            return answer[0]

        def reset():
            for stale in (root / 'falsifications').glob('*'):
                stale.unlink()
            (root / 'src' / 'lib.rs').write_text(model)
            calls.clear()

        def run_record():
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = main(['falsify.py', '--loom', '--manifest-path', str(root / 'Cargo.toml'),
                             '--record', 'interleavings::m', '--weakening', str(weakening_path)])
            return code, out.getvalue(), err.getvalue()

        def expect_restored(label):
            expect(f'the tree is restored: {label}', (root / 'src' / 'lib.rs').read_text(), model)
            expect(f'no .tmp remains: {label}',
                   [p.name for p in (root / 'falsifications').glob('*.tmp')], [])

        g = globals()
        saved = g['crate_layout'], g['run_bounded']
        g['crate_layout'], g['run_bounded'] = fake_layout, fake_run
        try:
            reset()
            answer[0] = (1, 'running 1 test\ntest result: FAILED. 0 passed; 1 failed;\n', 0.0, False)
            code, out, err = run_record()
            expect('loom --record exits 0 on a red model', code, 0)
            expect('loom --record writes the patch', patch.is_file(), True)
            expect('the patch carries its Region: line',
                   patch.is_file() and 'Region: 1 src/lib.rs' in patch.read_text(), True)
            expect_restored('red')
            expect('one replay ran', len(calls), 1)
            argv, _limit, cwd, env = calls[0] if calls else (None, None, None, None)
            expect('the loom replay argv', argv,
                   ['cargo', 'test', '--release', '--lib', 'interleavings::m', '--', '--exact'])
            expect('the replay runs in the crate', cwd, root.resolve())
            expect('the replay carries --cfg loom', (env or {}).get('RUSTFLAGS'),
                   '--cfg loom -D warnings')

            reset()
            answer[0] = (0, 'running 1 test\ntest result: ok. 1 passed;\n', 0.0, False)
            code, out, err = run_record()
            expect('a surviving loom model exits 1', code, 1)
            expect('a surviving loom model writes nothing', patch.exists(), False)
            expect('stderr names the survivor', 'did not turn red under the candidate' in err, True)
            expect('stderr gives the survivor reason',
                   '(the model passed with the patch applied)' in err, True)
            expect_restored('survivor')

            reset()
            answer[0] = (0, 'running 0 tests\ntest result: ok. 0 passed;\n', 0.0, False)
            code, out, err = run_record()
            expect('a run selecting no test exits 1', code, 1)
            expect('a run selecting no test writes nothing', patch.exists(), False)
            expect('stderr names the no-test run', 'did not turn red under the candidate' in err,
                   True)
            expect('stderr gives the no-test reason',
                   '(the filter selected 0 tests, not 1)' in err, True)
            expect_restored('no test selected')

            reset()
            answer[0] = (101, 'error[E0308]: mismatched types\n', 0.0, False)
            code, out, err = run_record()
            expect('a loom run that does not compile exits 1', code, 1)
            expect('a loom run that does not compile writes nothing', patch.exists(), False)
            expect('stderr names the non-compiling run',
                   'did not turn red under the candidate' in err, True)
            expect('stderr gives the non-compiling reason',
                   '(the test binary never ran; the patch may not compile)' in err, True)
            expect_restored('does not compile')

            reset()
            answer[0] = (None, 'running 1 test\ntest result: FAILED. 0 passed; 1 failed;\n', 0.0,
                         True)
            code, out, err = run_record()
            expect('a timed-out replay exits 1', code, 1)
            expect('a timed-out replay writes nothing', patch.exists(), False)
            expect('stderr names the timeout', 'did not turn red under the candidate' in err, True)
            expect('stderr gives the timeout reason', '(the replay exceeded 900s)' in err, True)
            expect_restored('timed out')
        finally:
            g['crate_layout'], g['run_bounded'] = saved

    # 18. Kani --record refusals name the reason, as the loom refusals do.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / 'crate'
        (root / 'src').mkdir(parents=True)
        (root / 'falsifications').mkdir()
        subprocess.run(['git', 'init', '-q'], cwd=root)
        harness = (
            '/// Falsification: replayable `falsifications/src.lib.h.patch`\n'
            '#[kani::proof]\n'
            'fn h() {\n'
            '    let weakened = 0;\n'
            '}\n')
        (root / 'src' / 'lib.rs').write_text(harness)
        weakening = (
            'diff --git a/src/lib.rs b/src/lib.rs\n'
            '--- a/src/lib.rs\n'
            '+++ b/src/lib.rs\n'
            '@@ -3,3 +3,3 @@\n'
            ' fn h() {\n'
            '-    let weakened = 0;\n'
            '+    let weakened = 1;\n'
            ' }\n')
        weakening_path = Path(tmp) / 'weakening.diff'
        weakening_path.write_text(weakening)
        patch = root / 'falsifications' / 'src.lib.h.patch'
        calls = []
        answer = [(0, '', 0.0, False)]

        def fake_layout(path):
            return ([('crate', 'lib', 'src/lib.rs')], str(root / 'target'))

        def fake_run(argv, limit, cwd, env=None):
            calls.append((argv, limit, cwd, env))
            return answer[0]

        def reset():
            for stale in (root / 'falsifications').glob('*'):
                stale.unlink()
            (root / 'src' / 'lib.rs').write_text(harness)
            calls.clear()

        def run_record():
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = main(['falsify.py', '--manifest-path', str(root / 'Cargo.toml'),
                             '--record', 'h', '--weakening', str(weakening_path)])
            return code, out.getvalue(), err.getvalue()

        def expect_restored(label):
            expect(f'the Kani tree is restored: {label}', (root / 'src' / 'lib.rs').read_text(),
                   harness)
            expect(f'no Kani .tmp remains: {label}',
                   [p.name for p in (root / 'falsifications').glob('*.tmp')], [])

        g = globals()
        saved = g['crate_layout'], g['run_bounded']
        g['crate_layout'], g['run_bounded'] = fake_layout, fake_run
        try:
            reset()
            answer[0] = (0, '1 successfully verified harnesses, 1 failures, 1 total\n', 0.0, False)
            code, out, err = run_record()
            expect('Kani --record exits 0 on a red harness', code, 0)
            expect('Kani --record writes the patch', patch.is_file(), True)
            expect('the Kani patch carries its Region: line',
                   patch.is_file() and 'Region: 1 src/lib.rs h ' in patch.read_text(), True)
            expect_restored('red')
            expect('one Kani replay ran', len(calls), 1)
            argv, _limit, cwd, env = calls[0] if calls else (None, None, None, None)
            expect('the Kani replay argv', argv, ['cargo', 'kani', '--harness', 'h', '--exact'])
            expect('the Kani replay runs in the crate', cwd, root.resolve())

            reset()
            answer[0] = (1, 'error: could not compile `crate`\n', 0.0, False)
            code, out, err = run_record()
            expect('a Kani run that does not compile exits 1', code, 1)
            expect('a Kani run that does not compile writes nothing', patch.exists(), False)
            expect('stderr names the Kani refusal',
                   'did not turn red under the candidate; nothing written' in err, True)
            expect('stderr gives the non-compile reason',
                   '(no Kani verdict line; the run errored)' in err, True)
            expect_restored('does not compile')

            reset()
            answer[0] = (0, '0 successfully verified harnesses, 0 failures, 0 total\n', 0.0, False)
            code, out, err = run_record()
            expect('a Kani run with no harness exits 1', code, 1)
            expect('a Kani run with no harness writes nothing', patch.exists(), False)
            expect('stderr names the no-harness run',
                   'did not turn red under the candidate; nothing written' in err, True)
            expect('stderr gives the no-harness reason',
                   '(ran 0 harnesses (0 failures); the patch must turn exactly one red)' in err,
                   True)
            expect_restored('no harness')

            reset()
            answer[0] = (0, '1 successfully verified harnesses, 0 failures, 1 total\n', 0.0, False)
            code, out, err = run_record()
            expect('a Kani survivor exits 1', code, 1)
            expect('a Kani survivor writes nothing', patch.exists(), False)
            expect('stderr gives the Kani survivor reason',
                   '(the harness passed with the patch applied)' in err, True)
            expect_restored('survivor')

            reset()
            answer[0] = (None, '1 successfully verified harnesses, 1 failures, 1 total\n', 0.0,
                         True)
            code, out, err = run_record()
            expect('a timed-out Kani replay exits 1', code, 1)
            expect('a timed-out Kani replay writes nothing', patch.exists(), False)
            expect('stderr gives the Kani timeout reason',
                   '(the replay exceeded 900s)' in err, True)
            expect_restored('timed out')
        finally:
            g['crate_layout'], g['run_bounded'] = saved

    # 19. A Kani record naming a list replays each patch alone, and each must turn the harness red.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / 'crate'
        (root / 'src').mkdir(parents=True)
        (root / 'falsifications').mkdir()
        subprocess.run(['git', 'init', '-q'], cwd=root)
        lines = ''.join(f'// line {i}\n' for i in range(30))
        harness = (lines + '\n/// Falsification: replayable `falsifications/src.lib.h.patch`, '
                   '`falsifications/src.lib.h.second.patch`\n#[kani::proof]\nfn h() {}\n')
        (root / 'src' / 'lib.rs').write_text(harness)

        def weakening(at):
            return ('diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
                    f'@@ -{at},3 +{at},3 @@\n // line {at - 1}\n-// line {at}\n'
                    f'+// weakened {at}\n // line {at + 1}\n')

        for name, at in (('src.lib.h', 14), ('src.lib.h.second', 20)):
            expect(f'record the list patch {name}',
                   record(root, 'h', f'falsifications/{name}.patch', weakening(at), no_replay=True,
                          out=io.StringIO(), err=io.StringIO()), 0)
        red = (0, '1 successfully verified harnesses, 1 failures, 1 total\n', 0.0, False)
        survivor = (0, '1 successfully verified harnesses, 0 failures, 1 total\n', 0.0, False)
        calls, answers = [], []

        def fake_layout(path):
            return ([('crate', 'lib', 'src/lib.rs')], str(root / 'target'))

        def fake_run(argv, limit, cwd, env=None):
            calls.append((argv, limit, cwd, env))
            return answers.pop(0)

        def reset():
            (root / 'src' / 'lib.rs').write_text(harness)
            calls.clear()
            answers.clear()

        def run(*extra):
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = main(['falsify.py', '--manifest-path', str(root / 'Cargo.toml'), *extra])
            return code, out.getvalue(), err.getvalue()

        weakness_path = Path(tmp) / 'written.diff'
        weakness_path.write_text(weakening(14))
        g = globals()
        saved = g['crate_layout'], g['run_bounded']
        g['crate_layout'], g['run_bounded'] = fake_layout, fake_run
        try:
            reset()
            answers.extend([red, red])
            code, out, err = run()
            expect('a two-patch list where both turn red exits 0', code, 0)
            expect('both patches replayed', len(calls), 2)
            expect('the red line names the first patch',
                   'red at its own assertion (patch falsifications/src.lib.h.patch)' in out, True)
            expect('the red line names the second patch',
                   'red at its own assertion (patch falsifications/src.lib.h.second.patch)' in out,
                   True)
            expect('the tree is restored after a red list',
                   (root / 'src' / 'lib.rs').read_text(), harness)
            reset()
            answers.extend([red, survivor])
            code, out, err = run()
            expect('a survivor in a list exits 1', code, 1)
            expect('both patches of the list replay', len(calls), 2)
            expect("the list replay's stderr names a survivor", 'SURVIVOR' in err, True)
            expect('stderr names the surviving patch',
                   'falsifications/src.lib.h.second.patch' in err, True)
            expect('the tree is restored after a survivor',
                   (root / 'src' / 'lib.rs').read_text(), harness)
            reset()
            answers.extend([red, red])
            code, out, err = run('--shard', '0/1')
            expect('the shard summary counts patches',
                   '2 patch(es) turn their harness red' in out, True)
            expect('the shard replay holds', code, 0)
            expect('the shard replay restored the tree',
                   (root / 'src' / 'lib.rs').read_text(), harness)
            reset()
            code, out, err = run('--record', 'h')
            expect('--record refuses a list without --write', code, 1)
            expect('stderr says the record names two patches',
                   'names 2 patches; pass --write PATH' in err, True)
            expect('nothing was written for the list',
                   (root / 'falsifications' / 'src.lib.h.written.patch').exists(), False)
            written = root / 'falsifications' / 'src.lib.h.written.patch'
            code, out, err = run('--record', 'h', '--weakening', str(weakness_path), '--no-replay',
                                 '--write', 'falsifications/src.lib.h.written.patch')
            expect('--record --write writes the named path', code, 0)
            expect('the named path exists', written.is_file(), True)
            written.unlink()
        finally:
            g['crate_layout'], g['run_bounded'] = saved

    # 20. A loom record naming a list replays each patch alone, and each must fail that one model.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / 'crate'
        (root / 'src').mkdir(parents=True)
        (root / 'falsifications').mkdir()
        subprocess.run(['git', 'init', '-q'], cwd=root)
        model = (
            '#[cfg(all(test, loom))]\n'
            'mod interleavings {\n'
            '    /// Falsification: replayable `falsifications/interleavings.m.patch`, '
            '`falsifications/interleavings.m.second.patch`\n'
            '    #[test]\n'
            '    fn m() {\n'
            '        loom::model(|| {\n'
            '            let a = 0;\n'
            '            let b = 0;\n'
            '        });\n'
            '    }\n'
            '}\n')
        (root / 'src' / 'lib.rs').write_text(model)
        a_patch = ('diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
                   '@@ -8,4 +8,4 @@\n'
                   '         loom::model(|| {\n'
                   '-            let a = 0;\n'
                   '+            let a = 1;\n'
                   '             let b = 0;\n'
                   '         });\n')
        b_patch = ('diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n'
                   '@@ -8,4 +8,4 @@\n'
                   '         loom::model(|| {\n'
                   '             let a = 0;\n'
                   '-            let b = 0;\n'
                   '+            let b = 1;\n'
                   '         });\n')
        for name, text in (('interleavings.m', a_patch), ('interleavings.m.second', b_patch)):
            expect(f'record the loom list patch {name}',
                   record(root, 'interleavings::m', f'falsifications/{name}.patch', text,
                          no_replay=True, out=io.StringIO(), err=io.StringIO(), loom=True), 0)
        red = (1, 'running 1 test\ntest result: FAILED. 0 passed; 1 failed;\n', 0.0, False)
        green = (0, 'running 1 test\ntest result: ok. 1 passed;\n', 0.0, False)
        calls, answers = [], []

        def fake_layout(path):
            return ([('loom_mailbox', 'lib', 'src/lib.rs')], str(root / 'target'))

        def fake_run(argv, limit, cwd, env=None):
            calls.append((argv, limit, cwd, env))
            return answers.pop(0)

        def reset():
            (root / 'src' / 'lib.rs').write_text(model)
            calls.clear()
            answers.clear()

        def run():
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = main(['falsify.py', '--loom', '--manifest-path', str(root / 'Cargo.toml')])
            return code, out.getvalue(), err.getvalue()

        g = globals()
        saved = g['crate_layout'], g['run_bounded']
        g['crate_layout'], g['run_bounded'] = fake_layout, fake_run
        try:
            reset()
            answers.extend([red, green])
            code, out, err = run()
            expect('a surviving loom patch in a list exits 1', code, 1)
            expect('both loom patches replayed', len(calls), 2)
            expect('both loom runs carry --cfg loom',
                   [c[3]['RUSTFLAGS'] for c in calls], ['--cfg loom -D warnings'] * 2)
            expect('stderr names the second patch on the survivor line',
                   'SURVIVOR' in err and 'interleavings.m.second.patch' in err, True)
            expect('the loom tree is restored after a survivor',
                   (root / 'src' / 'lib.rs').read_text(), model)
            reset()
            answers.extend([red, red])
            code, out, err = run()
            expect('a loom list where both turn red exits 0', code, 0)
            expect('both loom patches replayed again', len(calls), 2)
            expect('the loom tree is restored after red',
                   (root / 'src' / 'lib.rs').read_text(), model)
        finally:
            g['crate_layout'], g['run_bounded'] = saved

    print('falsify selftest: %s' % ('ok' if ok else 'FAILED'))
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main(sys.argv))
