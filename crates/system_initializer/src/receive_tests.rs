//! **Capability receives and early messages on the spawn endpoint** (nifeos/nife#4928): a refused
//! capability receive is never kept as a request, and an early message keeps all three of its
//! words. Neither path makes a system call, so both run here on the host.
//!
//! Name: provisional, minted 2026-12-16 (UTC) by lane/4928-refused-capability-receive.

use moho_abi::rendezvous::NO_CAPABILITY;
use program_table::spawn_protocol::{release, released_label};
use user_mode_runtime::{Delivered, Message};

use crate::delegated::{CapabilityReceipt, capability_receipt, kept_and_slot};

/// A capability receive's refusal is not a message, a badged message is never a refusal, and a
/// sender's delegation keeps its slot.
///
/// Falsification: replayable `crates/system_initializer/falsifications/receive_tests.a_refused_capability_receive_is_never_a_request.patch`
#[test]
fn a_refused_capability_receive_is_never_a_request() {
    let table_full = moho_abi::Error::TableFull as i64 as u64;
    assert_eq!(
        capability_receipt(Message {
            w0: table_full,
            w1: 0,
            w2: 0,
            badge: 0,
            label: 0,
            delivered: Delivered::Nothing,
        }),
        CapabilityReceipt::NoRoom
    );
    let no_such_slot = moho_abi::Error::NoSuchSlot as i64 as u64;
    assert_eq!(
        capability_receipt(Message {
            w0: no_such_slot,
            w1: 0,
            w2: 0,
            badge: 0,
            label: 0,
            delivered: Delivered::Nothing,
        }),
        CapabilityReceipt::Refused(no_such_slot)
    );
    assert_eq!(
        capability_receipt(Message {
            w0: table_full,
            w1: 0,
            w2: 0,
            badge: 9,
            label: 0,
            delivered: Delivered::Nothing,
        }),
        CapabilityReceipt::Message((table_full, 0, 0, 9), NO_CAPABILITY)
    );
    assert_eq!(
        capability_receipt(Message {
            w0: 1,
            w1: 2,
            w2: 0,
            badge: 0,
            label: 0,
            delivered: Delivered::Delegation(5),
        }),
        CapabilityReceipt::Message((1, 2, 0, 0), 5)
    );
}

/// A release stashed from a capability receive keeps its label in the third word, so a sender
/// not being served does not lose it.
///
/// Falsification: replayable `crates/system_initializer/falsifications/receive_tests.a_release_stashed_from_a_capability_receive_keeps_its_label.patch`
#[test]
fn a_release_stashed_from_a_capability_receive_keeps_its_label() {
    let (w0, w1, w2) = release(41);
    let (kept, slot) = kept_and_slot(Message {
        w0,
        w1,
        w2,
        badge: 9,
        label: 0,
        delivered: Delivered::Nothing,
    });
    assert_eq!(released_label(kept.0, kept.2), Some(41));
    assert_eq!(kept.3, 9);
    assert_eq!(slot, NO_CAPABILITY);

    let (_, slot) = kept_and_slot(Message {
        w0: 0,
        w1: 0,
        w2: 0,
        badge: 0,
        label: 0,
        delivered: Delivered::Delegation(5),
    });
    assert_eq!(slot, 5);
}
