//! Tests of routing: the ordering with a bug behind it.

use super::*;

#[test]
fn capabilities_is_answered_before_the_line_is_split() {
    // The whole reason `route` asks about `caps` first. Splitting first would hand the preview
    // the word `date` and lose the pipe, and the preview would then be a true statement about a
    // line the user did not type.
    match route(b"caps date | wc") {
        Route::Capabilities(tail) => assert_eq!(tail, b"date | wc"),
        other => panic!("expected caps, got {other:?}"),
    }
}

#[test]
fn a_line_with_no_operators_is_one_command() {
    match route(b"  least_authority_demo 7  ") {
        Route::One(stage) => assert_eq!(stage.trim_ascii(), b"least_authority_demo 7"),
        other => panic!("expected one command, got {other:?}"),
    }
}

#[test]
fn operators_make_a_pipeline_of_the_stages_typed() {
    match route(b"date | wc") {
        Route::Pipeline(l) => {
            assert_eq!(l.stages().len(), 2);
            assert_eq!(l.stages()[0].trim_ascii(), b"date");
            assert_eq!(l.stages()[1].trim_ascii(), b"wc");
        }
        other => panic!("expected a pipeline, got {other:?}"),
    }
}

#[test]
fn a_redirection_with_nothing_after_it_runs_nothing() {
    // A refusal at routing time is a line that never reaches a planner, so nothing is spawned
    // and nothing is opened.
    match route(b"date >") {
        Route::Cannot(r) => assert!(matches!(r, Error::NoRedirectTarget { .. }), "{r:?}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// `time` and `xargs` take a whole line as their operand for `caps`'s reason, so they are
/// answered before the split too. The doctest on `route` says the same, but `script/coverage`
/// counts no doctest.
#[test]
fn time_and_xargs_keep_the_operators_of_the_line_they_take() {
    match route(b"time date | wc") {
        Route::Time(tail) => assert_eq!(tail, b"date | wc"),
        other => panic!("expected time, got {other:?}"),
    }
    match route(b"xargs rm *.txt") {
        Route::Xargs(tail) => assert_eq!(tail, b"rm *.txt"),
        other => panic!("expected xargs, got {other:?}"),
    }
}

#[test]
fn a_scoped_block_keeps_its_whole_tail_and_is_answered_before_the_split() {
    // The block's own `|` and `;` belong to the block, so the line must not be split on them.
    match route(b"scope { cd logs ; ls | wc }") {
        Route::Scope(tail) => assert_eq!(tail, b"{ cd logs ; ls | wc }"),
        other => panic!("expected a scoped block, got {other:?}"),
    }
}

#[test]
fn parentheses_are_refused_pointing_at_both_forms() {
    for line in [&b"(cd /tmp && ls)"[..], b"ls | (wc)", b" (ls)"] {
        match route(line) {
            Route::Cannot(r) => {
                assert_eq!(r, Error::GroupingParentheses);
                let m = r.message();
                assert!(m.contains("scope {"), "{m}");
                assert!(m.contains("swish -c"), "{m}");
            }
            other => panic!("expected a refusal for {line:?}, got {other:?}"),
        }
    }
    // A parenthesis in the middle of a word list is just text.
    assert!(matches!(route(b"echo (hi)"), Route::One(_)));
}

#[test]
fn the_isolated_child_keeps_its_whole_line_and_is_answered_before_the_split() {
    // The child's own `;` and `|` belong to the child, so the parent's routing must not split on
    // them: an operand split here would run `cd logs; ls | wc` as three things in the parent.
    match route(b"swish -c 'cd logs; ls | wc'") {
        Route::Isolate(child, p) => {
            assert_eq!(child, b"cd logs; ls | wc");
            assert_eq!(p, spawn_protocol::PassList::default());
        }
        other => panic!("expected an isolated child, got {other:?}"),
    }
    // One word after `-c` is enough, quoted or not, and the quotes come off exactly once.
    match route(b"swish -c ls") {
        Route::Isolate(child, p) => {
            assert_eq!(child, b"ls");
            assert_eq!(p, spawn_protocol::PassList::default());
        }
        other => panic!("expected an isolated child, got {other:?}"),
    }
    match route(b"  swish   -c   \"date\"  ") {
        Route::Isolate(child, p) => {
            assert_eq!(child, b"date");
            assert_eq!(p, spawn_protocol::PassList::default());
        }
        other => panic!("expected an isolated child, got {other:?}"),
    }
    // A quoted line is one word however many words are in it: that is what the quotes are for.
    match route(b"swish -c 'a b'") {
        Route::Isolate(child, p) => {
            assert_eq!(child, b"a b");
            assert_eq!(p, spawn_protocol::PassList::default());
        }
        other => panic!("expected an isolated child, got {other:?}"),
    }
}

#[test]
fn a_malformed_isolated_child_is_refused_before_anything_runs() {
    for line in [
        &b"swish"[..],
        b"swish -c",
        b"swish -c ''",
        b"swish -x date",
        b"swish -c date | wc",
        b"swish -c --pass installer date",
        b"swish -c --pass , date",
        b"swish -c --pass",
        b"swish -c --pass clock",
        b"swish --pass clock -c date",
    ] {
        match route(line) {
            Route::Cannot(r) => assert!(
                matches!(r, Error::IsolateMalformed | Error::IsolateNotOneWord),
                "{line:?}: {r:?}"
            ),
            other => panic!("expected a refusal for {line:?}, got {other:?}"),
        }
    }
}

#[test]
fn a_pass_list_becomes_a_set_of_bits_on_the_route() {
    for (line, want, set) in [
        (&b"swish -c --pass clock date"[..], &b"date"[..], 1),
        (b"swish -c --pass clock,network 'a | b'", b"a | b", 0b1_0001),
        (b"swish -c --pass memory=600,clock date", b"date", 1),
        (b"swish -c date", b"date", 0),
    ] {
        match route(line) {
            Route::Isolate(child, got) => {
                assert_eq!((child, got.authorities), (want, set), "{line:?}");
                let want_slice = if line.starts_with(b"swish -c --pass memory") {
                    600
                } else {
                    spawn_protocol::SHELL_CHILD_BUDGET_PAGES
                };
                assert_eq!(got.slice_pages, want_slice, "{line:?}");
            }
            other => panic!("expected an isolated child for {line:?}, got {other:?}"),
        }
    }
    for line in [
        &b"swish -c --pass installer date"[..],
        b"swish -c --pass , date",
        b"swish -c --pass memory=50 date",
    ] {
        assert!(
            matches!(route(line), Route::Cannot(Error::IsolateMalformed)),
            "{line:?}"
        );
    }
}
