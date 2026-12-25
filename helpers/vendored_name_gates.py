"""The naming gates nife runs on the template's words: what nife adds beside the vendored copies.

The template (partsfoundry/crate-workflows) owns, once for every repository, the words a name spells out
(`[spelled_out]`), the unit symbols a name never carries (`[units]`) and the Rust lexer that reads a
name. nife vendors them at the commit `vendor/crate-workflows.pin` names, into
`vendor/crate-workflows/helpers/`, and edits none of them: a change to a word goes to the template
and the pin moves to it. This file is the nife side. The template has no counterpart for what a
tree with a history needs, so these stay here:

- `CAP_CEILING` and `UNIT_CEILING`, and the net-growth half that holds a branch to its merge base;
- `CAP_KEPT`, `CAP_KEPT_NAMES`, `UNIT_KEPT`, `UNIT_KEPT_SHAPES` and `UNIT_STD`, the identifiers a
  rule does not reach;
- `UNIT_COUNTED`, the units the unit ratchet counts: every row of the template's table;
- the check that design/naming.md and the template's word list say the same thing;
- `PROGRAM_KEPT`, `PROTOCOL_KEPT` and `PROSE_EXEMPT`, what the template's service-model and
  contract-name checks do not reach in this tree: the program and crate names, and the files, that
  keep a spelling on purpose, and the glob that proves the contract-crate check judged something.

    python3 helpers/vendored_name_gates.py cap --check      # what script/lint runs
    python3 helpers/vendored_name_gates.py cap --list [PATH..]  # every counted hit, path:line: identifier
    python3 helpers/vendored_name_gates.py cap --bank       # lower the ceiling to the tree; never raises
    python3 helpers/vendored_name_gates.py cap --selftest   # the traps, as fixtures
    python3 helpers/vendored_name_gates.py unit --check     # what script/lint runs
    python3 helpers/vendored_name_gates.py unit --count     # the hits by family
    python3 helpers/vendored_name_gates.py unit --list [PATH..]  # every counted hit, path:line: family: identifier
    python3 helpers/vendored_name_gates.py unit --unclear   # table units not yet counted, not counted
    python3 helpers/vendored_name_gates.py unit --bank      # lower the ceiling to the tree; never raises
    python3 helpers/vendored_name_gates.py unit --selftest  # the traps, as fixtures
    python3 helpers/vendored_name_gates.py words --check    # design/naming.md and the word list agree
    python3 helpers/vendored_name_gates.py words --selftest # that check, as fixtures
    python3 helpers/vendored_name_gates.py service --check  # program and crate names, and the prose
    python3 helpers/vendored_name_gates.py service --selftest # that check, as fixtures

**The cap ratchet** counts Rust identifiers with a `cap` or `caps` component, in any casing, as a
whole component: `cap`, `SEND_CAP`, `CapKind`, `MCap`. Components split at `_`, at digits and at
CamelCase boundaries, so `capacity`, `capture` and `keycaps` never match. Comments and string
literals are not identifiers. The ruling is that every identifier spells `capability` out, and the
ceiling is 0. Unlike the template's check, which judges the names a crate defines, this counts every
identifier the tree writes, a use as well as a definition, because the tree's history is a sweep of
all of them. The two words are the `cap` and `caps` rows of `[spelled_out]`.

**The unit ratchet** counts Rust identifiers that carry a unit symbol the rule refuses, the units in
`UNIT_COUNTED`, which holds every unit of the template's `[units]` table, and a bare `s` or `min`
where the template's `[units_after_per]` and `[units_after_number]` say a unit, and `ppm` as the
last part of a longer name (`[units_as_suffix]`; the Portable PixMap format's bare `ppm` stays). `--unclear` lists
what the count does not reach: the names that keep a unit symbol for a stated reason (a ratified
name, a specification's term, a standard-library method), each with its reason, and the lookalikes
no ruling settles. A name listed there with no reason is work the sweep still owes. A unit
the template adds to its table joins `UNIT_COUNTED` in the change that sweeps its names, so the
count stays at 0.

**Two halves.** A count over the ceiling fails, which guards `main`. A branch is also held to its
merge base: summed over the `.rs` files it changed, the count may not grow.

**Permanent exclusions, each for a stated reason, not a backlog:**

- `vendor/`, `patches/` and `target/`: somebody else's code.
- `CAP_KEPT`: a `cap` that is the English word for a limit or a capacity, or a register a hardware
  specification named (VT-d's `CAP`, NVMe's `CAP`, the RISC-V IOMMU's `caps`, IEEE 802.3's ability
  bits). An entry is removed only by renaming what it names. Keyed by file, because `CAP` means a
  buffer's size in one file and a capability in another.
- `CAP_KEPT_NAMES`: a name the record keeps wherever it appears, as a whole identifier. `caps_lock`
  is the Caps Lock key and its light.
- `UNIT_STD`: Rust standard-library methods (`as_nanos`, `from_secs`) and the smoltcp time methods
  (`total_millis`), which keep their owner's spelling.
- `UNIT_KEPT`: an identifier where the component is not a unit, or mirrors an external
  specification. `US` is x86 paging's User/Supervisor bit, `sec` in `kernel/src/pci.rs` is a
  bridge's secondary bus, `sec1` is the SEC 1 curve encoding, `SEC` in a clock-and-reset name is
  security. `tv_sec`, `tv_nsec` and `tv_usec` are the POSIX `timespec` and `timeval` fields.
  `NANOS_PER_SEC`, `wall_nanos` and `offset_nanos` in `clock_contract` are the names the std overlay
  under `patches/` reads, and no sweep rewrites `patches/`.

Name: provisional. The ratchets are `cap_abbreviation.py` (2026-10-06, lane/no-cap-abbreviation) and
`unit_symbols.py` (2026-10-27, lane/unit-symbols-sweep-1) in one file, since the template took their
words and their lexer. A shared python module under `helpers/`, which `script/names` puts out of its
own scope, so this paragraph is the record. calef names things; expect this to change.

BUGS:
- `ncaps`, `cptr` and other contractions with no separator are one component and do not match.
- A lexer, not a parser (the template's, `vendor/crate-workflows/helpers/rust_names.py`). A macro
  that builds an identifier from a string is not read.
- `respell` still writes `nanos` as `ns` and `millis` as `ms`, which the rule refuses; it only
  recognizes a rename inside `helpers/moved_rows.py`, and a lane that sweeps those units fixes it.
- The template has no `proto` or `virtio` row, so design/naming.md's prose names words the list
  does not hold (`PROSE_ONLY_WORDS`).
- The template's `naming_words.toml` still lists `syscall` as an accepted word, and this tree
  strikes it. The vendored file stays byte-identical to its source, so the fix is upstream: drop
  the row in crate-workflows, then bump the vendored copy and remove the `syscall` entry of
  `PROSE_ONLY_WORDS`.
"""

import contextlib
import functools
import io
import os
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

SELF = 'helpers/vendored_name_gates.py'
TEMPLATE_HELPERS = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                                'vendor', 'crate-workflows', 'helpers')
sys.path.insert(0, TEMPLATE_HELPERS)

import contract_names  # noqa: E402  (vendored; a contract crate is spelled `_contract`)
import rust_names  # noqa: E402  (vendored; the lexer and the word loader)
import service_model  # noqa: E402  (vendored; no Unix service model in a name or in prose)
import spelled_out  # noqa: E402  (vendored; the spelled-out check)
import unit_symbols as template_units  # noqa: E402  (vendored; the unit-symbol check)

sys.path.append(os.path.dirname(os.path.abspath(__file__)))
import lint_index  # noqa: E402  (the shared index of derived facts)
import record_root  # noqa: E402  (where the record is, so NAMING is read there)

RUST_IDENTIFIERS = lint_index.deriver('rust-identifiers', os.path.abspath(__file__),
                                       rust_names.__file__)

WORDS = rust_names.load_words(os.path.join(TEMPLATE_HELPERS, 'naming_words.toml'))
SPELLED_OUT = WORDS['spelled_out']
UNITS = WORDS['units']
UNITS_AFTER_PER = WORDS['units_after_per']
UNITS_AFTER_NUMBER = WORDS['units_after_number']
UNITS_AS_SUFFIX = WORDS['units_as_suffix']

# The template's `cap` and `caps` rows: the one word nife's `cap` ratchet counts.
CAP_WORDS = ('cap', 'caps')

REPO = None
EXCLUDED_PREFIXES = ('vendor/', 'patches/', 'target/')

# The counts on 2026-10-06 (cap, from 2,890) and 2026-10-27 (unit), lowered by each sweep's
# `--bank`. Never raise either by hand: a new `cap` or unit symbol is spelled out, not admitted.
CAP_CEILING = 0
UNIT_CEILING = 0


def in_scope(path):
    return path.endswith('.rs') and not path.startswith(EXCLUDED_PREFIXES)


# --- the template's words, read through nife's counting ---------------------------------------

def identifiers(text):
    """[(line, identifier)] for every identifier in Rust source, comments and strings skipped. A
    lifetime or a label (`'a`, `'outer`) is an identifier after its quote."""
    return [(t.line, t.text) for t in rust_names.tokens(text) if t.kind in ('ident', 'lifetime')]


def cached_identifiers(text):
    """`identifiers(text)` through the shared index, with tuples from stored and computed alike."""
    return [tuple(pair) for pair in RUST_IDENTIFIERS.lookup(text, lambda: identifiers(text))]


def components(identifier):
    """`SEND_CAP` -> send, cap; `CapKind` -> cap, kind; `cap2` -> cap. Lowercase, and the digit runs
    the template keeps as components are dropped, as the ratchets always counted."""
    return [c for c in rust_names.components(identifier) if not c.isdigit()]


def spelled_out_hits(name):
    """[(word, replacement)] the template's spelled-out check refuses in `name`, in order."""
    return spelled_out.hits_of_words(WORDS)(rust_names.Definition(name, 'name', 1))


def abbreviates(identifier):
    return any(p in CAP_WORDS for p in components(identifier))


# --- the cap exclusions -----------------------------------------------------------------------

# Identifiers that keep `cap`, by file, each group with its reason. See the header before adding one.
_CEILING = 'cap is the English word for a limit or a capacity here, not an abbreviation'
_REGISTER = 'mirrors a register or field a hardware specification named'
CAP_KEPT = {
    'components/src/printenv.rs': ({'CAP'}, _CEILING),
    'kernel/src/stack.rs': ({'CAP'}, _CEILING),
    'kernel/src/arch/x86_64/timer.rs': ({'CALIBRATION_WINDOW_CAP'}, _CEILING),
    'redoxfs_server/src/bin/second_mount.rs': ({'cap', 'heap_cap', 'HIT_CAP', 'cap_mebibytes'}, _CEILING),
    'crates/swish/src/say/tests.rs': ({'the_heap_cap_is_named_in_kibibytes'}, _CEILING),
    'crates/video_terminal/src/vt/tests.rs': ({'scrolls_report_movement_and_cap_at_the_screen'}, _CEILING),
    'xtask/src/board.rs': ({'cap_given'}, _CEILING),
    # The system call fuzzer's sweep stops at a guest-time deadline.
    'system_tests/src/user/system_call_fuzzer_tests.rs': ({'cap'}, _CEILING),
    # `PRINT_CAP` bounds a diagnostic's lines; the test's `caps` is the verb "limits". Two files since
    # milestone 840 (the scheduler file is split along its seams) moved each out of `sched.rs`.
    'kernel/src/sched/canary.rs': ({'PRINT_CAP'}, _CEILING),
    'kernel/src/sched/tests.rs': ({'a_spawn_quota_caps_live_children_and_replenishes_on_reap'},
                                  _CEILING),
    # Intel VT-d, section 10.4.2: the Capability Register and its fields, and its value.
    'kernel/src/arch/x86_64/iommu.rs': ({'CAP', 'cap', 'CAP_FRO_MASK', 'CAP_FRO_SHIFT', 'CAP_ND_MASK',
                                         'CAP_PHMR', 'CAP_PLMR', 'CAP_RWBF', 'CAP_SAGAW_48BIT'},
                                        _REGISTER),
    # The RISC-V IOMMU specification's `capabilities` register, which it abbreviates `caps`.
    'kernel/src/arch/riscv64/iommu.rs': ({'CAPS', 'caps', 'CAP_MSI_FLAT', 'CAP_MSI_MRIF',
                                          'CAP_SV39', 'CAP_SV39X4'}, _REGISTER),
    # NVMe base specification, section 3.1: Controller Capabilities, `CAP`.
    'kernel/src/non_volatile_memory_express.rs': ({'CAP', 'Cap', 'cap'}, _REGISTER),
}
# Names kept wherever they appear, each with its reason. The whole identifier matches, so
# `set_caps_lock` still counts.
CAP_KEPT_NAMES = {
    'caps_lock': 'the Caps Lock key and its light, as nifeos/record:design/naming/'
                 'acronyms-and-abbreviations.md keeps it',
}


def cap_hits(text, path='', read_identifiers=identifiers):
    kept = CAP_KEPT.get(path, (set(), ''))[0] | set(CAP_KEPT_NAMES)
    return [(line, word) for line, word in read_identifiers(text)
            if abbreviates(word) and word not in kept]


# --- the unit exclusions and the units counted so far -----------------------------------------

# The template's table is wider than the count. These are the entries of `[units]` the ratchet
# counts today; every other entry is listed by `--unclear` until a sweep brings it in.
UNIT_COUNTED = (
    'nanos', 'millis', 'micros', 'us', 'usec', 'usecs', 'sec', 'secs', 'mins',
    # The nanosecond symbols.
    'ns', 'nsec', 'nsecs',
    # The millisecond symbols.
    'ms', 'msec', 'msecs',
    # The hertz symbols.
    'hz', 'khz', 'mhz', 'ghz',
    # The byte-size and bit-rate symbols.
    'kb', 'mb', 'gb', 'tb', 'kib', 'mib', 'gib',
    'bps', 'kbps', 'mbps', 'gbps',
)
# Lookalikes outside the template's table that the ruling does not settle, listed by `--unclear`.
UNIT_UNSETTLED = {}
# Ratified names keep their spelling until their own name review, wherever they appear.
UNIT_RATIFIED = {
    'NS_PER_SECOND': 'ratified 2026-10-27 as the one definition of clock_contract; its release '
                     'review decides the spelling',
}

UNIT_STD = {
    'as_secs', 'as_millis', 'as_micros', 'as_nanos', 'as_secs_f32', 'as_secs_f64',
    'subsec_millis', 'subsec_micros', 'subsec_nanos',
    'from_secs', 'from_millis', 'from_micros', 'from_nanos', 'from_secs_f32', 'from_secs_f64',
    'checked_as_nanos', 'abs_diff_secs',
    # std::os::unix::fs::MetadataExt
    'atime_nsec', 'ctime_nsec', 'mtime_nsec',
    # smoltcp's time types
    'total_millis', 'total_micros',
}

_POSIX = 'a field of the POSIX timespec or timeval'
_SEC1 = 'SEC 1, the elliptic-curve point encoding'
_SECURITY = 'a security-domain clock or reset a vendor named'
_BUS = 'the secondary bus of a PCI bridge'
_OVERLAY = 'the field of clock_contract::Reading the std overlay reads under this name'
UNIT_KEPT = {
    'kernel/src/pci.rs': ({'sec', 'sec_sts'}, _BUS),
    'c_library/src/lib.rs': ({'tv_sec', 'tv_nsec', 'tv_usec'}, _POSIX),
    'notes/filesystem-crates-2026-10-07/probes/btrfs-transaction.rs':
        ({'sec', 'nsec'}, 'a field of btrfs_disk::items::Timespec, an external crate'),
    'kernel/src/drivers/gicv3.rs': ({'GICD_CTLR_ARE_NS'}, 'the Arm GICv3 bit name; NS is Non-secure'),
    'components/src/clock.rs': ({'offset_nanos'}, _OVERLAY),
    'components/src/date.rs': ({'offset_nanos'}, _OVERLAY),
    'components/src/timetable.rs': ({'offset_nanos'}, _OVERLAY),
    'kernel/src/user/clock_service.rs': ({'offset_nanos'}, _OVERLAY),
    'system_tests/src/user/clock_tests.rs': ({'offset_nanos'}, _OVERLAY),
    # The std overlay under patches/std-nife reads a generated copy of this file by these names, and
    # no sweep rewrites patches/. `offset_nanos` is the field of `Reading` it reads.
    'cryptography_provider/src/lib.rs': ({'Sec1Point', 'ToSec1Point', 'from_sec1_bytes', 'to_sec1_point', 'sec1'}, _SEC1),
    'cryptography_exerciser/src/main.rs': ({'Sec1Point', 'ToSec1Point', 'from_sec1_bytes', 'to_sec1_point', 'sec1'}, _SEC1),
}
# Names kept wherever they appear, by shape: SEC 1 and a vendor's security-domain clocks and resets.
UNIT_KEPT_SHAPES = (
    (re.compile(r'[Ss]ec1'), _SEC1),
    (re.compile(r'^(STGCLK|STGRST|VENDOR)_SEC_|^VENDOR_SEC_'), _SECURITY),
    (re.compile(r'^tv_(sec|nsec|usec)$'), _POSIX),
    (re.compile(r'^[Nn]s16550$'), 'the NS16550 UART, a chip name'),
)


def family_of(identifier):
    """The family names a unit symbol this identifier uses, in order of appearance. A family is the
    template's replacement for the symbol."""
    comps = components(identifier)
    found = []
    for i, c in enumerate(comps):
        prev = comps[i - 1] if i else ''
        if c in UNIT_COUNTED:
            found.append(UNITS[c])
        elif c == 'min' and prev == 'per' and 'min' in UNITS_AFTER_PER:
            found.append(UNITS_AFTER_PER['min'])
        elif (c == 's' and i and (prev == 'per' or _after_number(identifier))
              and ('s' in UNITS_AFTER_PER or 's' in UNITS_AFTER_NUMBER)):
            found.append(UNITS_AFTER_PER.get('s') or UNITS_AFTER_NUMBER['s'])
        elif c in UNITS_AS_SUFFIX and i and i == len(comps) - 1:
            found.append(UNITS_AS_SUFFIX[c])
    return found


def _after_number(identifier):
    """True when a bare `s` follows a digit run in the identifier, as `within_30_s` does."""
    parts = [p for p in identifier.split('_') if p != '']
    return any(parts[j].lower() == 's' and parts[j - 1].isdigit() for j in range(1, len(parts)))


# What a rename of a unit symbol looks like to helpers/moved_rows.py: a row follows its item to
# the respelled name. The words are the template's `[units]` table, so a respelling cannot drift
# from the rule (`min` and a bare `s` are read in context by `respell`).
_RESPELLED = dict(UNITS)
_COMPONENT = re.compile(r'[A-Z]+(?![a-z])|[A-Z]?[a-z]+|[A-Z]+')


def respell(identifier):
    """The identifier a rename of a unit symbol writes; the same string when none."""
    out, last = [], 0
    comps = [(m.start(), m.end(), m.group(0)) for m in _COMPONENT.finditer(identifier)]
    parts = [c[2].lower() for c in comps]
    for i, (a, b, text) in enumerate(comps):
        low, prev, new = text.lower(), (parts[i - 1] if i else ''), None
        if low in ('sec', 'secs') and prev == 'per':
            new = 'second'
        elif low in _RESPELLED:
            new = _RESPELLED[low]
        elif low == 'min' and prev == 'per':
            new = 'minute'
        elif low == 's' and i:
            if prev == 'per':
                new = 'second'
            elif _after_number(identifier):
                new = 'seconds'
        if new:
            if text.isupper():
                new = new.upper()
            elif text[0].isupper():
                new = new.capitalize()
            out.append(identifier[last:a] + new)
            last = b
    out.append(identifier[last:])
    return ''.join(out)


def kept_reason(identifier, path=''):
    """Why the ratchet does not count this identifier, or '' when it does."""
    if identifier in UNIT_STD:
        return 'the spelling of a standard-library or smoltcp method'
    if identifier in UNIT_RATIFIED:
        return UNIT_RATIFIED[identifier]
    names, reason = UNIT_KEPT.get(path, (set(), ''))
    if identifier in names:
        return reason
    for pattern, why in UNIT_KEPT_SHAPES:
        if pattern.search(identifier):
            return why
    return ''


def counts_as_hit(identifier, path=''):
    return not kept_reason(identifier, path)


def unit_hits(text, path='', read_identifiers=identifiers):
    out = []
    for line, word in read_identifiers(text):
        fams = family_of(word)
        if fams and counts_as_hit(word, path):
            out.append((line, fams[0], word))
    return out


def unclear_hits(text, path=''):
    """[(line, identifier, why)]: the names that carry a unit symbol and that the ratchet does not
    count, each with its reason (a ratified name, a specification's term), and the lookalikes no
    ruling settles. Standard-library methods are not listed: they are not this tree's names."""
    out = []
    for line, word in identifiers(text):
        if word in UNIT_STD:
            continue
        comps = components(word)
        why = kept_reason(word, path)
        if why and (family_of(word) or any(c in UNITS for c in comps)):
            out.append((line, word, why))
        elif any(c in UNIT_UNSETTLED for c in comps):
            out.append((line, word, f'unsettled: {UNIT_UNSETTLED[next(c for c in comps if c in UNIT_UNSETTLED)]}'))
    return out


# --- counting, shared by both ratchets --------------------------------------------------------

def git(*args):
    r = subprocess.run(('git',) + args, capture_output=True, cwd=REPO)
    return r.stdout.decode(errors='replace') if r.returncode == 0 else None


def read(path):
    try:
        with open(path, encoding='utf-8') as f:
            return f.read()
    except (UnicodeDecodeError, OSError):
        return None


def tracked():
    files = git('ls-files', '-z', '--cached', '--others', '--exclude-standard') or ''
    return [f for f in files.split('\0')
            if f and in_scope(f) and os.path.isfile(f) and not os.path.islink(f)]


def census(paths, file_hits):
    out = {}
    for p in paths:
        t = read(p)
        if t is not None:
            out[p] = file_hits(t, p)
    return out


def total(by_path):
    return sum(len(h) for h in by_path.values())


def merge_base():
    base = (git('merge-base', 'HEAD', 'origin/main') or '').strip()
    head = (git('rev-parse', 'HEAD') or '').strip()
    return base if base and base != head else None


def growth(base, file_hits):
    """Net change, base to working tree, over the `.rs` files this branch changed: (net, {path: d})."""
    old_paths, new_paths = set(), set()
    for row in (git('diff', '--name-status', '-M', base) or '').splitlines():
        cells = row.split('\t')
        status, paths = cells[0], cells[1:]
        if status[0] in 'RC':
            old_paths.add(paths[0])
            new_paths.add(paths[1])
        elif status == 'D':
            old_paths.add(paths[0])
        elif status == 'A':
            new_paths.add(paths[0])
        else:
            old_paths.add(paths[0])
            new_paths.add(paths[0])
    for f in (git('ls-files', '-z', '--others', '--exclude-standard') or '').split('\0'):
        if f:
            new_paths.add(f)
    where = {}
    for p in old_paths:
        if in_scope(p):
            where[p] = where.get(p, 0) - len(file_hits(git('show', f'{base}:{p}') or '', p))
    for p in new_paths:
        if in_scope(p) and os.path.isfile(p):
            where[p] = where.get(p, 0) + len(file_hits(read(p) or '', p))
    return sum(where.values()), where


def check(file_hits, ceiling, over, census_hits=None):
    """(the count now, the failures): over the ceiling, or a branch that adds any net."""
    bad = []
    now = total(census(tracked(), census_hits or file_hits))
    if now > ceiling:
        bad.append(over.format(now=now, ceiling=ceiling))
    base = merge_base()
    if base:
        net, where = growth(base, file_hits)
        if net > 0:
            grew = sorted(p for p, d in where.items() if d > 0)
            bad.append(f'this branch adds {net} net, in {", ".join(grew)}')
    return now, bad


def bank(file_hits, constant, ceiling):
    now = total(census(tracked(), file_hits))
    text = open(SELF).read()
    text = re.sub(rf'(?m)^({constant} = )[\d_]+$', rf'\g<1>{min(now, ceiling):_}', text, count=1)
    with open(SELF, 'w') as f:
        f.write(text)
    return now


# --- the cap ratchet --------------------------------------------------------------------------

def cap_selftest():
    global RUST_IDENTIFIERS
    cases = [
        # (Rust source, the identifiers that must count)
        ('fn f(cap: u64, caps: &[Cap]) -> CAP {}', ['cap', 'caps', 'Cap', 'CAP']),
        ('const SEND_CAP: u64 = 1; let interrupt_cap = cap_slot; struct CapKind; struct MCap;',
         ['SEND_CAP', 'interrupt_cap', 'cap_slot', 'CapKind', 'MCap']),
        ('let cap2 = x; let caps3 = y;', ['cap2', 'caps3']),
        # The false positives the ruling's wording invites.
        ('fn f(capacity: usize, capture: bool, escape: u8, capable: bool, keycaps: u8, '
         'Capability: u8, CAPACITY: u8, SdHighCapacity: u8, CappedHeap: u8, ncaps: u8) {}', []),
        # The English word for a ceiling, in a comment or a string, is not an identifier.
        ('// a cap on lane count\n/* the cap /* nested cap */ cap */ let x = "cap"; '
         'let y = r#"cap "quoted" cap"#; let z = b"cap"; let c = \'c\';', []),
        # A lifetime, a raw identifier, a char literal that looks like a lifetime.
        ("fn f<'cap>(r#cap: &'cap u8) { let q = '\\''; let cap = 1; }", ['cap', 'cap', 'cap', 'cap']),
        ('let n = 0x1cap; let m = 1..cap;', ['cap']),
        # The kept name, with no file named; a longer or differently cased identifier is another name.
        ('Lights { caps_lock: true, num_lock }; set_caps_lock(caps); CapsLock; CAPS_LOCK',
         ['set_caps_lock', 'caps', 'CapsLock', 'CAPS_LOCK']),
    ]
    failed = 0
    for word in CAP_WORDS:
        if word not in SPELLED_OUT:
            failed += 1
            print(f'cap selftest: the template word list no longer holds `{word}`', file=sys.stderr)
    kept = [w for _, w in cap_hits('const CAP: usize = 96; let cap = 1;', 'components/src/printenv.rs')]
    if kept != ['cap']:
        failed += 1
        print(f'cap selftest: CAP_KEPT in printenv.rs counted {kept}, wanted [\'cap\']', file=sys.stderr)
    for src, want in cases:
        got = [w for _, w in cap_hits(src)]
        if got != want:
            failed += 1
            print(f'cap selftest: {src!r} counted {got}, wanted {want}', file=sys.stderr)
    lines = [ln for ln, _ in cap_hits('/* a\nb */\nlet s = "x\ny";\nlet cap = 1;')]
    if lines != [5]:
        failed += 1
        print(f'cap selftest: line numbers {lines}, wanted [5]', file=sys.stderr)
    saved_env = os.environ.get('NIFE_LINT_INDEX')
    saved_deriver = RUST_IDENTIFIERS
    try:
        with tempfile.TemporaryDirectory(prefix='cap-index-') as store:
            os.environ['NIFE_LINT_INDEX'] = store
            src = 'let cap = 1; let capacity = 2;\n'
            want = cap_hits(src)
            for stage in ('cold', 'warm'):
                RUST_IDENTIFIERS = lint_index.deriver(
                    'rust-identifiers', os.path.abspath(__file__), rust_names.__file__)
                got = cap_hits(src, read_identifiers=cached_identifiers)
                if got != want:
                    failed += 1
                    print(f'cap selftest: {stage} cached cap_hits counted {got}, wanted {want}',
                          file=sys.stderr)
                if stage == 'cold':
                    RUST_IDENTIFIERS.commit()
                else:
                    out = io.StringIO()
                    with contextlib.redirect_stdout(out):
                        RUST_IDENTIFIERS.report()
                    reported = out.getvalue().strip()
                    expected = 'lint-index: rust-identifiers: 1 hit, 0 computed'
                    if reported != expected:
                        failed += 1
                        print(f'cap selftest: warm report {reported!r}, wanted {expected!r}',
                              file=sys.stderr)
    finally:
        RUST_IDENTIFIERS = saved_deriver
        if saved_env is None:
            os.environ.pop('NIFE_LINT_INDEX', None)
        else:
            os.environ['NIFE_LINT_INDEX'] = saved_env
    if failed:
        return 1
    print(f'cap selftest: {len(cases) + 3} fixtures')
    return 0


def cap_main(argv):
    if argv and argv[0] == '--selftest':
        return cap_selftest()
    if not argv or argv[0] == '--check':
        now, bad = check(
            cap_hits, CAP_CEILING,
            '{now:,} identifiers abbreviate capability as cap, over the ceiling of '
            f'{{ceiling:,}} in {SELF}. If this branch adds none, main moved past it: '
            'rebase, and set the ceiling to the merged count in this change, saying why',
            census_hits=functools.partial(cap_hits, read_identifiers=cached_identifiers))
        RUST_IDENTIFIERS.commit()
        RUST_IDENTIFIERS.report()
        if bad:
            print('cap: the tree gained identifiers that abbreviate capability as cap '
                  '(ruled 2026-10-06: capability is not abbreviated as cap):',
                  file=sys.stderr)
            for b in bad:
                print(f'  {b}', file=sys.stderr)
            print(f'\nSpell it `capability` (`python3 {SELF} cap --list PATH` shows each hit). See '
                  f'design/naming/acronyms-and-abbreviations.md and the header of {SELF}.',
                  file=sys.stderr)
            return 1
        print(f'cap: {now:,} identifiers abbreviate capability as cap (ceiling held)')
        return 0
    if argv[0] == '--list':
        paths = argv[1:] or tracked()
        for p, hits in sorted(census([x for x in paths if in_scope(x)], cap_hits).items()):
            for line, word in hits:
                print(f'{p}:{line}: {word}')
        return 0
    if argv[0] == '--bank':
        now = bank(cap_hits, 'CAP_CEILING', CAP_CEILING)
        print(f'cap: ceiling now {min(now, CAP_CEILING):,}')
        return 0
    print(__doc__.split('\n\n')[2], file=sys.stderr)
    return 2


# --- the unit ratchet -------------------------------------------------------------------------

def unit_selftest():
    def names(src, path=''):
        return [w for _, _, w in unit_hits(src, path)]
    cases = [
        ('let now_us = 1; let secs = 2; let nanos = 3; let millis = 4; let micros = 5;',
         ['now_us', 'secs', 'nanos', 'millis', 'micros']),
        ('const NANOS_PER_SEC: u64 = 1; const SECS_PER_MIN: u64 = 60; let kib_per_s = 1;',
         ['NANOS_PER_SEC', 'SECS_PER_MIN', 'kib_per_s']),
        ('let within_30_s = 1; let TICKS_PER_SEC = 1; let mins = 2; let tv_usec = 0;',
         ['within_30_s', 'TICKS_PER_SEC', 'mins']),
        # The units the template refuses and the ratchet has not counted yet, the spelled-out names
        # and the std methods are never hits.
        ('let seconds = 5; let minutes = 6; '
         'let microseconds = 7; d.as_nanos(); d.as_secs(); Duration::from_millis(1);', []),
        ('let a_ns = 1; let nsec = 2; let NS_PER_SECOND = 3; let tv_nsec = 4; let ns16550 = 5;',
         ['a_ns', 'nsec']),
        ('let b_ms = 2; let msec = 3; let MS = 4;', ['b_ms', 'msec', 'MS']),
        ('let hz = 1; const TICK_HZ: u64 = 1; let mhz = 2; let hertz = 3;', ['hz', 'TICK_HZ', 'mhz']),
        ('let kib = 1; const FOUR_GIB: u64 = 1; let size_mib = 2; let mbps = 3; let kibibytes = 4;',
         ['kib', 'FOUR_GIB', 'size_mib', 'mbps']),
        # A bare `s`, a mode-bit prefix and a possessive are not units.
        ('let s = 1; const S_IFDIR: u32 = 1; let s_context = 2; let saw_s = false; let ds_s = 1;', []),
        # `min` is a minimum unless it follows `per`.
        ('let min = 1; const MIN_ALIGN: u64 = 1;', []),
        ('let (sec, sub) = f();', ['sec']),
        ('// secs in a comment\nlet x = "now_us";', []),
        # `ppm` is a unit only as the last part of a longer name: the Portable PixMap format's bare
        # `ppm` and one mid-name stay.
        ('let ppm = 1; let ink_in_ppm_order = 2; let write_ppm = 3; const DRIFT_PPM: u32 = 4;',
         ['write_ppm', 'DRIFT_PPM']),
        ('let sec1 = 1; const STGCLK_SEC_AHB: u32 = 1; let tv_sec = 1; let Sec1Point = 2;', []),
    ]
    failed = 0
    for src, want in cases:
        got = names(src)
        if got != want:
            failed += 1
            print(f'unit selftest: {src!r} counted {got}, wanted {want}', file=sys.stderr)
    if names('let sec = 1; let sec_sts = 2;', 'kernel/src/pci.rs'):
        failed += 1
        print('unit selftest: UNIT_KEPT in kernel/src/pci.rs counted', file=sys.stderr)
    if [w for _, w, _ in unclear_hits('let ppm = 1; let kb = 2; let NS_PER_SECOND = 3; let nanos = 4;')] != [
            'NS_PER_SECOND']:
        failed += 1
        print('unit selftest: unclear lookalikes', file=sys.stderr)
    # The ratchet counts a subset of what the template refuses: a name it counts, the template's own
    # check refuses too.
    refuses = template_units.hits_of_words(WORDS)
    for name in ('now_us', 'SECS_PER_MIN', 'kib_per_s', 'within_30_s', 'NANOS_PER_SEC', 'mins', 'DRIFT_PPM'):
        if family_of(name) and not refuses(rust_names.Definition(name, 'name', 1)):
            failed += 1
            print(f'unit selftest: the ratchet counts {name} and the template check does not',
                  file=sys.stderr)
    for unit in UNITS:
        if unit not in UNIT_COUNTED:
            failed += 1
            print(f'unit selftest: the template word list holds `{unit}` and UNIT_COUNTED does not',
                  file=sys.stderr)
    for unit in UNIT_COUNTED:
        if unit not in UNITS:
            failed += 1
            print(f'unit selftest: the template word list no longer holds `{unit}`', file=sys.stderr)
    for table, unit in ((UNITS_AFTER_PER, 'min'), (UNITS_AFTER_PER, 's'),
                        (UNITS_AFTER_NUMBER, 's')):
        if unit not in table:
            failed += 1
            print(f'unit selftest: the template word list lost a `{unit}` row it counts after `per` '
                  f'or a number', file=sys.stderr)
    for old, new in (('NANOS_PER_SEC', 'NANOSECONDS_PER_SECOND'), ('TICK_HZ', 'TICK_HERTZ'), ('SECS_PER_MIN', 'SECONDS_PER_MINUTE'),
                     ('unix_nanos', 'unix_nanoseconds'), ('delay_us', 'delay_microseconds'),
                     ('within_30_s', 'within_30_seconds'), ('cpu_millis', 'cpu_milliseconds'),
                     ('hz', 'hertz'), ('fine', 'fine'), ('wall_nanos', 'wall_nanoseconds'),
                     ('RETRY_GAP_NS', 'RETRY_GAP_NANOSECONDS'), ('claimed_ns', 'claimed_nanoseconds'),
                     ('secs', 'seconds'), ('wait_ms', 'wait_milliseconds')):
        if respell(old) != new:
            failed += 1
            print(f'unit selftest: respell({old!r}) is {respell(old)!r}, wanted {new!r}', file=sys.stderr)
    if failed:
        return 1
    print(f'unit selftest: {len(cases) + 4} fixtures')
    return 0


def by_family(by_path):
    fam = {}
    for hits in by_path.values():
        for _, f, _ in hits:
            fam[f] = fam.get(f, 0) + 1
    return fam


def unit_main(argv):
    if argv and argv[0] == '--selftest':
        return unit_selftest()
    if not argv or argv[0] == '--check':
        now, bad = check(
            unit_hits, UNIT_CEILING,
            '{now:,} identifiers use a unit symbol the naming ruling does not allow, '
            f'over the ceiling of {{ceiling:,}} in {SELF}. If this branch adds none, '
            'main moved past it: merge main, and set the ceiling to the merged count '
            'in this change, saying why',
            census_hits=functools.partial(unit_hits, read_identifiers=cached_identifiers))
        RUST_IDENTIFIERS.commit()
        RUST_IDENTIFIERS.report()
        if bad:
            print('unit: the tree gained identifiers with a unit symbol the ruling does not allow '
                  '(2026-10-27 UTC):', file=sys.stderr)
            for b in bad:
                print(f'  {b}', file=sys.stderr)
            print(f'\nSpell the unit out (`nanoseconds`, `milliseconds`, `seconds`, `minutes`); '
                  f'`python3 {SELF} unit --list PATH` shows each hit. See '
                  f'design/naming.md ("Units") and the header of {SELF}.',
                  file=sys.stderr)
            return 1
        print(f'unit: {now:,} identifiers use a disallowed unit symbol (ceiling held)')
        return 0
    if argv[0] == '--count':
        c = census(tracked(), unit_hits)
        fam = by_family(c)
        for f in sorted(fam, key=lambda k: -fam[k]):
            print(f'{f}\t{fam[f]}')
        print(f'total\t{total(c)}')
        return 0
    if argv[0] == '--list':
        paths = argv[1:] or tracked()
        for p, hits in sorted(census([x for x in paths if in_scope(x)], unit_hits).items()):
            for line, fam, word in hits:
                print(f'{p}:{line}: {fam}: {word}')
        return 0
    if argv[0] == '--unclear':
        for p in tracked():
            for line, word, why in unclear_hits(read(p) or '', p):
                print(f'{p}:{line}: {word}' + (f'  [{why}]' if why else ''))
        return 0
    if argv[0] == '--bank':
        now = bank(unit_hits, 'UNIT_CEILING', UNIT_CEILING)
        print(f'unit: ceiling now {min(now, UNIT_CEILING):,}')
        return 0
    print(__doc__.split('\n\n')[2], file=sys.stderr)
    return 2


# --- design/naming.md and the word list say the same thing -------------------------------------

NAMING = 'design/naming.md'
# Words the prose spells out that the template's list does not hold. An entry is a gap in the
# template, to be closed there; the check fails when the list gains the word, so this empties.
PROSE_ONLY_WORDS = {
    'proto': 'the template has no `proto` row',
    'virtio': 'the template has no `virtio` row; helpers/name_checks.py refuses it in this tree',
    'syscall': 'the template lists `syscall` as accepted; helpers/system_call_names.py checks it here',
}
_BACKTICKED = re.compile(r'`([A-Za-z_]+)`')


def section_of(text, heading):
    """The lines of the `## heading` section of a markdown document, without the heading."""
    out, inside = [], False
    for line in text.split('\n'):
        if line.startswith('## '):
            inside = line[3:].strip() == heading
        elif inside:
            out.append(line)
    return '\n'.join(out)


def bullet_with(section, opening):
    """The bullet of `section` that opens with `opening`, continuation lines included."""
    lines, out = section.split('\n'), []
    for i, line in enumerate(lines):
        if line.startswith('- ' + opening):
            out = [line]
            for more in lines[i + 1:]:
                if more.startswith('- ') or not more.strip():
                    break
                out.append(more)
            break
    return ' '.join(s.strip() for s in out)


def base_words(table):
    """The words of a table, without a plural whose singular the table holds too."""
    return {w for w in table if not (w.endswith('s') and w[:-1] in table)}


def sentence_with(section, phrase):
    flat = ' '.join(section.split())
    return next((s for s in re.split(r'(?<=[.:])\s+', flat) if phrase in s), '')


def prose_problems(text, words):
    """What design/naming.md says that the template's word list does not, and the other way."""
    bad = []
    table, units = words['spelled_out'], words['units']
    section = section_of(text, 'Acronyms and abbreviations')
    spelled = bullet_with(section, 'Every name this tree authors')
    if not spelled:
        return [f'{NAMING} has no "Every name this tree authors" bullet under "Acronyms and '
                f'abbreviations"; the check reads the words from it']
    prose = set(_BACKTICKED.findall(spelled))
    named = {w.lower() for w in _BACKTICKED.findall(text)}
    for word in sorted(base_words(table) - named):
        bad.append(f'`{word}` is in the template word list ({table[word]}) and {NAMING} '
                   f'("Acronyms and abbreviations") never names it')
    for word in sorted(prose - set(table)):
        if word not in PROSE_ONLY_WORDS:
            bad.append(f'`{word}` is spelled out by {NAMING} and the template word list has no row '
                       f'for it. Add the row in partsfoundry/crate-workflows, or list it in '
                       f'PROSE_ONLY_WORDS with the reason')
    for word in sorted(set(PROSE_ONLY_WORDS) & set(table)):
        bad.append(f'PROSE_ONLY_WORDS lists `{word}`, which the template word list holds now. '
                   f'Remove the entry')
    for word in sorted(set(PROSE_ONLY_WORDS) - prose):
        bad.append(f'PROSE_ONLY_WORDS lists `{word}`, which {NAMING} no longer spells out. '
                   f'Remove the entry')
    spellings = {v.lower() for v in units.values()} | set(units)
    section = section_of(text, 'Units')
    for phrase in ('valid in a name', 'IEC binary'):
        sentence = sentence_with(section, phrase)
        if not sentence:
            bad.append(f'{NAMING} ("Units") has no sentence about "{phrase}"; the check compares it '
                       f'with the template word list')
        for token in _BACKTICKED.findall(sentence):
            if token.strip('_').lower() not in spellings:
                bad.append(f'{NAMING} ("Units") names `{token}` beside "{phrase}", and the template '
                           f'word list holds no such symbol or spelling')
    for word in sorted(set(units) & {w.lower() for w in _BACKTICKED.findall(section)}):
        stays = sentence_with(section, f'`{word}`')
        if re.search(r'\b(stay|stays|allowed|valid symbols?)\b', stays):
            bad.append(f'{NAMING} ("Units") says `{word}` stays, and the template word list refuses it')
    return bad


def words_selftest():
    words = {'spelled_out': {'op': 'operation', 'ops': 'operations', 'sdio': 'x', 'cap': 'capability'},
             'units': {'ns': 'nanoseconds', 'kib': 'kibibytes', 'mbps': 'megabits_per_second'}}
    good = ('## Acronyms and abbreviations\n\n'
            '- Every name this tree authors spells these out: `op`, `cap`, `syscall`, `proto` and `virtio`.\n'
            '  It continues here.\n'
            '- These stay: `pci`. `SDIO` is not accepted.\n\n'
            '## Units\n\n'
            'No SI symbol is valid in a name (`_NS`, `mbps`). The IEC binary prefixes (`kib`) are '
            'symbols too: write `kibibytes`.\n')
    ok = prose_problems(good, words)
    failed = 0

    def expect(label, text, fragment=None, table=words):
        nonlocal failed
        got = prose_problems(text, table)
        hit = (not got) if fragment is None else any(fragment in b for b in got)
        if not hit:
            failed += 1
            print(f'words selftest: {label}: {got}', file=sys.stderr)
    held = dict(words, spelled_out=dict(words['spelled_out'], proto='protocol'))
    if not any('PROSE_ONLY_WORDS lists `proto`' in b for b in prose_problems(good, held)):
        failed += 1
        print('words selftest: a word the list holds now still sits in PROSE_ONLY_WORDS',
              file=sys.stderr)
    if ok:
        failed += 1
        print(f'words selftest: the good prose fails: {ok}', file=sys.stderr)
    expect('a list word the prose never names',
           good.replace('`op`, ', ''), '`op` is in the template word list')
    expect('a prose word the list lacks',
           good.replace('`op`,', '`op`, `zzz`,'), '`zzz` is spelled out')
    expect('an exception that went stale', good.replace(', `proto` and', ' and'),
           'PROSE_ONLY_WORDS lists `proto`')
    expect('a unit that stays', good.replace('are symbols too', 'are allowed, `kib` stays'),
           'says `kib` stays')
    expect('an unknown symbol beside the rule', good.replace('`mbps`', '`wibble`'), '`wibble`')
    expect('a list word named in another section passes',
           good.replace('`op`, ', '') + '\n## Registers and constants\n\n`op` is spelled out.\n')
    expect('no bullet', '## Acronyms and abbreviations\n\n- Other.\n', 'no "Every name')
    if failed:
        return 1
    print('words selftest: 9 fixtures')
    return 0


def words_main(argv):
    if argv and argv[0] == '--selftest':
        return words_selftest()
    if argv and argv[0] != '--check':
        print(__doc__.split('\n\n')[2], file=sys.stderr)
        return 2
    bad = prose_problems(read(record_root.path(NAMING)) or '', WORDS)
    if bad:
        print(f'words: {NAMING} and the template word list '
              f'(vendor/crate-workflows/helpers/naming_words.toml) disagree:', file=sys.stderr)
        for b in bad:
            print(f'  {b}', file=sys.stderr)
        print('\nThe list is the template\'s: change a word there, never in the vendored copy, and '
              f'move the pin. The prose is {NAMING}.', file=sys.stderr)
        return 1
    print(f'words: {NAMING} names all {len(base_words(SPELLED_OUT))} words of the template list '
          f'and its units agree')
    return 0


# --- the service model and the contract names, over this tree's programs and crates -----------

# Program and crate names the template's service-model check refuses and this tree keeps, each with
# why. An entry is removed by renaming what it names.
PROGRAM_KEPT = {
    "uuid": "RFC 9562's own term for the object; the d is the last letter of id, and the "
            "program draws sixteen bytes, prints one line and exits (milestone 111 (a shell that can endow a child with entropy))",
    "address_space_id": "the d is the last letter of id; the crate is a bitmap allocator and starts nothing",
    "report_child": "ends in the word child, which calef ruled for it on 2026-10-18 (UTC); built "
                    "by its builder, reports once and exits",
    "device_child": "as report_child",
    "interrupt_child": "as report_child",
}
# A crate that keeps `_protocol` is listed here with the source that spells it so. None does today.
PROTOCOL_KEPT = {}
# Files the prose check does not read. `design/` holds the argument about the word and the naming
# conventions, and script/lint names it to explain the rule; the CI log baseline records branch
# names as they were on their dates.
PROSE_EXEMPT = ('vendor/', 'design/', 'script/lint', 'notes/project-metrics/ci-log-baseline.csv')
# A bench transcript (`bench/**/*.log`) is what a machine sent down a serial line, such as a Linux
# boot naming its own background programs; there is no author to correct, the reason _typos.toml excludes it.
BENCH_TRANSCRIPT = ('bench/', '.log')


def program_names(root):
    """Every program and crate name the tree defines, as the lint check read them: a source file
    or directory under components/src and fixtures/src, a `[[bin]]` name in either manifest, and a
    directory under crates/."""
    names = set()
    for src in ('components/src', 'fixtures/src'):
        names |= {re.sub(r'\.rs$', '', n) for n in os.listdir(os.path.join(root, src))}
    for crate in ('components', 'fixtures'):
        text = read(os.path.join(root, crate, 'Cargo.toml')) or ''
        names |= set(re.findall(r'^\[\[bin\]\]\nname = "(.*)"$', text, re.M))
    names |= set(os.listdir(os.path.join(root, 'crates')))
    return sorted(names)


def name_problems(names, words=WORDS):
    """Failure lines for the names the template's service-model and contract-name checks refuse and
    the kept tables do not excuse."""
    service = service_model.hits_of_words(words)
    contract = contract_names.hits_of_words(words)
    out = []
    for name in names:
        definition = rust_names.Definition(name, 'program', 1)
        if name not in PROGRAM_KEPT:
            out += [service_model.phrase(w, why) + f' ({name})' for w, why in service(definition)]
        if name not in PROTOCOL_KEPT:
            out += [contract_names.phrase(w, why) + f' ({name})'
                    for w, why in contract(definition)]
    return out


def prose_files():
    files = git('ls-files', '-z') or ''
    return [f for f in files.split('\0')
            if f and not f.startswith(PROSE_EXEMPT)
            and not (f.startswith(BENCH_TRANSCRIPT[0]) and f.endswith(BENCH_TRANSCRIPT[1]))
            and os.path.isfile(f) and not os.path.islink(f)]


def service_selftest():
    failed = 0
    bad = name_problems(['netd', 'uuid', 'kbd', 'storage_proto',
                         'fscontract', 'storage_contract', 'report_child', 'keyboard_driver'])
    names = sorted(line.rsplit('(', 1)[1].rstrip(')') for line in bad)
    if names != ['fscontract', 'netd', 'storage_proto']:
        failed += 1
        print(f'service selftest: refused {names}', file=sys.stderr)
    for kept in list(PROGRAM_KEPT) + list(PROTOCOL_KEPT):
        if not os.path.exists(os.path.join(REPO, 'crates', kept)) and \
                kept not in program_names(REPO):
            failed += 1
            print(f'service selftest: {kept} is kept but no program or crate has the name',
                  file=sys.stderr)
    if failed:
        return 1
    print('service selftest: ok')
    return 0


def service_main(argv):
    if argv and argv[0] == '--selftest':
        return service_selftest()
    if argv != ['--check']:
        print(__doc__.split('\n\n')[2], file=sys.stderr)
        return 2
    names = program_names(REPO)
    contracts = [n for n in os.listdir(os.path.join(REPO, 'crates')) if n.endswith('contract')]
    if not contracts:
        print('service: crates/ holds no crate ending in contract, so the contract-crate spelling '
              'check judged nothing. The suffix moved again; move the check with it '
              '(design/naming.md).', file=sys.stderr)
        return 1
    bad = name_problems(names)
    files = prose_files()
    for path in files:
        data = read(path)
        if data is not None:
            bad += service_model.prose_problems(path, data)
    if bad:
        for line in bad:
            print(f'service: {line}', file=sys.stderr)
        print('\nName it for what it is (DECISIONS §39 (a component is named for what it is), '
              'design/naming.md). A name that keeps its '
              'spelling on purpose goes in PROGRAM_KEPT or PROTOCOL_KEPT in '
              'helpers/vendored_name_gates.py, with the reason.', file=sys.stderr)
        return 1
    print(f'service: {len(names)} program and crate names ({len(contracts)} contract crates) and '
          f'{len(files)} files read, none claims a Unix service model')
    return 0


def main(argv):
    global REPO
    REPO = (subprocess.run(['git', 'rev-parse', '--show-toplevel'], capture_output=True,
                           text=True).stdout.strip() or os.getcwd())
    os.chdir(REPO)
    gates = {'cap': cap_main, 'unit': unit_main, 'words': words_main, 'service': service_main}
    if not argv or argv[0] not in gates:
        print(__doc__.split('\n\n')[2], file=sys.stderr)
        return 2
    return gates[argv[0]](argv[1:])


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
