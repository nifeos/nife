#!/usr/bin/env python3
"""A name spells out the words the naming rules spell out: `receive`, not `rx`.

    python3 spelled_out.py [--manifest Cargo.toml] [--report] FILE...
    python3 spelled_out.py --selftest

The words and what replaces each are `[spelled_out]` in helpers/naming_words.toml, and the
failure message names the replacement. The names judged are the ones the crate defines
(helpers/rust_names.py says which), plus the package name with `--manifest`. A component matches
whole and in any casing, so `rx_ring`, `RxRing` and `RX_RING` all fail, while `capacity`, `maxima`
and `initial` do not. Comments, strings and `#[doc(alias)]` strings are never judged: the alias is
where the source's spelling belongs.

A word listed in `[spelled_out_not_in_tests]` is not judged in the name of a test or a proof
harness (`#[test]`, `#[kani::proof]`, also inside `cfg_attr`).

A name that mirrors a datasheet, a specification or the standard library keeps its spelling in the
kept form rust_names.py describes, at the item. An integer constant (a register, bit, field or
command) is never kept: it is spelled out, and the source spelling is its alias. There is no baseline: a new crate repository starts
at a ceiling of 0, and every finding fails.

A width word that ends a trait method's name is left to `helpers/access_widths.py`, which names the
type that method moves. Elsewhere here the same word is still spelled out, so a field, a trait
method named `dword_offset` and one named `read_dword_u32` all take `double_word`.

The rule is the naming rules page's spelled-out rulings and its acronym test, in the operating
system project this template serves (design/naming.md there). This file holds the check, and the
word list holds the words; neither needs any other repository's files. The file's name is
provisional.
"""

import os
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import rust_names  # noqa: E402

RULE = 'a name spells out the words the naming rules spell out'


def hits_of_words(words):
    table = words.get('spelled_out', {})
    before = words.get('spelled_out_before', {})
    after_per = words.get('units_after_per', {})
    not_in_tests = words.get('spelled_out_not_in_tests', ())
    # A width word that ends a trait method's name is access_widths.py's to judge: it names the
    # type to write, where this table spells the word out.
    width_words = words.get('access_widths', {}).get('width_words', {})
    width_suffixes = sorted((rust_names.components(word) for word in width_words),
                            key=len, reverse=True)

    def in_accessor_suffix(parts, k):
        """Whether component k is inside a trailing width-word suffix access_widths.py judges."""
        for suffix in width_suffixes:
            start = len(parts) - len(suffix)
            if start <= k and parts[start:] == suffix:
                return True
        return False

    def hits(definition):
        parts = rust_names.components(definition.name)
        out = []
        for k, part in enumerate(parts):
            if part not in table:
                continue
            following = parts[k + 1] if k + 1 < len(parts) else None
            if following in before.get(part, ()):
                continue
            if part in not_in_tests and getattr(definition, 'is_test', False):
                continue  # a test or proof name is a sentence only its own file reads
            if part in width_words and definition.in_trait and in_accessor_suffix(parts, k):
                continue
            if k and parts[k - 1] == 'per' and part in after_per:
                continue  # `SECONDS_PER_MIN`: a unit, which unit_symbols.py judges
            if (part, table[part]) not in out:
                out.append((part, table[part]))
        return out
    return hits


def selftest():
    hits = hits_of_words(rust_names.load_words())
    src = '''
/// A ring of receive descriptors.
pub struct RxRing { pub tx_head: u32, capacity: usize }
pub const MAX_FRAME_BYTES: usize = 1518;
pub fn init(config: u8) { let initial = 0; let maxima = 1; }
/// The opt in switch.
pub fn opt_in() {}
pub const SECONDS_PER_MIN: u64 = 60;
#[doc(alias = "rx")]
#[doc(alias = "fifo")]
/// The receive queue; the alias and this doc mention rx and fifo.
pub struct ReceiveQueue;
/// **Controller Capabilities** (Cap, NVM Express Base Specification 2.0, section 3.1.1).
#[doc(alias = "controller capabilities")]
pub struct Cap;
#[doc(alias = "controller capabilities")]
pub struct Caps;
/// **ACMD41, SD send operation conditions** (SD_SEND_OP_COND, the SD specification).
#[doc(alias = "SD send operation conditions")]
pub const SD_SEND_OP_COND: u8 = 41;
/// **ACMD41** (`SD_SEND_OP_COND`, the SD specification).
#[doc(alias = "SD_SEND_OP_COND")]
pub const SD_SEND_OPERATION_CONDITIONS: u8 = 41;
#[test]
fn a_test_may_say_identifier() {}
#[cfg_attr(kani, kani::proof)]
fn a_proof_may_say_identification() {}
#[cfg(test)]
fn identifier_helper() {}
pub fn identifier() {}
// let rx = 1; is a comment
pub fn quoted() { let s = "irq"; }
pub struct Words { pub dword: u32 }
pub trait Access {
    /// The register's dword.
    fn read_dword(&self) -> u32;
    fn dword_offset(&self) -> usize;
    fn read_dword_u32(&self) -> u32;
}
'''
    found = rust_names.definitions(src)
    bad = rust_names.judge('x.rs', found, hits)
    names = [line.split(': ')[1] for line in bad]
    want = ['struct RxRing', 'field tx_head', 'const MAX_FRAME_BYTES', 'fn init', 'parameter config',
            'struct Caps', 'const SD_SEND_OP_COND', 'fn identifier_helper', 'fn identifier',
            'field dword', 'fn dword_offset', 'fn read_dword_u32']
    failed = 0
    if names != want:
        failed += 1
        print(f'spelled_out selftest: refused {names}, wanted {want}', file=sys.stderr)
    msg = {line.split(': ')[1]: line for line in bad}
    for name, needle in (('struct RxRing', '`rx` is spelled out: write `receive`'),
                         ('const MAX_FRAME_BYTES', 'write `maximum`'),
                         ('struct Caps', 'states no source'),
                         ('const SD_SEND_OP_COND', 'integer constant'),
                         ('fn init', 'open its doc comment with `(init, <source>)`')):
        if needle not in msg.get(name, ''):
            failed += 1
            print(f'spelled_out selftest: {name} message lacks {needle!r}: {msg.get(name)}',
                  file=sys.stderr)
    if 'parameter config' in msg and 'doc comment' in msg['parameter config']:
        failed += 1
        print('spelled_out selftest: a parameter cannot be kept, so its message offers no kept form',
              file=sys.stderr)
    for name in ('field dword', 'fn dword_offset', 'fn read_dword_u32'):
        if '`dword` is spelled out: write `double_word`' not in msg.get(name, ''):
            failed += 1
            print(f'spelled_out selftest: {name} message: {msg.get(name)}', file=sys.stderr)
    if 'fn read_dword' in msg:
        failed += 1
        print('spelled_out selftest: a trait accessor width word is access_widths.py\'s to judge',
              file=sys.stderr)
    if hits(rust_names.Definition('my_nvme_crate', 'package', 1)) != [
            ('nvme', 'non_volatile_memory_express')]:
        failed += 1
        print('spelled_out selftest: a package name is judged', file=sys.stderr)
    if failed:
        return 1
    print('spelled_out selftest: ok')
    return 0


if __name__ == '__main__':
    sys.exit(rust_names.run(sys.argv[1:], 'spelled_out', RULE, hits_of_words, selftest))
