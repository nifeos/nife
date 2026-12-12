//! Kani proofs for the arithmetic every DMA address this crate hands the engine rests on.

use crate::direct_memory_access::region_contains;

/// Falsification: replayable `crates/jh7110_audio_output/falsifications/verification.an_accepted_range_lies_inside_the_region.patch`
/// **The range check accepts exactly the ranges that fit.** For every base, size, address and
/// length, [`region_contains`] answers yes exactly when the range's first byte is at or above the
/// base, its end is at or below the region's end, and neither end wraps `u64`. The harness sums
/// the ends in `u128`, where nothing wraps, and checks the answer against that arithmetic. The call
/// never panics, which proves the check total.
#[kani::proof]
fn an_accepted_range_lies_inside_the_region() {
    let base: u64 = kani::any();
    let size: u64 = kani::any();
    let physical_address: u64 = kani::any();
    let length: u64 = kani::any();

    let accepted = region_contains(base, size, physical_address, length);

    let end = u128::from(physical_address) + u128::from(length);
    let limit = u128::from(base) + u128::from(size);
    let fits = physical_address >= base && end <= limit && limit <= u128::from(u64::MAX);
    assert!(
        !accepted || end <= limit,
        "an accepted range ends past the region: the engine would touch a byte outside it",
    );
    assert_eq!(accepted, fits, "the check disagrees with the arithmetic");
}
