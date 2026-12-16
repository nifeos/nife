#!/usr/bin/env python3
"""Read the `Name:` provenance block that the naming grammar puts at a name.

Name: provisional, minted 2026-12-15 (UTC) by lane/300-ratified-names.

    python3 name_block.py check --manifest Cargo.toml [--summary FILE] FILE...
    python3 name_block.py check --manifest Cargo.toml --census NAMES --ratified FILE...
    python3 name_block.py list  --manifest Cargo.toml --census NAMES
    python3 name_block.py --selftest

**Why this file exists.** A published name is a contract, so a release must read the record that
says the name was ruled (`partsfoundry/crate-workflows#300`). The record is not a table and not a
new format: it is the `Name:` block that `nifeos/record:design/naming/provenance.md` already
defines, written in the doc comment of the thing it names. This module reads that block, and the
release path's refusing mode joins it to the census `name_census_json.py` writes: every name that
file lists must carry a `ratified` block before anything is uploaded. `check` alone reports and
exits 0 on every finding; `check --census NAMES --ratified` is the one mode that refuses.

**The grammar is nifeos's, unchanged**, and this module matches the shapes that
`nifeos/nife:helpers/name_provenance.py` accepts rather than inventing any:

- a header is the comment prefix, at most one space, then `Name:` (`_head`, `name_provenance.py`);
- the block runs from that line to the end of its comment run, across paragraph breaks, and a
  second `Name:` line in the same run is a stray that nothing reads (`block`, `strays`);
- the text after `Name:` opens with one of the four states: `provisional`, `unrecorded`,
  `recorded`, `ratified` (`classify`);
- `ratified` carries its date outside the parenthetical, and `recorded` carries its citation;
- the parenthetical is never read, so `(calef, milestone 96)` and `(UTC)` both pass.

**The one reading beyond nife's `classify`** is the date, and the specification asks for it: a
`ratified` date the calendar does not have, and a date after this run, are both refused as form
(whether the ruling happened on that date is not a question this module asks). No other field of
the block is judged.

**What a block may also be wrong about.** A line that reads as a header and is not the one read
(bold, a heading, extra indentation, another comment marker), an ad-hoc opener such as
`**Provisional name**`, and a block whose first sentence claims more than the one name it sits on
(`every constant below`) are reported. Those judgments are nifeos's `strays`, `AD_HOC` and
`coverage_claims`, kept whole so the two trees do not drift.

**No network, no cargo.** The manifest is read with `tomllib`; nothing here runs a build, and the
one path a message builds is the manifest's own directory plus the file the caller passed.

**Provisional names.** `name_block` (this module), `name-block:` (the prefix of every message) and
`public names` (the report's title) are minted here and are not ratified; the report of the pull
request that adds them names all three for the naming pass.
"""

import argparse
import contextlib
import io
import os
import re
import sys
import tempfile
import tomllib
from datetime import date as CalendarDate
from pathlib import Path

LABEL = 'name-block'   # provisional: the prefix of every line this module prints

# The four words, in the order `provenance.md` lists them.
STATES = ('provisional', 'unrecorded', 'recorded', 'ratified')

# ---- the block, exactly as `name_provenance.py` reads it ----------------------------------------

# The four words, and the two fields one of them carries. Order matters here as in nife: the
# alternation is the vocabulary, and `provisional` is a claim about intent where the rest are
# claims about the record.
_HEAD = re.compile(r'(ratified|recorded|unrecorded|provisional)\b')
_DATE = re.compile(r'ratified (\d{4}-\d{2}-\d{2})\b')
CITED = re.compile(r'^recorded \([^()]+\)')

# A line that shows the form rather than making a claim. It is dropped from `strays` only; the line
# the parse actually read is never dropped, so a block holding a placeholder still reports.
_TEMPLATE = re.compile(r'<[^<>]+>')

# Markdown a header can wear while still reading as one. Backticks are deliberately absent: a
# backticked `Name:` is a mention of the convention and is not a block.
_MARKUP = re.compile(r'^[\s*_#>]+')

# A surface's block prefix says which comment markers to scan for a header shaped line. A block
# written `///` in a `//!` file is exactly the mistake `strays` exists to find.
COMMENT_MARKERS = {'//!': ('//!', '///', '//'), '///': ('///',)}

STRAY_MARKUP = 'markup'    # markdown between the comment marker and `Name:`
STRAY_INDENT = 'indent'    # more whitespace than the single space the parse allows
STRAY_MARKER = 'marker'    # a comment marker other than this surface's
STRAY_SECOND = 'second'    # it parses; it is simply not the first, so nothing reads it

STRAY_WHY = {
    STRAY_MARKUP: 'markdown sits between the comment marker and `Name:`',
    STRAY_INDENT: 'it is indented more than the one space the parse allows',
    STRAY_MARKER: 'a comment marker other than the one this surface reads sits in front of it',
    STRAY_SECOND: 'nothing reads past the first block',
}

# What a block can be wrong about, as a token rather than a sentence.
NO_STATUS = 'status'      # it does not open with one of the four words
NO_DATE = 'date'          # `ratified` without a date places no ruling
NO_CITATION = 'citation'  # `recorded` without a citation has not made its claim
NO_CALENDAR = 'calendar'  # the calendar has no such day
NO_FUTURE = 'future'      # the date is after this run


class Broken(Exception):
    """The call cannot be read: no file list, no census, or a census the source disagrees with."""


def head(prefix):
    """The one header spelling the grammar reads: the prefix, at most one space, then `Name:`."""
    return re.compile(rf'^{re.escape(prefix)} ?Name:\s*(.*)$')


def first_block(text, prefix):
    """`(header line, block text)` for the first `Name:` block, or None when there is none.

    A continuation is the next comment line at the same prefix, across paragraph breaks: an empty
    comment line is a break and the end of the comment run is the terminator. That is
    `name_provenance.block`, which widened from the first empty line because the older reading hid
    91 refusals.
    """
    lines = text.split('\n')
    header = head(prefix)
    cont = re.compile(rf'^{re.escape(prefix)} (\S.*)$')
    empty = re.compile(rf'^{re.escape(prefix)}\s*$')
    for number, line in enumerate(lines, 1):
        found = header.match(line)
        if not found:
            continue
        parts = [found.group(1).strip()]
        for later in lines[number:]:
            if empty.match(later):
                parts.append('\n')     # a paragraph break, kept because it bounds a clause
                continue
            following = cont.match(later)
            if not following:
                break                  # the comment run ended, and so does the block
            parts.append(following.group(1).strip())
        joined = ' '.join(part for part in parts if part)
        return number, re.sub(r' *\n *', '\n', joined).strip()
    return None


def header_lines(text, prefix):
    """Every `(line number, line)` a reader would take as this surface's header. 1-based."""
    out = []
    for number, line in enumerate(text.split('\n'), 1):
        bare = line.lstrip()
        marker = next((one for one in COMMENT_MARKERS[prefix] if bare.startswith(one)), None)
        if marker is None:
            continue
        if _MARKUP.sub('', bare[len(marker):]).startswith('Name:'):
            out.append((number, line))
    return out


def stray_reason(line, prefix):
    """Why `first_block` could not have read this header shaped line, as a `STRAY_*` token."""
    if not line.startswith(prefix):
        return STRAY_INDENT if line.lstrip().startswith(prefix) else STRAY_MARKER
    rest = line[len(prefix):]
    if head(prefix).match(line):
        return STRAY_SECOND
    return STRAY_INDENT if rest.lstrip().startswith('Name:') else STRAY_MARKUP


def strays(text, prefix):
    """`(line number, line, why)` for every header shaped line that is not the one read."""
    lines = text.split('\n')
    read = next((number for number, line in enumerate(lines, 1) if head(prefix).match(line)), None)
    out = []
    for number, line in header_lines(text, prefix):
        if number == read or _TEMPLATE.search(line):
            continue
        out.append((number, line, stray_reason(line, prefix)))
    return out


def parse(text):
    """`(state, date)` from one block's text; the date is set only on `ratified`."""
    found = _HEAD.match(text)
    state = found.group(1) if found else None
    dating = _DATE.match(text) if state == 'ratified' else None
    return state, dating.group(1) if dating else None


def classify(text, today=None):
    """`(state, date, problem)` for one block. `problem` is None when the block is well formed.

    The date is read as form only: a day the calendar does not have, and a day after this run, both
    leave the block with no state, because a ratification nobody can place is not a ratification.
    """
    state, date = parse(text)
    if state is None:
        return None, None, NO_STATUS
    if state == 'ratified':
        if date is None:
            return None, None, NO_DATE
        try:
            day = CalendarDate.fromisoformat(date)
        except ValueError:
            return None, date, NO_CALENDAR
        if day > (today or CalendarDate.today()):
            return None, date, NO_FUTURE
    if state == 'recorded' and not CITED.match(text):
        return None, None, NO_CITATION
    return state, date, None


# ---- the items a `///` run can document, as `name_provenance.py` names them ---------------------

_ITEM = re.compile(
    r'^\s*(?:pub(?:\s*\([^)]*\))?\s+)?'
    r'(?:(?:const|async|unsafe|default|extern(?:\s+"[^"]*")?)\s+)*'
    r'(fn|const|static|struct|enum|union|trait|type|mod|macro_rules!)(?![A-Za-z0-9_])\s*(?:mut\s+)?'
    r'([A-Za-z_][A-Za-z0-9_]*)')
# A struct field or an enum variant, the two things a `///` documents that are not items.
_FIELD = re.compile(r'^\s*(?:pub(?:\s*\([^)]*\))?\s+)?([a-z_][A-Za-z0-9_]*)\s*:(?!:)')
_VARIANT = re.compile(r'^\s*([A-Z][A-Za-z0-9_]*)\s*(?:[,({=]|$)')
ITEM_KINDS = {'fn': 'function', 'const': 'constant', 'static': 'constant', 'struct': 'type',
              'enum': 'type', 'union': 'type', 'trait': 'type', 'type': 'type', 'mod': 'module',
              'macro_rules!': 'macro'}

# A doc line that calls itself a provisional name in bold, or `Name provisional` with or without
# emphasis. It reads as a record to a person and is invisible to the parse.
AD_HOC = re.compile(r'^(?:\*\*Provisional names?\b|[*_]*Name provisional\b)')

_DOC_RUN = re.compile(r'^\s*///(?!/)')


def declares(line, name):
    """True when one source line declares `name` as an item, a field or a variant."""
    for pattern in (_ITEM, _FIELD, _VARIANT):
        found = pattern.match(line)
        if found and found.groups()[-1] == name:
            return True
    return False


def attached_at(lines, index):
    """`(line, what, name)` for the item a doc run ending above `index` (0-based) documents.

    Steps over attribute lines and blank or comment lines the way `name_provenance.attached` does.
    """
    depth = 0
    while index < len(lines):
        stripped = lines[index].strip()
        if depth or stripped.startswith('#[') or stripped.startswith('#!['):
            depth += stripped.count('[') - stripped.count(']')
            depth = max(depth, 0)
            index += 1
            continue
        if not stripped or stripped.startswith('//'):
            index += 1
            continue
        found = _ITEM.match(lines[index])
        if found:
            return index + 1, ITEM_KINDS[found.group(1)], found.group(2)
        found = _FIELD.match(lines[index])
        if found:
            return index + 1, 'field', found.group(1)
        found = _VARIANT.match(lines[index])
        if found:
            return index + 1, 'variant', found.group(1)
        return None
    return None


def runs(text):
    """One dict per `///` run: the line it opens on, the item it documents, and what is read."""
    lines = text.split('\n')
    index = 0
    while index < len(lines):
        if not _DOC_RUN.match(lines[index]):
            index += 1
            continue
        start = index
        while index < len(lines) and _DOC_RUN.match(lines[index]):
            index += 1
        body = [line.strip() for line in lines[start:index]]
        run_text = '\n'.join(body)
        found = first_block(run_text, '///')
        where = attached_at(lines, index)
        header = next((start + 1 + offset for offset, line in enumerate(body)
                       if head('///').match(line)), start + 1)
        yield {'start': start + 1, 'line': header, 'text': run_text,
               'block': found[1] if found else None,
               'item_line': where[0] if where else None,
               'what': where[1] if where else None,
               'name': where[2] if where else None,
               'strays': [(start + number, line, why)
                          for number, line, why in strays(run_text, '///')],
               'ad_hoc': [start + 1 + offset for offset, line in enumerate(body)
                          if AD_HOC.match(line[3:].strip())]}


def documented(text):
    """Every `///` run that carries or imitates a header: a block, a stray, or an ad-hoc opener."""
    for run in runs(text):
        if run['block'] is not None or run['strays'] or run['ad_hoc']:
            yield run


def defined_names(text):
    """`(defined, blocked)`: every item name this file defines, and those carrying a block."""
    defined = {found.group(2) for found in map(_ITEM.match, text.split('\n')) if found}
    blocked = {run['name'] for run in runs(text) if run['block'] is not None and run['name']}
    return defined, blocked


# ---- a block that claims names beyond the one it sits on ----------------------------------------
#
# Ported whole from `name_provenance.coverage_claims`: a quantifier over a kind of item, or a list
# of backticked names the same file defines with no block of their own. A list item that gains its
# own block stops counting; a quantifier names nobody, so it is reworded.

_KIND = r'(?:item|function|constant|type|variant|field|method|row|value|entry point|test)'
QUANTIFIER = re.compile(
    rf'\b(?:every|each|all)\s+(?:public\s+)?{_KIND}s?\b'
    rf'|\bboth\s+(?:\w+\s+)?{_KIND}s\b'
    r'|\b(?:two|three|four|five|six|seven|eight|nine|ten)\s+(?:\w+\s+)?(?:below|above)\b'
    rf'|\b{_KIND}s?\s+(?:below|above)\b', re.I)
_LISTED = re.compile(r'\[?`([A-Za-z_][A-Za-z0-9_]*)!?(?:\(\))?`\]?')
_CONTINUES = re.compile(r'^[\s,/]*(?:and\s+)?$')
_OPENS = re.compile(r'(?:\(|,|(?<!named )\bfor(?: this| the)?|\balong with|,\s*with|\bhere:)\s*$')


def lead(text):
    """A block's first sentence: the state and what it covers."""
    first = text.split('\n')[0]
    return re.split(r"(?<=[a-z0-9)\]`'])\.(?:\s|$)", first)[0]


def coverage_claims(text, own, unblocked):
    """What a block's first sentence claims beyond `own`: a quantifier, or each listed bare name."""
    first = lead(text)
    out = [found.group(0) for found in QUANTIFIER.finditer(first)]
    end, claimed = None, False
    for found in _LISTED.finditer(first):
        between = first[end if end is not None else 0:found.start()]
        if end is None or not _CONTINUES.match(between):
            claimed = bool(_OPENS.search(between))
        end = found.end()
        name = found.group(1)
        if claimed and name != own and name in unblocked:
            out.append(f'`{name}`')
    return out


# ---- the crate a manifest names ------------------------------------------------------------------

def crate_of(manifest):
    """`{name, path, kind}`: the package name and the file holding its `//!` header.

    The crate's own block is a `//!` paragraph in the crate root, which is `src/lib.rs`, the
    manifest's `[lib] path`, or, for a crate whose only target is a `[[bin]]`, `src/main.rs`.
    """
    try:
        with open(manifest, 'rb') as handle:
            data = tomllib.load(handle)
    except OSError as error:
        raise Broken(f'`{manifest}` cannot be read, so nothing was judged; {error.strerror}.')
    except tomllib.TOMLDecodeError as error:
        raise Broken(f'`{manifest}` is not TOML, so nothing was judged; {error}.')
    package = data.get('package')
    if not package or 'name' not in package:
        raise Broken(f'`{manifest}` names no package, so nothing was judged.')
    directory = os.path.dirname(manifest)
    lib = data.get('lib', {}).get('path', 'src/lib.rs')
    for relative, kind in ((lib, 'crate'), ('src/main.rs', 'program')):
        path = os.path.join(directory, relative) if directory else relative
        if os.path.isfile(path):
            return {'name': package['name'], 'path': path, 'kind': kind}
    raise Broken(f'`{manifest}` has neither `{lib}` nor `src/main.rs`, so nothing was judged.')


def read_text(path):
    """One file's text, or `Broken` naming what could not be read."""
    try:
        return Path(path).read_text(encoding='utf-8', errors='replace')
    except OSError as error:
        raise Broken(f'`{path}` cannot be read, so nothing was judged; {error.strerror}.')


# ---- the findings ---------------------------------------------------------------------------------

def state_finding(path, line, problem, text, date):
    """The two lines for a block that does not classify: the finding, then its fix."""
    opening = text.split('\n')[0].strip()
    where = f'{path}:{line}'
    if problem == NO_STATUS:
        word = opening.split()[0].rstrip('.,:;') if opening else ''
        allowed = ', '.join(f'`{state}`' for state in STATES)
        return (f'{LABEL}: {where} the block opens `{word}`, which is not one of the four states: '
                f'{allowed}.',
                f'{LABEL}: write the state first, as `Name: provisional. <what was considered>`.')
    if problem == NO_DATE:
        return (f'{LABEL}: {where} the block says `ratified` and carries no date, so nothing '
                f'places the ruling.',
                f'{LABEL}: the date sits outside the parentheses, '
                f'`Name: ratified 2026-12-15 (calef, universal_serial_bus_host#95).`')
    if problem == NO_CALENDAR:
        return (f'{LABEL}: {where} the block says `ratified {date}`, and the calendar has no such '
                f'day.',
                f'{LABEL}: write the day the ruling happened, '
                f'`Name: ratified <YYYY-MM-DD> (<who>, <where>).`')
    if problem == NO_FUTURE:
        return (f'{LABEL}: {where} the block says `ratified {date}`, a date after this run, so the '
                f'ruling has not happened.',
                f'{LABEL}: write the day the ruling happened, '
                f'`Name: ratified <YYYY-MM-DD> (<who>, <where>).`')
    return (f'{LABEL}: {where} the block says `recorded` and cites nothing, so it has not made its '
            f'claim.',
            f'{LABEL}: a `recorded` block opens with its citation, as '
            f'`Name: recorded (milestone 96). <what the tree already argues>`.')
    

def stray_finding(path, number, why, first_line, prefix):
    """The two lines for a header shaped line the parse did not read."""
    if why == STRAY_SECOND:
        return (f'{LABEL}: {path}:{number} a second Name: block sits below the one read at line '
                f'{first_line}, and nothing reads past the first.',
                f'{LABEL}: delete it, or move the name it records to its own item.')
    return (f'{LABEL}: {path}:{number} a line reads as a Name: block and the parse cannot read it, '
            f'because {STRAY_WHY[why]}.',
            f'{LABEL}: write it as `{prefix} Name: <state>. <the record>` at the start of its '
            f'comment line.')


def ad_hoc_finding(path, number):
    """The two lines for an ad-hoc provisional opener."""
    return (f'{LABEL}: {path}:{number} a doc line opens `**Provisional name**`, which reads as a '
            f'record and is not one.',
            f'{LABEL}: write `Name: provisional. <what was considered>` in a Name: paragraph.')


def claim_finding(path, line, claim):
    """The two lines for a block that records more than the one name it sits on."""
    return (f'{LABEL}: {path}:{line} the block says `{claim}`, and a block records one name.',
            f'{LABEL}: give each name it claims its own block.')


def block_findings(path, line, text, own, unblocked):
    """Every finding one block raises, as `(path, line, first line, second line)`."""
    state, date, problem = classify(text)
    if problem:
        first, second = state_finding(path, line, problem, text, date)
        return [(path, line, first, second)]
    claims = coverage_claims(text, own or '', unblocked)
    if not claims:
        return []
    first, second = claim_finding(path, line, claims[0])
    return [(path, line, first, second)]


# ---- check: the report -----------------------------------------------------------------------------

def check(manifest, files, summary=None):
    """Report every block in the crate and in `files`; exit 0 whatever it finds."""
    if not files:
        raise Broken(f'no .rs file was passed for {manifest}, so nothing was judged; the step\'s '
                     f'file list is broken.')
    crate = crate_of(manifest)
    findings = []

    root = read_text(crate['path'])
    found = first_block(root, '//!')
    blocks = 0
    if found:
        blocks += 1
        findings += block_findings(crate['path'], found[0], found[1], crate['name'], set())
    first_line = found[0] if found else 1
    for number, line, why in strays(root, '//!'):
        if line.lstrip().startswith('///'):
            continue    # an item's own block, read with the `///` pass over that file
        findings.append((crate['path'], number,
                         *stray_finding(crate['path'], number, why, first_line, '//!')))
    for number, line in enumerate(root.split('\n'), 1):
        if line.startswith('//!') and AD_HOC.match(line[3:].strip()):
            findings.append((crate['path'], number, *ad_hoc_finding(crate['path'], number)))

    for path in files:
        text = read_text(path)
        defined, blocked = defined_names(text)
        unblocked = defined - blocked
        for run in documented(text):
            if run['block'] is not None:
                blocks += 1
                findings += block_findings(path, run['line'], run['block'], run['name'], unblocked)
            for number, line, why in run['strays']:
                first, second = stray_finding(path, number, why, run['line'], '///')
                findings.append((path, number, first, second))
            for number in run['ad_hoc']:
                findings.append((path, number, *ad_hoc_finding(path, number)))

    findings = sorted(set(findings))
    for _path, _line, first, second in findings:
        print(first)
        print(second)
    total = (f'{LABEL}: {blocks} block{"" if blocks == 1 else "s"} read, every one well formed.'
             if not findings else
             f'{LABEL}: {blocks} block{"" if blocks == 1 else "s"} read, '
             f'{len(findings)} finding{"" if len(findings) == 1 else "s"}.')
    print(total)
    if summary:
        with open(summary, 'a', encoding='utf-8') as out:
            out.write(f'### Public names (report only)\n\n{total}\n\n')
            if findings:
                lines = [line for finding in findings for line in finding[2:]]
                out.write('```\n' + '\n'.join(lines) + '\n```\n')
    return 0


# ---- list: each name's state -----------------------------------------------------------------------

def read_census(path):
    """`[{file, line, kind, path}]` from a NAMES file, one `<file>:<line>\\t<kind>\\t<path>` a line."""
    try:
        text = Path(path).read_text(encoding='utf-8', errors='replace')
    except OSError as error:
        raise Broken(f'the census at {path} cannot be read, so nothing was judged; '
                     f'{error.strerror}.')
    rows = []
    for number, raw in enumerate(text.split('\n'), 1):
        if not raw.strip():
            continue
        fields = raw.split('\t')
        if len(fields) != 3 or not fields[0].rsplit(':', 1)[-1].isdigit():
            raise Broken(f'the census at {path} line {number} is not '
                         f'`<file>:<line>\\t<kind>\\t<path>`, so nothing was judged.')
        where, kind, name = fields
        file, _, line = where.rpartition(':')
        rows.append({'file': file, 'line': int(line), 'kind': kind, 'path': name})
    return rows


def joins(census_line, item_line, lines):
    """True when the census line and the declaration name the same item.

    The declaration is normally at the census line. A span may instead start at the first attribute
    above it, so an attribute block between the two also joins, and so does a run of blank or
    comment lines below it.
    """
    if census_line == item_line:
        return True
    if item_line > census_line:
        depth = 0
        for index in range(census_line, item_line - 1):
            text = lines[index].strip()
            if depth or text.startswith('#[') or text.startswith('#!['):
                depth += text.count('[') - text.count(']')
                depth = max(depth, 0)
                continue
            if not text:
                continue
            return False
        return True
    return all(not lines[index].strip() or lines[index].strip().startswith('//')
               for index in range(item_line, census_line - 1))


def item_block(text, file, line, path):
    """`(header line, block)` at the item `path` names, or None when the item carries none.

    `Broken` when the census and the source disagree: no doc run attaches to that line and no item
    is declared there.
    """
    bare = path.rsplit('::', 1)[-1]
    lines = text.split('\n')
    for run in runs(text):
        if run['item_line'] and run['name'] == bare and joins(line, run['item_line'], lines):
            return (run['line'], run['block']) if run['block'] is not None else None
    if 1 <= line <= len(lines) and declares(lines[line - 1], bare):
        return None
    raise Broken(f'`{bare}` is in the census at {file}:{line} and no doc run attaches to it; '
                 f'the census and the source disagree.')


def read_rows(manifest, census):
    """`(crate, rows)` from a census the release may judge, or `Broken` naming the bad call.

    The crate's own name is the first row. A census with no row at all is a broken build, and so
    is one whose first row is another crate; both refuse.
    """
    crate = crate_of(manifest)
    rows = read_census(census)
    if not rows:
        raise Broken(f'the census at {census} holds no name, so nothing was judged; the rustdoc '
                     f'build or its output path is broken.')
    if rows[0]['path'] != crate['name']:
        raise Broken(f'`{crate["name"]}` is not in the census; the census is stale or belongs to '
                     f'another crate.')
    return crate, rows


def row_block(row, census, cache):
    """`(header line, block)` for one census row, or None when the name carries no block."""
    if row['file'] not in cache:
        cache[row['file']] = read_text(row['file'])
    text = cache[row['file']]
    if row['kind'] in ('crate', 'program'):
        return first_block(text, '//!')
    if row['kind'] == 'item':
        return item_block(text, row['file'], row['line'], row['path'])
    raise Broken(f'the census at {census} names kind `{row["kind"]}` for {row["path"]}, '
                 f'and this reader knows `crate`, `program` and `item`.')


def list_states(manifest, census):
    """Print `<file>:<line> <kind> <path> <state>`, the crate's own name first; exit 0."""
    _crate, rows = read_rows(manifest, census)
    cache = {}
    for row in rows:
        found = row_block(row, census, cache)
        state = '-'
        if found:
            read_state, date, problem = classify(found[1])
            if problem:
                first, second = state_finding(row['file'], found[0], problem, found[1], date)
                print(first)
                print(second)
            else:
                state = read_state
        print(f'{row["file"]}:{row["line"]} {row["kind"]} {row["path"]} {state}')
    return 0


# ---- the publish refusal: every name in the census must read `ratified` ----------------------------

_PROBLEM_PHRASE = {
    NO_STATUS: 'it does not open with one of the four states',
    NO_DATE: '`ratified` with no date',
    NO_CALENDAR: '`ratified` on a day the calendar does not have',
    NO_FUTURE: '`ratified` with a date after this run',
    NO_CITATION: '`recorded` with no citation',
}


def absent_finding(row):
    """The two lines for a census name whose item carries no block at all."""
    where = f'{row["file"]}:{row["line"]}'
    if row['kind'] in ('crate', 'program'):
        return (f'{LABEL}: {where} `{row["path"]}` is the crate\'s own name and its `//!` header '
                f'carries no Name: block.',
                f'{LABEL}: add the block as the last paragraph of the crate docs:\n'
                f'    //! Name: ratified <YYYY-MM-DD> (<who>, <where>).')
    return (f'{LABEL}: {where} `{row["path"]}` is published by this release and carries no Name: '
            f'block.',
            f'{LABEL}: its block is a paragraph of its doc comment, after the prose:\n'
            f'    /// Name: ratified <YYYY-MM-DD> (<who>, <where>).')


def non_ratified_finding(row, line, state):
    """The two lines for a block whose state is not `ratified`."""
    where = f'{row["file"]}:{line}'
    if state == 'provisional':
        return (f'{LABEL}: {where} `{row["path"]}` is Name: provisional, so this release may not '
                f'publish it.',
                f'{LABEL}: ratify it and write `Name: ratified <YYYY-MM-DD> (<who>, <where>).`, '
                f'or take the item out of this release.')
    return (f'{LABEL}: {where} `{row["path"]}` is Name: {state}, and a release publishes '
            f'`ratified` names only.',
            f'{LABEL}: write `Name: ratified <YYYY-MM-DD> (<who>, <where>).` once the name is '
            f'ruled.')


def broken_finding(row, line, problem, date):
    """The two lines for a block the parse cannot read, naming the item as well as the reason."""
    where = f'{row["file"]}:{line}'
    _first, second = state_finding(row['file'], line, problem, '', date)
    return (f'{LABEL}: {where} `{row["path"]}` has a Name: block the parse cannot read: '
            f'{_PROBLEM_PHRASE[problem]}.', second)


def ratified_mode(manifest, census, files):
    """Refuse a release while any name in the census lacks a `ratified` block; exit 1 and list all.

    Every unratified name is printed, not the first: the remedy is a batch of blocks, and a run
    that showed one name would need one dispatch per name. Exit 2 is a call that cannot be read,
    which is not a finding and never a pass.
    """
    if not files:
        raise Broken(f'no .rs file was passed for {manifest}, so nothing was judged; the step\'s '
                     f'file list is broken.')
    crate, rows = read_rows(manifest, census)
    if len(rows) < 2:
        raise Broken(f'the census at {census} holds no public surface beyond the crate\'s own '
                     f'name, so nothing was judged; the rustdoc build or its output path is '
                     f'broken.')
    cache = {}
    findings = []
    for row in rows:
        found = row_block(row, census, cache)
        if found is None:
            findings.append(absent_finding(row))
            continue
        state, date, problem = classify(found[1])
        if problem:
            findings.append(broken_finding(row, found[0], problem, date))
        elif state != 'ratified':
            findings.append(non_ratified_finding(row, found[0], state))
    if findings:
        for first, second in findings:
            print(first)
            print(second)
        count = len(findings)
        print(f'{LABEL}: {len(rows)} public names, {count} unratified; this release publishes '
              f'none of them.')
        print(f'{LABEL}: ratify each block above and dispatch the release again at this commit.')
        return 1
    print(f'{LABEL}: {len(rows)} public names, every one ratified.')
    return 0


# ---- the selftest ------------------------------------------------------------------------------------

def selftest():
    """Prove the parse, the four states, the report and the join against fixtures made here."""
    ok = True

    def build(root, name, files):
        Path(root, 'Cargo.toml').write_text(
            f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2024"\n',
            encoding='utf-8')
        for relative, body in files.items():
            target = Path(root, relative)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(body, encoding='utf-8')

    def case(label, files, argv, want_exit, want=(), absent=(), extra=()):
        nonlocal ok
        with tempfile.TemporaryDirectory() as root:
            build(root, 'fixture_crate', files)
            for relative, body in extra:
                target = Path(root, relative)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(body, encoding='utf-8')
            out, err = io.StringIO(), io.StringIO()
            with contextlib.chdir(root):
                try:
                    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                        code = main(argv)
                except SystemExit as stop:
                    code = stop.code
            text = out.getvalue() + err.getvalue()
            problems = []
            if code != want_exit:
                problems.append(f'exit {code}, wanted {want_exit}')
            for phrase in want:
                if phrase not in text:
                    problems.append(f'missing {phrase!r}')
            for phrase in absent:
                if phrase in text:
                    problems.append(f'unexpected {phrase!r}')
            if problems:
                ok = False
                print(f'{LABEL}: selftest {label}: ' + '; '.join(problems))
                print(text)

    plain = '//! A fixture crate.\n\npub fn saturating_add_percent(a: u8, b: u8) -> u8 {\n    a\n}\n'
    ratified = ('//! Name: ratified 2026-12-15 (calef, fixture_crate#1).\n//!\n'
                '//! A fixture crate.\n\npub fn saturating_add_percent(a: u8, b: u8) -> u8 {\n'
                '    a\n}\n')
    check = ['check', '--manifest', 'Cargo.toml', 'src/lib.rs']

    # The report's count and its exit, which is what tells a report from a gate.
    case('no block', {'src/lib.rs': plain}, check, 0,
         ['0 blocks read, every one well formed'])
    case('one block', {'src/lib.rs': ratified}, check, 0,
         ['1 block read, every one well formed'])
    # The shapes the grammar accepts, and the one it refuses.
    case('a zone as the citation', {
        'src/lib.rs': ratified.replace('(calef, fixture_crate#1)', '(UTC)')}, check, 0,
         ['1 block read, every one well formed'])
    case('no parenthetical', {
        'src/lib.rs': ratified.replace(' (calef, fixture_crate#1)', '')}, check, 0,
         ['1 block read, every one well formed'])
    case('a refusal clause', {
        'src/lib.rs': ratified.replace(
            '(calef, fixture_crate#1).', '(calef, fixture_crate#1). Refused `sum` (it hid the '
            'clamp).')}, check, 0, ['1 block read, every one well formed'])
    case('no space after the colon', {
        'src/lib.rs': '//! Name:provisional, minted 2026-12-15 (UTC) by a lane.\n//!\n//! A crate.\n'},
         check, 0, ['1 block read, every one well formed'])
    case('ratified without a date', {
        'src/lib.rs': '//! Name: ratified (calef, fixture_crate#1).\n//!\n//! A crate.\n'}, check, 0,
         ['carries no date', 'outside the parentheses'])
    case('the form itself written as a block', {
        'src/lib.rs': '//! Name: ratified <YYYY-MM-DD> (<who>, <where>).\n//!\n//! A crate.\n'},
         check, 0, ['src/lib.rs:1', 'no date'])
    case('a date the calendar lacks', {
        'src/lib.rs': ratified.replace('2026-12-15', '2026-02-30')}, check, 0,
         ['calendar has no such day'])
    case('a date after the run', {
        'src/lib.rs': ratified.replace('2026-12-15', '2999-01-01')}, check, 0,
         ['after this run'])
    case('a state that is not one of the four', {
        'src/lib.rs': ratified.replace('Name: ratified 2026-12-15 (calef, fixture_crate#1).',
                                       'Name: shipped.')}, check, 0,
         ['not one of the four states'])
    case('an indented header', {'src/lib.rs': '  ' + ratified}, check, 0,
         ['0 blocks read', 'indented more than the one space'])

    # A mention is not a block, and an ad-hoc opener is a finding.
    case('a backticked mention', {
        'src/lib.rs': ('//! A fixture crate.\n\n/// Write `Name: ratified 2026-12-15 (UTC).` on '
                       'every item.\npub fn saturating_add_percent() {}\n')}, check, 0,
         ['0 blocks read, every one well formed'], absent=['second block'])
    ad_hoc = ('//! A fixture crate.\n\n/// Adds.\n///\n/// **Provisional name** for the sum.\n'
              'pub fn saturating_add_percent() {}\n')
    case('an ad-hoc opener', {'src/lib.rs': ad_hoc}, check, 0,
         ['src/lib.rs:5', 'reads as a record and is not one'])
    case('a proper provisional block', {
        'src/lib.rs': ad_hoc.replace('**Provisional name** for the sum.',
                                     'Name: provisional. The sum was considered.')}, check, 0,
         ['1 block read'], absent=['reads as a record'])

    # A second header in the same run is unreachable, and the finding names the second line.
    second = ('//! A fixture crate.\n\n/// Adds.\n///\n'
              '/// Name: provisional, minted 2026-12-15 (UTC) by a lane.\n///\n'
              '/// Name: ratified 2026-12-15 (UTC).\npub fn saturating_add_percent() {}\n')
    case('a second block', {'src/lib.rs': second}, check, 0,
         ['src/lib.rs:7', 'nothing reads past the first'])

    # A block records one name.
    claimed = ('//! A fixture crate.\n\n'
               '/// Name: provisional, minted 2026-12-15 (UTC) by a lane, with every constant '
               'below.\npub const FIRST: u8 = 1;\npub const SECOND: u8 = 2;\n')
    case('a block that claims its neighbors', {'src/lib.rs': claimed}, check, 0,
         ['every constant', 'a block records one name'])
    case('a block that names one constant', {
        'src/lib.rs': claimed.replace('with every constant below',
                                      'for the constant this crate reads')}, check, 0,
         ['1 block read'], absent=['a block records one name'])

    # One item, one block, in a doc run above it.
    item = ('//! A fixture crate.\n\n/// Adds two percentages.\n///\n'
            '/// Name: ratified 2026-12-15 (calef, fixture_crate#1).\npub fn '
            'saturating_add_percent(a: u8, b: u8) -> u8 {\n    a\n}\n')
    case('an item block', {'src/lib.rs': item}, check, 0, ['1 block read'])
    case('an item block that cites nothing', {
        'src/lib.rs': item.replace('Name: ratified 2026-12-15 (calef, fixture_crate#1).',
                                   'Name: recorded.')}, check, 0, ['cites nothing'])
    case('an item block with a citation', {
        'src/lib.rs': item.replace('Name: ratified 2026-12-15 (calef, fixture_crate#1).',
                                   'Name: recorded (milestone 96). The tree argues it.')},
         check, 0, ['1 block read, every one well formed'])

    # A crate whose only target is a `[[bin]]` reads `src/main.rs`.
    case('a program', {'src/main.rs': '//! Name: ratified 2026-11-20 (UTC).\n//!\n//! A program.\n'
                                     '\nfn main() {}\n'},
         ['check', '--manifest', 'Cargo.toml', 'src/main.rs'], 0,
         ['1 block read, every one well formed'])

    # A broken caller is exit 2 and says so.
    case('no file passed', {'src/lib.rs': plain}, ['check', '--manifest', 'Cargo.toml'], 2,
         ['no .rs file was passed for Cargo.toml', 'nothing was judged'])

    # The join: each census line finds its item, and a name with no block shows `-`.
    listed = ('//! Name: ratified 2026-12-15 (calef, fixture_crate#1).\n//!\n//! A fixture crate.\n'
              '\n/// Name: ratified 2026-12-15 (calef, fixture_crate#1).\npub fn first() -> u8 {\n'
              '    1\n}\n\n/// Second.\npub fn second() -> u8 {\n    2\n}\n')
    names = ('src/lib.rs:1\tcrate\tfixture_crate\n'
             'src/lib.rs:5\titem\tfixture_crate::first\n'
             'src/lib.rs:11\titem\tfixture_crate::second\n')
    case('list three names', {'src/lib.rs': listed},
         ['list', '--manifest', 'Cargo.toml', '--census', 'NAMES'], 0,
         ['src/lib.rs:1 crate fixture_crate ratified',
          'src/lib.rs:5 item fixture_crate::first ratified',
          'src/lib.rs:11 item fixture_crate::second -'],
         extra=[('NAMES', names)])
    case('list a malformed block', {'src/lib.rs': listed.replace(
              '/// Name: ratified 2026-12-15 (calef, fixture_crate#1).',
              '/// Name: ratified (calef, fixture_crate#1).')},
         ['list', '--manifest', 'Cargo.toml', '--census', 'NAMES'], 0,
         ['carries no date', 'item fixture_crate::first -'], extra=[('NAMES', names)])
    case('list an empty census', {'src/lib.rs': listed},
         ['list', '--manifest', 'Cargo.toml', '--census', 'NAMES'], 2, ['holds no name'],
         extra=[('NAMES', '\n')])
    case('list another crate', {'src/lib.rs': listed},
         ['list', '--manifest', 'Cargo.toml', '--census', 'NAMES'], 2, ['not in the census'],
         extra=[('NAMES', names.replace('crate\tfixture_crate', 'crate\tother_crate'))])
    case('list a line with no item', {'src/lib.rs': listed},
         ['list', '--manifest', 'Cargo.toml', '--census', 'NAMES'], 2,
         ['no doc run attaches to it'],
         extra=[('NAMES', names + 'src/lib.rs:3\titem\tfixture_crate::missing\n')])

    # The publish refusal: every census name must carry a ratified block. The first case is the
    # fully ratified crate the release must let through; the rest are the ways it refuses.
    blocked = ('//! Name: ratified 2026-12-15 (calef, fixture_crate#1).\n'   # 1
               '//!\n'                                                       # 2
               '//! A fixture crate.\n'                                      # 3
               '\n'                                                          # 4
               '/// First.\n'                                                # 5
               '/// Name: ratified 2026-12-15 (calef, fixture_crate#1).\n'    # 6
               'pub fn first() -> u8 {\n'                                    # 7
               '    1\n'                                                     # 8
               '}\n'                                                         # 9
               '\n'                                                         # 10
               '/// Second.\n'                                              # 11
               '/// Name: ratified 2026-12-15 (calef, fixture_crate#1).\n'    # 12
               'pub fn second() -> u8 {\n'                                   # 13
               '    2\n'                                                    # 14
               '}\n')                                                        # 15
    blocked_names = ('src/lib.rs:1\tcrate\tfixture_crate\n'
                     'src/lib.rs:7\titem\tfixture_crate::first\n'
                     'src/lib.rs:13\titem\tfixture_crate::second\n')
    short_names = blocked_names.replace('src/lib.rs:13', 'src/lib.rs:12')
    refuse = ['check', '--manifest', 'Cargo.toml', '--census', 'NAMES', '--ratified', 'src/lib.rs']
    case('every name ratified', {'src/lib.rs': blocked}, refuse, 0,
         ['3 public names, every one ratified.'], extra=[('NAMES', blocked_names)])
    case('a single unratified name', {'src/lib.rs': blocked.replace(
              '/// Name: ratified 2026-12-15 (calef, fixture_crate#1).\npub fn second',
              'pub fn second')}, refuse, 1,
         ['`fixture_crate::second` is published by this release and carries no Name: block',
          '3 public names, 1 unratified', 'dispatch the release again at this commit'],
         absent=['`fixture_crate::first`'], extra=[('NAMES', short_names)])
    case('a provisional name', {'src/lib.rs': blocked.replace(
              '/// Name: ratified 2026-12-15 (calef, fixture_crate#1).\npub fn second',
              '/// Name: provisional, minted 2026-12-15 (UTC) by a lane.\npub fn second')},
         refuse, 1, ['`fixture_crate::second` is Name: provisional',
                     'may not publish it'], extra=[('NAMES', blocked_names)])
    case('a recorded name', {'src/lib.rs': blocked.replace(
              '/// Name: ratified 2026-12-15 (calef, fixture_crate#1).\npub fn second',
              '/// Name: recorded (milestone 96). The tree argues it.\npub fn second')},
         refuse, 1, ['publishes `ratified` names only'], extra=[('NAMES', blocked_names)])
    case('a block the parse cannot read', {'src/lib.rs': blocked.replace(
              '/// Name: ratified 2026-12-15 (calef, fixture_crate#1).\npub fn second',
              '/// Name: ratified (calef, fixture_crate#1).\npub fn second')},
         refuse, 1, ['`fixture_crate::second` has a Name: block the parse cannot read',
                     'with no date'], extra=[('NAMES', blocked_names)])
    # A rustdoc artifact the build never wrote, and a census that names no public surface. Both
    # are exit 2: a call that cannot be read is never a pass.
    case('a missing rustdoc artifact', {'src/lib.rs': blocked},
         ['check', '--manifest', 'Cargo.toml', '--census', 'ABSENT', '--ratified',
          'src/lib.rs'], 2, ['cannot be read', 'nothing was judged'])
    case('a census with no name', {'src/lib.rs': blocked}, refuse, 2,
         ['holds no name', 'nothing was judged'], extra=[('NAMES', '\n')])
    case('a census with no public surface', {'src/lib.rs': blocked}, refuse, 2,
         ['holds no public surface beyond the crate\'s own name', 'nothing was judged'],
         extra=[('NAMES', 'src/lib.rs:1\tcrate\tfixture_crate\n')])
    case('no file list in the refusing mode', {'src/lib.rs': blocked},
         ['check', '--manifest', 'Cargo.toml', '--census', 'NAMES', '--ratified'], 2,
         ['no .rs file was passed', 'nothing was judged'], extra=[('NAMES', blocked_names)])

    if ok:
        print(f'{LABEL}: selftest ok')
        return 0
    return 1


def main(argv):
    parser = argparse.ArgumentParser(
        prog='name_block.py',
        description='Read the `Name:` provenance block the naming grammar puts at a name.')
    parser.add_argument('--selftest', action='store_true', help='run the cases in this file')
    modes = parser.add_subparsers(dest='mode')
    reporting = modes.add_parser('check', help='report every block in a crate, or refuse a publish')
    reporting.add_argument('--manifest', required=True, help="the crate's Cargo.toml")
    reporting.add_argument('--summary', help='a Markdown file to append the report to')
    reporting.add_argument('--census', help='a NAMES file, for --ratified')
    reporting.add_argument('--ratified', action='store_true',
                           help='refuse a release while a name in the census is not ratified')
    reporting.add_argument('files', nargs='*', help="the crate's .rs files")
    listing = modes.add_parser('list', help='print each name in a census file with its state')
    listing.add_argument('--manifest', required=True, help="the crate's Cargo.toml")
    listing.add_argument('--census', required=True, help='a NAMES file')
    args = parser.parse_args(argv)
    if args.selftest:
        return selftest()
    try:
        if args.mode == 'check':
            if args.ratified:
                if not args.census:
                    raise Broken('`--ratified` reads the census the build wrote and was given no '
                                 '`--census NAMES`.')
                return ratified_mode(args.manifest, args.census, args.files)
            return check(args.manifest, args.files, args.summary)
        if args.mode == 'list':
            return list_states(args.manifest, args.census)
    except Broken as error:
        print(f'{LABEL}: {error}', file=sys.stderr)
        return 2
    parser.print_usage(sys.stderr)
    return 2


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
