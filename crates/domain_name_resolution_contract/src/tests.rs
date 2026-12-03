//! The crate's host tests, in a file of their own so the crate root stays an index.

extern crate std;
use std::vec::Vec;

use domain_name_stub_resolver::Name;

use super::*;

fn grant(g: &mut Grants, badge: u32, zone: &str) -> Control {
    // The first refusal, or the last message's outcome: once a piece is refused, the ones after
    // it are continuations of nothing, and their own refusal would hide the reason.
    let mut last = Control::Partial;
    for (first_word, second_word) in grant_messages(badge, zone.as_bytes()).unwrap() {
        last = g.control(first_word, second_word);
        if matches!(last, Control::Refused(_)) {
            break;
        }
    }
    last
}

fn name(text: &str) -> Name {
    Name::from_dotted(text).unwrap()
}

#[test]
fn a_zone_grant_answers_for_the_zone_and_everything_under_it_and_nothing_beside_it() {
    let mut g = Grants::new();
    assert_eq!(grant(&mut g, 5, "example.test"), Control::Granted(0));
    assert_eq!(g.check(5, &name("example.test")), Ok(0));
    assert_eq!(g.check(5, &name("packages.example.test")), Ok(0));
    assert_eq!(g.check(5, &name("a.b.c.EXAMPLE.Test")), Ok(0));
    assert_eq!(
        g.check(5, &name("evilexample.test")),
        Err(Denied::OutsideZone)
    );
    assert_eq!(
        g.check(5, &name("example.test.evil")),
        Err(Denied::OutsideZone)
    );
    assert_eq!(g.check(5, &name("test")), Err(Denied::OutsideZone));
    assert_eq!(g.check(5, &name("example.com")), Err(Denied::OutsideZone));
}

#[test]
fn a_badge_with_no_grant_and_the_spawners_own_badge_are_denied() {
    let mut g = Grants::new();
    grant(&mut g, 5, "");
    assert_eq!(g.check(6, &name("anything.test")), Err(Denied::NoGrant));
    assert_eq!(g.check(0, &name("anything.test")), Err(Denied::NoGrant));
    assert!(grant_messages(0, b"example.test").is_none());
    assert_eq!(
        g.control(control_word(OPERATION_GRANT, 0, 0, 0), 0),
        Control::Refused(Refusal::BadgeZero)
    );
}

#[test]
fn the_root_zone_is_every_name_and_one_host_name_is_exactly_itself() {
    let mut g = Grants::new();
    assert_eq!(grant(&mut g, 1, ROOT_ZONE), Control::Granted(0));
    assert_eq!(
        grant(&mut g, 2, "packages.example.test."),
        Control::Granted(1)
    );
    assert_eq!(g.check(1, &name("example.com")), Ok(0));
    assert_eq!(g.check(2, &name("packages.example.test")), Ok(1));
    assert_eq!(
        g.check(2, &name("mirror.example.test")),
        Err(Denied::OutsideZone)
    );
}

#[test]
fn a_longest_zone_crosses_in_thirty_two_messages_and_still_parses() {
    // Four 63-byte labels and their dots: 255 characters, past what a name can be.
    let label = "a".repeat(63);
    let too_long = [label.as_str(); 4].join(".");
    assert!(grant_messages(3, too_long.as_bytes()).is_none());
    // 61 + 63 * 3 + 3 dots = 253, the longest dotted name there is.
    let longest = std::format!("{}.{label}.{label}.{label}", "b".repeat(61));
    assert_eq!(longest.len(), MAXIMUM_NAME_TEXT_BYTES);
    assert_eq!(
        grant_messages(3, longest.as_bytes()).unwrap().count(),
        MAXIMUM_NAME_TEXT_BYTES.div_ceil(8)
    );
    let mut g = Grants::new();
    assert_eq!(grant(&mut g, 3, &longest), Control::Granted(0));
    assert_eq!(g.check(3, &name(&longest)), Ok(0));
}

#[test]
fn a_regrant_replaces_the_zone_in_the_same_window_and_is_not_in_force_until_whole() {
    let mut g = Grants::new();
    grant(&mut g, 9, "example.test");
    let messages: Vec<_> = grant_messages(9, b"example.org").unwrap().collect();
    assert_eq!(messages.len(), 2);
    assert_eq!(g.control(messages[0].0, messages[0].1), Control::Partial);
    // Half way through, neither the old zone nor a prefix of the new one is in force.
    assert_eq!(g.check(9, &name("example.test")), Err(Denied::NoGrant));
    assert_eq!(g.granted(9), None);
    assert_eq!(g.control(messages[1].0, messages[1].1), Control::Granted(0));
    assert_eq!(g.check(9, &name("www.example.org")), Ok(0));
    assert_eq!(g.check(9, &name("example.test")), Err(Denied::OutsideZone));
}

#[test]
fn pieces_out_of_order_or_unstarted_refuse_and_leave_no_grant() {
    let mut g = Grants::new();
    let messages: Vec<_> = grant_messages(4, b"packages.example.test")
        .unwrap()
        .collect();
    // A continuation for a grant nobody started.
    assert_eq!(
        g.control(messages[1].0, messages[1].1),
        Control::Refused(Refusal::OutOfOrder)
    );
    g.control(messages[0].0, messages[0].1);
    // The third piece before the second.
    assert_eq!(
        g.control(messages[2].0, messages[2].1),
        Control::Refused(Refusal::OutOfOrder)
    );
    assert_eq!(
        g.check(4, &name("packages.example.test")),
        Err(Denied::NoGrant)
    );
}

#[test]
fn a_zone_that_is_not_a_name_is_refused_and_so_is_an_unknown_operation() {
    let mut g = Grants::new();
    assert_eq!(
        grant(&mut g, 2, "example..test"),
        Control::Refused(Refusal::BadZone)
    );
    assert_eq!(
        grant(&mut g, 2, "example test"),
        Control::Refused(Refusal::BadZone)
    );
    assert_eq!(g.granted(2), None);
    assert_eq!(
        g.control(control_word(0x7f, 0, 0, 2), 0),
        Control::Refused(Refusal::UnknownOperation)
    );
}

#[test]
fn the_ninth_badge_finds_every_window_taken() {
    let mut g = Grants::new();
    for badge in 1..=MAXIMUM_GRANTS as u32 {
        assert_eq!(
            grant(&mut g, badge, "example.test"),
            Control::Granted(badge as usize - 1)
        );
    }
    assert_eq!(
        grant(&mut g, 99, "example.test"),
        Control::Refused(Refusal::Full)
    );
    assert_eq!(g.check(99, &name("example.test")), Err(Denied::NoGrant));
}

/// A continuation from a badge with no grant is out of order even when every window is
/// taken: only a first piece may claim a window, so only a first piece can find none free.
#[test]
fn a_continuation_into_a_full_table_is_out_of_order_not_full() {
    let mut g = Grants::new();
    for badge in 1..=MAXIMUM_GRANTS as u32 {
        grant(&mut g, badge, "example.test");
    }
    let (first_word, second_word) = grant_messages(99, b"packages.example.test")
        .unwrap()
        .nth(1)
        .unwrap();
    assert_eq!(
        g.control(first_word, second_word),
        Control::Refused(Refusal::OutOfOrder)
    );
}

/// **The longest name with its trailing dot is 254 bytes, and is granted**; a total past that
/// is refused before any of it is read.
#[test]
fn the_longest_zone_with_a_trailing_dot_is_granted_and_one_byte_more_is_not() {
    let label = "a".repeat(63);
    let dotted = std::format!("{}.{label}.{label}.{label}.", "b".repeat(61));
    assert_eq!(dotted.len(), MAXIMUM_NAME_FIELD_BYTES);
    let mut g = Grants::new();
    assert_eq!(grant(&mut g, 3, &dotted), Control::Granted(0));
    let total = (MAXIMUM_NAME_FIELD_BYTES + 1) as u8;
    assert_eq!(
        g.control(control_word(OPERATION_GRANT, 0, total, 4), 0),
        Control::Refused(Refusal::TooLong)
    );
}

/// A spawner that outlives its clients forgets each one, and the window comes back, so the ninth
/// client of a resolver whose first eight have ended is not refused.
#[test]
fn a_forgotten_badge_is_denied_and_its_window_serves_the_next_grant() {
    let mut g = Grants::new();
    for badge in 1..=MAXIMUM_GRANTS as u32 {
        grant(&mut g, badge, "example.test");
    }
    let (first_word, second_word) = forget_message(3).unwrap();
    assert_eq!(g.control(first_word, second_word), Control::Forgotten(2));
    assert_eq!(g.check(3, &name("example.test")), Err(Denied::NoGrant));
    assert_eq!(g.granted(3), None);
    // The others are untouched.
    assert_eq!(g.check(4, &name("packages.example.test")), Ok(3));
    // A fresh badge takes the freed window, not a new one.
    assert_eq!(grant(&mut g, 99, ""), Control::Granted(2));
    assert_eq!(g.check(99, &name("example.com")), Ok(2));
    // The forgotten badge stays forgotten: forgetting is not a re-grant of anything.
    assert_eq!(g.check(3, &name("example.com")), Err(Denied::NoGrant));
}

#[test]
fn forgetting_a_badge_with_no_window_or_badge_zero_is_refused() {
    let mut g = Grants::new();
    let (first_word, second_word) = forget_message(5).unwrap();
    assert_eq!(
        g.control(first_word, second_word),
        Control::Refused(Refusal::NoSuchGrant)
    );
    assert!(forget_message(0).is_none());
    assert_eq!(
        g.control(control_word(OPERATION_FORGET, 0, 0, 0), 0),
        Control::Refused(Refusal::BadgeZero)
    );
    // A half-sent grant holds a window, and a forget frees it too.
    let first = grant_messages(6, b"packages.example.test")
        .unwrap()
        .next()
        .unwrap();
    assert_eq!(g.control(first.0, first.1), Control::Partial);
    assert_eq!(
        g.control(forget_message(6).unwrap().0, 0),
        Control::Forgotten(0)
    );
    assert_eq!(grant(&mut g, 7, "example.test"), Control::Granted(0));
}

#[test]
fn an_outcome_round_trips_and_a_kernel_error_is_not_one() {
    let o = Outcome {
        status: status::REFUSED,
        detail: reject_code(domain_name_stub_resolver::ReplyError::IdMismatch),
        count: 0,
    };
    assert_eq!(Outcome::from_word(o.word()), Some(o));
    let ok = Outcome {
        status: status::OK,
        detail: 0,
        count: 8,
    };
    assert_eq!(Outcome::from_word(ok.word()), Some(ok));
    // A `CALL` on an empty slot returns a small negative error, read as a huge u64.
    assert_eq!(Outcome::from_word(-3i64 as u64), None);
}

#[test]
fn the_endowment_words_round_trip() {
    let w = endowment::server([10, 0, 2, 9]);
    assert_eq!(endowment::server_octets(w), [10, 0, 2, 9]);
    let w = endowment::port_and_transport(53, endowment::TRANSPORT_TCP);
    assert_eq!(
        endowment::port_and_transport_fields(w),
        (53, endowment::TRANSPORT_TCP)
    );
}

#[test]
fn only_the_two_defined_transports_are_known() {
    assert!(endowment::is_known_transport(endowment::TRANSPORT_UDP));
    assert!(endowment::is_known_transport(endowment::TRANSPORT_TCP));
    assert!(!endowment::is_known_transport(2));
    assert!(!endowment::is_known_transport(u64::MAX));
    // The start word keeps a stranger's transport intact, so the resolver can refuse it.
    let (_, transport) = endowment::port_and_transport_fields(endowment::port_and_transport(53, 2));
    assert!(!endowment::is_known_transport(transport));
}

#[test]
fn an_unknown_transport_reply_decodes_as_a_network_step() {
    use wire::network_step;
    let steps = [
        network_step::NO_SOCKET_PAGE,
        network_step::OPEN,
        network_step::SEND,
        network_step::CONNECT,
        network_step::UNKNOWN_TRANSPORT,
    ];
    for (i, a) in steps.iter().enumerate() {
        for b in &steps[i + 1..] {
            assert_ne!(a, b);
        }
    }
    assert_eq!(network_step::UNKNOWN_TRANSPORT, 5);
    let refused = Outcome {
        status: status::NETWORK,
        detail: network_step::UNKNOWN_TRANSPORT,
        count: 0,
    };
    assert_eq!(Outcome::from_word(refused.word()), Some(refused));
}

#[test]
fn every_reject_has_its_own_code() {
    use domain_name_stub_resolver::{Header, Query, ReplyError};
    let truncated = Header::parse(&[]).unwrap_err();
    // The name crate lets no other crate build a `ServerError`, so ask for one: the reply to a
    // query, with the response bit set and response code 2 (server failure).
    let query = Query::new(7, "a.test").unwrap();
    let mut message = [0u8; 512];
    let length = query.request(&mut message).unwrap();
    message[2] |= 0x80;
    message[3] |= 2;
    let server_error = query.accept(&message[..length]).unwrap_err();
    assert!(matches!(server_error, ReplyError::ServerError { .. }));
    let all = [
        ReplyError::Malformed(truncated),
        ReplyError::NotAResponse,
        ReplyError::IdMismatch,
        ReplyError::Truncated,
        ReplyError::QuestionMismatch,
        ReplyError::NoSuchName,
        server_error,
        ReplyError::ChainTooLong,
        ReplyError::NoRecord,
    ];
    let mut codes: Vec<u8> = all.iter().map(|&r| reject_code(r)).collect();
    codes.sort_unstable();
    codes.dedup();
    assert_eq!(codes.len(), all.len());
    assert!(!codes.contains(&0));
}

/// **A zone has one spelling**: each boundary of `is_canonical_zone` on both sides. The root zone is empty; a label
/// is 1 to 63 bytes of lowercase letters, digits and hyphens; dots join labels and never end or
/// double; the whole is at most 253 bytes.
#[test]
fn a_zone_is_spelled_one_way() {
    let label = |n: usize| "a".repeat(n);
    let accepted: Vec<std::string::String> = std::vec![
        std::string::String::new(),
        "a".into(),
        "example.test".into(),
        "x-1.example-2.net".into(),
        label(63),
        std::format!("{}.{}", label(63), label(63)),
        // 253 bytes exactly: three labels of 63, one of 61, and three dots.
        std::format!("{}.{}.{}.{}", label(63), label(63), label(63), label(61)),
    ];
    for zone in &accepted {
        assert!(is_canonical_zone(zone.as_bytes()), "{zone:?} is canonical");
    }
    assert_eq!(accepted[6].len(), MAXIMUM_NAME_TEXT_BYTES);
    let refused: Vec<std::string::String> = std::vec![
        label(64),
        std::format!("{}.a", label(64)),
        std::format!("{}a", accepted[6]),
        ".".into(),
        ".example.test".into(),
        "example.test.".into(),
        "example..test".into(),
        "Example.test".into(),
        "example_test".into(),
        "example test".into(),
        "example.tést".into(),
    ];
    for zone in &refused {
        assert!(
            !is_canonical_zone(zone.as_bytes()),
            "{zone:?} is not canonical"
        );
    }
}

/// Every refusal, in declaration order. A new variant that is not added here fails the match in
/// `the_refusal_numbers_are_stable` at compile time, not at the wire.
const REFUSALS: [Refusal; 7] = [
    Refusal::UnknownOperation,
    Refusal::BadgeZero,
    Refusal::OutOfOrder,
    Refusal::TooLong,
    Refusal::BadZone,
    Refusal::Full,
    Refusal::NoSuchGrant,
];

#[test]
fn the_refusal_numbers_are_stable() {
    // The numbers are on the wire: a spawner built against one version reads them from a resolver
    // built against another. Changing one is a break, so this pins every one by value.
    for (refusal, code) in REFUSALS.into_iter().zip(1u8..) {
        let pinned = match refusal {
            Refusal::UnknownOperation => 1,
            Refusal::BadgeZero => 2,
            Refusal::OutOfOrder => 3,
            Refusal::TooLong => 4,
            Refusal::BadZone => 5,
            Refusal::Full => 6,
            Refusal::NoSuchGrant => 7,
        };
        assert_eq!(refusal.code(), pinned, "{refusal:?}");
        assert_eq!(
            refusal.code(),
            code,
            "{refusal:?} is out of declaration order"
        );
        assert_eq!(Refusal::from_code(code), Some(refusal));
    }
    assert_eq!(Refusal::from_code(0), None);
    assert_eq!(Refusal::from_code(8), None);
    assert_eq!(Refusal::from_code(u8::MAX), None);
}

#[test]
fn a_control_reply_is_packed_as_a_resolve_reply() {
    assert_eq!(Control::Partial.reply().word(), status::OK as u64);
    assert_eq!(Control::Granted(3).reply().word(), status::OK as u64);
    assert_eq!(Control::Forgotten(3).reply().word(), status::OK as u64);
    for refusal in REFUSALS {
        let word = Control::Refused(refusal).reply().word();
        assert_eq!(
            word,
            status::BAD_REQUEST as u64 | (refusal.code() as u64) << 8,
            "{refusal:?}"
        );
        assert_eq!(control_answer(word), Err(Some(refusal)));
    }
    assert_eq!(control_answer(status::OK as u64), Ok(()));
}

#[test]
fn a_word_that_is_no_control_reply_is_no_grant() {
    // A failed `CALL` (a negative number), a status the control reply never carries (the old
    // bare 1 among them), a detail on an acceptance, an address count, and an unknown reason.
    for word in [
        -1i64 as u64,
        status::DENIED as u64,
        status::OK as u64 | 1 << 8,
        status::OK as u64 | 1 << 16,
        status::BAD_REQUEST as u64,
        status::BAD_REQUEST as u64 | 8 << 8,
        status::BAD_REQUEST as u64 | (refusal::BAD_ZONE as u64) << 8 | 1 << 16,
    ] {
        assert_eq!(control_answer(word), Err(None), "{word:#x}");
    }
}

#[test]
fn the_last_piece_of_a_grant_says_whether_it_took() {
    let mut g = Grants::new();
    let messages: Vec<_> = grant_messages(3, b"a.long.example.test").unwrap().collect();
    let (last, pieces) = messages.split_last().unwrap();
    for &(first_word, second_word) in pieces {
        assert_eq!(
            control_answer(g.control(first_word, second_word).reply().word()),
            Ok(())
        );
    }
    assert_eq!(
        control_answer(g.control(last.0, last.1).reply().word()),
        Ok(())
    );

    // Two pieces: the first is taken, and only the last can see that the zone does not parse.
    let bad: Vec<_> = grant_messages(4, b"example..test").unwrap().collect();
    assert_eq!(bad.len(), 2);
    assert_eq!(
        control_answer(g.control(bad[0].0, bad[0].1).reply().word()),
        Ok(())
    );
    assert_eq!(
        control_answer(g.control(bad[1].0, bad[1].1).reply().word()),
        Err(Some(Refusal::BadZone))
    );
    assert_eq!(g.granted(4), None);
}

/// **The table's size, measured**: 4,160 bytes of a resolver's state. Each of the eight entries is
/// a 4-byte badge, a 256-byte `Name`, the name field's 254 bytes of text and three one-byte fields,
/// 517 bytes padded to 520 for the badge's alignment.
#[test]
fn the_grant_table_is_the_size_its_entries_add_up_to() {
    let entry =
        (4 + core::mem::size_of::<Name>() + MAXIMUM_NAME_FIELD_BYTES + 3).next_multiple_of(4);
    assert_eq!(entry, 520);
    assert_eq!(core::mem::size_of::<Grants>(), MAXIMUM_GRANTS * entry);
    assert_eq!(core::mem::size_of::<Grants>(), 4160);
}

/// **A table prints its grants**, each zone as dotted text, so a failing test shows the state.
#[test]
fn a_grant_table_prints_each_zone_as_dotted_text() {
    let mut g = Grants::new();
    assert_eq!(grant(&mut g, 3, "example.test"), Control::Granted(0));
    let printed = std::format!("{g:?}");
    assert!(printed.contains("badge: 3"), "{printed}");
    assert!(printed.contains("example.test"), "{printed}");
}

/// **The root has one wire spelling**: empty. The dot a configuration may write is not it.
#[test]
fn the_root_zone_is_spelled_empty_on_the_wire() {
    assert!(is_canonical_zone(ROOT_ZONE.as_bytes()));
    assert!(!is_canonical_zone(b"."));
}

/// **The grant table is the loose tier** (README, "Zone spelling"): it grants a zone a declaration
/// may not spell, uppercase, `_` and a trailing dot included, and compares without regard to case.
#[test]
fn the_grant_table_takes_spellings_the_canonical_check_refuses() {
    let zone = "Ex_ample.TEST.";
    assert!(!is_canonical_zone(zone.as_bytes()));
    let mut g = Grants::new();
    assert_eq!(grant(&mut g, 1, zone), Control::Granted(0));
    assert_eq!(g.check(1, &name("a.ex_ample.test")), Ok(0));
}
