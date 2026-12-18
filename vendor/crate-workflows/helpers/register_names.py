#!/usr/bin/env python3
"""Register, mask, address and size names: the naming rules that read a constant's shape.

    python3 register_names.py [--manifest Cargo.toml] [--exemptions FILE] [--report] FILE...
    python3 register_names.py --selftest

Five rules, each judged on the names the crate defines (helpers/rust_names.py says which):

1. **A register offset ends `_REGISTER`.** A constant with a plain integer literal for its value
   that either has `offset` in its name or sits in a module named for registers or offsets
   (`registers`, `register_offsets`, `offsets`), inline or as a file (`src/registers.rs`,
   `src/registers/mod.rs`, anything under `src/registers/`), ends `_REGISTER`, and says which register:
   `CONTROL_REGISTER`, never `CTRL` or `CONTROL_OFFSET`. A name that ends `_MASK`, `_SHIFT`,
   `_VALUE`, `_BYTES` or `_BITS` is a different quantity and is not read as an offset.
2. **A mask of several bits ends `_MASK`.** A constant with `mask` anywhere but last in its name
   fails: `STATUS_MASK`, never `MASK_STATUS`. A register named for the mask it holds ends
   `_MASK_REGISTER` (`INTERRUPT_MASK_REGISTER`), which passes.
3. **An address is virtual or physical.** A name with `address` (or `addr`) in it has `virtual` or
   `physical` straight before it (`FRAME_PHYSICAL_ADDRESS`), or a word from `[address_qualifiers]`
   that says it is not a location in memory (`MAC_ADDRESS`, `LOGICAL_BLOCK_ADDRESS`); a qualifier
   other than `virtual` or `physical` may stand one word further back (`RELATIVE_CARD_ADDRESS`).
   `virtual` or `physical` may stand one word back only when the word between is a view from
   `[address_views]`, the side of a translation that sees the address (`VirtualCpuAddress`,
   `VirtualDeviceAddress`, `PhysicalMemoryAddress`); `PHYSICAL_FRAME_ADDRESS` still fails.
   `address` used as a verb is not read: after a word from `[address_verb_before]`
   (`can_address_blocks`), or leading a function name before a word from `[address_verb_after]`
   (`address_and_select`). `addressed` and `addressing` are other words and are never read.
4. **A size carries its unit.** A constant, static or field with `size`, `len` or `length` in its
   name also holds a word from `[size_units]` (`BUFFER_SIZE_BYTES`, never `BUFFER_SIZE`). A count
   of things names the things (`MAXIMUM_COLUMNS`). An integer constant whose first word is in
   `[command_verbs]` names a command, not a quantity (`SET_BLOCK_LENGTH`), and is not read.

5. **A register constant is spelled out, and the source spelling is the alias.** An integer
   constant whose doc comment opens with a source for its own name, `(CAP, <source>)`, mirrors a
   datasheet's identifier and fails: rename it to say what it is and keep the source's spelling in
   `#[doc(alias = "CAP")]`. A constant that states a source for a different spelling carries that
   spelling as an alias, or it fails. A parenthesis is a source only when the text after its comma
   holds a word from `[source_words]` (`OpenBSD`, `databook`, `specification`), a file name
   (`dwqereg.h`) or a section number: "(`FBE`, `DU` or `CES`)" lists names and cites nothing.

**Per-name exemptions.** A crate accepts one name this check refuses in
`.github/register-name-exemptions`, one entry per line, `<path> <name> <reason>`: the path from the
repository root, the exact item name, and why the name stays. `#` starts a comment line and a
blank line is skipped. An entry with no reason exits 2; an entry that matches no refused name in
the files judged fails, so it cannot outlive the code it was written for. It exempts this check's
findings for that one item, and every other naming check still reads the file. `--exemptions PATH`
reads another file; a missing file exempts nothing, and the verdict line says which it was:
`exemptions none at <path>` or `exemptions <N> entries from <path>`.

Rules 1, 2 and 5 have no kept form: an offset, a mask and a register constant are renamed, unless
an entry in `.github/register-name-exemptions` accepts one exact name. Rules 3 and 4 take the kept
form rust_names.py describes (a name that mirrors a specification or the standard library opens its
doc comment with `(<name>, <source>)` and carries `#[doc(alias)]`), except on an integer constant,
which rust_names.py never keeps.
There is no baseline: the ceiling is 0, and every finding fails.

The rules are the naming rules page's "Registers and constants" and "Units" sections in the
operating system project this template serves (design/naming.md there). The file's name is
provisional.

BUGS:
- A lexer, not a parser. Whether a constant is a register offset is read from its module and its
  value, so an offset written as an expression (`BASE + 0x10`) in a module with another name is
  missed.
- A mask is recognized by the word `mask` in its name. A multi-bit constant that never says so
  (`0xFF00`) is not read; a reviewer reads those.
- Whether a name spells out what a register is stays a reader's judgment: this check refuses the
  spec's own abbreviation only where the doc comment states it as the source.
"""

import os
import re
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import exemptions_file  # noqa: E402
import rust_names  # noqa: E402

INTEGERS = rust_names.INTEGERS
REGISTER_MODULES = {'register', 'registers', 'offset', 'offsets'}
OTHER_QUANTITIES = {'mask', 'shift', 'value', 'bytes', 'bits'}
NUMBER = re.compile(r'0[xXbBoO][0-9A-Fa-f_]+|[0-9][0-9_]*')


def _words(table, words):
    return set(words.get(table, {}).get('words', ()))


def is_plain_literal(definition):
    """Whether the initializer is one integer literal (an offset), not a shift or a mask."""
    value = definition.value
    return len(value) == 1 and bool(NUMBER.fullmatch(value[0]))


def file_modules(path):
    """The module names a file's path gives its definitions: the path below the last `src`
    directory, without `lib`, `main` or `mod` (`src/registers.rs` -> registers,
    `src/registers/control.rs` -> registers, control). A path with no `src` gives its stem."""
    parts = Path(path).with_suffix('').parts
    if 'src' in parts:
        parts = parts[len(parts) - parts[::-1].index('src'):]
    else:
        parts = parts[-1:]
    return tuple(p for p in parts if p not in ('lib', 'main', 'mod'))


def in_register_module(definition, path=''):
    modules = file_modules(path) + tuple(definition.module) if path else tuple(definition.module)
    return any(c in REGISTER_MODULES for m in modules for c in rust_names.components(m))


CITATION = re.compile(r'\(\s*`?([A-Za-z_][A-Za-z0-9_]*)`?\s*,\s*([^)]*[A-Za-z][^)]*)\)')
FILE_NAME = re.compile(r'[A-Za-z0-9_./-]+\.(?:h|c|rs|dts|dtsi|py|txt)\b')
SECTION_NUMBER = re.compile(r'(?:§|\bsection\s+)\d')


def cites(text, words):
    """Whether `text`, the part of a parenthesis after its comma, names a source."""
    lower = text.lower()
    if FILE_NAME.search(text) or SECTION_NUMBER.search(lower):
        return True
    return any(re.search(r'(?<![a-z0-9])' + re.escape(w) + r'(?![a-z0-9])', lower)
               for w in _words('source_words', words))


def stated_source(definition, words):
    """The spelling the doc comment's first paragraph states as the source, or None. A parenthesis
    whose text after the comma names no source (`[source_words]`, a file, a section) is not one."""
    paragraph = '\n'.join(definition.docs).split('\n\n')[0].replace('\n', ' ')
    for m in CITATION.finditer(paragraph):
        if cites(m.group(2), words):
            return m.group(1)
    return None


def address_findings(definition, parts, words):
    """The address rule's finding for `definition`, or None."""
    qualifiers = _words('address_qualifiers', words)
    verb_before = _words('address_verb_before', words)
    verb_after = _words('address_verb_after', words)
    compounds = _words('address_compounds', words)
    views = _words('address_views', words)
    for k, part in enumerate(parts):
        if part not in ('address', 'addresses', 'addr', 'addrs'):
            continue
        before = parts[k - 1] if k else None
        if part == 'address' and parts[k + 1:k + 2] and parts[k + 1] in compounds:
            continue  # `address_space`, `AddressWaitTable`: not an address
        if before in qualifiers:
            continue
        if k > 1 and parts[k - 2] + parts[k - 1] in qualifiers:
            continue  # `IPV4_ADDRESS`: the splitter reads `IPV4` as `ipv` and `4`
        if k > 1 and parts[k - 2] in qualifiers - {'virtual', 'physical'}:
            continue  # `RELATIVE_CARD_ADDRESS`: the card's relative address
        if k > 1 and parts[k - 2] in ('virtual', 'physical') and parts[k - 1] in views:
            continue  # `VirtualDeviceAddress`: virtual, as a device sees it
        if before in verb_before:
            continue  # `can_address_blocks`: a verb
        if k == 0 and definition.kind == 'fn' and len(parts) > 1 and parts[1] in verb_after:
            continue  # `address_and_select`: a function named for what it does
        spelled = 'address' if part.startswith('addr') and not part.startswith('address') \
            else part
        return (f'an address is `_VIRTUAL_ADDRESS` or `_PHYSICAL_ADDRESS` in every '
                f'location; write the {spelled} as one of them', True)
    return None


def findings(definition, words, path=''):
    """`[(message, keepable)]` for each rule `definition` breaks; `path` is its file."""
    out = []
    parts = rust_names.components(definition.name)
    kind = definition.kind
    constant = kind in ('const', 'static')
    integer = definition.type_name in INTEGERS
    if constant and integer and is_plain_literal(definition) \
            and not set(parts[-1:]) & OTHER_QUANTITIES and parts[-1:] != ['register']:
        if 'offset' in parts or 'offsets' in parts or in_register_module(definition, path):
            out.append(('a register offset ends `_REGISTER` and names the register, as '
                        '`CONTROL_REGISTER`; a bit in a register module is written as a shift '
                        '(`1 << 0`), and another quantity ends `_MASK`, `_SHIFT`, `_VALUE`, '
                        '`_BYTES` or `_BITS`', False))
    # A register named for the mask it holds, `INTERRUPT_MASK_REGISTER`, ends `_MASK_REGISTER`.
    masked = parts[:-1] if parts[-1:] == ['register'] else parts
    if constant and ('mask' in masked or 'masks' in masked) and masked[-1] not in ('mask', 'masks'):
        out.append(('a mask of several bits ends `_MASK`', False))
    address = address_findings(definition, parts, words)
    if address:
        out.append(address)
    sized = ('size', 'sizes', 'len', 'length', 'lengths')
    command = constant and integer and parts[:1] and parts[0] in _words('command_verbs', words)
    if kind in ('const', 'static', 'field') and any(p in sized for p in parts) and not command \
            and not set(parts) & _words('size_units', words):
        out.append(('a size, a length or a limit carries its unit: end it `_BYTES`, `_BITS`, '
                    '`_WORDS` or another unit from `[size_units]`', True))
    if constant and integer:
        source = stated_source(definition, words)
        aliases = [a.strip().lower() for a in definition.aliases]
        if source == definition.name:
            out.append((f'a register, field or bit constant is spelled out: name what it is and '
                        f'carry the source spelling `{source}` in #[doc(alias = "{source}")]',
                        False))
        elif source and source.lower() not in aliases:
            out.append((f'its doc comment states the source spelling `{source}`, so it carries '
                        f'#[doc(alias = "{source}")]', False))
    return out


def judge(path, found, words, exemptions=None, used=None):
    """`[message]` for each refused finding, skipping one exempted by `(path, name)`."""
    bad = []
    exemptions = exemptions or {}
    used = used if used is not None else set()
    where = exemptions_file.normal_path(path)
    for d in found:
        refused = []
        for message, keepable in findings(d, words, path):
            if keepable and rust_names.kept(d)[0]:
                continue
            refused.append((message, keepable))
        if not refused:
            continue
        key = (where, d.name)
        if key in exemptions:
            used.add(key)
            continue
        for message, keepable in refused:
            tail = ''
            if keepable and d.kind not in ('parameter', 'binding') \
                    and not rust_names.is_integer_constant(d):
                tail = (f' If it mirrors a specification or the standard library, keep it and say '
                        f'so at the item: open its doc comment with `({d.name}, <source>)` and add '
                        f'#[doc(alias = "<plain-English name>")].')
            bad.append(f'{path}:{d.line}: {d.kind} {d.name}: {message}.{tail}')
    return bad


def stale_entries(entries, used, path):
    """`[message]` for each exemptions entry no refused name matched in this run."""
    name = os.path.basename(path) if path else 'register-name-exemptions'
    out = []
    for key, entry in entries.items():
        if key not in used:
            out.append(f'{name}:{entry["line"]}: {key[0]} {key[1]} matches no refused name in the '
                       'files judged here; remove the entry')
    return out


def exemptions_state(path, entries):
    """How the exemptions file was read: absent, or how many entries it holds.

    The path is the one the caller passed, so an adopter can see which file was read.
    """
    if not path or not os.path.isfile(path):
        return f'exemptions none at {path}'
    return f'exemptions {len(entries)} entries from {path}'


def run(argv):
    import argparse
    parser = argparse.ArgumentParser(prog='register_names.py')
    parser.add_argument('files', nargs='*')
    parser.add_argument('--manifest', help='accepted for symmetry with the other naming checks')
    parser.add_argument('--words', default=str(rust_names.WORDS))
    parser.add_argument('--exemptions', default='.github/register-name-exemptions',
                        help='per-name exemptions (default .github/register-name-exemptions)')
    parser.add_argument('--report', action='store_true')
    parser.add_argument('--selftest', action='store_true')
    args = parser.parse_args(argv)
    if args.selftest:
        return selftest()
    words = rust_names.load_words(args.words)
    entries, errors = exemptions_file.load(args.exemptions, ('path', 'name'))
    if errors:
        for error in errors:
            print(f'register_names: {error}', file=sys.stderr)
        return 2
    state = exemptions_state(args.exemptions, entries)
    bad = []
    used = set()
    judged = 0
    for path in args.files:
        if not path.endswith('.rs'):
            continue
        found = rust_names.file_definitions(path, Path(path).read_text(encoding='utf-8',
                                                                       errors='replace'))
        judged += len(found)
        bad += judge(path, found, words, entries, used)
    stale = stale_entries(entries, used, args.exemptions)
    for line in stale:
        print(f'register_names: {line}', file=sys.stderr)
    for line in bad:
        print(line, file=sys.stdout if args.report else sys.stderr)
    if args.report or len(bad) <= rust_names.CEILING:
        print(f'register_names: {judged} names judged, {len(bad)} refused '
              f'(ceiling {rust_names.CEILING}; {state})')
        return 1 if stale else 0
    print(f'\nregister_names: {len(bad)} names break the register naming rules, over the ceiling '
          f'of {rust_names.CEILING}.', file=sys.stderr)
    print(f'register_names: {state}', file=sys.stderr)
    return 1


def selftest():
    words = rust_names.load_words()
    src = '''
pub mod registers {
    pub const CONTROL_REGISTER: u64 = 0x00;
    pub const STATUS: u64 = 0x04;
    pub const STATUS_MASK: u32 = 0xF0;
    pub const RESET_VALUE: u32 = 0;
}
pub const DATA_OFFSET: usize = 8;
pub const IDENTIFIER_REGISTER: usize = 0x30;
pub const MASK_STATUS: u32 = 0x3;
pub const STATUS_MASK_BITS: u32 = 0x3;
pub const FRAME_PHYSICAL_ADDRESS: u64 = 0;
pub const GATEWAY_IP_ADDRESS: u32 = 0;
pub const IPV4_ADDRESS: u32 = 0;
pub const ADDRESS: u32 = 0;
pub const BUFFER_SIZE: usize = 4096;
pub const BUFFER_SIZE_BYTES: usize = 4096;
pub const PAGE_SIZE_SHIFT: u32 = 12;
pub struct Header { pub len: u16, pub payload_length_bytes: u16, pub dest_addr: u32 }
/// **Controller Capabilities** (CAP, NVM Express Base Specification 2.0, section 3.1.1).
#[doc(alias = "controller capabilities")]
pub const CAP: u32 = 0;
/// **Controller Capabilities** (CAP, NVM Express Base Specification 2.0, section 3.1.1).
#[doc(alias = "CAP")]
pub const CONTROLLER_CAPABILITIES_REGISTER: u64 = 0;
/// **Controller Capabilities** (CAP, NVM Express Base Specification 2.0, section 3.1.1).
pub const CONTROLLER_CAPABILITIES_MASK: u32 = 0xFF;
/// **Page size** (PAGE_SIZE, a datasheet).
#[doc(alias = "page size")]
pub const PAGE_SIZE: usize = 4096;
pub fn count(len: usize) -> usize { let size = len; size }
'''
    found = rust_names.definitions(src)
    bad = judge('x.rs', found, words)
    got = sorted({line.split(': ')[1] for line in bad})
    want = sorted(['const STATUS', 'const DATA_OFFSET', 'const MASK_STATUS', 'const STATUS_MASK_BITS',
                   'const ADDRESS', 'const BUFFER_SIZE', 'field len', 'field dest_addr',
                   'const CAP', 'const CONTROLLER_CAPABILITIES_MASK', 'const PAGE_SIZE'])
    failed = 0
    if got != want:
        failed += 1
        print(f'register_names selftest: refused {got}, wanted {want}', file=sys.stderr)
    text = '\n'.join(bad)
    for needle in ('a register offset ends `_REGISTER`', 'a mask of several bits ends `_MASK`',
                   'is `_VIRTUAL_ADDRESS` or `_PHYSICAL_ADDRESS`', 'carries its unit',
                   'is spelled out', 'carries #[doc(alias = "CAP")]'):
        if needle.replace('carries ', 'so it carries ') not in text and needle not in text:
            failed += 1
            print(f'register_names selftest: no message holds {needle!r}', file=sys.stderr)
    failed += selftest_file_and_false_positives(words)
    failed += selftest_size_named_opcode(words)
    failed += selftest_vocabulary(words)
    failed += selftest_exemptions(words)
    failed += selftest_exemptions_state(words)
    if failed:
        return 1
    print('register_names selftest: ok')
    return 0


def selftest_file_and_false_positives(words):
    """A file named for registers is a register module; the address, source, mask and command
    readings that are not findings."""
    failed = 0
    in_file = '''
pub const CONTROL: u32 = 0x000;
pub const CONTROL_REGISTER: u32 = 0x000;
pub const RESET_BITS: u32 = 0x7;
mod inner { pub const STATUS: u32 = 0x04; }
'''
    for path, want in (('src/registers.rs', ['const CONTROL', 'const STATUS']),
                       ('crate/src/registers/mod.rs', ['const CONTROL', 'const STATUS']),
                       ('src/host/registers.rs', ['const CONTROL', 'const STATUS']),
                       ('src/register_offsets/control.rs', ['const CONTROL', 'const STATUS']),
                       ('src/host.rs', []),
                       ('/checkout/registers/src/host.rs', [])):
        bad = judge(path, rust_names.file_definitions(path, in_file), words)
        got = sorted(line.split(': ')[1] for line in bad)
        if got != want:
            failed += 1
            print(f'register_names selftest: {path} refused {got}, wanted {want}', file=sys.stderr)
    src = '''
pub const SEND_RELATIVE_ADDRESS: u8 = 3;
pub struct Card { relative_card_address: u16, first_logical_block_address: u64 }
pub fn block_address_argument(logical_block_address: u64) -> u32 { 0 }
pub fn can_address_blocks() -> bool { true }
pub fn address_and_select() {}
fn a_byte_addressed_card_is_read_by_addressing_it() {}
pub const PHYSICAL_FRAME_ADDRESS: u64 = 0;
pub struct VirtualCpuAddress(u64);
pub struct VirtualDeviceAddress(u64);
pub struct PhysicalMemoryAddress(u64);
pub const CPU_VIRTUAL_FRAME_ADDRESS: u64 = 0;
pub const RELATIVE_ADDRESS_OFFSETS: u64 = 0;
pub fn bus_address() -> u64 { 0 }
pub fn child_unit_address() -> u64 { 0 }
pub struct Key { address_space: u32 }
pub struct AddressSpace;
pub const ADDRESS_SPACE: u32 = 0;
pub struct AddressWaitTable;
pub fn address_wait() {}
pub fn address_wake() {}
pub enum AddressWaitError { Timeout }
pub const ADDRESS_SPACE_FRAME_ADDRESS: u64 = 0;
pub const SYSTEM_MANAGEMENT_BUS_ADDRESS_MASK: u16 = 0x7f;
pub fn frame_address() -> u64 { 0 }
pub fn address() -> u64 { 0 }
/// **Interrupt Mask Register** (OpenBSD's `SDMMC_INTMASK`).
#[doc(alias = "INTMASK")]
pub const INTERRUPT_MASK_REGISTER: u32 = 0x024;
pub const MASK_STATUS_REGISTER: u32 = 0x028;
/// **CMD16, set block length** (`SET_BLOCKLEN` in both specifications).
#[doc(alias = "SET_BLOCKLEN")]
pub const SET_BLOCK_LENGTH: u8 = 16;
pub const READ_LENGTH: usize = 512;
/// **Abnormal interrupt summary**: any of the abnormal bits (`FBE`, `DU` or `CES`).
#[doc(alias = "abnormal interrupt summary")]
pub const ABNORMAL_INTERRUPT_SUMMARY: u32 = 1 << 9;
/// **Card detect** (`CDETECT`, OpenBSD's `SDMMC_CDETECT`).
pub const CARD_DETECT_REGISTER: u32 = 0x050;
/// **Card detect** (`CDETECT`, `dwmmc.h`).
pub const CARD_DETECTED: u32 = 0x050;
/// **Card detect** (`CDETECT`, section 7.2).
pub const CARD_PRESENT: u32 = 0x050;
/// **Card detect** (`CDETECT`, the databook).
#[doc(alias = "CDETECT")]
pub const CARD_DETECT_BIT: u32 = 1;
'''
    bad = judge('src/sd.rs', rust_names.definitions(src), words)
    got = sorted(line.split(': ')[1] for line in bad)
    want = sorted(['const PHYSICAL_FRAME_ADDRESS', 'const RELATIVE_ADDRESS_OFFSETS',
                   'const CPU_VIRTUAL_FRAME_ADDRESS',
                   'fn frame_address', 'fn address', 'const ADDRESS_SPACE_FRAME_ADDRESS',
                   'const MASK_STATUS_REGISTER',
                   'const READ_LENGTH', 'const CARD_DETECT_REGISTER', 'const CARD_DETECTED',
                   'const CARD_PRESENT'])
    if got != want:
        failed += 1
        print(f'register_names selftest: false positives: refused {got}, wanted {want}',
              file=sys.stderr)
    by_name = {line.split(': ')[1]: line for line in bad}
    if 'If it mirrors' in by_name.get('const READ_LENGTH', 'If it mirrors'):
        failed += 1
        print('register_names selftest: an integer constant is never offered the kept form',
              file=sys.stderr)
    if 'If it mirrors' not in by_name.get('fn frame_address', ''):
        failed += 1
        print('register_names selftest: a function is offered the kept form', file=sys.stderr)
    # A bus address is not a location in memory: `bus` qualifies `address`, and the selftest
    # fails when the word leaves `[address_qualifiers]`.
    without = {**words, 'address_qualifiers': {'words': [
        w for w in words['address_qualifiers']['words'] if w != 'bus']}}
    refused = sorted(line.split(': ')[1] for line in judge('src/sd.rs', rust_names.definitions(src), without))
    if not {'fn bus_address', 'const SYSTEM_MANAGEMENT_BUS_ADDRESS_MASK'} <= set(refused):
        failed += 1
        print('register_names selftest: without `bus` in [address_qualifiers] a bus address '
              f'name must be refused, but only {refused} were', file=sys.stderr)
    # A unit address (Devicetree Specification, release 0.4, section 2.2.1) is a qualified
    # address; `child_unit_address` passes while the bare `address` still fails (`got` above).
    if 'fn child_unit_address' in got or 'fn address' not in got:
        failed += 1
        print('register_names selftest: `child_unit_address` must pass and `address` must fail',
              file=sys.stderr)
    return failed


def selftest_size_named_opcode(words):
    """An operation code named `SIZE` is refused: the unit rule has no exemption."""
    src = '''
pub mod block { pub const SIZE: u8 = 3; pub const LENGTH: u8 = 4; }
pub mod other { pub const SIZE: u8 = 5; }
'''
    got = sorted(line.split(': ')[1] for line in
                 judge('src/lib.rs', rust_names.definitions(src), words))
    want = ['const LENGTH', 'const SIZE', 'const SIZE']
    if got != want:
        print(f'register_names selftest: a size-named opcode refused {got}, wanted {want}',
              file=sys.stderr)
        return 1
    return 0


def selftest_vocabulary(words):
    """`base` qualifies an address and `exponent` gives a size its dimension."""
    src = '''
pub const ROOT_PORT_CONFIGURATION_OFFSET: usize = 0x1000;
pub const ROOT_PORT_BASE_ADDRESS_REGISTER_0: usize = 0x10;
pub const ROOT_PORT_BASE_ADDRESS_REGISTER_1: usize = 0x14;
pub const TRANSLATION_SIZE_EXPONENT_MASK: u32 = 0x3f;
pub const INBOUND_SIZE_EXPONENT: u32 = 5;
'''
    failed = 0
    got = sorted(line.split(': ')[1] for line in
                 judge('src/bridge.rs', rust_names.definitions(src), words))
    if got != ['const ROOT_PORT_CONFIGURATION_OFFSET']:
        failed += 1
        print(f'register_names selftest: vocabulary refused {got}, wanted only '
              'ROOT_PORT_CONFIGURATION_OFFSET', file=sys.stderr)
    without_base = {**words, 'address_qualifiers': {'words': [
        w for w in words['address_qualifiers']['words'] if w != 'base']}}
    got = sorted(line.split(': ')[1] for line in
                 judge('src/bridge.rs', rust_names.definitions(src), without_base))
    if not {'const ROOT_PORT_BASE_ADDRESS_REGISTER_0',
            'const ROOT_PORT_BASE_ADDRESS_REGISTER_1'} <= set(got):
        failed += 1
        print('register_names selftest: without `base` in [address_qualifiers] the base address '
              f'registers must be refused, but only {got} were', file=sys.stderr)
    without_exponent = {**words, 'size_units': {'words': [
        w for w in words['size_units']['words'] if w != 'exponent']}}
    got = sorted(line.split(': ')[1] for line in
                 judge('src/bridge.rs', rust_names.definitions(src), without_exponent))
    if not {'const INBOUND_SIZE_EXPONENT', 'const TRANSLATION_SIZE_EXPONENT_MASK'} <= set(got):
        failed += 1
        print('register_names selftest: without `exponent` in [size_units] the exponent names '
              f'must be refused, but only {got} were', file=sys.stderr)
    return failed


def selftest_exemptions(words):
    """A per-name exemption accepts its one refused name, needs a reason, and fails when stale."""
    import tempfile
    src = '''
pub const ROOT_PORT_CONFIGURATION_OFFSET: usize = 0x1000;
pub const OTHER_OFFSET: usize = 0x1004;
'''
    failed = 0
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp, 'register-name-exemptions')
        path.write_text('# a comment\n'
                        'src/bridge.rs ROOT_PORT_CONFIGURATION_OFFSET PCE-11 ruled it a location\n',
                        encoding='utf-8')
        entries, errors = exemptions_file.load(str(path), ('path', 'name'))
        if errors or list(entries) != [('src/bridge.rs', 'ROOT_PORT_CONFIGURATION_OFFSET')]:
            failed += 1
            print(f'register_names selftest: exemption load gave {entries} with {errors}',
                  file=sys.stderr)
        used = set()
        bad = judge('src/bridge.rs', rust_names.definitions(src), words, entries, used)
        got = sorted(line.split(': ')[1] for line in bad)
        if got != ['const OTHER_OFFSET'] or used != {('src/bridge.rs',
                                                      'ROOT_PORT_CONFIGURATION_OFFSET')}:
            failed += 1
            print(f'register_names selftest: exemption refused {got} with used {used}, wanted '
                  'only OTHER_OFFSET and the entry used', file=sys.stderr)
        used = set()
        bad = judge('src/other.rs', rust_names.definitions(src), words, entries, used)
        got = sorted(line.split(': ')[1] for line in bad)
        if got != ['const OTHER_OFFSET', 'const ROOT_PORT_CONFIGURATION_OFFSET'] or used:
            failed += 1
            print(f'register_names selftest: an exemption named another file: {got}, {used}',
                  file=sys.stderr)
        stale = stale_entries(entries, set(), str(path))
        if len(stale) != 1 or 'matches no refused name' not in stale[0]:
            failed += 1
            print(f'register_names selftest: a stale entry was {stale}', file=sys.stderr)
        path.write_text('src/bridge.rs ROOT_PORT_CONFIGURATION_OFFSET\n', encoding='utf-8')
        if not exemptions_file.load(str(path), ('path', 'name'))[1]:
            failed += 1
            print('register_names selftest: an entry with no reason must fail', file=sys.stderr)
    return failed


def selftest_exemptions_state(words):
    """The verdict says whether an exemptions file was read, and how many entries it holds."""
    import contextlib
    import io
    import tempfile
    failed = 0

    def expect(label, got, want):
        nonlocal failed
        if got != want:
            failed += 1
            print(f'register_names selftest: {label}: got {got!r}, wanted {want!r}',
                  file=sys.stderr)

    with tempfile.TemporaryDirectory() as tmp:
        Path(tmp, 'clean.rs').write_text('pub const CONTROL_REGISTER: u64 = 0;\n',
                                         encoding='utf-8')
        Path(tmp, 'bridge.rs').write_text('pub const OTHER_OFFSET: usize = 0x1004;\n',
                                          encoding='utf-8')
        absent = Path(tmp, 'register-name-exemptions')
        present = Path(tmp, 'present')
        present.write_text('bridge.rs OTHER_OFFSET PCE-11 ruled it a location\n',
                           encoding='utf-8')
        malformed = Path(tmp, 'malformed')
        malformed.write_text('bridge.rs OTHER_OFFSET\n', encoding='utf-8')

        def go(name, path):
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = run([name, '--exemptions', str(path)])
            return code, out.getvalue(), err.getvalue()

        here = os.getcwd()
        os.chdir(tmp)
        try:
            code, out, _ = go('clean.rs', absent)
            expect('no file still passes', code, 0)
            expect('no file says none at', f'exemptions none at {absent}' in out, True)
            code, out, _ = go('bridge.rs', present)
            expect('entries still pass', code, 0)
            expect('entries count and path', f'exemptions 1 entries from {present}' in out, True)
            code, _, err = go('clean.rs', malformed)
            expect('a malformed entry still fails', code, 2)
            expect('a malformed entry is named', 'wants path, name and a reason' in err, True)
        finally:
            os.chdir(here)
    return failed


if __name__ == '__main__':
    sys.exit(run(sys.argv[1:]))
