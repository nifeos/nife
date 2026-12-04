//! `rsext4`'s own `power_loss` target (`rsext4_fuzz::targets::power_loss`), in this rotation.
//!
//! Name: provisional, minted 2026-12-04 (UTC) by lane/fuzz-power-loss: `rsext4_` and the target's
//! name in `rsext4`'s fuzz directory.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| rsext4_fuzz::targets::power_loss(data));
