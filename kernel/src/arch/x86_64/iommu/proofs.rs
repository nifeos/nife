//! Name: provisional, minted 2026-12-28 (UTC) by lane/5430-phys-to-virt-typed.

use super::*;

/// **A remapping entry delivers exactly the vector granted, to exactly the core named, and
/// only for the requester named.** Present, remapped rather than posted, fixed delivery,
/// physical destination, faults recorded, and every reserved bit zero (QEMU's model faults an
/// entry with any set, and so may silicon). `SVT` = 01 with `SQ` = 00 compares all sixteen
/// bits of the requester id, so no other function, not even another function of the same
/// device, passes the check.
///
/// Falsification: replayable `falsifications/arch.x86_64.iommu.proofs.a_remapping_entry_grants_exactly_one_vector_to_exactly_one_requester.patch`
/// An x86_64 host replays it; its patch declares `Architecture: x86_64`, and any other host reports it hostless.
#[kani::proof]
fn a_remapping_entry_grants_exactly_one_vector_to_exactly_one_requester() {
    let vector: u8 = kani::any();
    let destination: u8 = kani::any();
    let source_id: u16 = kani::any();
    let level: bool = kani::any();
    let [low, high] = remapped_entry(vector, destination, source_id, level);

    assert!(low & 1 == 1, "present");
    assert!(
        low >> 1 & 1 == 0,
        "fault processing enabled: a refusal is recorded"
    );
    assert!(low >> 2 & 1 == 0, "physical destination mode");
    assert!(
        low >> 3 & 1 == 0,
        "no redirection hint: the one core named, not a lowest-priority pick"
    );
    assert!(low >> 4 & 1 == level as u64, "the trigger mode asked for");
    assert!(
        low >> 5 & 0b111 == 0,
        "fixed delivery: no NMI, SMI, INIT or ExtINT"
    );
    assert!(low >> 15 & 1 == 0, "remapped format, not posted");
    assert!(low >> 16 & 0xff == vector as u64, "the vector granted");
    assert!(
        low >> 32 == (destination as u64) << 8,
        "the xAPIC destination in DST[15:8], nothing else"
    );
    assert!(
        low & 0xff00_7000 == 0,
        "the low half's reserved bits are zero"
    );
    assert!(high & 0xffff == source_id as u64, "the requester id named");
    assert!(
        high >> 16 & 0b11 == 0,
        "SQ: all sixteen requester-id bits compared"
    );
    assert!(
        high >> 18 & 0b11 == 0b01,
        "SVT: the requester id is verified"
    );
    assert!(high >> 20 == 0, "the high half's reserved bits are zero");
}

/// **A message names one remapping entry and no vector, and two entries never share a
/// message.** Every message is in remappable format at the interrupt address window, with the
/// subhandle valid and zero and the high address half zero, so the handle it decodes to is the
/// one granted; two handles give two addresses. An IO APIC line's entry is remappable, decodes
/// to its own handle, carries the entry's vector (an end of interrupt matches on it) and
/// arrives unmasked with no delivery-mode bits.
///
/// Falsification: replayable `falsifications/arch.x86_64.iommu.proofs.a_message_names_exactly_one_remapping_entry.patch`
/// An x86_64 host replays it; its patch declares `Architecture: x86_64`, and any other host reports it hostless.
#[kani::proof]
fn a_message_names_exactly_one_remapping_entry() {
    let a: u16 = kani::any();
    let b: u16 = kani::any();
    let message = remappable_message(a);
    let address = message.message_address;
    assert!(
        address >> 20 == 0xfee,
        "inside the interrupt address window, high half zero"
    );
    assert!(
        address >> 4 & 1 == 1,
        "remappable format: never the compatibility format"
    );
    assert!(
        address >> 3 & 1 == 1 && message.data == 0,
        "subhandle valid and zero"
    );
    let decoded = (address >> 5 & 0x7fff | (address >> 2 & 1) << 15) as u16;
    assert!(decoded == a, "the address names the handle granted");
    if a != b {
        assert!(
            remappable_message(b).message_address != address,
            "two entries, two messages"
        );
    }

    let vector: u8 = kani::any();
    let active_low: bool = kani::any();
    let level: bool = kani::any();
    let entry = remappable_redirection_entry(a, vector, active_low, level);
    assert!(
        entry >> 48 & 1 == 1,
        "the IO APIC entry is in remappable format"
    );
    assert!(
        (entry >> 49 | (entry >> 11 & 1) << 15) as u16 == a,
        "it names its own handle"
    );
    assert!(
        entry & 0xff == vector as u64,
        "it carries the entry's vector"
    );
    assert!(
        entry >> 8 & 0b111 == 0 && entry >> 16 & 1 == 0,
        "fixed delivery, unmasked"
    );
    assert!(entry >> 15 & 1 == level as u64 && entry >> 13 & 1 == active_low as u64);
    assert!(
        entry & 0x0000_ffff_fffe_5000 == 0,
        "reserved and read-only bits zero"
    );
}
