#!/usr/bin/env python3
"""A program's `carry_interfaces!` list names exactly the run-time formats it links.

    python3 helpers/interface_declarations_check.py            # judge the tree
    python3 helpers/interface_declarations_check.py --selftest # the rules, as fixtures

Milestone 956 (the linked interfaces carry checkable versions) makes condition 4 of milestone 756
(`process-tools`, `core-tools` and `disk-tools` are the first code to leave this repository) hold:
the moved packages declare what they link. Ruled 2026-11-01 (UTC) on pull request #3022: the
condition covers only the crates that define a run-time format exchanged between separately
released parts. Every other linked crate is a Rust API, which its Cargo version and a semver check
guard, and it is declared nowhere.

A program declares its formats with `moho_abi::carry_interfaces!`, a list written
by hand (the ruling of 2026-10-31 UTC leaves deriving it at package build to the first package that
leaves the tree). What a program links is the workspace crates its source names (`crate::` paths,
the list's own entries aside), closed over their normal dependencies in `cargo metadata`, less the
crates of its own package. Each linked crate is in exactly one of three places: a module of it
carries `pub const INTERFACE_ID` (a format, declared), it is in `OWED` (a format still owed its id
and version), or it is in `NOT_A_FORMAT`.

An interface is the module that holds an `INTERFACE_ID`: the crate itself for `src/lib.rs`, or
`crate::module` for a module file, so one crate may hold one interface per wire format. A program
that links such a crate declares each interface module its source names, and naming none of them,
declares them all. A crate whose `src/lib.rs` holds an interface too is read otherwise, since a
program links `moho_abi` for its system calls, not for every page format folded into it: the
program declares the root interface, and each module named by its own source or by the source of
any other crate it links (a library that reads a page owes its format to every program that links
it). There a glob import (`moho_abi::*`) or a renamed import (`moho_abi as x`) names every module,
since the check cannot follow what it brings in. A crate-root macro whose expansion names an
interface module (`MACROS`) makes a program that calls it link that module. A folded module whose
own code reads other interface modules (`MODULE_READS`) owes those to a program that links it, as
its old crate's source did; the reads are listed once and are not transitive.
The one table of assignments is the "Interface ids" section of
milestone 956's block (`TABLE`), and a new interface takes the next unused number there.

The check fails when:

1. A crate a program of `CUT` links is in none of the three places, or in two. The other
   programs run as bytes are held to the interfaces that already carry an id, and a crate only
   they link is not yet classified: fixtures and `jig` link crates such as `package_archive`,
   `installed_programs` and `program_table` whose formats no ruling has yet sorted.
2. An `INTERFACE_ID` in the tree is not the number the table assigns its interface, two interfaces
   share a number, a retired number returns, or the table assigns one to a crate the tree builds
   and the crate holds no such `INTERFACE_ID`.
3. A program a spawn can receive as bytes carries no `carry_interfaces!` list. Those are the
   programs of `CUT`, of a recipe under `packages/`, of `fixtures`' `packaged_only`, and the
   programs `cargo xtask` copies out of a boot archive onto a disk to be run by path
   (`spawnable_programs`); a program the
   boot image carries is started by its program table row and is not one. A program this tree does
   not build (`rg`, the C programs) links the note `cargo xtask foreign-note` writes instead.
4. A list misses an interface the program links, or names one it does not.
5. An entry's version is not read from the same module as its id, or names a constant that module
   does not export as a public `u32` version. An entry is a `DeclaredInterface` literal, or
   `DeclaredInterface::with_minimum(id, built, minimum)`, whose `built` is the version read here;
   `with_minimum` itself refuses a minimum outside the build's generation when it compiles.
6. The progenitor's table of the interfaces it and the kernel provide at start (`SERVED`, in
   `SERVED_TABLE`) is not exactly `PROVIDED`, names an interface that is not a live row of the
   table the tree builds, or reads an entry's version from another module; or its `RETIRED` list
   is not exactly the table's retired numbers. `moho_abi` itself has no entry there: the running
   kernel's version word judges it. A service's interface has none either: it is judged at
   connect, not at load (ruled 2026-12-09 UTC).

The table lives in `nifeos/record`, read at the commit basalt pins, so it moves apart from this
tree. Retiring an interface takes one order that keeps every lint green: nife stops building the
crate first, then the record marks its row retired. A row assigned to a crate nife no longer builds
is a warning naming the row to retire, not a failure, so the first step lands. A retired row whose
crate nife still builds fails, because that is the second step landing first, and while basalt pins
such a record every pull request's lint fails until the crate is gone.

It reads text and the dependency graph, not the linked bytes: a crate a program reaches only through
a macro it names by another crate's path is read as that other crate's. A crate with no interface at
its root is read from the program's own source only, so a program that names one of its modules
does not owe another module that a library it links reads. The compiler already refuses an unsorted list.

Name: provisional, minted 2026-11-01 (UTC) by lane
milestone/956-the-linked-interfaces-carry-checkable-versions; `FOLDED` provisional, minted
2026-12-02 (UTC) by lane 1158-block-roster-from-moho-abi; `as_folded` provisional, minted
2026-12-03 (UTC) by lane 1157-program-argument-from-moho-abi; `MACROS` and `MODULE_READS`
provisional, minted 2026-12-18 (UTC) by lane/5018-capability-manifest-note-move. A shared module
under `helpers/`, which `script/names` puts out of its own scope, so its provenance is this
paragraph.
"""
import json
import os
import re
import subprocess
import sys
import tomllib

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import record_root  # noqa: E402

# The packages of milestone 756's first cut, whose every program declares what it links.
CUT = ('process-tools', 'core-tools', 'disk-tools')

# The one table of interface ids: a row is `| 6 | `crate` |`, `| 14 | `crate::module` |`, or
# `| 3 | retired, `crate` |` for a number no interface takes again.
TABLE = 'design/roadmap/0956-the-linked-interfaces-carry-checkable-versions.md'

# The progenitor's table of the interfaces it and the kernel provide a program at start, which it
# judges every program against.
SERVED_TABLE = 'crates/system_initializer/src/served_interfaces.rs'

# The interfaces a program meets before it connects to anything, and so the ones the progenitor
# judges at load (ruled 2026-12-09 UTC): the entry registers and link layout, the pages the loader
# maps, the grant slots its spawner fills, and the two notes the progenitor reads. Every other
# interface is a service's, judged at connect. A new interface the progenitor or kernel provides
# joins both this set and `SERVED`.
PROVIDED = {
    'moho_abi::capability_manifest_note', 'moho_abi::counter_frequency', 'moho_abi::current_cpu',
    'moho_abi::environment', 'moho_abi::grant', 'moho_abi::program_argument', 'moho_abi::program_start',
    'moho_abi::interfaces_note', 'base_digest_contract', 'startup_page_contract',
    'boot_information_contract', 'ledger_page_contract',
}
RETIRED_LIST = re.compile(r'\bconst RETIRED\s*:\s*\[u64;\s*\d+\]\s*=\s*\[([^\]]*)\]')

# Linked crates that define a run-time format exchanged between separately released parts, still
# owed an `INTERFACE_ID` and a version. A crate leaves this table in the change that gives it both.
OWED = {}

# Rows the record carries before the `moho_abi` this tree pins has the module (provisional name,
# minted 2026-12-10 UTC by lane pending-interface-rows). A crate's id needs its row first, so the
# record adds the row and nife's pin follows; until the pin bump brings the module, the row names
# a module this tree cannot carry yet. An entry leaves in the pull request that bumps the pin and
# gives the module its `INTERFACE_ID`: while an entry's module carries one, the check fails.
PENDING: set[str] = set()

# Interfaces folded into a module of `moho_abi` by ruling 03b (2026-12-01 UTC) of milestone 1129
# (the combine review: each crate's interface against the best in its space), each mapped to the
# crate it left. A fold keeps the crate's id, so while the old crate is still built, or the table's
# row still names it, the module and the crate share one number and either name matches the row. A
# program that reaches the old crate through a library not folded yet owes the module's entry, since
# both stand for one id; nothing here compares the two copies' versions, so the library must pin the
# crate at the revision the module was folded from. An entry leaves once nife no longer builds the
# crate and the row names the module.
FOLDED = {
    'moho_abi::interfaces_note': 'interfaces_note',
    'moho_abi::machine_statistics': 'machine_statistics_contract',
    'moho_abi::program_start': 'user_mode_runtime',
}

# Crate-root macros whose expansion names an interface module: a program that calls one links that
# module. Ruling 03b's manifest-note fold moved the three carry macros to `moho_abi`'s root, where
# `moho_abi::carry!` reaches `moho_abi::capability_manifest_note`.
MACROS = {
    'moho_abi': {
        'carry': 'capability_manifest_note',
        'carry_subtree_grants': 'capability_manifest_note',
        'carry_owner_grants': 'capability_manifest_note',
    },
}

# The interface modules a folded module reads through `crate::`. While the module was its own
# crate, the library scan read these from its `moho_abi::` paths, so a program that links the
# folded module still owes them. The table is one step, not transitive, and it covers only this
# module: other modules' internal `crate::` reads are not part of the rule.
MODULE_READS = {
    'moho_abi::capability_manifest_note': {'moho_abi::domain_name_resolution', 'moho_abi::grant'},
}

# Linked crates that define no run-time format another released part reads: a Rust API only.
NOT_A_FORMAT = {
    'caretaker_start_conventions':
        'the words a starter hands a caretaker; the file protocol it serves is moho_abi::file_system\'s',
    'calendar': 'arithmetic on seconds and dates, with no peer',
    'memory_address_kinds':
        'distinct types for a CPU\'s, a device\'s and a physical address; no bytes cross a boundary',
    'mapped_register_window': 'a mapped register window, a Rust API with no wire format',
    'domain_name_stub_resolver': 'RFC 1035, a format nife does not own, exchanged with name servers',
    'byte_glob': 'a pattern matcher on two byte strings, with no peer',
    'grant_plan': 'the shell\'s command-line planner; the format it plans to is moho_abi::grant\'s',
    'program_table':
        'nife\'s own side of the grant vocabulary and the spawn protocol\'s words, whose layouts the progenitor and the shell share; no peer reads them from outside nife',
    'moho_partition_types': 'a name for each partition type, for a host tool to print; the values are moho_abi::partition_type\'s',
    'globally_unique_id_partition_table':
        'UEFI\'s on-disk table, whose revision the header carries; nife does not own the format',
    'master_boot_record':
        'the IBM PC\'s sector 0, a format nife does not own; read and written only through the disk',
    'user_mode_runtime':
        'the runtime a program starts in; the entry layout it implements is moho_abi::program_start\'s',
    'coverage_wire': 'the coverage marker, paths and host file names, used only in builds with the coverage feature, which measure and are never shipped or packaged, so they may change at any commit',
    'program_coverage': 'the coverage entry wrapper and marker, used only in builds with the coverage feature, which measure and are never shipped or packaged, so they may change at any commit',
}

PATH = r'[a-z_][a-z0-9_]*(?:::[a-z_][a-z0-9_]*)*'
INTERFACE_ID = re.compile(r'^\s*pub\s+const\s+INTERFACE_ID\s*:\s*u64\s*=\s*([^;]+);', re.M)
VERSION_CONST = re.compile(r'^\s*pub\s+const\s+([A-Z0-9_]*VERSION[A-Z0-9_]*)\s*:\s*u32\s*=', re.M)
CARRY = re.compile(r'carry_interfaces!\s*\(\s*&\[(.*?)\]\s*\)', re.S)
DECLARED = re.compile(
    r'DeclaredInterface\s*\{\s*id\s*:\s*(' + PATH + r')::INTERFACE_ID\s*,'
    r'\s*version\s*:\s*(' + PATH + r')::([A-Z][A-Z0-9_]*)\s*,?\s*\}')
# The form that lowers a program's minimum: the id and the version it was built against, then the
# minimum, which `with_minimum` itself refuses at compile time outside the build's generation.
DECLARED_MINIMUM = re.compile(
    r'DeclaredInterface::with_minimum\s*\(\s*(' + PATH + r')::INTERFACE_ID\s*,'
    r'\s*(' + PATH + r')::([A-Z][A-Z0-9_]*)\s*,(?:[^()]|\([^()]*\))*\)')
ROW = re.compile(r'^\|\s*(\d+)\s*\|\s*(retired,\s*)?`(' + PATH + r')`\s*\|', re.M)


def strip_comments(text):
    """The source with every `//` comment line removed, so a crate named in prose is not a link."""
    return '\n'.join(line for line in text.splitlines() if not line.lstrip().startswith('//'))


def code_of(source):
    """The source a link is read from: no comments, and the `carry_interfaces!` list's entries
    replaced by the macro's own crate, or a declaration would justify itself."""
    return CARRY.sub('interfaces_note::', strip_comments(source))


def named_crates(source, candidates):
    """The crates among `candidates` that `source` names by a `name::` path."""
    code = code_of(source)
    return {c for c in candidates if re.search(r'(?<![A-Za-z0-9_:])' + re.escape(c) + r'::', code)}


def named_modules(source, crate):
    """The `crate::module` paths `source` names, directly or in a `crate::{a, b}` group. A
    crate-root macro in `MACROS` whose expansion names an interface module counts as that module."""
    code = code_of(source)
    lead = r'(?<![A-Za-z0-9_:])' + re.escape(crate) + r'::'
    out = {f'{crate}::{m}' for m in re.findall(lead + r'([a-z_][a-z0-9_]*)\b(?!\s*\()', code)}
    for group in re.findall(lead + r'\{([^}]*)\}', code):
        out |= {f'{crate}::{m}' for m in re.findall(r'(?<![A-Za-z0-9_:])([a-z_][a-z0-9_]*)\b', group)}
    out |= {f'{crate}::{module}' for name, module in MACROS.get(crate, {}).items()
            if f'{crate}::{name}' in out}
    return out


def names_every_module(source, crate):
    """Whether `source` imports all of `crate` by a glob or under another name."""
    code = code_of(source)
    lead = r'(?<![A-Za-z0-9_:])' + re.escape(crate)
    return bool(re.search(lead + r'::\*', code) or re.search(lead + r'\s+as\s+[A-Za-z_]', code)
                or re.search(lead + r'::\{[^}]*(?:\*|\bself\s+as\b)', code))


def required(source, linked, interfaces, reached=''):
    """The interfaces a program must declare: `interfaces` maps a crate to its interface paths, and
    `reached` is the source of the other crates the program links."""
    out = set()
    for crate in linked:
        paths = interfaces.get(crate, ())
        modules = {p for p in paths if p != crate}
        out |= {p for p in paths if p == crate}
        if crate not in paths:
            # No interface at the root: the modules the program names, or all of them.
            out |= (modules & named_modules(source, crate)) or modules
        elif any(names_every_module(text, crate) for text in (source, reached)):
            out |= modules
        else:
            out |= modules & (named_modules(source, crate) | named_modules(reached, crate))
    while True:
        reads = {read for path in out for read in MODULE_READS.get(path, ())}
        if reads <= out:
            return out
        out |= reads


def as_folded(paths, folded=FOLDED):
    """`paths` with each crate that has folded named as its module of `moho_abi`."""
    modules = {crate: path for path, crate in folded.items()}
    return {modules.get(path, path) for path in paths}


def declarations(source):
    """The `(id path, version path, version constant)` entries of the one list, or None."""
    lists = CARRY.findall(strip_comments(source))
    if len(lists) != 1:
        return None if not lists else 'many'
    return [m.groups() for m in sorted(
        [*DECLARED.finditer(lists[0]), *DECLARED_MINIMUM.finditer(lists[0])],
        key=lambda m: m.start())]


def problems(program, source, needed, versions):
    """What is wrong with one program's list. `needed` is the set of interface paths it must
    declare; `versions` maps each interface path to its public `u32` version constants."""
    found = declarations(source)
    if found is None:
        return [f'{program}: carries no carry_interfaces! list, and it links {sorted(needed)}']
    if found == 'many':
        return [f'{program}: carries more than one carry_interfaces! list']
    out = []
    named = {path for path, _, _ in found}
    for path in sorted(needed - named):
        out.append(f'{program}: links {path} but does not declare it')
    for path in sorted(named - needed):
        out.append(f'{program}: declares {path} but does not link it')
    for path, vpath, vconst in found:
        if vpath != path:
            out.append(f'{program}: the entry for {path} reads its version from {vpath}')
        elif vconst not in versions.get(path, ()):
            out.append(f'{program}: {path}::{vconst} is not a public u32 version of {path}')
    return out


def classification_problems(linked, with_id):
    """Each crate in `linked` that is not in exactly one of: carries an id, `OWED`,
    `NOT_A_FORMAT`."""
    out = []
    for crate in sorted(linked):
        places = [crate in with_id, crate in OWED, crate in NOT_A_FORMAT]
        if sum(places) == 0:
            out.append(f'{crate}: linked by the first cut and not classified; give it an '
                       'INTERFACE_ID, or add it to OWED or NOT_A_FORMAT with its reason')
        elif sum(places) > 1:
            out.append(f'{crate}: classified twice (an id, OWED, NOT_A_FORMAT: {places})')
    return out


def table_rows(text):
    """The table's rows, as `(number, path, retired)`, in the order the table gives them."""
    return [(int(n), path, bool(retired)) for n, retired, path in ROW.findall(text)]


def crate_of(path):
    """The crate an interface path names: `fsc` for `fsc::blk`."""
    return path.split('::', 1)[0]


def id_problems(found, rows, built, folded=FOLDED, pending=PENDING):
    """`found` maps each interface path in the tree to its `INTERFACE_ID` text; `rows` is the
    table; `built` is the crates the tree builds. Every number names one interface, once, and the
    tree and the table agree on every crate the tree builds."""
    out = []
    numbers = [n for n, _, _ in rows]
    for n in sorted({n for n in numbers if numbers.count(n) > 1}):
        out.append(f'the table assigns {n} more than once')
    assigned = {path: n for n, path, retired in rows if not retired}
    other = {**folded, **{crate: path for path, crate in folded.items()}}
    for path in list(other):
        if path in assigned:
            assigned.setdefault(other[path], assigned[path])
    retired = {n: path for n, path, gone in rows if gone}
    owners = {}
    for path, value in sorted(found.items()):
        text = ' '.join(value.split())
        owners.setdefault(text, []).append(path)
        if not text.isdigit():
            out.append(f'{path}: INTERFACE_ID is {text}, not a literal number')
        elif int(text) in retired:
            out.append(f'{path}: INTERFACE_ID {text} is retired (it named {retired[int(text)]}); '
                       f'the record retired it while this tree still builds it, so drop the '
                       f'crate here, or restore its row in nifeos/record:{TABLE}')
        elif path not in assigned:
            out.append(f'{path}: INTERFACE_ID {text} has no row in {TABLE}; take the next unused '
                       'number there')
        elif assigned[path] != int(text):
            out.append(f'{path}: INTERFACE_ID {text}, but the table assigns {assigned[path]}')
    for text, paths in sorted(owners.items()):
        if len(paths) > 1 and not (len(paths) == 2 and other.get(paths[0]) == paths[1]):
            out.append(f'INTERFACE_ID {text} is declared by {", ".join(paths)}')
    for path in sorted(pending & set(found)):
        out.append(f'PENDING names {path}, which now carries an INTERFACE_ID; remove the entry '
                   'from helpers/interface_declarations_check.py')
    for path, n in sorted(assigned.items()):
        if path in pending:
            continue
        if path not in found and other.get(path) not in found and crate_of(path) in built:
            out.append(f'the table assigns {n} to {path}, which carries no INTERFACE_ID')
    return out


def stale_rows(rows, built, folded=FOLDED):
    """The table's live rows whose crate the tree no longer builds: each the record should mark
    retired, now that this tree has dropped it. And each `FOLDED` entry whose work is done: the
    tree no longer builds the old crate and the table's row names the module."""
    live = {path for _, path, retired in rows if not retired}
    return [f'the table assigns {n} to {path}, which this tree no longer builds; mark the row '
            f'retired in nifeos/record:{TABLE}'
            for n, path, retired in rows
            if not retired and crate_of(path) not in built and path not in folded.values()] + [
        f'FOLDED maps {path} to {crate}, which this tree no longer builds, and the table names '
        f'{path}; remove the entry from helpers/interface_declarations_check.py'
        for path, crate in sorted(folded.items()) if crate not in built and path in live]


def served_problems(source, rows, built, versions, provided=PROVIDED, folded=FOLDED):
    """What is wrong with the progenitor's `SERVED` table, whose text is `source`: it holds one
    entry for each interface of `provided`, each a live row of the table the tree builds and each
    reading its version from its own module; and its `RETIRED` list is the table's retired numbers.

    Name: provisional, minted 2026-12-09 (UTC) by lane/loader-checks-every-interface."""
    code = strip_comments(source)
    entries = DECLARED.findall(code)
    if not entries:
        return [f'{SERVED_TABLE}: names no provided interface this check can read']
    out = []
    named = [path for path, _, _ in entries]
    for path in sorted({p for p in named if named.count(p) > 1}):
        out.append(f'{SERVED_TABLE}: provides {path} more than once')
    # A row that still names a folded crate is provided as its module, which the tree builds.
    live = {path for path in as_folded({path for _, path, retired in rows if not retired}, folded)
            if crate_of(path) in built}
    for path in sorted(provided - set(named)):
        out.append(f'{SERVED_TABLE}: PROVIDED names {path}, which the progenitor or kernel '
                   'provides at start, but SERVED has no entry for it')
    for path in sorted(set(named) - provided):
        why = (' (the kernel judges moho_abi)' if path == 'moho_abi' else
               '; a service\'s interface is judged at connect, not at load')
        out.append(f'{SERVED_TABLE}: serves {path}, which is not in PROVIDED{why}')
    for path in sorted(set(named) - live):
        out.append(f'{SERVED_TABLE}: serves {path}, which is not a live interface of the table '
                   'that this tree builds')
    for path, vpath, vconst in entries:
        if vpath != path:
            out.append(f'{SERVED_TABLE}: the entry for {path} reads its version from {vpath}')
        elif vconst not in versions.get(path, ()):
            out.append(f'{SERVED_TABLE}: {path}::{vconst} is not a public u32 version of {path}')
    lists = RETIRED_LIST.findall(code)
    want = sorted(n for n, _, retired in rows if retired)
    got = sorted(int(n) for n in re.findall(r'\d+', lists[0])) if len(lists) == 1 else None
    if got != want:
        out.append(f'{SERVED_TABLE}: RETIRED is {got}, but the table retires {want}')
    return out


def module_path(crate, src, file):
    """`crate` for `src/lib.rs`, `crate::a::b` for `src/a/b.rs` or `src/a/b/mod.rs`."""
    parts = os.path.relpath(file, src)[:-3].split(os.sep)
    if parts[-1] in ('lib', 'mod'):
        parts = parts[:-1]
    return '::'.join([crate] + parts)


TEST_MODULE = re.compile(r'#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\b')


def without_test_module(text):
    """`text` cut at its test module; a `#[cfg(test)]` item above the constants (a macro) stays."""
    return TEST_MODULE.split(text, maxsplit=1)[0]


def crate_sources(src):
    """Every non-test `.rs` file under `src`, joined, each cut at its test module."""
    out = []
    for root, dirs, files in os.walk(src):
        dirs[:] = sorted(d for d in dirs if d != 'tests')
        for name in sorted(files):
            if name.endswith('.rs') and name != 'tests.rs':
                with open(os.path.join(root, name), encoding='utf-8') as f:
                    out.append(without_test_module(f.read()))
    return '\n'.join(out)


def crate_interfaces(crate, src):
    """`{path: (id text, versions)}` for every non-test module file under `src`."""
    out = {}
    for root, dirs, files in os.walk(src):
        dirs[:] = [d for d in dirs if d != 'tests']
        for name in files:
            if not name.endswith('.rs') or name == 'tests.rs':
                continue
            file = os.path.join(root, name)
            text = without_test_module(open(file, encoding='utf-8').read())
            ids = INTERFACE_ID.findall(text)
            if ids:
                out[module_path(crate, src, file)] = (ids[0], set(VERSION_CONST.findall(text)))
    return out


# The crate repositories moved to partsfoundry (2026-11-24 UTC); a lock may still name nifeos.
FIRST_PARTY_GIT = ('git+https://github.com/partsfoundry/', 'git+https://github.com/nifeos/')


def metadata(workspace='.'):
    # Offline first, so a machine with the registry cached needs no network. A tree whose lockfile
    # names a version this machine has not downloaded (a queued dependency bump, which is what
    # `script/preflight-queue --arm-check` lints over) cannot be read offline, so it retries online
    # and downloads what it lacks; with no network that retry fails too, and the failure is real.
    manifest = os.path.join(workspace, 'Cargo.toml')
    for flags in (['--offline'], []):
        run = subprocess.run(['cargo', 'metadata', '--format-version', '1',
                              '--manifest-path', manifest] + flags,
                             capture_output=True, text=True)
        if run.returncode == 0:
            return json.loads(run.stdout)
    sys.stderr.write(run.stderr)
    raise SystemExit(f'cargo metadata failed offline and online for {manifest}; the dependency '
                     'graph is unread')


class Graph:
    """One Cargo workspace's first-party crates, their normal dependencies and their binaries. A
    crate is first-party when it is a member, a path dependency, or a crate repository that left
    for its own repository (read from the checkout Cargo pinned, so its interface keeps its row in
    the table and its readers keep declaring it)."""

    def __init__(self, workspace):
        meta = metadata(workspace)
        members = set(meta['workspace_members']) | {
            p['id'] for p in meta['packages']
            if p.get('source') is None or (p.get('source') or '').startswith(FIRST_PARTY_GIT)}
        self.package = {p['id']: p for p in meta['packages']}
        self.members = members
        self.by_name = {self.package[i]['name']: i for i in members}
        self.edges = {n['id']: [d['pkg'] for d in n['deps']
                                if any(k['kind'] is None for k in d['dep_kinds'])]
                      for n in meta['resolve']['nodes']}
        self.bins = {}
        for i in meta['workspace_members']:
            for t in self.package[i]['targets']:
                if 'bin' in t['kind']:
                    self.bins.setdefault(t['name'], (t['src_path'], self.package[i]['name']))

    def closure(self, names):
        seen, stack = set(), [self.by_name[n] for n in names]
        while stack:
            i = stack.pop()
            if i not in seen:
                seen.add(i)
                stack.extend(self.edges.get(i, ()))
        return {self.package[i]['name'] for i in seen if i in self.members}


# The `std` workspaces whose programs reach a machine as bytes: each builds under the farm's
# toolchain, apart from the main workspace (their own `Cargo.toml` headers say why).
STD_WORKSPACES = ('std_exerciser', 'jig')

# Where `cargo xtask` seeds a disk with programs run by path. The `run-by-path` recipes carry most
# of them, and the recipe scan reads those; the one it copies out of the boot archive is named by
# the constant `SEEDED` reads.
SEEDER = 'xtask/src/disk.rs'
SEEDED = re.compile(r'\bconst SEEDED_FROM_ARCHIVE: &str = "([a-z0-9_]+)";')


def spawnable_programs(seeder_text):
    """`{program: why}` for every program a spawn can receive as bytes, rather than start from the
    boot image's program table: a program of the first cut, of a package recipe (`program` or
    `std_program`), in `fixtures`' `packaged_only`, or seeded onto a disk by path. A program the
    image carries is in the initial ramdisk and started by its table row, and basalt never
    publishes a base package."""
    out = {}
    for name in CUT:
        with open(f'packages/{name}.package.toml', 'rb') as f:
            for program in tomllib.load(f).get('programs', []):
                out.setdefault(program, f'packages/{name}.package.toml, the first cut')
    for entry in sorted(os.listdir('packages')):
        path = f'packages/{entry}'
        if entry.endswith('.recipe.toml'):
            with open(path, 'rb') as f:
                for member in tomllib.load(f).get('member', []):
                    program = member.get('program') or member.get('std_program')
                    if program:
                        out.setdefault(program, f'{path}, a package recipe')
    with open('fixtures/Cargo.toml', 'rb') as f:
        nife = tomllib.load(f)['package']['metadata']['nife']
    for program in nife.get('packaged_only', []):
        out.setdefault(program, 'fixtures/Cargo.toml packaged_only')
    for program in SEEDED.findall(seeder_text):
        out.setdefault(program, f'{SEEDER}, seeded onto a disk and run by path')
    return out


def owning_package(program, crate):
    """The crates of the package that releases `program`, built from the Cargo package `crate`:
    the package listing the program, or else the one listing its crate. They release together
    with the program, so none of them is a format between separately released parts."""
    listing = None
    for entry in sorted(os.listdir('packages')):
        if entry.endswith('.package.toml'):
            with open(f'packages/{entry}', 'rb') as f:
                pkg = tomllib.load(f)
            if program in pkg.get('programs', []):
                return set(pkg.get('crates', []))
            if crate in pkg.get('crates', []) and listing is None:
                listing = set(pkg.get('crates', []))
    return listing or {crate}


def locked_source(workspace, crate):
    """The `source` its `Cargo.lock` records for `crate`, or None."""
    with open(os.path.join(workspace, 'Cargo.lock'), 'rb') as f:
        lock = tomllib.load(f)
    return next((p.get('source') for p in lock.get('package', []) if p['name'] == crate), None)


def std_pin_problems():
    """A `std` program declares `moho_abi::VERSION` from its own workspace's lock, while its system
    calls come from the copy the farm takes from the main lock: the two must be one commit."""
    want = locked_source('.', 'moho_abi')
    return [f'{w}/Cargo.lock: moho_abi is {got}, but the main lock (whose copy std is built '
            f'from) has {want}; a std program would declare a version it was not built against'
            for w in STD_WORKSPACES
            if (got := locked_source(w, 'moho_abi')) is not None and got != want]


def tree_problems():
    tree = Graph('.')
    graphs = [tree] + [Graph(w) for w in STD_WORKSPACES]

    found, versions, interfaces = {}, {}, {}
    def src_of(graph, name):
        manifest = graph.package[graph.by_name[name]]['manifest_path']
        return os.path.join(os.path.dirname(manifest), 'src')

    texts = {}

    def text_of(graph, name):
        key = src_of(graph, name)
        if key not in texts:
            texts[key] = crate_sources(key) if os.path.isdir(key) else ''
        return texts[key]

    for name, i in tree.by_name.items():
        src = os.path.join(os.path.dirname(tree.package[i]['manifest_path']), 'src')
        if os.path.isdir(src):
            for path, (value, consts) in crate_interfaces(name, src).items():
                found[path] = value
                versions[path] = consts
                interfaces.setdefault(name, set()).add(path)

    rows = table_rows(open(record_root.path(TABLE), encoding='utf-8').read())
    out = id_problems(found, rows, set(tree.by_name))
    stale = stale_rows(rows, set(tree.by_name))
    out += served_problems(open(SERVED_TABLE, encoding='utf-8').read(), rows, set(tree.by_name),
                           versions)

    seeder = open(SEEDER, encoding='utf-8').read()
    programs = spawnable_programs(seeder)
    if not SEEDED.findall(seeder):
        out.append(f'{SEEDER}: names no seeded program this check can read; update SEEDED to how '
                   'it names them now')

    cut = set()
    for name in CUT:
        with open(f'packages/{name}.package.toml', 'rb') as f:
            cut |= set(tomllib.load(f).get('programs', []))
    out += std_pin_problems()

    reached = set()
    for program, why in sorted(programs.items()):
        graph = next((g for g in graphs if program in g.bins), None)
        if graph is None:
            out.append(f'{program}: spawnable ({why}) but no binary target this check reads')
            continue
        src_path, crate = graph.bins[program]
        source = open(src_path, encoding='utf-8').read()
        closure = graph.closure(named_crates(source, graph.by_name))
        linked = closure - owning_package(program, crate)
        if graph is not tree:
            # `std`'s system calls are compiled from the farm's copy of `moho_abi`, which no
            # dependency edge shows.
            linked.add('moho_abi')
        if program in cut:
            reached |= linked
        # The source of every other crate it links, so a module a library names is owed too.
        # A crate of the program's own package counts here: it is not a format between released
        # parts, but a `moho_abi` module it names is linked into the program all the same.
        library = '\n'.join(text_of(graph, c) for c in sorted(closure | linked)
                             if c in graph.by_name)
        needed = as_folded(required(source, linked, interfaces, library))
        out += problems(program, source, needed, versions)
    return classification_problems(reached, set(interfaces)) + out, stale


def selftest():
    versions = {'moho_abi': {'VERSION'}, 'clock': {'VERSION'}, 'fsc::blk': {'VERSION'},
                'fsc::fs': {'VERSION'}}

    def entry(path, vpath=None, vconst='VERSION'):
        return (f'interfaces_note::DeclaredInterface {{ id: {path}::INTERFACE_ID, '
                f'version: {vpath or path}::{vconst} }},')

    def minimum(path, vpath=None, lowest='(1 << 16) | 2'):
        return (f'interfaces_note::DeclaredInterface::with_minimum({path}::INTERFACE_ID, '
                f'{vpath or path}::VERSION, {lowest}),')

    def carry(*entries):
        return 'interfaces_note::carry_interfaces!(&[\n' + '\n'.join(entries) + '\n]);\n'

    good = carry(entry('moho_abi'), entry('clock'))
    cases = [
        ('a complete list passes', good, {'moho_abi', 'clock'}, []),
        ('no list fails', 'fn main() {}\n', {'moho_abi'}, ['carries no carry_interfaces!']),
        ('two lists fail', good + good, {'moho_abi', 'clock'}, ['more than one']),
        ('a missing interface fails', carry(entry('moho_abi')), {'moho_abi', 'clock'},
         ['links clock but does not declare it']),
        ('an extra interface fails', good, {'moho_abi'}, ['declares clock but does not link it']),
        ('a version from another module fails',
         carry(entry('moho_abi'), entry('clock', 'moho_abi')),
         {'moho_abi', 'clock'}, ['reads its version from moho_abi']),
        ('an unknown version constant fails', carry(entry('moho_abi', vconst='ABI_VERSION'), entry('clock')),
         {'moho_abi', 'clock'}, ['moho_abi::ABI_VERSION is not a public u32 version']),
        ('a list in a comment does not count', '// ' + good.replace('\n', '\n// '), {'moho_abi'},
         ['carries no carry_interfaces!']),
        ('a module interface passes', carry(entry('fsc::fs')), {'fsc::fs'}, []),
        ('a module version from its sibling fails', carry(entry('fsc::fs', 'fsc::blk')),
         {'fsc::fs'}, ['reads its version from fsc::blk']),
        ('a lowered minimum passes', carry(entry('moho_abi'), minimum('clock')),
         {'moho_abi', 'clock'}, []),
        ('a lowered minimum still declares its interface', carry(minimum('clock')),
         {'moho_abi', 'clock'}, ['links moho_abi but does not declare it']),
        ('a lowered minimum built against another module fails',
         carry(entry('moho_abi'), minimum('clock', 'moho_abi')),
         {'moho_abi', 'clock'}, ['reads its version from moho_abi']),
    ]
    for what, source, needed, expect in cases:
        got = problems('p', source, needed, versions)
        if not expect:
            assert got == [], f'{what}: {got}'
        else:
            assert len(got) == len(expect) and all(e in g for e, g in zip(expect, got)), \
                f'{what}: {got}'

    assert named_crates('use moho_abi::x;\n// glob::y\nlet z = grant_plan::P;', {'moho_abi', 'glob', 'grant_plan'}) \
        == {'moho_abi', 'grant_plan'}
    assert named_crates('foo_moho_abi::x; self::moho_abi::y', {'moho_abi'}) == set()
    assert named_crates(good, {'moho_abi', 'clock', 'interfaces_note'}) \
        == {'interfaces_note'}

    interfaces = {'fsc': {'fsc::blk', 'fsc::fs'}, 'moho_abi': {'moho_abi'}}
    assert required('use fsc::{dir, fs, grant};', {'fsc', 'moho_abi'}, interfaces) == {'fsc::fs', 'moho_abi'}
    assert required('use fsc::blk;\nfsc::req::x();', {'fsc'}, interfaces) == {'fsc::blk'}
    assert required('use other::x;', {'fsc'}, interfaces) == {'fsc::blk', 'fsc::fs'}
    assert required('fsc::helper(1);', {'fsc'}, interfaces) == {'fsc::blk', 'fsc::fs'}
    # A crate whose root holds an interface owes only that one and the modules a program names.
    rooted = {'moho_abi': {'moho_abi', 'moho_abi::block_roster', 'moho_abi::program_argument'}}
    assert required('moho_abi::call(1);', {'moho_abi'}, rooted) == {'moho_abi'}
    assert required('use moho_abi::block_roster::Roster;', {'moho_abi'}, rooted) \
        == {'moho_abi', 'moho_abi::block_roster'}
    everything = {'moho_abi', 'moho_abi::block_roster', 'moho_abi::program_argument'}
    # A glob or a renamed import names every module.
    assert required('use moho_abi::*;', {'moho_abi'}, rooted) == everything
    assert required('use moho_abi as abi;', {'moho_abi'}, rooted) == everything
    for grouped in ('use moho_abi::{*};', 'use moho_abi::{call, *};',
                    'use moho_abi::{self as abi};'):
        assert required(grouped, {'moho_abi'}, rooted) == everything, grouped
    # A module a linked library names is owed by the program that links the library.
    assert required('runtime::start();', {'moho_abi', 'runtime'}, rooted,
                    'use moho_abi::program_argument::ArgumentPage;') \
        == {'moho_abi', 'moho_abi::program_argument'}
    assert required('runtime::start();', {'moho_abi', 'runtime'}, rooted, 'use moho_abi::*;') \
        == everything
    # With no root interface, a library's naming changes nothing.
    assert required('use fsc::blk;', {'fsc', 'lib'}, interfaces, 'use fsc::fs;') == {'fsc::blk'}
    # A crate-root macro that expands to an interface module names that module, and a selected
    # folded module owes the interface modules it reads through `crate::`.
    manifest = {'moho_abi': {'moho_abi', 'moho_abi::capability_manifest_note',
                             'moho_abi::domain_name_resolution', 'moho_abi::grant'}}
    carried = {'moho_abi', 'moho_abi::capability_manifest_note',
               'moho_abi::domain_name_resolution', 'moho_abi::grant'}
    assert required('moho_abi::carry!(M);', {'moho_abi'}, manifest) == carried
    assert required('use moho_abi::{carry, grant};', {'moho_abi'}, manifest) == carried
    assert required('use moho_abi::capability_manifest_note::Note;', {'moho_abi'}, manifest) == carried
    assert required('moho_abi::call(1);', {'moho_abi'}, manifest) == {'moho_abi'}

    assert classification_problems({'moho_abi', 'calendar'}, {'moho_abi'}) == []
    assert 'not classified' in classification_problems({'unknown_crate'}, set())[0]
    assert 'classified twice' in classification_problems({'calendar'}, {'calendar'})[0]

    rows = table_rows('| id | interface |\n|---|---|\n| 1 | `moho_abi` |\n| 3 | retired, `glob` |\n'
                      '| 14 | `fsc::blk` |\n| 15 | `fsc::fs` |\n')
    assert rows == [(1, 'moho_abi', False), (3, 'glob', True), (14, 'fsc::blk', False),
                    (15, 'fsc::fs', False)]
    agree = {'moho_abi': '1', 'fsc::blk': '14', 'fsc::fs': '15'}
    built = {'moho_abi', 'fsc', 'clock', 'glob'}
    assert id_problems(agree, rows, built) == []

    def fires(what, found, rows, expect):
        got = id_problems(found, rows, built)
        assert any(expect in g for g in got), f'{what}: {got}'

    fires('two interfaces sharing a number fail', {**agree, 'clock': '1'},
          rows + [(1, 'clock', False)], 'declared by clock, moho_abi')
    fires('a duplicate the table does not list still fails', {**agree, 'fsc::fs': '14'},
          [r for r in rows if r[1] != 'fsc::fs'], 'declared by fsc::blk, fsc::fs')
    fires('a retired number fails', {**agree, 'clock': '3'}, rows, 'is retired')
    fires('a number the table does not record fails', {**agree, 'clock': '16'}, rows,
          'has no row')
    fires('a number other than the table\'s fails', {**agree, 'fsc::fs': '16'}, rows,
          'the table assigns 15')
    fires('a table row the tree lacks fails', {'moho_abi': '1', 'fsc::blk': '14'}, rows,
          'carries no INTERFACE_ID')
    pend = {'fsc::fs'}
    assert id_problems({'moho_abi': '1', 'fsc::blk': '14'}, rows, built, pending=pend) == []
    assert any('PENDING names fsc::fs, which now carries an INTERFACE_ID' in g
               for g in id_problems(agree, rows, built, pending=pend)), 'a pending module with its id'
    fires('a number the table assigns twice fails', agree, rows + [(15, 'clock', False)],
          'assigns 15 more than once')
    # Retiring an interface lands in two repositories, nife first. Between the two, the record
    # still assigns the number to a crate nife has dropped: a warning, never a failure.
    assert id_problems({'moho_abi': '1'}, rows, {'moho_abi'}) == []
    fires('a module the built crate dropped still fails', {'moho_abi': '1', 'fsc::blk': '14'},
          rows, 'assigns 15 to fsc::fs, which carries no INTERFACE_ID')
    assert stale_rows(rows, {'moho_abi'}) == [
        f'the table assigns {n} to {p}, which this tree no longer builds; mark the row retired in '
        f'nifeos/record:{TABLE}' for n, p in ((14, 'fsc::blk'), (15, 'fsc::fs'))]
    assert stale_rows(rows, built) == []

    # A fold keeps the number: module and old crate share it while both exist, either name
    # matches the row, and the old crate's row is not reported for retiring. The map here is the
    # test's own, so the cases hold as entries leave the real one.
    mapped = {'moho_abi::block_roster': 'block_roster_contract',
              'moho_abi::program_argument': 'program_argument_contract'}
    folded = [(1, 'moho_abi', False), (5, 'block_roster_contract', False),
              (18, 'moho_abi::program_argument', False)]
    both = {'moho_abi': '1', 'moho_abi::block_roster': '5', 'block_roster_contract': '5',
            'moho_abi::program_argument': '18', 'program_argument_contract': '18'}
    assert id_problems(both, folded, {'moho_abi', 'block_roster_contract',
                                      'program_argument_contract'}, mapped) == []
    assert id_problems({'moho_abi': '1', 'moho_abi::block_roster': '5',
                        'moho_abi::program_argument': '18'}, folded, {'moho_abi'}, mapped) == []
    assert stale_rows(folded, {'moho_abi', 'program_argument_contract'}, mapped) == []
    assert as_folded({'program_argument_contract', 'a'}, mapped) == {
        'moho_abi::program_argument', 'a'}
    assert stale_rows(folded, {'moho_abi'}, mapped) == [
        'FOLDED maps moho_abi::program_argument to program_argument_contract, which this tree no '
        'longer builds, and the table names moho_abi::program_argument; remove the entry from '
        'helpers/interface_declarations_check.py']
    assert any('declared by block_roster_contract, clock, moho_abi::block_roster' in g for g in
               id_problems({**both, 'clock': '5'}, folded + [(30, 'clock', False)],
                           {'moho_abi', 'clock'}, mapped))

    # The progenitor provides exactly PROVIDED, each live and built and at its own version, and
    # lists the table's retired numbers.
    def served(*entries, retired='3'):
        return 'const SERVED: [DeclaredInterface; 2] = [\n' + '\n'.join(
            f'DeclaredInterface {{ id: {p}::INTERFACE_ID, version: {v or p}::{c} }},'
            for p, v, c in entries) + f'\n];\nconst RETIRED: [u64; 1] = [{retired}];\n'

    provided = {'fsc::blk'}
    full = served(('fsc::blk', None, 'VERSION'))
    assert served_problems(full, rows, built, versions, provided) == []
    for what, source, expect in [
        ('a missing interface fails', served(('moho_abi::x', None, 'VERSION')),
         'SERVED has no entry for it'),
        ('moho_abi fails', served(('moho_abi', None, 'VERSION'), ('fsc::blk', None, 'VERSION')),
         'the kernel judges moho_abi'),
        ('a service interface fails', served(('fsc::blk', None, 'VERSION'),
                                             ('fsc::fs', None, 'VERSION')),
         'judged at connect'),
        ('a twice-provided interface fails', served(('fsc::blk', None, 'VERSION'),
                                                    ('fsc::blk', None, 'VERSION')),
         'provides fsc::blk more than once'),
        ('a version from a sibling fails', served(('fsc::blk', 'fsc::fs', 'VERSION')),
         'reads its version from fsc::fs'),
        ('an unknown constant fails', served(('fsc::blk', None, 'OLD_VERSION')),
         'fsc::blk::OLD_VERSION is not a public u32 version'),
        ('a wrong retired list fails', served(('fsc::blk', None, 'VERSION'), retired='3, 4'),
         'RETIRED is [3, 4], but the table retires [3]'),
        ('an unreadable table fails', 'const SERVED: [u8; 0] = [];', 'names no provided interface'),
    ]:
        got = served_problems(source, rows, built, versions, provided)
        assert any(expect in g for g in got), f'{what}: {got}'
    # A provided interface the tree no longer builds fails: it is not live here.
    got = served_problems(full, rows, built - {'fsc'}, versions, provided)
    assert any('not a live interface' in g for g in got), got
    # A row that still names a folded crate is provided as the module it folded into.
    assert served_problems(served(('moho_abi::clock', None, 'VERSION')),
                           rows + [(8, 'clock_contract', False)], built,
                           {'moho_abi::clock': {'VERSION'}}, {'moho_abi::clock'},
                           {'moho_abi::clock': 'clock_contract'}) == []

    with_test_macro = ('#[cfg(test)]\nmacro_rules! m { () => {} }\n'
                       'pub const INTERFACE_ID: u64 = 1;\n'
                       '#[cfg(test)]\nmod tests { pub const INTERFACE_ID: u64 = 9; }\n')
    assert INTERFACE_ID.findall(without_test_module(with_test_macro)) == ['1']
    assert without_test_module('a\n#[cfg(test)]\npub(crate) mod tests;\n') == 'a\n'
    assert without_test_module('a\n#[cfg(test)]\npub mod tests;\n') == 'a\n'

    seeder = ('let witness = required("unreachable_network_witness")?;\n'
              'if fs.read(program).is_some() {\n'
              'const SEEDED_FROM_ARCHIVE: &str = "jig";\n'
              'let rg = crate::basalt::ripgrep_elf(&farm);\n')
    assert SEEDED.findall(seeder) == ['jig']
    print('interface_declarations_check selftest: ok')


def main():
    if '--selftest' in sys.argv:
        selftest()
        return 0
    found, stale = tree_problems()
    head = '::warning::' if os.environ.get('GITHUB_ACTIONS') else 'warning: '
    for s in stale:
        print(f'{head}interface declarations: {s}')
    for p in found:
        print(f'interface declarations: {p}', file=sys.stderr)
    if found:
        return 1
    print('interface declarations: every interface id matches the table, every crate the first '
          'cut links is classified, the progenitor judges exactly the interfaces it provides, and every program run as bytes declares exactly the '
          'interfaces it links')
    return 0


if __name__ == '__main__':
    sys.exit(main())
