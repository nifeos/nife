//! Name: provisional, minted 2026-12-01 (UTC) by milestone/1068-amd-vi-interrupt-remapping.

use super::*;

/// **An interrupt remapping table entry delivers exactly the vector granted, to exactly the
/// core named** (section 2.2.5.1, Figure 15 and Table 20): in use, a refusal logged
/// (`SupIOPF` clear), fixed delivery, no EOI cycle, physical destination, not a guest's, the
/// destination in bits 15:8, the vector in 23:16, and the reserved byte zero.
///
/// Falsification: attested 2026-12-01. `kernel/falsifications/arch.x86_64.amd_vi.proofs.an_interrupt_entry_delivers_exactly_the_vector_granted.patch`
/// The record is `attested` rather than `replayable` because a `#[kani::proof]` compiles for
/// the host and only an x86_64 host compiles this module; the `sweep-x86_64` job in
/// `.github/workflows/falsifications.yml` replays it with `--sweep-attested`.
#[kani::proof]
fn an_interrupt_entry_delivers_exactly_the_vector_granted() {
    let vector: u8 = kani::any();
    let destination: u8 = kani::any();
    let entry = remapped_entry(vector, destination);
    assert!(entry & 1 == 1, "RemapEn: the entry is in use");
    assert!(entry >> 1 & 1 == 0, "SupIOPF clear: a refusal is logged");
    assert!(entry >> 2 & 0b111 == 0, "IntType 000b: fixed delivery");
    assert!(entry >> 5 & 1 == 0, "RqEoi clear: no EOI cycle");
    assert!(entry >> 6 & 1 == 0, "DM clear: physical destination");
    assert!(entry >> 7 & 1 == 0, "GuestMode clear");
    assert!(
        entry >> 8 & 0xff == u32::from(destination),
        "the destination named"
    );
    assert!(
        entry >> 16 & 0xff == u32::from(vector),
        "the vector granted"
    );
    assert!(entry >> 24 == 0, "the reserved byte is zero");
}

/// **The interrupt half of a device table entry is exactly Table 7's fields, and the driver's
/// writes keep the halves apart** (revision 3.11, Table 7, bits 191:128). The field mask is
/// bits 51:0, 58:56 and 63:60 of the third quadword, and nothing of 55:52 or 59. A grant over
/// any third quadword keeps its DMA half, sets `IV`, a 256-entry `IntTabLen`, the table root,
/// `IntCtl` 10b, and clears `IG` and every pass bit. A confinement or a quarantine keeps the
/// interrupt half it found, and neither DMA entry `page_tables::AmdVi` builds touches a field.
///
/// Falsification: attested 2026-12-01. `kernel/falsifications/arch.x86_64.amd_vi.proofs.the_interrupt_fields_are_what_table_7_says.patch`
/// The record is `attested` for the reason the proof above gives.
#[kani::proof]
fn the_interrupt_fields_are_what_table_7_says() {
    const fn bits(high: u32, low: u32) -> u64 {
        (u64::MAX >> (63 - high)) & (u64::MAX << low)
    }
    assert!(DTE_INTERRUPT_FIELDS == bits(51, 0) | bits(58, 56) | bits(63, 60));
    assert!(DTE_IV == bits(0, 0));
    assert!(DTE_INTERRUPT_TABLE_LENGTH_256 == 8 << 1);
    assert!(DTE_INTERRUPT_TABLE_ROOT == bits(51, 6));
    assert!(DTE_INTERRUPT_CONTROL == bits(61, 60));

    let old: u64 = kani::any();
    let table: u64 = kani::any();
    kani::assume(table & !DTE_INTERRUPT_TABLE_ROOT == 0 && table != 0);
    let new = remapping_through(old, table);
    assert!(
        new & !DTE_INTERRUPT_FIELDS == old & !DTE_INTERRUPT_FIELDS,
        "DMA half kept"
    );
    assert!(new & 1 == 1, "IV set");
    assert!(new >> 1 & 0b1111 == 8, "IntTabLen: 2^8 = 256 entries");
    assert!(new >> 5 & 1 == 0, "IG clear: a refusal is logged");
    assert!(new & DTE_INTERRUPT_TABLE_ROOT == table, "the table granted");
    assert!(new >> 56 & 0b111 == 0, "no INIT, ExtInt or NMI passes");
    assert!(new >> 60 & 0b11 == 0b10, "IntCtl 10b: remapped");
    assert!(new >> 62 == 0, "neither LINT passes");
    assert!(has_interrupt_table(new));

    let dma: u64 = kani::any();
    let interrupts: u64 = kani::any();
    let merged = with_interrupt_half(dma, interrupts);
    assert!(merged & DTE_INTERRUPT_FIELDS == interrupts & DTE_INTERRUPT_FIELDS);
    assert!(merged & !DTE_INTERRUPT_FIELDS == dma & !DTE_INTERRUPT_FIELDS);

    let root: u64 = kani::any();
    let domain: u16 = kani::any();
    if let Some(entry) = page_tables::AmdVi::device_table_entry(root, domain) {
        assert!(entry[2] & DTE_INTERRUPT_FIELDS == 0);
    }
    if let Some(entry) = page_tables::AmdVi::blocked_device_table_entry(root) {
        assert!(entry[2] & DTE_INTERRUPT_FIELDS == 0);
    }
    assert!(DTE_INTERRUPTS_ABORTED & !DTE_INTERRUPT_FIELDS == 0);
}
