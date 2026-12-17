"""What can be read from git about the crates milestone 857 (crates released on their own) releases.

Two readers share it, so they cannot disagree about what "clean" means:

- `script/crate-standalone`, which adds what git cannot answer: a build, the name's ratification
  status through `script/names` (information only), and stock Kani with each falsification patch.
- `script/metrics`, which may read only git, so its `crate-release` and `crate-proofs` measures are
  the static half alone. Its CSV says so in its column names: `crates_standalone_static`.

Name: provisional, minted 2026-10-11 (UTC) by lane/crate-release-gates. A python module under
`helpers/`, outside `script/names`' scope, so this paragraph is its provenance. calef names things;
expect this to change.

# What is read

- A crate's own files, by path relative to `crates/<crate>/`, as a {path: text} dictionary.
- The file, license, notice, manifest and vocabulary checks through the pinned
  `vendor/crate-workflows/helpers/standalone.py`, the template's engine for the same question.
- Its milestone block's `## What is proven` table: `| property | harness |`, one row per property
  the crate must prove, the harness cell a backticked `module::path::harness` or `none yet`.
- `Cargo.lock`, for a crate that has left: a `[[package]]` of that name from crates.io.
- `ALLOWLIST`, the publish allowlist milestone 887 (crate repositories share one CI template)
  builds. Until that file exists, nothing is allowlisted.

# BUGS

- "Proven" here is static: every row names a harness that exists in the crate's source and has a
  falsification patch on disk. That the patch turns its harness red at its own assertion is
  `script/crate-standalone`'s check and the falsification sweep's, which git cannot replay.
- After a crate leaves the tree, its harnesses and patches live in its own repository, which this
  module cannot read. Its proof columns go empty, not zero, and its stage reads from `Cargo.lock`.
"""

from contextlib import contextmanager
import re
import sys
import tempfile
import tomllib
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
for _vendor in (_ROOT / 'vendor/crate-workflows/helpers',
                _ROOT / 'vendor/crate-workflows-names/helpers'):
    if str(_vendor) not in sys.path:
        sys.path.insert(0, str(_vendor))
import standalone  # noqa: E402  - the pinned template's counterpart checks

# The eight per-crate milestones of 857, by number. A crate milestone minted later is added here; a
# block that is not listed is not counted, which is a foot gun, and this comment is where it is
# written down. Derived from the blocks' titles rather than a second list of crate names. 821
# (`portable_executable`) is refused (784's item (g)), so its crate is not counted.
MILESTONES = (813, 814, 815, 816, 817, 818, 819, 820)

# Provisional path, read by milestone 887's allowlist lint once it is built.
ALLOWLIST = 'crates/publish-allowlist.txt'

STAGES = ('in_tree', 'standalone_static', 'proven', 'allowlisted', 'published')

# nife is MIT OR Apache-2.0, and calef ruled on 2026-10-11 (UTC) that its crates are dual licensed
# the same way: "nife is MIT OR Apache-2.0, so we should dual license our crates as well." Both
# files, because GitHub's license detection reads nife itself as Apache-2.0 alone.
LICENSE = standalone.LICENSE
LICENSE_FILES = standalone.LICENSE_FILES
# A crate that adapts a permissively licensed file carries that file's notice (ruled 2026-11-04
# UTC), and its manifest says so by joining the file's license to nife's pair:
# `(MIT OR Apache-2.0) AND ISC`. These are the licenses such a join may name.
NOTICE_LICENSES = standalone.NOTICE_LICENSES
TEXT = standalone.TEXT


def license_is_accepted(field):
    """Is `field` nife's pair, alone or joined with the licenses of adapted files?"""
    return standalone.license_ok(field)


def is_notice_carrier(rel):
    """Is the crate-relative path `rel` a file a notice can sit in: text, or a `LICENSE-<name>`?"""
    name = rel.rsplit('/', 1)[-1]
    if name in standalone.LICENSE_FILES:
        return False
    return rel.endswith(standalone.TEXT) or name.startswith('LICENSE-')


@contextmanager
def _materialized(files):
    """A temporary crate root holding the notice carriers in `files`, for the pinned engine.

    `standalone.notice_licenses` and `standalone.notice_findings` scan a directory; the callers
    here hold a {path: text} map, and this bridge keeps the rule in the engine and out of nife.
    """
    with tempfile.TemporaryDirectory(prefix='crate-release-') as tmp:
        root = Path(tmp)
        for rel, text in files.items():
            if not is_notice_carrier(rel):
                continue
            target = root / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text)
        yield root


def notice_licenses(files):
    """{identifier: first path whose notice opens with it} over {path: text}, minus the own pair."""
    with _materialized(files) as root:
        return standalone.notice_licenses(root)


def notice_findings(files, field):
    """[(step, why)] where the `AND` terms of `field` and the notices in `files` disagree.

    Both directions fail: a notice whose license the field omits, naming the file, and a term no
    notice backs, naming the term. A field that is not in the accepted shape is reported by
    `file_findings`, so it adds nothing here.
    """
    manifest = {'package': {'license': field}}
    with _materialized(files) as root:
        return [('license', why) for why in standalone.notice_findings(root, manifest)]


_TITLE = re.compile(r'^# (\d+)\. `([a-z0-9_]+)`', re.M)
_ROW = re.compile(r'^\|(.*)\|(.*)\|\s*$')
_HARNESS = re.compile(r'`([A-Za-z0-9_:]+)`')


def _normpath(parts):
    out = []
    for p in parts:
        if p in ('', '.'):
            continue
        if p == '..':
            if not out:
                return None
            out.pop()
        else:
            out.append(p)
    return out


def manifest_findings(manifest):
    """[(step, why)] from a crate's own `Cargo.toml` text, and whether a dependency leaves it."""
    found, leaves = [], False
    m = tomllib.loads(manifest)
    pkg = m.get('package', {})
    for table in ('dependencies', 'dev-dependencies', 'build-dependencies'):
        for name, spec in m.get(table, {}).items():
            if isinstance(spec, dict) and 'path' in spec and _normpath(spec['path'].split('/')) is None:
                found.append(('manifest', f"path dependency leaves the crate: {name} ({spec['path']})"))
                leaves = True
    inherited = [k for k, v in pkg.items() if isinstance(v, dict) and v.get('workspace')]
    found += [('manifest', f'inherits `{key}` from the nife workspace') for key in inherited]
    found += [('manifest', f'feature named for nife: {f}') for f in m.get('features', {})
              if 'nife' in f.lower()]
    found += [('manifest', why) for why in standalone.manifest_findings(m, allow_unpublished=True)]
    return found, leaves


def inline_inherited(manifest, workspace_package):
    """`manifest` with each key it inherits from the workspace written out, for a copy outside it.

    A `<key>.workspace = true` line becomes `<key> = "<value>"` from `workspace_package` (the root
    manifest's `[workspace.package]` table), and a `[lints]` table that only says
    `workspace = true` is dropped, since its tables cannot be inlined line for line. The result
    builds outside the workspace, so the build reports what blocks it next. `manifest_findings` has
    already reported each inherited key; inlining them does not clear that finding.
    """
    text = re.sub(r'(?ms)^\[lints\]\s*\nworkspace\s*=\s*true\s*\n', '', manifest)
    for key, value in workspace_package.items():
        text = re.sub(rf'(?m)^{re.escape(key)}\.workspace\s*=\s*true', f'{key} = "{value}"', text)
    return text


def file_findings(root_names, license_field):
    """[(step, why)] for what a stranger needs at the crate's root."""
    manifest = {'package': {'license': license_field}}
    return [('files', why) for why in standalone.file_findings(root_names, manifest)]


_NAME_LINE = re.compile(r'^\s*(//[!/]|#) ?Name:')


def strip_name_blocks(text, remove=False):
    """`text` with its `Name:` blocks blanked, as the change that breaks a crate out will leave it.

    A block is a `Name:` line behind `//!`, `///` or `#`, with the continuation lines that carry the
    same marker, and the bare marker line that set it off. Each such line becomes an empty line, so
    a line number in the result is a line number in the file. With `remove`, the lines are deleted
    instead, which is what the move commit does (`script/crate-move`). A ruling of 2026-10-26 (UTC):
    a crate that leaves is a third-party crate and nife keeps no record of its names.
    """
    lines, i, gone = text.split('\n'), 0, set()
    while i < len(lines):
        m = _NAME_LINE.match(lines[i])
        if not m:
            i += 1
            continue
        marker = m.group(1)
        if i and lines[i - 1].strip() == marker:
            gone.add(i - 1)
        gone.add(i)
        i += 1
        while i < len(lines) and lines[i].lstrip().startswith(marker) \
                and lines[i].lstrip()[len(marker):].strip():
            gone.add(i)
            i += 1
    if remove:
        # A block set off by empty lines on both sides, as a crate root's `//!` paragraph is,
        # would leave two empty lines in a row, which rustfmt refuses: one of them goes too.
        for n in sorted(gone):
            if n + 1 not in gone and n + 1 < len(lines) and not lines[n + 1].strip():
                start = n
                while start - 1 in gone:
                    start -= 1
                if start == 0 or not lines[start - 1].strip():
                    gone.add(n + 1)
        return '\n'.join(line for n, line in enumerate(lines) if n not in gone)
    return '\n'.join('' if n in gone else line for n, line in enumerate(lines))


def citation_findings(files):
    """[(step, why)], one per kind of citation, over {relative path: text}."""
    texts = {path: text for path, text in files.items() if path.endswith(TEXT)}
    return [('citations', why) for why in standalone.citation_findings(texts)]


def static_findings(files, root_names):
    """Everything git can answer about whether a crate stands alone, as [(step, why)]."""
    manifest = files.get('Cargo.toml', '')
    found, _leaves = manifest_findings(manifest)
    pkg = tomllib.loads(manifest).get('package', {})
    field = pkg.get('license')
    if isinstance(field, dict) and field.get('workspace'):
        field = LICENSE   # inherited, so nife's own; the inheritance is reported above
    found += file_findings(root_names, field)
    found += notice_findings(files, field)
    found += citation_findings(files)
    return found


def crate_of(block_text):
    """The crate a per-crate block releases, from its title, or None."""
    m = _TITLE.search(block_text)
    return m.group(2) if m else None


def required_properties(block_text):
    """[(property, harness or None)] from the block's `## What is proven` table."""
    if '## What is proven' not in block_text:
        return []
    section = block_text.split('## What is proven', 1)[1].split('\n## ', 1)[0]
    rows = []
    for line in section.split('\n'):
        m = _ROW.match(line)
        if not m or set(m.group(1).strip()) <= set('-') or m.group(1).strip() == 'property':
            continue
        cell = m.group(2).strip()
        h = _HARNESS.fullmatch(cell)
        rows.append((m.group(1).strip(), h.group(1) if h else None))
    return rows


def harness_count(files):
    return sum(len(re.findall(r'#\[kani::proof', t)) for p, t in files.items() if p.endswith('.rs'))


def is_proven(harness, files, paths):
    """A named harness that exists in the crate's source and carries a falsification patch."""
    name = harness.split('::')[-1]
    patch = 'falsifications/' + harness.replace('::', '.') + '.patch'
    return patch in paths and any(re.search(r'\bfn ' + re.escape(name) + r'\b', t)
                                  for p, t in files.items() if p.endswith('.rs'))


def published(crate, lock_text):
    """True when `Cargo.lock` takes this crate from crates.io."""
    return bool(re.search(r'name = "' + re.escape(crate) + r'"\nversion = "[^"]+"\nsource = '
                          r'"registry\+https://github.com/rust-lang/crates.io-index"', lock_text))


def allowlisted(crate, allowlist_text):
    return crate in {line.split('#')[0].strip() for line in (allowlist_text or '').split('\n')}


def selftest():
    """`static_findings` catches bad input through the pinned standalone engine."""
    manifest = ('[package]\nname = "x"\nrust-version = "1.85"\nlicense = "%s"\n'
                '[lints.rust]\nmissing_docs = "deny"\nunsafe_op_in_unsafe_fn = "deny"\n'
                "unexpected_cfgs = { level = \"warn\", check-cfg = ['cfg(kani)'] }\n")
    notice = '//! ```text\n//! SPDX-License-Identifier: ISC\n//! ```\n'
    roots = {'README.md', 'LICENSE-MIT', 'LICENSE-APACHE'}
    pair, joined = LICENSE, f'({LICENSE}) AND ISC'

    def why(field, extra):
        files = {'Cargo.toml': manifest % field, **extra}
        return [w for step, w in static_findings(files, roots) if step == 'license']

    assert why(pair, {'src/lib.rs': '//! plain\n'}) == []
    assert why(joined, {'src/lib.rs': notice}) == []
    assert why(joined, {'src/lib.rs': '', 'LICENSE-ISC': 'SPDX-License-Identifier: ISC\n'}) == []
    assert why(pair, {'src/lib.rs': '//! see `SPDX-License-Identifier: GPL-2.0` in prose\n'}) == []
    omitted = why(pair, {'src/lib.rs': notice})
    assert len(omitted) == 1 and omitted[0].startswith('src/lib.rs carries the ISC notice'), omitted
    unbacked = why(joined, {'src/lib.rs': '//! plain\n'})
    assert len(unbacked) == 1 and 'names ISC' in unbacked[0], unbacked
    wrong = why(f'({LICENSE}) AND BSD-2-Clause', {'src/lib.rs': notice})
    assert len(wrong) == 2, wrong

    files = {'Cargo.toml': manifest % pair, 'src/lib.rs': '//! plain\n'}
    assert static_findings(files, roots) == []
    found = static_findings({'Cargo.toml': manifest % 'MIT', 'src/lib.rs': '//! plain\n'}, roots)
    assert any(step == 'files' and 'license field is' in why for step, why in found), found
    assert ('files', 'no LICENSE-MIT') in static_findings(files, {'README.md'})
    assert ('files', 'no README') in static_findings(files, {'LICENSE-MIT', 'LICENSE-APACHE'})

    # features is a top-level manifest table, not a package key.
    bad_manifest = ('[package]\nname = "x"\nlicense = "MIT"\n'
                    '[dependencies]\nfoo = { path = "../foo" }\n'
                    '[lints]\nworkspace = true\n[features]\nnife = []\n')
    mfound, leaves = manifest_findings(bad_manifest)
    assert leaves and [w for _step, w in mfound if 'path dependency leaves' in w], mfound
    assert any('feature named for nife' in w for _step, w in mfound), mfound
    assert any('no rust-version' in w for _step, w in mfound), mfound
    assert any('lints.workspace = true inherits' in w for _step, w in mfound), mfound

    text = '//! ' + '\u00a73 and milestone ' + '4, and target_os = "nife"\n'
    cited = citation_findings({'src/lib.rs': text})
    assert len(cited) == 3 and all(step == 'citations' for step, _w in cited), cited

    inherited = '[package]\nname = "x"\nlicense.workspace = true\n\n[lints]\nworkspace = true\n\n[dependencies]\n'
    assert inline_inherited(inherited, {'license': LICENSE}) == \
        f'[package]\nname = "x"\nlicense = "{LICENSE}"\n\n[dependencies]\n', inline_inherited(inherited, {'license': LICENSE})
    assert 'workspace' not in inline_inherited(inherited, {'license': LICENSE})
    print('crate_release selftest: ok')


if __name__ == '__main__':
    import sys
    if sys.argv[1:] == ['--selftest']:
        selftest()
    else:
        sys.exit('usage: crate_release.py --selftest')
