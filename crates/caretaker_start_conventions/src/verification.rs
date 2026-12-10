use crate::{grant, nameset};

/// Falsification: replayable `crates/caretaker_start_conventions/falsifications/verification.a_packed_name_comes_back_whole.patch`
/// **A packed name comes back whole at every length the two words hold.** Eight bytes are all the
/// proof needs per word, so the name is symbolic in full.
#[kani::proof]
#[kani::unwind(18)]
fn a_packed_name_comes_back_whole() {
    let bytes: [u8; grant::MAXIMUM_WORDS_NAME_BYTES] = kani::any();
    let length: usize = kani::any();
    kani::assume((1..=grant::MAXIMUM_WORDS_NAME_BYTES).contains(&length));
    let name = &bytes[..length];
    let (lo, hi) = grant::pack_name(name).unwrap();
    let mut out = [0u8; grant::MAXIMUM_WORDS_NAME_BYTES];
    let n = grant::unpack_name(lo, hi, length, &mut out).unwrap();
    assert!(n == length);
    assert!(&out[..n] == name);
}

/// Falsification: replayable `crates/caretaker_start_conventions/falsifications/verification.the_name_set_walk_ends.patch`
/// **A name set's walk ends, and every name it yields is a whole record inside the buffer.** Each
/// record takes at least three bytes (a length, a flags byte and one byte of name), for the
/// directory listing's reason above. The walk would end after [`nameset::MAXIMUM_NAMES`] records
/// even without that, so the proof checks the stronger bound: the bytes, not the cap.
#[kani::proof]
#[kani::unwind(6)]
fn the_name_set_walk_ends() {
    let bytes: [u8; 8] = kani::any();
    let length: usize = kani::any();
    kani::assume(length <= bytes.len());
    let (mut consumed, mut records) = (0, 0);
    for (name, _) in nameset::iter(&bytes[..length]) {
        consumed += 2 + name.len();
        records += 1;
    }
    assert!(consumed <= length);
    assert!(records * 3 <= length);
}
