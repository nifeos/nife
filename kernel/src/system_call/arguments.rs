//! **What the interface defines, checked before a call runs** (decision 1128 step 10): an
//! undefined system call number, an undefined method number, a bit outside a word's defined bits
//! or a value outside an enumerated word's list faults the caller with
//! `moho_abi::fault::EVENT_ARGUMENT` instead of being answered. The definitions are
//! `moho_abi::system_call`'s tables; this module only arranges them so the dispatcher can find a
//! method's by its number.
//!
//! A method number is the object kind in bits 15 to 8 and an index in bits 7 to 0, so the table is
//! indexed by kind and then by index. The check every invoke runs inline is one mask on the number
//! and one masked load per word ([`plainly_admitted`]); a method with an enumerated word, and the
//! work of saying *which* word was wrong, are out of line ([`check_further`]), so neither is on the
//! IPC round trip's bytes.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/1128-step-10-numbers-and-refusals, for the
//! module, the file and every item in it.

use moho_abi::system_call as defined;

use crate::arch::exceptions::TrapFrame;

/// **What one method defines in argument words 2 to 5**: the bits each may hold, whether the bits
/// are the whole check, and the values an enumerated word may hold.
#[derive(Clone, Copy)]
pub(super) struct MethodDefinition {
    bits: [u64; 4],
    /// Zero for a defined method with no enumerated word, so [`plainly_admitted`] can fold it into
    /// the stray-bit test; otherwise [`UNDEFINED`], [`ENUMERATED`] or both.
    further: u64,
    values: [&'static [u64]; 4],
}

/// [`MethodDefinition::further`]'s bit for a number the interface does not define.
const UNDEFINED: u64 = 1 << 0;

/// [`MethodDefinition::further`]'s bit for a method with at least one enumerated word.
const ENUMERATED: u64 = 1 << 1;

/// The entry of every number the interface does not define.
const HOLE: MethodDefinition = MethodDefinition {
    bits: [0; 4],
    further: UNDEFINED,
    values: [&[]; 4],
};

impl MethodDefinition {
    /// Whether `words` (argument words 2 to 5) hold only defined bits and, in an enumerated word,
    /// one of its values. The whole check, where [`plainly_admitted`] is its inline half; the
    /// tests hold the two to each other.
    #[cfg(test)]
    pub(super) fn admits(&self, words: [u64; 4]) -> bool {
        self.wrong_words(words) == 0
    }

    /// The wrong-words mask over argument words 2 to 5, bit `n` for word `n`, as
    /// `moho_abi::fault::EVENT_ARGUMENT`'s `w3` carries it. Zero when every word is admitted.
    ///
    fn wrong_words(&self, words: [u64; 4]) -> u64 {
        let mut mask = 0;
        for (k, &word) in words.iter().enumerate() {
            let listed = self.values[k];
            let stray_bits = word & !self.bits[k] != 0;
            let unlisted = !listed.is_empty() && !listed.contains(&word);
            if stray_bits || unlisted {
                mask |= 1 << (k + 2);
            }
        }
        mask
    }
}

/// The kinds the table has room for, kind 0 (no object) included. The interface defines rendezvous
/// (`0x01`) to reboot (`0x0D`); the table runs to `0x0F` so that [`ROOM`] bounds a number with one
/// mask.
const KINDS: usize = 0x10;

/// The most methods one kind defines: the rendezvous's eight.
const INDEXES: usize = 8;

/// The bits of a method number the table has room for: the kind in bits 11 to 8 and the index in
/// bits 2 to 0. A number with any other bit set has no definition.
const ROOM: u64 = ((KINDS as u64 - 1) << 8) | (INDEXES as u64 - 1);

/// One method's number and the two tables `moho_abi::system_call` gives it.
type Entry = (u64, [u64; 4], [&'static [u64]; 4]);

/// **Every method the interface defines**, except what `method_entries.in` names as left out, in
/// `moho_abi`'s numbering. A method missing here faults every caller; `method_entries.in` holds
/// the list, which the confined fuzzer shares.
const ENTRIES: &[Entry] = &include!("method_entries.in");

/// Lay `entries` out by kind and index. Two methods with one number, or a number past the table,
/// fail the build.
const fn table(entries: &[Entry]) -> [MethodDefinition; KINDS * INDEXES] {
    let mut out = [HOLE; KINDS * INDEXES];
    let mut i = 0;
    while i < entries.len() {
        let (number, bits, values) = entries[i];
        i += 1;
        let kind = (number >> 8) as usize;
        let index = (number & 0xFF) as usize;
        assert!(number & !ROOM == 0 && kind < KINDS && index < INDEXES);
        assert!(
            out[slot(number)].further & UNDEFINED != 0,
            "two methods share a number"
        );
        let mut further = 0;
        let mut k = 0;
        while k < 4 {
            if !values[k].is_empty() {
                further = ENUMERATED;
            }
            k += 1;
        }
        out[slot(number)] = MethodDefinition {
            bits,
            further,
            values,
        };
    }
    out
}

/// Where a number inside [`ROOM`] sits in the table: kind, then index.
const fn slot(method: u64) -> usize {
    (((method >> 8) as usize) * INDEXES + (method & 0x7) as usize) % (KINDS * INDEXES)
}

/// The definitions, by kind then index, every number the interface does not define a [`HOLE`].
static METHODS: [MethodDefinition; KINDS * INDEXES] = table(ENTRIES);

/// **The definition of `method`**, or `None` for a number the interface does not define: a kind
/// or index past the table, a hole in it, or any bit above 15.
pub(super) fn method_definition(method: u64) -> Option<&'static MethodDefinition> {
    if method & !ROOM != 0 {
        return None;
    }
    let definition = &METHODS[slot(method)];
    (definition.further & UNDEFINED == 0).then_some(definition)
}

/// **The check every invoke runs inline**: whether `method` is defined, enumerates no word, and
/// finds no stray bit in `words` (argument words 2 to 5). One mask on the number, then one masked
/// load per word; `false` sends the call to [`check_further`], which decides it.
///
/// `#[inline(always)]`: this is on every invoke, the IPC round trip's included, and
/// `script/fastpath-footprint` counts it in `system_call_entry`. Keep it this small: anything more
/// belongs in [`check_further`].
#[inline(always)]
pub(super) fn plainly_admitted(method: u64, words: [u64; 4]) -> bool {
    if method & !ROOM != 0 {
        return false;
    }
    let definition = &METHODS[slot(method)];
    let stray = (words[0] & !definition.bits[0])
        | (words[1] & !definition.bits[1])
        | (words[2] & !definition.bits[2])
        | (words[3] & !definition.bits[3]);
    stray | definition.further == 0
}

/// **The rest of an invoke's check**, for a call [`plainly_admitted`] did not pass: an enumerated
/// word's list, and the death of a caller whose method or words the interface does not define.
/// Returns when the call is admitted.
///
/// `#[inline(never)]` and not `#[cold]`: a method with an enumerated word (`SURVEY`, `MAP`,
/// `RETYPE_OBJECT`, `USAGE`, `MAP_INTO`, `ADDRESS_WAIT`, `ADDRESS_WAKE`) passes through here on
/// every call, but none of them is on the IPC round trip.
#[inline(never)]
pub(super) fn check_further(frame: &TrapFrame, method: u64, words: [u64; 4]) {
    let system_call = moho_abi::SYSTEM_CALL_INVOKE;
    let Some(definition) = method_definition(method) else {
        argument_fault(frame, system_call, method, 0);
    };
    let wrong = definition.wrong_words(words);
    if wrong != 0 {
        argument_fault(frame, system_call, method, wrong);
    }
}

/// The bits a system call other than `INVOKE` defines in words 0 to 5, or `None` for a number the
/// interface does not define.
pub(super) fn system_call_bits(number: u64) -> Option<[u64; 6]> {
    match number {
        moho_abi::SYSTEM_CALL_EXIT => Some(defined::EXIT_DEFINED_BITS),
        moho_abi::SYSTEM_CALL_YIELD => Some(defined::YIELD_DEFINED_BITS),
        moho_abi::SYSTEM_CALL_CAPABILITY_DELETE => Some(defined::CAPABILITY_DELETE_DEFINED_BITS),
        moho_abi::SYSTEM_CALL_EXIT_THREAD => Some(defined::EXIT_THREAD_DEFINED_BITS),
        _ => None,
    }
}

/// The wrong-words mask of six words against `bits`, bit `n` for word `n`.
#[cold]
pub(super) fn wrong_system_call_words(words: [u64; 6], bits: [u64; 6]) -> u64 {
    let mut mask = 0;
    for k in 0..6 {
        if words[k] & !bits[k] != 0 {
            mask |= 1 << k;
        }
    }
    mask
}

/// The wrong-words mask of an invoke whose method `definition` did not admit `words` (argument
/// words 2 to 5).
#[cfg(test)]
pub(super) fn wrong_method_words(definition: &MethodDefinition, words: [u64; 4]) -> u64 {
    definition.wrong_words(words)
}

/// **`moho_abi::fault::EVENT_ARGUMENT`'s `w3`**: the method number in bits 15 to 0 (0 for a
/// system call other than `INVOKE`), the system call number in bits 23 to 16 and the wrong-words
/// mask in bits 29 to 24.
pub(super) const fn packed(system_call: u64, method: u64, wrong_words: u64) -> u64 {
    use moho_abi::fault::{
        ARGUMENT_METHOD_MASK, ARGUMENT_SYSTEM_CALL_MASK, ARGUMENT_SYSTEM_CALL_SHIFT,
        ARGUMENT_WORDS_MASK, ARGUMENT_WORDS_SHIFT,
    };
    (method & ARGUMENT_METHOD_MASK)
        | ((system_call & ARGUMENT_SYSTEM_CALL_MASK) << ARGUMENT_SYSTEM_CALL_SHIFT)
        | ((wrong_words & ARGUMENT_WORDS_MASK) << ARGUMENT_WORDS_SHIFT)
}

/// **Kill the caller for a call the interface does not define**, with one line on the console in
/// the shape a user fault prints, then `sched::argument_fault`. Never returns.
#[cold]
#[inline(never)]
pub(super) fn argument_fault(
    frame: &TrapFrame,
    system_call: u64,
    method: u64,
    wrong_words: u64,
) -> ! {
    let pc = frame.system_call_return_pc();
    crate::println!();
    crate::println!(
        "  user thread {} killed: undefined call (system call {}, method {:#06x}, wrong words {:#04x})",
        crate::sched::current(),
        system_call,
        method,
        wrong_words,
    );
    crate::println!("    pc {:#018x}", pc);
    crate::println!("  the kernel is fine.");
    crate::sched::argument_fault(pc, packed(system_call, method, wrong_words))
}
