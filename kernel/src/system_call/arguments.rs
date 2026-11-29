//! **What the interface defines, checked before a call runs** (decision 1128 step 10): an
//! undefined system call number, an undefined method number, a bit outside a word's defined bits
//! or a value outside an enumerated word's list faults the caller with
//! `moho_abi::fault::EVENT_ARGUMENT` instead of being answered. The definitions are
//! `moho_abi::system_call`'s tables; this module only arranges them so the dispatcher can find a
//! method's by its number.
//!
//! A method number is the object kind in bits 15 to 8 and an index in bits 7 to 0, so the table is
//! indexed by kind and then by index. Every check is a load and a mask on the way in; the work of
//! saying *which* word was wrong is out of line, on the path that kills the caller.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/1128-step-10-numbers-and-refusals, for the
//! module, the file and every item in it.

use moho_abi::system_call as defined;

use crate::arch::exceptions::TrapFrame;

/// **What one method defines in argument words 2 to 5**: the bits each may hold, the values an
/// enumerated word may hold, and whether any word is enumerated (so the common method skips the
/// list walk).
#[derive(Clone, Copy)]
pub(super) struct MethodDefinition {
    bits: [u64; 4],
    values: [&'static [u64]; 4],
    enumerated: bool,
}

impl MethodDefinition {
    /// Whether `words` (argument words 2 to 5) hold only defined bits and, in an enumerated word,
    /// one of its values. `#[inline(always)]`: this is on every invoke, the IPC round trip's
    /// included.
    #[inline(always)]
    pub(super) fn admits(&self, words: [u64; 4]) -> bool {
        let stray = (words[0] & !self.bits[0])
            | (words[1] & !self.bits[1])
            | (words[2] & !self.bits[2])
            | (words[3] & !self.bits[3]);
        stray == 0 && (!self.enumerated || self.wrong_words(words) == 0)
    }

    /// The wrong-words mask over argument words 2 to 5, bit `n` for word `n`, as
    /// `moho_abi::fault::EVENT_ARGUMENT`'s `w3` carries it. Zero when every word is admitted.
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

/// The kinds a method number's high byte can name, kind 0 (no object) included: rendezvous
/// (`0x01`) to reboot (`0x0D`).
const KINDS: usize = 0x0E;

/// The most methods one kind defines: the rendezvous's eight.
const INDEXES: usize = 8;

/// One method's number and the two tables `moho_abi::system_call` gives it.
type Entry = (u64, [u64; 4], [&'static [u64]; 4]);

/// **Every method the interface defines**, in `moho_abi`'s numbering. A method missing here faults
/// every caller; `method-table.toml` in `moho_abi` is the list to compare it with.
const ENTRIES: &[Entry] = &[
    (
        moho_abi::rendezvous::SEND,
        defined::rendezvous::SEND_DEFINED_BITS,
        defined::rendezvous::SEND_DEFINED_VALUES,
    ),
    (
        moho_abi::rendezvous::RECEIVE,
        defined::rendezvous::RECEIVE_DEFINED_BITS,
        defined::rendezvous::RECEIVE_DEFINED_VALUES,
    ),
    (
        moho_abi::rendezvous::SEND_CAPABILITY,
        defined::rendezvous::SEND_CAPABILITY_DEFINED_BITS,
        defined::rendezvous::SEND_CAPABILITY_DEFINED_VALUES,
    ),
    (
        moho_abi::rendezvous::RECEIVE_CAPABILITY,
        defined::rendezvous::RECEIVE_CAPABILITY_DEFINED_BITS,
        defined::rendezvous::RECEIVE_CAPABILITY_DEFINED_VALUES,
    ),
    (
        moho_abi::rendezvous::CALL,
        defined::rendezvous::CALL_DEFINED_BITS,
        defined::rendezvous::CALL_DEFINED_VALUES,
    ),
    (
        moho_abi::rendezvous::REAP,
        defined::rendezvous::REAP_DEFINED_BITS,
        defined::rendezvous::REAP_DEFINED_VALUES,
    ),
    (
        moho_abi::rendezvous::SURVEY,
        defined::rendezvous::SURVEY_DEFINED_BITS,
        defined::rendezvous::SURVEY_DEFINED_VALUES,
    ),
    (
        moho_abi::rendezvous::BADGE,
        defined::rendezvous::BADGE_DEFINED_BITS,
        defined::rendezvous::BADGE_DEFINED_VALUES,
    ),
    (
        moho_abi::address_space::MAP_INTO,
        defined::address_space::MAP_INTO_DEFINED_BITS,
        defined::address_space::MAP_INTO_DEFINED_VALUES,
    ),
    (
        moho_abi::address_space::LIST,
        defined::address_space::LIST_DEFINED_BITS,
        defined::address_space::LIST_DEFINED_VALUES,
    ),
    (
        moho_abi::address_space::UNMAP,
        defined::address_space::UNMAP_DEFINED_BITS,
        defined::address_space::UNMAP_DEFINED_VALUES,
    ),
    (
        moho_abi::address_space::ADDRESS_WAIT,
        defined::address_space::ADDRESS_WAIT_DEFINED_BITS,
        defined::address_space::ADDRESS_WAIT_DEFINED_VALUES,
    ),
    (
        moho_abi::address_space::ADDRESS_WAKE,
        defined::address_space::ADDRESS_WAKE_DEFINED_BITS,
        defined::address_space::ADDRESS_WAKE_DEFINED_VALUES,
    ),
    (
        moho_abi::thread_control_block::CONFIGURE,
        defined::thread_control_block::CONFIGURE_DEFINED_BITS,
        defined::thread_control_block::CONFIGURE_DEFINED_VALUES,
    ),
    (
        moho_abi::thread_control_block::CAPABILITY_INSERT,
        defined::thread_control_block::CAPABILITY_INSERT_DEFINED_BITS,
        defined::thread_control_block::CAPABILITY_INSERT_DEFINED_VALUES,
    ),
    (
        moho_abi::thread_control_block::START,
        defined::thread_control_block::START_DEFINED_BITS,
        defined::thread_control_block::START_DEFINED_VALUES,
    ),
    (
        moho_abi::thread_control_block::SET_THREAD_POINTER,
        defined::thread_control_block::SET_THREAD_POINTER_DEFINED_BITS,
        defined::thread_control_block::SET_THREAD_POINTER_DEFINED_VALUES,
    ),
    (
        moho_abi::thread_control_block::SUSPEND,
        defined::thread_control_block::SUSPEND_DEFINED_BITS,
        defined::thread_control_block::SUSPEND_DEFINED_VALUES,
    ),
    (
        moho_abi::thread_control_block::RESUME,
        defined::thread_control_block::RESUME_DEFINED_BITS,
        defined::thread_control_block::RESUME_DEFINED_VALUES,
    ),
    (
        moho_abi::notification::SIGNAL,
        defined::notification::SIGNAL_DEFINED_BITS,
        defined::notification::SIGNAL_DEFINED_VALUES,
    ),
    (
        moho_abi::notification::WAIT,
        defined::notification::WAIT_DEFINED_BITS,
        defined::notification::WAIT_DEFINED_VALUES,
    ),
    (
        moho_abi::notification::POLL,
        defined::notification::POLL_DEFINED_BITS,
        defined::notification::POLL_DEFINED_VALUES,
    ),
    (
        moho_abi::notification::BIND,
        defined::notification::BIND_DEFINED_BITS,
        defined::notification::BIND_DEFINED_VALUES,
    ),
    (
        moho_abi::timer::ARM,
        defined::timer::ARM_DEFINED_BITS,
        defined::timer::ARM_DEFINED_VALUES,
    ),
    (
        moho_abi::timer::CANCEL,
        defined::timer::CANCEL_DEFINED_BITS,
        defined::timer::CANCEL_DEFINED_VALUES,
    ),
    (
        moho_abi::process::DESTROY,
        defined::process::DESTROY_DEFINED_BITS,
        defined::process::DESTROY_DEFINED_VALUES,
    ),
    (
        moho_abi::memory_region::MAP,
        defined::memory_region::MAP_DEFINED_BITS,
        defined::memory_region::MAP_DEFINED_VALUES,
    ),
    (
        moho_abi::memory_region::RETYPE,
        defined::memory_region::RETYPE_DEFINED_BITS,
        defined::memory_region::RETYPE_DEFINED_VALUES,
    ),
    (
        moho_abi::memory_region::RETYPE_OBJECT,
        defined::memory_region::RETYPE_OBJECT_DEFINED_BITS,
        defined::memory_region::RETYPE_OBJECT_DEFINED_VALUES,
    ),
    (
        moho_abi::memory_region::SPLIT,
        defined::memory_region::SPLIT_DEFINED_BITS,
        defined::memory_region::SPLIT_DEFINED_VALUES,
    ),
    (
        moho_abi::memory_region::DESTROY,
        defined::memory_region::DESTROY_DEFINED_BITS,
        defined::memory_region::DESTROY_DEFINED_VALUES,
    ),
    (
        moho_abi::memory_region::USAGE,
        defined::memory_region::USAGE_DEFINED_BITS,
        defined::memory_region::USAGE_DEFINED_VALUES,
    ),
    (
        moho_abi::page_frame::MAP,
        defined::page_frame::MAP_DEFINED_BITS,
        defined::page_frame::MAP_DEFINED_VALUES,
    ),
    (
        moho_abi::page_frame::REVOKE,
        defined::page_frame::REVOKE_DEFINED_BITS,
        defined::page_frame::REVOKE_DEFINED_VALUES,
    ),
    (
        moho_abi::page_frame::SLICE,
        defined::page_frame::SLICE_DEFINED_BITS,
        defined::page_frame::SLICE_DEFINED_VALUES,
    ),
    (
        moho_abi::reply::REPLY,
        defined::reply::REPLY_DEFINED_BITS,
        defined::reply::REPLY_DEFINED_VALUES,
    ),
    (
        moho_abi::reply::REPLY_CAPABILITY,
        defined::reply::REPLY_CAPABILITY_DEFINED_BITS,
        defined::reply::REPLY_CAPABILITY_DEFINED_VALUES,
    ),
    (
        moho_abi::interrupt::WAIT,
        defined::interrupt::WAIT_DEFINED_BITS,
        defined::interrupt::WAIT_DEFINED_VALUES,
    ),
    (
        moho_abi::interrupt::ACKNOWLEDGE,
        defined::interrupt::ACKNOWLEDGE_DEFINED_BITS,
        defined::interrupt::ACKNOWLEDGE_DEFINED_VALUES,
    ),
    (
        moho_abi::virtual_io::READ_REGISTER,
        defined::virtual_io::READ_REGISTER_DEFINED_BITS,
        defined::virtual_io::READ_REGISTER_DEFINED_VALUES,
    ),
    (
        moho_abi::virtual_io::WRITE_REGISTER,
        defined::virtual_io::WRITE_REGISTER_DEFINED_BITS,
        defined::virtual_io::WRITE_REGISTER_DEFINED_VALUES,
    ),
    (
        moho_abi::virtual_io::SETUP_QUEUE,
        defined::virtual_io::SETUP_QUEUE_DEFINED_BITS,
        defined::virtual_io::SETUP_QUEUE_DEFINED_VALUES,
    ),
    (
        moho_abi::virtual_io::NOTIFY,
        defined::virtual_io::NOTIFY_DEFINED_BITS,
        defined::virtual_io::NOTIFY_DEFINED_VALUES,
    ),
    // Defined on every architecture: a port range on aarch64 or RISC-V is a capability nobody can
    // hold, so the call answers `WrongObject` there rather than faulting.
    (
        moho_abi::port_range::REVOKE,
        defined::port_range::REVOKE_DEFINED_BITS,
        defined::port_range::REVOKE_DEFINED_VALUES,
    ),
    (
        moho_abi::reboot::REBOOT,
        defined::reboot::REBOOT_DEFINED_BITS,
        defined::reboot::REBOOT_DEFINED_VALUES,
    ),
];

/// Lay `entries` out by kind and index. Two methods with one number, or a number past the table,
/// fail the build.
const fn table(entries: &[Entry]) -> [[Option<MethodDefinition>; INDEXES]; KINDS] {
    let mut out = [[None; INDEXES]; KINDS];
    let mut i = 0;
    while i < entries.len() {
        let (number, bits, values) = entries[i];
        i += 1;
        let kind = (number >> 8) as usize;
        let index = (number & 0xFF) as usize;
        assert!(number <= 0xFFFF && kind < KINDS && index < INDEXES);
        assert!(out[kind][index].is_none(), "two methods share a number");
        let mut enumerated = false;
        let mut k = 0;
        while k < 4 {
            enumerated |= !values[k].is_empty();
            k += 1;
        }
        out[kind][index] = Some(MethodDefinition {
            bits,
            values,
            enumerated,
        });
    }
    out
}

/// The definitions, by kind then index.
static METHODS: [[Option<MethodDefinition>; INDEXES]; KINDS] = table(ENTRIES);

/// **The definition of `method`**, or `None` for a number the interface does not define: a kind
/// or index past the table, a hole in it, or any bit above 15.
#[inline(always)]
pub(super) fn method_definition(method: u64) -> Option<&'static MethodDefinition> {
    if method > 0xFFFF {
        return None;
    }
    METHODS
        .get((method >> 8) as usize)?
        .get((method & 0xFF) as usize)?
        .as_ref()
}

/// The bits a system call other than `INVOKE` defines in words 0 to 5, or `None` for a number the
/// interface does not define.
#[inline(always)]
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
#[cold]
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
