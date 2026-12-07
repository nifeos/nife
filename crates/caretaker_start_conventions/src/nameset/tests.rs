use moho_abi::file_system::PAGE_BYTES;

use crate::{grant, nameset};

// --- The directory capability ---

/// The set encoding round-trips, carries the type bit, and **refuses rather than truncates**.
///
/// The refusals are the half worth testing: `encode` is building a capability, and a capability
/// that quietly held fewer names than the command matched is the exact failure this lane is
/// supposed to make impossible.
#[test]
fn a_name_set_round_trips_and_refuses_rather_than_truncating() {
    let mut buffer = [0u8; nameset::MAXIMUM_BYTES];
    let names: [(&[u8], bool); 3] = [(b"one.txt", false), (b"logs", true), (b"z", false)];
    let n = nameset::encode(&names, &mut buffer).expect("three short names must fit");
    assert_eq!(nameset::count(&buffer[..n]), 3);
    let want: [(&[u8], bool); 3] = [(b"one.txt", false), (b"logs", true), (b"z", false)];
    for (got, want) in nameset::iter(&buffer[..n]).zip(want) {
        assert_eq!(got, want, "the set did not come back as it went in");
    }
    assert!(nameset::contains(&buffer[..n], b"logs"));
    assert!(
        !nameset::contains(&buffer[..n], b"log"),
        "a prefix is a different name; the caretaker's whole check is this comparison",
    );

    // A full set fits exactly, and one more name does not: BYTES is a bound that is met, not a
    // guess with slack in it. The widest set is the most names whose bytes together reach
    // MAXIMUM_NAME_SET_BYTES, which is MAXIMUM_NAMES names sharing it.
    let each = nameset::MAXIMUM_NAME_SET_BYTES / nameset::MAXIMUM_NAMES;
    let wide = [b'w'; nameset::MAXIMUM_NAME_SET_BYTES / nameset::MAXIMUM_NAMES];
    let full: [(&[u8], bool); nameset::MAXIMUM_NAMES] =
        [(&wide[..], false); nameset::MAXIMUM_NAMES];
    assert_eq!(
        nameset::encode(&full, &mut buffer),
        Some(2 * nameset::MAXIMUM_NAMES + each * nameset::MAXIMUM_NAMES + 1),
    );
    assert_eq!(
        each * nameset::MAXIMUM_NAMES,
        nameset::MAXIMUM_NAME_SET_BYTES,
        "the full set meets the bound"
    );
    assert_eq!(
        2 * nameset::MAXIMUM_NAMES + nameset::MAXIMUM_NAME_SET_BYTES + 1,
        nameset::MAXIMUM_BYTES,
        "the widest set this contract carries must fit its own buffer exactly",
    );
    // And the longest name travels in a set, twice over, with room for nothing
    // that would take the set past its bytes.
    let longest = [b'l'; grant::MAXIMUM_NAME_BYTES];
    let two: [(&[u8], bool); 2] = [(&longest[..], false), (&longest[..], true)];
    let n = nameset::encode(&two, &mut buffer).expect("two of the longest names fit");
    assert_eq!(nameset::iter(&buffer[..n]).count(), 2);
    assert!(nameset::contains(&buffer[..n], &longest));
    let spill = [b's'; nameset::MAXIMUM_NAME_SET_BYTES - 2 * grant::MAXIMUM_NAME_BYTES + 1];
    let three: [(&[u8], bool); 3] = [
        (&longest[..], false),
        (&longest[..], true),
        (&spill[..], false),
    ];
    assert_eq!(
        nameset::encode(&three, &mut buffer),
        None,
        "one byte past MAXIMUM_NAME_SET_BYTES is refused, not dropped",
    );
    let over: [(&[u8], bool); nameset::MAXIMUM_NAMES + 1] =
        [(b"a", false); nameset::MAXIMUM_NAMES + 1];
    assert_eq!(
        nameset::encode(&over, &mut buffer),
        None,
        "one name too many"
    );
    assert_eq!(
        nameset::encode(
            &[(&[b'n'; grant::MAXIMUM_NAME_BYTES + 1][..], false)],
            &mut buffer
        ),
        None,
        "a name that cannot travel in a grant cannot travel in a set either",
    );
    assert_eq!(
        nameset::encode(&[(b"", false)], &mut buffer),
        None,
        "an empty name is the terminator, so it cannot also be a name",
    );
    // And a buffer one byte short refuses rather than dropping the terminator, which would make
    // the reader run off the end of the set and into whatever followed it.
    let mut tight = [0u8; 9];
    assert_eq!(nameset::encode(&[(b"one.txt", false)], &mut tight), None);
    // The fit check runs before the record's first byte is laid, so a single-record refusal
    // leaves the buffer clean. (Refusing a later record can leave earlier ones behind; the
    // `None` is what the caller must honor either way.) Without this, a refusal could still
    // have scribbled most of a capability into a buffer somebody reuses.
    assert_eq!(
        tight, [0u8; 9],
        "a refused encode left partial capability bytes behind"
    );
    // A buffer too short for even the record is the same refusal, not a slice panic: the one
    // check covers the record and the terminator together.
    let mut shorter = [0u8; 8];
    assert_eq!(nameset::encode(&[(b"one.txt", false)], &mut shorter), None);
}

// The tests from here down each pin something a mutation run over this crate showed nothing
// pinned. The equivalences (every `|` over disjoint masked fields, where `^` cannot differ) are
// recorded as such rather than tested.

/// A name set, byte for byte, in an exact-fit buffer: the length byte and the flags byte per
/// record (`IS_DIRECTORY` in the flags), the terminator, and one byte less refused. The record
/// cursor is `n + 2 + name.len()`, and either `+` rotting turns the layout into overlapping records
/// with every length still adding up.
#[test]
fn a_nameset_lays_out_byte_for_byte() {
    let names: [(&[u8], bool); 2] = [(b"ab", false), (b"cde", true)];
    let mut out = [0u8; 10];
    assert_eq!(nameset::encode(&names, &mut out), Some(10));
    assert_eq!(
        out,
        [
            2,
            0,
            b'a',
            b'b',
            3,
            nameset::IS_DIRECTORY,
            b'c',
            b'd',
            b'e',
            0
        ]
    );
    let mut short = [0u8; 9];
    assert_eq!(nameset::encode(&names, &mut short), None);
}

/// **A record that runs off the end is not a name**, so a set cut short mid-record reads as the
/// names before it, and a length byte with no flags byte behind it reads as nothing.
#[test]
fn a_truncated_set_stops_at_the_last_whole_record() {
    let full = [
        2,
        0,
        b'a',
        b'b',
        3,
        nameset::IS_DIRECTORY,
        b'c',
        b'd',
        b'e',
        0,
    ];
    assert_eq!(nameset::count(&full[..7]), 1);
    assert_eq!(nameset::count(&full[..5]), 1);
    assert_eq!(nameset::count(&full[..1]), 0);
}

/// **A buffer holding more records than [`nameset::MAXIMUM_NAMES`] reads as its first
/// [`nameset::MAXIMUM_NAMES`]**, because `encode` never writes more, so the extra records were not
/// planned by anyone. The bound also ends every walk over a hostile page: a set of one-byte names
/// could otherwise hold hundreds of records.
#[test]
fn a_set_past_maximum_names_reads_as_its_first_maximum_names() {
    let mut buffer = [0u8; nameset::MAXIMUM_BYTES];
    for i in 0..=nameset::MAXIMUM_NAMES {
        buffer[3 * i..3 * i + 3].copy_from_slice(&[1, 0, b'a' + i as u8]);
    }
    assert_eq!(nameset::count(&buffer), nameset::MAXIMUM_NAMES);
    let last = [b'a' + nameset::MAXIMUM_NAMES as u8 - 1];
    assert!(nameset::contains(&buffer, &last));
    let extra = [b'a' + nameset::MAXIMUM_NAMES as u8];
    assert!(
        !nameset::contains(&buffer, &extra),
        "a record past MAXIMUM_NAMES widened the set"
    );
    let names: [(&[u8], bool); 2] = [(b"ab", false), (b"cde", true)];
    let mut out = [0u8; 10];
    let n = nameset::encode(&names, &mut out).expect("two short names fit");
    let mut walk = nameset::iter(&out[..n]);
    assert_eq!(walk.next(), Some((&b"ab"[..], false)));
    assert_eq!(walk.next(), Some((&b"cde"[..], true)));
    assert_eq!(walk.next(), None, "the terminator ends the set");
}

/// The bounded half of `proofs::the_name_set_walk_ends`: a page of the smallest records stops at
/// the cap, long before the page's end.
#[test]
fn a_page_of_the_smallest_records_walks_to_its_end() {
    let mut page = [0u8; PAGE_BYTES];
    for at in (0..PAGE_BYTES - PAGE_BYTES % 3).step_by(3) {
        page[at..at + 3].copy_from_slice(&[1, 0, b'a']);
    }
    assert_eq!(nameset::iter(&page).count(), nameset::MAXIMUM_NAMES);
}

/// **A walk tells damage from the terminator, and says where the damage starts**: a record that
/// runs off the end, a missing terminator, an empty buffer and a ninth record are each damage.
#[test]
fn a_set_walk_reports_where_it_stopped_short() {
    let mut buffer = [0u8; nameset::MAXIMUM_BYTES];
    let n = nameset::encode(&[(b"ab", false), (b"cd", true)], &mut buffer).unwrap();
    let mut whole = nameset::iter(&buffer[..n]);
    assert_eq!(whole.by_ref().count(), 2);
    assert_eq!(whole.damage_offset(), None);
    assert_eq!(whole.next(), None);

    let mut no_terminator = nameset::iter(&buffer[..n - 1]);
    assert_eq!(no_terminator.by_ref().count(), 2);
    assert_eq!(no_terminator.damage_offset(), Some(8));
    let mut cut = nameset::iter(&buffer[..n - 2]);
    assert_eq!(cut.by_ref().count(), 1);
    assert_eq!(cut.damage_offset(), Some(4));
    let mut flags_missing = nameset::iter(&buffer[..5]);
    assert_eq!(flags_missing.by_ref().count(), 1);
    assert_eq!(flags_missing.damage_offset(), Some(4));
    let mut empty = nameset::iter(&[]);
    assert_eq!(empty.next(), None);
    assert_eq!(empty.damage_offset(), Some(0));

    // Nine records of one byte each: the walk reads eight and calls the ninth damage.
    let mut nine = [0u8; 9 * 3 + 1];
    for record in 0..9 {
        nine[record * 3..record * 3 + 3].copy_from_slice(&[1, 0, b'x']);
    }
    let mut capped = nameset::iter(&nine);
    assert_eq!(capped.by_ref().count(), nameset::MAXIMUM_NAMES);
    assert_eq!(capped.damage_offset(), Some(8 * 3));
    // Eight, then the terminator, is a whole set.
    let mut eight = nameset::iter(&nine[3..]);
    eight.by_ref().for_each(drop);
    assert_eq!(eight.damage_offset(), None);
    assert_eq!(eight.clone().next(), None);
}
