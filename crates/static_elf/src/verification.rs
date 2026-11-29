use super::*;

/// **The per-segment bounds check never panics.** `check_segment_bounds` does the arithmetic a
/// hostile program header weaponizes (`offset + filesz`, `vaddr + memsz`). This proves it never
/// panics or overflows, for any file length and any field values. This is the leaf of the
/// parser's panic surface, factored out of the loop so bounded model checking can reach it (the
/// whole-parse proof cannot).
/// Falsification: replayable `crates/static_elf/falsifications/verification.check_segment_bounds_never_panics.patch`
#[kani::proof]
fn check_segment_bounds_never_panics() {
    let _ = check_segment_bounds(
        kani::any(),
        kani::any(),
        kani::any(),
        kani::any(),
        kani::any(),
    );
}

/// **A passing check yields a valid, in-file range.** If `check_segment_bounds` returns
/// `Ok(end)` then `p_offset <= end <= file_len`, so the caller's slice `bytes[p_offset..end]` is
/// in bounds. This is the guarantee that makes `segment_at`'s slice safe, proved for every input,
/// which is what the intractable whole-parse totality proof was really reaching for.
/// Falsification: replayable `crates/static_elf/falsifications/verification.a_passing_check_yields_an_in_bounds_range.patch`
#[kani::proof]
fn a_passing_check_yields_an_in_bounds_range() {
    let file_len: usize = kani::any();
    let p_offset: usize = kani::any();
    if let Ok(end) = check_segment_bounds(file_len, p_offset, kani::any(), kani::any(), kani::any())
    {
        assert!(p_offset <= end);
        assert!(end <= file_len);
    }
}

/// **A passing check guarantees the virtual range does not overflow.** If it returns `Ok`, then
/// `vaddr + memsz` did not wrap, so the later unchecked `seg.virtual_address + seg.memory_bytes`
/// in `validate` cannot panic. This proves the cross-function invariant by hand-off through the
/// type.
/// Falsification: replayable `crates/static_elf/falsifications/verification.a_passing_check_has_no_virtual_address_overflow.patch`
#[kani::proof]
fn a_passing_check_has_no_virtual_address_overflow() {
    let vaddr: u64 = kani::any();
    let memsz: u64 = kani::any();
    if check_segment_bounds(kani::any(), kani::any(), kani::any(), vaddr, memsz).is_ok() {
        assert!(vaddr.checked_add(memsz).is_some());
    }
}

/// **`page_range` is panic-free and ordered for any segment and any page size.** `Segment` is
/// `pub`, so its helper must be safe on its own, without `parse`'s guarantees. For every
/// `virtual_address` and `memory_bytes`, including the near-`u64::MAX` values a hostile file
/// names, and every page size a `PageBytes` can hold (each power of two from 1 to 2^63), the
/// saturating arithmetic neither panics nor returns an inverted range.
/// Falsification: replayable `crates/static_elf/falsifications/verification.page_range_is_panic_free_and_ordered.patch`
#[kani::proof]
fn page_range_is_panic_free_and_ordered() {
    let seg = Segment {
        virtual_address: kani::any(),
        physical_address: kani::any(),
        memory_bytes: kani::any(),
        flags: kani::any(),
        data: &[],
    };
    let page_bytes = PageBytes::new(1 << (kani::any::<u8>() % 64)).unwrap();
    let (start, end) = seg.page_range(page_bytes);
    assert!(start <= end);
}

/// **A program header offset that passes is a whole header inside the table.** If
/// `program_header_offset` returns `Some(off)`, then `off + PHDR_SIZE_BYTES` does not wrap and is at most
/// `table_end`, so the slice `segment_at` and the note walk take is in bounds. For every offset,
/// index, entry size and table end, with no precondition from `parse`.
/// Falsification: replayable `crates/static_elf/falsifications/verification.a_program_header_offset_is_a_whole_header_inside_the_table.patch`
#[kani::proof]
fn a_program_header_offset_is_a_whole_header_inside_the_table() {
    let table_end: usize = kani::any();
    if let Some(off) = program_header_offset(kani::any(), kani::any(), kani::any(), table_end) {
        assert!(
            off.checked_add(PHDR_SIZE_BYTES)
                .is_some_and(|end| end <= table_end)
        );
    }
}
